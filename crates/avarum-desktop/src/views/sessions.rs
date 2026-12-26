//! Dedicated zero-OAuth Map & Waystone Farming Session Tracker (`ToolId::Sessions`).
//!
//! Tracks Atlas/Scarab (PoE 1) and Waystone/Tablet (PoE 2) farming sessions using
//! the shared opt-in `Client.txt` / `LatestClient.txt` watcher, live
//! `PriceIndex` loadout & loot pricing, clipboard `Ctrl+C` capture, Price Check
//! ledger import, and side-by-side strategy Div/hr comparison.

use std::time::Duration;

use avarum_core::sessions::{
    FarmingPreset, FarmingSession, SessionStatus, StrategyComparisonRow, compare_strategies,
};
use avarum_core::{Game, Realm};
use chrono::{DateTime, Utc};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::client_log::{ClientLogHandle, ZoneKind};
use crate::format::{format_amount, format_clean_amount};
use crate::notifications::ui::format_relative_age;
use crate::price_history::PriceHistoryStore;
use crate::routes::{SettingsTab, ToolId, ViewMemoryHandle};
use crate::sessions::SessionsHandle;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BOARD_TALL_ROW_HEIGHT_PX, BoardRefreshErrorBanner, BoardSearchInput, BoardSpacerRow,
    DEFAULT_EXIT_MS, EmptyState, FigureSize, LeagueSwitchHandle, LeagueUnavailableState,
    PriceFigure, SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SortDir, SortableColHead,
    cmp_f64, cmp_opt_f64, cmp_str_ci, next_sort_state, use_debounced_query, use_presence_value,
    use_virtual_board_with_row_height,
};
use crate::views::price_check::resolve_workbench_league;
use crate::views::sessions_pane::{
    PresetEditorPane, SessionDetailPane, StartSessionPane, format_duration_compact,
    format_time_split,
};

const DELETE_UNDO_TTL_MS: u64 = 8_000;

#[derive(Clone)]
enum SessionsOpenPane {
    Session(Box<FarmingSession>),
    StartSession {
        league: String,
        preset_id: Option<u64>,
    },
    Preset {
        league: String,
        editing: Option<FarmingPreset>,
    },
}

/// Sortable column on the `Sessions -> Strategies` comparison board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StrategySortCol {
    /// Strategy name (A-Z).
    Strategy,
    /// Number of recorded sessions.
    Sessions,
    /// Total completed maps.
    Maps,
    /// Total active farming seconds.
    Time,
    /// Total invested cost in league base currency.
    Invest,
    /// Net profit (Divine Orbs preferred, falling back to base currency).
    Net,
    /// Average profit per map in league base currency.
    PerMap,
    /// Return on investment ratio.
    Roi,
    /// Profit per hour (Div/hr preferred, falling back to base/hr).
    #[default]
    DivHr,
}

impl StrategySortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Strategy => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Sorts strategy comparison rows by `col` and `dir` with case-insensitive name tie-breaking.
pub fn sort_strategies(rows: &mut [StrategyComparisonRow], col: StrategySortCol, dir: SortDir) {
    rows.sort_by(|a, b| {
        let primary = match col {
            StrategySortCol::Strategy => cmp_str_ci(&a.strategy_name, &b.strategy_name, dir),
            StrategySortCol::Sessions => dir.apply(a.session_count.cmp(&b.session_count)),
            StrategySortCol::Maps => dir.apply(a.total_maps.cmp(&b.total_maps)),
            StrategySortCol::Time => dir.apply(a.total_active_secs.cmp(&b.total_active_secs)),
            StrategySortCol::Invest => {
                cmp_f64(a.total_investment_base, b.total_investment_base, dir)
            }
            StrategySortCol::Net => cmp_opt_f64(a.net_profit_div, b.net_profit_div, dir)
                .then_with(|| cmp_f64(a.net_profit_base, b.net_profit_base, dir)),
            StrategySortCol::PerMap => {
                cmp_opt_f64(a.profit_per_map_base, b.profit_per_map_base, dir)
            }
            StrategySortCol::Roi => cmp_opt_f64(a.roi, b.roi, dir),
            StrategySortCol::DivHr => cmp_opt_f64(a.div_per_hour, b.div_per_hour, dir)
                .then_with(|| cmp_opt_f64(a.base_per_hour, b.base_per_hour, dir)),
        };
        primary.then_with(|| cmp_str_ci(&a.strategy_name, &b.strategy_name, SortDir::Asc))
    });
}

/// Primary view tab inside `Sessions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SessionsTab {
    #[default]
    Sessions,
    Strategies,
    Presets,
}

impl SessionsTab {
    const ALL: [Self; 3] = [Self::Sessions, Self::Strategies, Self::Presets];

    const fn label(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::Strategies => "Strategies",
            Self::Presets => "Presets",
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::Sessions => 0,
            Self::Strategies => 1,
            Self::Presets => 2,
        }
    }

    const fn from_code(code: Option<u8>) -> Self {
        match code {
            Some(1) => Self::Strategies,
            Some(2) => Self::Presets,
            _ => Self::Sessions,
        }
    }
}

/// Sort column for the Sessions board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SessionSortCol {
    Name,
    Maps,
    Time,
    Invested,
    Net,
    PerMap,
    DivHr,
    #[default]
    Started,
}

impl SessionSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Name => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Active docked `DetailPane` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneMode {
    Closed,
    Session(u64),
    StartSession(Option<u64>),
    Preset(Option<u64>),
}

/// Recently deleted session or preset held for the 8-second undo banner.
#[derive(Debug, Clone)]
enum SessionsUndo {
    Session(Box<FarmingSession>),
    Preset(FarmingPreset),
}

impl SessionsUndo {
    fn matches_scope(&self, game: Game, league: Option<&str>) -> bool {
        match self {
            Self::Session(s) => s.game == game && league == Some(s.league.as_str()),
            Self::Preset(p) => p.game == game && league == Some(p.league.as_str()),
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Session(s) => format!("Deleted session \"{}\".", s.name),
            Self::Preset(p) => format!("Deleted preset \"{}\".", p.name),
        }
    }
}

/// Top-level Map & Waystone Farming Sessions view (`ToolId::Sessions`).
#[component]
pub fn SessionsView(
    api_client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    #[props(default = None)] remembered_league: Option<String>,
    history: Signal<PriceHistoryStore>,
    client_log: ClientLogHandle,
    close_detail_seq: Signal<u64>,
    on_open_settings: EventHandler<SettingsTab>,
    on_retry_leagues: EventHandler<()>,
) -> Element {
    let (effective_league, is_offline_league) =
        resolve_workbench_league(league.as_deref(), remembered_league.as_deref());
    let leagues_loading = try_use_context::<LeagueSwitchHandle>().is_some_and(|h| (h.loading)());
    let show_offline_notice = is_offline_league && (api_client.is_none() || !leagues_loading);
    let sessions_handle = use_context::<SessionsHandle>();
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| view_mem.get_board(ToolId::Sessions, game));

    let mut active_tab = use_signal(|| SessionsTab::from_code(init_saved.mode));
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let vboard = use_virtual_board_with_row_height("sessions-board", BOARD_TALL_ROW_HEIGHT_PX);
    let mut sort_col = use_signal(|| SessionSortCol::Started);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut strat_sort_col = use_signal(|| StrategySortCol::DivHr);
    let mut strat_sort_dir = use_signal(|| SortDir::Desc);
    let mut pane_mode = use_signal(|| PaneMode::Closed);
    let mut last_close_seq = use_signal(|| *close_detail_seq.peek());
    let mut active_scope = use_signal(|| (game, effective_league.clone()));
    let mut offline_banner_dismissed = use_signal(|| false);

    let mut undo_item = use_signal(|| Option::<SessionsUndo>::None);
    let mut undo_task = use_signal(|| Option::<Task>::None);
    let mut undo_seq = use_signal(|| 0u64);

    // Persist tab/search across view switches, tracking `game` reactively.
    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let mut saved = mem_save.get_board(ToolId::Sessions, cur_game);
        saved.mode = Some(active_tab().code());
        saved.search = search.committed_value();
        mem_save.set_board(ToolId::Sessions, cur_game, saved);
    }));

    // Respect Back/Forward detail-close signals.
    use_effect(move || {
        let seq = close_detail_seq();
        if seq != *last_close_seq.peek() {
            last_close_seq.set(seq);
            pane_mode.set(PaneMode::Closed);
        }
    });

    // Reload saved tab/search and close pane / stale undo banner cleanly on (game, league) switch.
    let mem_load = view_mem.clone();
    use_effect(use_reactive(
        &(game, effective_league.clone(), is_offline_league),
        move |(g, lg, offline_now)| {
            if !offline_now && *offline_banner_dismissed.peek() {
                offline_banner_dismissed.set(false);
            }
            let next = (g, lg);
            if *active_scope.peek() != next {
                let game_changed = active_scope.peek().0 != g;
                active_scope.set(next);
                pane_mode.set(PaneMode::Closed);
                offline_banner_dismissed.set(false);
                if let Some(prev) = undo_task.write().take() {
                    prev.cancel();
                }
                undo_item.set(None);
                if game_changed {
                    let saved = mem_load.get_board(ToolId::Sessions, g);
                    active_tab.set(SessionsTab::from_code(saved.mode));
                    search.set_immediate(saved.search);
                }
                vboard.reset();
            }
        },
    ));

    use_drop(move || {
        if let Ok(mut guard) = undo_task.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
    });

    let store_read = sessions_handle.store.read();
    let all_sessions: Vec<FarmingSession> =
        effective_league.as_deref().map_or_else(Vec::new, |lg| {
            store_read
                .sessions_for(game, Realm::Pc, lg)
                .into_iter()
                .cloned()
                .collect()
        });
    let all_presets: Vec<FarmingPreset> = effective_league.as_deref().map_or_else(Vec::new, |lg| {
        store_read
            .presets_for(game, Realm::Pc, lg)
            .into_iter()
            .cloned()
            .collect()
    });
    let active_session = effective_league
        .as_deref()
        .and_then(|lg| store_read.active_session_for(game, Realm::Pc, lg))
        .cloned();
    drop(store_read);

    let price_index = (sessions_handle.price_index)();
    let fallback_div_rate = price_index
        .as_ref()
        .and_then(|idx| idx.response().divine_rate)
        .filter(|r| r.is_finite() && *r > 0.0);
    let league_base_unit = price_index.as_ref().map_or_else(
        || match game {
            Game::Poe1 => "c".to_owned(),
            Game::Poe2 => "ex".to_owned(),
        },
        |idx| idx.response().base_unit.clone(),
    );

    let q = search.committed_value().trim().to_ascii_lowercase();
    let mut filtered_sessions: Vec<FarmingSession> = all_sessions
        .iter()
        .filter(|s| {
            q.is_empty()
                || s.name.to_ascii_lowercase().contains(&q)
                || s.strategy_name.to_ascii_lowercase().contains(&q)
                || s.notes.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect();

    let cur_sort = sort_col();
    let cur_dir = sort_dir();
    filtered_sessions.sort_by(|a, b| {
        let active_ord = b.is_active().cmp(&a.is_active());
        if active_ord != std::cmp::Ordering::Equal {
            return active_ord;
        }
        let ma = a.metrics();
        let mb = b.metrics();
        match cur_sort {
            SessionSortCol::Name => cmp_str_ci(&a.name, &b.name, cur_dir),
            SessionSortCol::Maps => cur_dir.apply(ma.map_count.cmp(&mb.map_count)),
            SessionSortCol::Time => cur_dir.apply(ma.total_active_secs.cmp(&mb.total_active_secs)),
            SessionSortCol::Invested => {
                cmp_f64(ma.total_investment_base, mb.total_investment_base, cur_dir)
            }
            SessionSortCol::Net => cmp_f64(ma.net_profit_base, mb.net_profit_base, cur_dir),
            SessionSortCol::PerMap => {
                cmp_opt_f64(ma.profit_per_map_base, mb.profit_per_map_base, cur_dir)
            }
            SessionSortCol::DivHr => cmp_opt_f64(ma.div_per_hour, mb.div_per_hour, cur_dir)
                .then_with(|| cmp_opt_f64(ma.base_per_hour, mb.base_per_hour, cur_dir)),
            SessionSortCol::Started => cur_dir.apply(a.started_at.cmp(&b.started_at)),
        }
    });

    let all_strategies: Vec<StrategyComparisonRow> =
        effective_league.as_deref().map_or_else(Vec::new, |lg| {
            compare_strategies(&all_sessions, game, Realm::Pc, lg, fallback_div_rate)
        });
    let mut strategies: Vec<StrategyComparisonRow> = all_strategies
        .iter()
        .filter(|r| q.is_empty() || r.strategy_name.to_ascii_lowercase().contains(&q))
        .cloned()
        .collect();
    let cur_strat_sort = strat_sort_col();
    let cur_strat_dir = strat_sort_dir();
    sort_strategies(&mut strategies, cur_strat_sort, cur_strat_dir);
    let on_strat_sort = use_callback(move |col: StrategySortCol| {
        let (next_col, next_dir) =
            next_sort_state(strat_sort_col(), strat_sort_dir(), col, col.default_dir());
        strat_sort_col.set(next_col);
        strat_sort_dir.set(next_dir);
        vboard.reset();
    });

    let filtered_presets: Vec<FarmingPreset> = all_presets
        .iter()
        .filter(|p| {
            q.is_empty()
                || p.name.to_ascii_lowercase().contains(&q)
                || p.notes.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect();

    // Summary strip figures: show active session live metrics if running, else league aggregate.
    let summary_target = active_session.as_ref();
    let (
        glance_div_hr,
        glance_base_hr,
        summary_net_div,
        summary_net_base,
        summary_maps,
        summary_per_map_base,
        summary_time_split,
        summary_unit,
        is_live_summary,
    ) = if let Some(active) = summary_target {
        let m = active.metrics();
        (
            m.div_per_hour,
            m.base_per_hour,
            m.net_profit_div,
            m.net_profit_base,
            m.map_count,
            m.profit_per_map_base,
            format_time_split(m.active_map_secs, m.hideout_secs, active.afk_secs),
            active.base_unit.clone(),
            true,
        )
    } else {
        let mut total_maps = 0u32;
        let mut total_map_secs = 0u64;
        let mut total_ho_secs = 0u64;
        let mut total_net_base = 0.0f64;
        let mut total_net_div = 0.0f64;
        let mut all_have_div = !all_sessions.is_empty();
        for s in &all_sessions {
            let m = s.metrics();
            total_maps = total_maps.saturating_add(m.map_count);
            total_map_secs = total_map_secs.saturating_add(m.active_map_secs);
            total_ho_secs = total_ho_secs.saturating_add(m.hideout_secs);
            total_net_base += m.net_profit_base;
            match m
                .net_profit_div
                .or_else(|| fallback_div_rate.map(|r| m.net_profit_base / r))
            {
                Some(d) => total_net_div += d,
                None => all_have_div = false,
            }
        }
        let total_secs = total_map_secs.saturating_add(total_ho_secs);
        #[allow(clippy::cast_precision_loss)]
        let hours = (total_secs as f64) / 3600.0;
        let net_div = all_have_div.then_some(total_net_div);
        let div_hr = (total_secs >= avarum_core::sessions::MIN_HOURLY_RATE_SECS)
            .then(|| net_div.map(|d| d / hours))
            .flatten();
        let base_hr = (total_secs >= avarum_core::sessions::MIN_HOURLY_RATE_SECS)
            .then_some(total_net_base / hours);
        let per_map = (total_maps > 0).then(|| total_net_base / f64::from(total_maps));
        (
            div_hr,
            base_hr,
            net_div,
            total_net_base,
            total_maps,
            per_map,
            format_time_split(total_map_secs, total_ho_secs, 0),
            league_base_unit.clone(),
            false,
        )
    };

    // Quiet Client.txt watcher status pill.
    let log_state = client_log.state.read().clone();
    let client_log_enabled = log_state.enabled;
    let (watcher_glyph, watcher_label, watcher_cls, watcher_tip) = if log_state.enabled {
        let st = log_state.for_game(game);
        if st.afk {
            (
                GlyphKind::Lock,
                "Log · AFK".to_owned(),
                "border-warn-edge bg-warn-tint text-warn",
                "AFK detected — session timer paused automatically",
            )
        } else if let Some(zone) = &st.zone {
            match zone.kind {
                ZoneKind::Map => (
                    GlyphKind::Sessions,
                    zone.area_level.map_or_else(
                        || "Log · In Map".to_owned(),
                        |lvl| format!("Log · Map Lvl {lvl}"),
                    ),
                    "border-profit-edge bg-profit-tint text-profit",
                    "Automatic map detection and timer active",
                ),
                ZoneKind::Hideout | ZoneKind::Town => (
                    GlyphKind::Hideout,
                    format!("Log · {}", zone.kind.label()),
                    "border-line-strong bg-control text-body",
                    "Watching Client.txt — waiting for next map entry",
                ),
                _ => (
                    GlyphKind::Clock,
                    format!("Log · {}", zone.kind.label()),
                    "border-line bg-control text-muted",
                    "Watching Client.txt",
                ),
            }
        } else {
            (
                GlyphKind::Clock,
                "Log · Waiting".to_owned(),
                "border-line bg-control text-muted",
                "Watching Client.txt — enter a zone in game to sync",
            )
        }
    } else {
        (
            GlyphKind::Clock,
            "Manual timer".to_owned(),
            "border-line bg-control text-muted",
            "Client.txt watcher is off — open Settings to enable automatic map counting",
        )
    };

    let mut schedule_undo = move |item: SessionsUndo| {
        if let Some(prev) = undo_task.write().take() {
            prev.cancel();
        }
        let seq = undo_seq.peek().wrapping_add(1);
        undo_seq.set(seq);
        undo_item.set(Some(item));
        let task = spawn(async move {
            tokio::time::sleep(Duration::from_millis(DELETE_UNDO_TTL_MS)).await;
            if *undo_seq.peek() == seq {
                undo_item.set(None);
            }
        });
        undo_task.set(Some(task));
    };

    let sh_del = sessions_handle.clone();
    let trigger_delete_session = use_callback(move |id: u64| {
        if let Some(removed) = sh_del.remove_session(id) {
            if pane_mode() == PaneMode::Session(id) {
                pane_mode.set(PaneMode::Closed);
            }
            schedule_undo(SessionsUndo::Session(Box::new(removed)));
        }
    });

    let sh_del_preset = sessions_handle.clone();
    let trigger_delete_preset = use_callback(move |id: u64| {
        if let Some(removed) = sh_del_preset.remove_preset(id) {
            if pane_mode() == PaneMode::Preset(Some(id)) {
                pane_mode.set(PaneMode::Closed);
            }
            schedule_undo(SessionsUndo::Preset(removed));
        }
    });

    let cur_pane = pane_mode();
    let has_client = api_client.is_some();
    let load_err = (sessions_handle.load_error)();
    let idx_err = (sessions_handle.price_index_error)();
    let now_utc = Utc::now();

    let sh_undo = sessions_handle.clone();
    let sh_retry = sessions_handle.clone();
    let sh_reset = sessions_handle.clone();
    let sh_refresh_preset = sessions_handle.clone();

    let selected_session_for_pane = match cur_pane {
        PaneMode::Session(sid) => all_sessions.iter().find(|s| s.id == sid).cloned(),
        _ => None,
    };
    let selected_preset_for_pane = match cur_pane {
        PaneMode::Preset(Some(pid)) => all_presets.iter().find(|p| p.id == pid).cloned(),
        _ => None,
    };

    let open_pane = match cur_pane {
        PaneMode::Closed => None,
        PaneMode::Session(_) => {
            selected_session_for_pane.map(|sess| SessionsOpenPane::Session(Box::new(sess)))
        }
        PaneMode::StartSession(preset_id) => {
            effective_league
                .clone()
                .map(|lg| SessionsOpenPane::StartSession {
                    league: lg,
                    preset_id,
                })
        }
        PaneMode::Preset(_) => effective_league.clone().map(|lg| SessionsOpenPane::Preset {
            league: lg,
            editing: selected_preset_for_pane,
        }),
    };
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let present_undo = use_presence_value(
        undo_item().filter(|removed| removed.matches_scope(game, effective_league.as_deref())),
        DEFAULT_EXIT_MS,
    );

    let on_sort = use_callback(move |col: SessionSortCol| {
        let (next_col, next_dir) = next_sort_state(sort_col(), sort_dir(), col, col.default_dir());
        sort_col.set(next_col);
        sort_dir.set(next_dir);
        vboard.reset();
    });

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    div { class: "flex items-baseline gap-3",
                        h1 { class: "title-page",
                            "Sessions"
                        }
                        if show_offline_notice && let Some(ref lg) = effective_league {
                            span {
                                class: "tag tag-warn inline-flex items-center gap-1",
                                title: "Server offline — viewing saved local sessions for last remembered league",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                span { "Offline · {lg}" }
                            }
                        }
                    }
                    div { class: "flex flex-wrap items-center gap-2",
                        button {
                            r#type: "button",
                            class: "btn-sm inline-flex cursor-pointer items-center gap-1.5 rounded-sm border font-medium transition-colors duration-fast hover:border-bronze-edge-soft active:bg-sunken {watcher_cls}",
                            title: "{watcher_tip}",
                            onclick: move |_| {
                                on_open_settings.call(SettingsTab::Connection);
                                let _ = dioxus::document::eval(
                                    "setTimeout(function() { var el = document.getElementById('settings-client-log-card'); if (el) el.scrollIntoView({ behavior: 'smooth', block: 'center' }); }, 60);",
                                );
                            },
                            Glyph { kind: watcher_glyph, size: 12 }
                            span { "{watcher_label}" }
                        }
                        if effective_league.is_some() {
                            if let Some(active) = &active_session {
                                {
                                    let active_id = active.id;
                                    let active_name = active.name.clone();
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "btn-steel btn-sm",
                                            onclick: move |_| pane_mode.set(PaneMode::Session(active_id)),
                                            Glyph { kind: GlyphKind::Clock, size: 12 }
                                            span { "Open: {active_name}" }
                                        }
                                    }
                                }
                            }
                            if active_tab() == SessionsTab::Presets {
                                button {
                                    r#type: "button",
                                    class: "btn-bronze btn-sm",
                                    onclick: move |_| pane_mode.set(PaneMode::Preset(None)),
                                    Glyph { kind: GlyphKind::Layers, size: 12 }
                                    span { "New Preset" }
                                }
                            } else {
                                button {
                                    r#type: "button",
                                    class: "btn-bronze btn-sm",
                                    onclick: move |_| pane_mode.set(PaneMode::StartSession(None)),
                                    Glyph { kind: GlyphKind::Sessions, size: 12 }
                                    span { "Start Session" }
                                }
                            }
                        }
                    }
                }

                // Startup load recovery banner (protects damaged sessions.json from overwrite)
                if let Some(err_msg) = load_err {
                    div {
                        role: "alert",
                        class: "flex shrink-0 flex-wrap items-center justify-between gap-3 rounded-[5px] border border-danger-edge bg-danger/10 px-3.5 py-2.5 text-xs text-danger-text",
                        div { class: "flex items-center gap-2",
                            Glyph { kind: GlyphKind::Warn, size: 14 }
                            span { "{err_msg}" }
                        }
                        div { class: "flex items-center gap-2",
                            button {
                                r#type: "button",
                                class: "btn-steel btn-sm",
                                onclick: move |_| {
                                    let _ = sh_retry.retry_load();
                                },
                                "Retry"
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| sh_reset.reset_corrupt_store(),
                                "Reset sessions"
                            }
                        }
                    }
                }

                // Live PriceIndex fetch notice (non-blocking; manual pricing stays available)
                if let Some(err_msg) = idx_err {
                    div {
                        role: "status",
                        class: "flex shrink-0 items-center justify-between gap-3 rounded-[5px] border border-warn-edge bg-warn-tint px-3.5 py-2 text-xs text-warn",
                        div { class: "flex items-center gap-2",
                            Glyph { kind: GlyphKind::Warn, size: 13 }
                            span { "Live prices unavailable: {err_msg}" }
                        }
                    }
                }

                // Non-blocking offline banner when editing local sessions via remembered league
                BoardRefreshErrorBanner {
                    error: (show_offline_notice && !offline_banner_dismissed()).then(|| {
                        if has_client {
                            "Could not refresh leagues from server. Saved local sessions and presets remain editable offline.".to_owned()
                        } else {
                            "Server not connected. Saved local sessions and presets remain editable offline.".to_owned()
                        }
                    }),
                    on_retry: move |()| on_retry_leagues.call(()),
                    on_dismiss: move |()| offline_banner_dismissed.set(true),
                    on_open_settings: Some(EventHandler::new(move |()| {
                        on_open_settings.call(SettingsTab::Connection);
                    })),
                }

                // Undo deletion bar
                if let Some((removed, undo_phase)) = present_undo {
                    {
                        let undo_exiting = undo_phase.is_exiting();
                        let undo_label = removed.label();
                        rsx! {
                            div {
                                class: "banner-slot shrink-0",
                                style: "--banner-gap: 1rem;",
                                "data-state": undo_phase.data_state(),
                                aria_hidden: if undo_exiting { Some("true") } else { None },
                                div { class: "banner-slot-inner",
                                    div {
                                        role: if undo_exiting { None } else { Some("status") },
                                        class: "banner-reveal flex flex-wrap items-center justify-between gap-3 rounded-[5px] border border-line-strong bg-raised px-3.5 py-2 text-xs text-body",
                                        span { "{undo_label}" }
                                        div { class: "flex items-center gap-2",
                                            button {
                                                r#type: "button",
                                                disabled: undo_exiting,
                                                class: "btn-steel btn-sm",
                                                onclick: move |_| {
                                                    if undo_exiting {
                                                        return;
                                                    }
                                                    if let Some(prev) = undo_task.write().take() {
                                                        prev.cancel();
                                                    }
                                                    if let Some(item) = undo_item.write().take() {
                                                        match item {
                                                            SessionsUndo::Session(s) => {
                                                                let _ = sh_undo.restore_session(*s);
                                                            }
                                                            SessionsUndo::Preset(p) => {
                                                                let _ = sh_undo.restore_preset(p);
                                                            }
                                                        }
                                                    }
                                                },
                                                "Undo"
                                            }
                                            button {
                                                r#type: "button",
                                                disabled: undo_exiting,
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| {
                                                    if undo_exiting {
                                                        return;
                                                    }
                                                    if let Some(prev) = undo_task.write().take() {
                                                        prev.cancel();
                                                    }
                                                    undo_item.set(None);
                                                },
                                                "Dismiss"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                if let Some(lg) = effective_league.clone() {
                    // One-Glance summary strip (Div/hr at Glance size, supporting metrics at Cell size)
                    div {
                        class: if is_live_summary {
                            "flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-[5px] border border-profit-edge bg-sunken px-4 py-3"
                        } else {
                            "flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-[5px] border border-line bg-sunken px-4 py-3"
                        },
                        div { class: "flex flex-wrap items-baseline gap-6",
                            div { class: "flex flex-col",
                                span { class: "label-sc",
                                    if is_live_summary { "Live Div / hr" } else { "League Div / hr" }
                                }
                                if let Some(d_hr) = glance_div_hr {
                                    SignedFigure {
                                        value: d_hr,
                                        unit: "div/hr".to_owned(),
                                        size: FigureSize::Glance,
                                    }
                                } else if let Some(b_hr) = glance_base_hr {
                                    SignedFigure {
                                        value: b_hr,
                                        unit: format!("{summary_unit}/hr"),
                                        size: FigureSize::Glance,
                                    }
                                } else {
                                    span { class: "figure-glance text-faint",
                                        "—"
                                    }
                                }
                            }
                            div { class: "flex flex-col",
                                span { class: "label-sc", "Net Profit" }
                                if let Some(nd) = summary_net_div {
                                    SignedFigure {
                                        value: nd,
                                        unit: "div".to_owned(),
                                        size: FigureSize::Cell,
                                    }
                                } else if summary_maps > 0 || summary_net_base.abs() > 0.0 {
                                    SignedFigure {
                                        value: summary_net_base,
                                        unit: summary_unit.clone(),
                                        size: FigureSize::Cell,
                                    }
                                } else {
                                    span { class: "nums text-sm text-faint", "—" }
                                }
                            }
                            div { class: "flex flex-col",
                                span { class: "label-sc", "Per Map" }
                                if let Some(pm) = summary_per_map_base {
                                    SignedFigure {
                                        value: pm,
                                        unit: summary_unit.clone(),
                                        size: FigureSize::Cell,
                                    }
                                } else {
                                    span { class: "nums text-sm text-faint", "—" }
                                }
                            }
                            div { class: "flex flex-col",
                                span { class: "label-sc", "Maps" }
                                span { class: "nums text-sm font-medium text-value",
                                    "{summary_maps}"
                                }
                            }
                            div { class: "flex flex-col",
                                span { class: "label-sc", "Time" }
                                span { class: "nums text-sm text-body",
                                    "{summary_time_split}"
                                }
                            }
                        }
                    }

                    // Toolbar: Segmented tabs + search
                    div { class: "flex shrink-0 flex-wrap items-center justify-between gap-3",
                        div {
                            class: "seg",
                            role: "group",
                            aria_label: "Sessions views",
                            for tab in SessionsTab::ALL {
                                button {
                                    key: "{tab.label()}",
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (active_tab() == tab).to_string(),
                                    onclick: move |_| {
                                        if *active_tab.peek() != tab {
                                            active_tab.set(tab);
                                            vboard.reset();
                                        }
                                    },
                                    "{tab.label()}"
                                }
                            }
                        }
                        BoardSearchInput {
                            id: "sessions-search".to_owned(),
                            value: search.draft_value(),
                            placeholder: match active_tab() {
                                SessionsTab::Sessions => "Filter sessions or strategies...".to_owned(),
                                SessionsTab::Strategies => "Filter strategies...".to_owned(),
                                SessionsTab::Presets => "Filter presets...".to_owned(),
                            },
                            aria_label: "Filter sessions".to_owned(),
                            compact: true,
                            oninput: move |v| {
                                search.set(v);
                                vboard.reset();
                            },
                            onclear: move |()| {
                                search.clear();
                                vboard.reset();
                            },
                        }
                    }

                    // Main board content (return EmptyState directly without double-boxing inside .board-card)
                    match active_tab() {
                        SessionsTab::Sessions => {
                            if filtered_sessions.is_empty() {
                                rsx! {
                                    EmptyState {
                                        title: if all_sessions.is_empty() {
                                            format!("No farming sessions in {lg}")
                                        } else {
                                            "No sessions match your search".to_owned()
                                        },
                                        note: None,
                                        if all_sessions.is_empty() {
                                            button {
                                                r#type: "button",
                                                class: "btn-bronze btn-sm",
                                                onclick: move |_| pane_mode.set(PaneMode::StartSession(None)),
                                                Glyph { kind: GlyphKind::Sessions, size: 12 }
                                                span { "Start Session" }
                                            }
                                        } else {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| {
                                                    search.clear();
                                                    vboard.reset();
                                                },
                                                "Clear search"
                                            }
                                        }
                                    }
                                }
                            } else {
                                let total_sess = filtered_sessions.len();
                                let vwin = vboard.window(total_sess);
                                rsx! {
                                    div {
                                        class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1",
                                        "data-vboard": vboard.id(),
                                        "data-vboard-row-h": "48",
                                        onmounted: move |_| vboard.measure(),
                                        table { class: "board",
                                            aria_rowcount: (total_sess + 1).to_string(),
                                            thead {
                                                tr {
                                                    SortableColHead {
                                                        label: "Session".to_owned(),
                                                        align_right: false,
                                                        active: cur_sort == SessionSortCol::Name,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::Name),
                                                    }
                                                    th { scope: "col", "Status" }
                                                    SortableColHead {
                                                        label: "Maps".to_owned(),
                                                        align_right: true,
                                                        active: cur_sort == SessionSortCol::Maps,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::Maps),
                                                    }
                                                    SortableColHead {
                                                        label: "Time".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_sort == SessionSortCol::Time,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::Time),
                                                    }
                                                    SortableColHead {
                                                        label: "Invest".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_sort == SessionSortCol::Invested,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::Invested),
                                                    }
                                                    SortableColHead {
                                                        label: "Net".to_owned(),
                                                        align_right: true,
                                                        active: cur_sort == SessionSortCol::Net,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::Net),
                                                    }
                                                    SortableColHead {
                                                        label: "Per Map".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_sort == SessionSortCol::PerMap,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::PerMap),
                                                    }
                                                    SortableColHead {
                                                        label: "Div / hr".to_owned(),
                                                        align_right: true,
                                                        active: cur_sort == SessionSortCol::DivHr,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::DivHr),
                                                    }
                                                    SortableColHead {
                                                        label: "Started".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_sort == SessionSortCol::Started,
                                                        sort_dir: cur_dir,
                                                        onclick: move |()| on_sort.call(SessionSortCol::Started),
                                                    }
                                                }
                                            }
                                            tbody {
                                                if vwin.top_spacer_px > 0 {
                                                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                                                }
                                                for (offset, s) in filtered_sessions[vwin.start..vwin.end].iter().enumerate() {
                                                    {
                                                        let row_idx = vwin.start + offset;
                                                        let sid = s.id;
                                                        let m = s.metrics();
                                                        let is_open = cur_pane == PaneMode::Session(sid);
                                                        let (st_glyph, st_lbl, st_cls) = match s.status {
                                                            SessionStatus::Active => (GlyphKind::Clock, "Active", "text-profit"),
                                                            SessionStatus::Paused => (GlyphKind::Lock, "Paused", "text-warn"),
                                                            SessionStatus::Completed { .. } => (GlyphKind::Check, "Done", "text-muted"),
                                                        };
                                                        let age = DateTime::<Utc>::from_timestamp(s.started_at, 0)
                                                            .map_or_else(|| "—".to_owned(), |dt| format_relative_age(dt, now_utc));
                                                        rsx! {
                                                            tr {
                                                                key: "sess-{sid}",
                                                                aria_rowindex: (row_idx + 2).to_string(),
                                                                "data-lit": is_open.to_string(),
                                                                onclick: move |_| pane_mode.set(PaneMode::Session(sid)),
                                                                td {
                                                                    button {
                                                                        id: "sess-row-{row_idx}",
                                                                        r#type: "button",
                                                                        class: "flex w-full cursor-pointer flex-col rounded-xs text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                                                                        aria_pressed: is_open.to_string(),
                                                                        onclick: move |ev| {
                                                                            ev.stop_propagation();
                                                                            pane_mode.set(PaneMode::Session(sid));
                                                                        },
                                                                        onkeydown: move |ev| {
                                                                            if vboard.handle_button_row_keydown(
                                                                                &ev,
                                                                                row_idx,
                                                                                total_sess,
                                                                                "sess-row",
                                                                            ) {
                                                                                pane_mode.set(PaneMode::Closed);
                                                                            }
                                                                        },
                                                                        span { class: "row-primary text-sm font-medium",
                                                                            "{s.name}"
                                                                        }
                                                                        if s.strategy_name != s.name {
                                                                            span { class: "text-xs text-muted",
                                                                                "{s.strategy_name}"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                td {
                                                                    span { class: "inline-flex items-center gap-1 text-xs font-medium {st_cls}",
                                                                        Glyph { kind: st_glyph, size: 12 }
                                                                        "{st_lbl}"
                                                                    }
                                                                }
                                                                td { class: "nums text-right text-value",
                                                                    "{m.map_count}"
                                                                }
                                                                td {
                                                                    class: "board-detail nums text-right text-body",
                                                                    title: "{format_time_split(m.active_map_secs, m.hideout_secs, s.afk_secs)}",
                                                                    "{format_duration_compact(m.total_active_secs)}"
                                                                }
                                                                td { class: "board-detail text-right",
                                                                    PriceFigure {
                                                                        value: m.total_investment_base,
                                                                        unit: s.base_unit.clone(),
                                                                        size: FigureSize::Cell,
                                                                    }
                                                                }
                                                                td { class: "text-right",
                                                                    if let Some(nd) = m.net_profit_div {
                                                                        SignedFigure {
                                                                            value: nd,
                                                                            unit: "div".to_owned(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else {
                                                                        SignedFigure {
                                                                            value: m.net_profit_base,
                                                                            unit: s.base_unit.clone(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    }
                                                                }
                                                                td { class: "board-detail text-right",
                                                                    if let Some(pm) = m.profit_per_map_base {
                                                                        SignedFigure {
                                                                            value: pm,
                                                                            unit: s.base_unit.clone(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else {
                                                                        span { class: "nums text-faint", "—" }
                                                                    }
                                                                }
                                                                td { class: "text-right",
                                                                    if let Some(d_hr) = m.div_per_hour {
                                                                        SignedFigure {
                                                                            value: d_hr,
                                                                            unit: "div/hr".to_owned(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else if let Some(b_hr) = m.base_per_hour {
                                                                        SignedFigure {
                                                                            value: b_hr,
                                                                            unit: format!("{}/hr", s.base_unit),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else {
                                                                        span { class: "nums text-faint", "—" }
                                                                    }
                                                                }
                                                                td { class: "board-detail nums text-right text-xs text-muted",
                                                                    "{age}"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                if vwin.bottom_spacer_px > 0 {
                                                    BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        SessionsTab::Strategies => {
                            if strategies.is_empty() {
                                rsx! {
                                    EmptyState {
                                        title: if all_strategies.is_empty() {
                                            "No strategies recorded yet".to_owned()
                                        } else {
                                            "No strategies match your search".to_owned()
                                        },
                                        note: None,
                                        if all_strategies.is_empty() {
                                            button {
                                                r#type: "button",
                                                class: "btn-bronze btn-sm",
                                                onclick: move |_| pane_mode.set(PaneMode::StartSession(None)),
                                                Glyph { kind: GlyphKind::Sessions, size: 12 }
                                                span { "Start Session" }
                                            }
                                        } else {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| {
                                                    search.clear();
                                                    vboard.reset();
                                                },
                                                "Clear search"
                                            }
                                        }
                                    }
                                }
                            } else {
                                let total_strat = strategies.len();
                                let vwin = vboard.window(total_strat);
                                rsx! {
                                    div {
                                        class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1",
                                        "data-vboard": vboard.id(),
                                        "data-vboard-row-h": "48",
                                        onmounted: move |_| vboard.measure(),
                                        table { class: "board",
                                            aria_rowcount: (total_strat + 1).to_string(),
                                            thead {
                                                tr {
                                                    SortableColHead {
                                                        label: "Strategy".to_owned(),
                                                        align_right: false,
                                                        active: cur_strat_sort == StrategySortCol::Strategy,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::Strategy),
                                                    }
                                                    SortableColHead {
                                                        label: "Sessions".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_strat_sort == StrategySortCol::Sessions,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::Sessions),
                                                    }
                                                    SortableColHead {
                                                        label: "Maps".to_owned(),
                                                        align_right: true,
                                                        active: cur_strat_sort == StrategySortCol::Maps,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::Maps),
                                                    }
                                                    SortableColHead {
                                                        label: "Time".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_strat_sort == StrategySortCol::Time,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::Time),
                                                    }
                                                    SortableColHead {
                                                        label: "Invest".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_strat_sort == StrategySortCol::Invest,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::Invest),
                                                    }
                                                    SortableColHead {
                                                        label: "Net".to_owned(),
                                                        align_right: true,
                                                        active: cur_strat_sort == StrategySortCol::Net,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::Net),
                                                    }
                                                    SortableColHead {
                                                        label: "Per Map".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_strat_sort == StrategySortCol::PerMap,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::PerMap),
                                                    }
                                                    SortableColHead {
                                                        label: "ROI".to_owned(),
                                                        align_right: true,
                                                        detail_col: true,
                                                        active: cur_strat_sort == StrategySortCol::Roi,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::Roi),
                                                    }
                                                    SortableColHead {
                                                        label: "Div / hr".to_owned(),
                                                        align_right: true,
                                                        active: cur_strat_sort == StrategySortCol::DivHr,
                                                        sort_dir: cur_strat_dir,
                                                        onclick: move |()| on_strat_sort.call(StrategySortCol::DivHr),
                                                    }
                                                }
                                            }
                                            tbody {
                                                if vwin.top_spacer_px > 0 {
                                                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                                                }
                                                for (offset, row) in strategies[vwin.start..vwin.end].iter().enumerate() {
                                                    {
                                                        let row_idx = vwin.start + offset;
                                                        let drill_name = row.strategy_name.clone();
                                                        let drill_btn = row.strategy_name.clone();
                                                        rsx! {
                                                            tr {
                                                                key: "strat-{row.strategy_name}",
                                                                aria_rowindex: (row_idx + 2).to_string(),
                                                                title: "Filter Sessions to {row.strategy_name}",
                                                                onclick: move |_| {
                                                                    search.set(drill_name.clone());
                                                                    active_tab.set(SessionsTab::Sessions);
                                                                    vboard.reset();
                                                                },
                                                                td {
                                                                    button {
                                                                        id: "strat-row-{row_idx}",
                                                                        r#type: "button",
                                                                        class: "row-primary w-full cursor-pointer rounded-xs text-left font-medium focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                                                                        onclick: move |ev| {
                                                                            ev.stop_propagation();
                                                                            search.set(drill_btn.clone());
                                                                            active_tab.set(SessionsTab::Sessions);
                                                                            vboard.reset();
                                                                        },
                                                                        onkeydown: move |ev| {
                                                                            let _ = vboard.handle_button_row_keydown(
                                                                                &ev,
                                                                                row_idx,
                                                                                total_strat,
                                                                                "strat-row",
                                                                            );
                                                                        },
                                                                        "{row.strategy_name}"
                                                                    }
                                                                }
                                                                td { class: "board-detail nums text-right text-body",
                                                                    "{row.session_count}"
                                                                }
                                                                td { class: "nums text-right text-value",
                                                                    "{row.total_maps}"
                                                                }
                                                                td { class: "board-detail nums text-right text-body",
                                                                    "{format_duration_compact(row.total_active_secs)}"
                                                                }
                                                                td { class: "board-detail text-right",
                                                                    PriceFigure {
                                                                        value: row.total_investment_base,
                                                                        unit: row.base_unit.clone(),
                                                                        size: FigureSize::Cell,
                                                                    }
                                                                }
                                                                td { class: "text-right",
                                                                    if let Some(nd) = row.net_profit_div {
                                                                        SignedFigure {
                                                                            value: nd,
                                                                            unit: "div".to_owned(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else {
                                                                        SignedFigure {
                                                                            value: row.net_profit_base,
                                                                            unit: row.base_unit.clone(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    }
                                                                }
                                                                td { class: "board-detail text-right",
                                                                    if let Some(pm) = row.profit_per_map_base {
                                                                        SignedFigure {
                                                                            value: pm,
                                                                            unit: row.base_unit.clone(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else {
                                                                        span { class: "nums text-faint", "—" }
                                                                    }
                                                                }
                                                                td { class: "board-detail text-right",
                                                                    if let Some(roi) = row.roi {
                                                                        SignedPercent { ratio: roi, size: FigureSize::Cell }
                                                                    } else {
                                                                        span { class: "nums text-faint", "—" }
                                                                    }
                                                                }
                                                                td { class: "text-right",
                                                                    if let Some(d_hr) = row.div_per_hour {
                                                                        SignedFigure {
                                                                            value: d_hr,
                                                                            unit: "div/hr".to_owned(),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else if let Some(b_hr) = row.base_per_hour {
                                                                        SignedFigure {
                                                                            value: b_hr,
                                                                            unit: format!("{}/hr", row.base_unit),
                                                                            size: FigureSize::Cell,
                                                                        }
                                                                    } else {
                                                                        span { class: "nums text-faint", "—" }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                if vwin.bottom_spacer_px > 0 {
                                                    BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        SessionsTab::Presets => {
                            if filtered_presets.is_empty() {
                                rsx! {
                                    EmptyState {
                                        title: if all_presets.is_empty() {
                                            format!("No presets saved for {lg}")
                                        } else {
                                            "No presets match your search".to_owned()
                                        },
                                        note: None,
                                        if all_presets.is_empty() {
                                            button {
                                                r#type: "button",
                                                class: "btn-bronze btn-sm",
                                                onclick: move |_| pane_mode.set(PaneMode::Preset(None)),
                                                Glyph { kind: GlyphKind::Layers, size: 12 }
                                                span { "New Preset" }
                                            }
                                        } else {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| {
                                                    search.clear();
                                                    vboard.reset();
                                                },
                                                "Clear search"
                                            }
                                        }
                                    }
                                }
                            } else {
                                let total_presets = filtered_presets.len();
                                let vwin = vboard.window(total_presets);
                                rsx! {
                                    div {
                                        class: "board-card short-vp-board min-h-[200px] min-[1120px]:min-h-0 flex-1",
                                        "data-vboard": vboard.id(),
                                        "data-vboard-row-h": "48",
                                        onmounted: move |_| vboard.measure(),
                                        table { class: "board",
                                            aria_rowcount: (total_presets + 1).to_string(),
                                            thead {
                                                tr {
                                                    th { scope: "col", "Preset" }
                                                    th { scope: "col", class: "board-detail", "Loadout" }
                                                    th { scope: "col", class: "text-right", "Cost / Map" }
                                                    th { scope: "col", class: "text-right", "Actions" }
                                                }
                                            }
                                            tbody {
                                                if vwin.top_spacer_px > 0 {
                                                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                                                }
                                                for (offset, p) in filtered_presets[vwin.start..vwin.end].iter().enumerate() {
                                                    {
                                                        let row_idx = vwin.start + offset;
                                                        let pid = p.id;
                                                        let is_open = cur_pane == PaneMode::Preset(Some(pid));
                                                        let loadout_summary = p
                                                            .loadout
                                                            .iter()
                                                            .take(3)
                                                            .map(|i| format!("{}× {}", format_clean_amount(i.quantity_per_map), i.name))
                                                            .collect::<Vec<_>>()
                                                            .join(", ");
                                                        let more_count = p.loadout.len().saturating_sub(3);
                                                        let sh_rp = sh_refresh_preset.clone();
                                                        rsx! {
                                                            tr {
                                                                key: "preset-{pid}",
                                                                aria_rowindex: (row_idx + 2).to_string(),
                                                                "data-lit": is_open.to_string(),
                                                                onclick: move |_| pane_mode.set(PaneMode::Preset(Some(pid))),
                                                                td {
                                                                    button {
                                                                        id: "preset-row-{row_idx}",
                                                                        r#type: "button",
                                                                        class: "flex w-full cursor-pointer flex-col rounded-xs text-left focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                                                                        aria_pressed: is_open.to_string(),
                                                                        onclick: move |ev| {
                                                                            ev.stop_propagation();
                                                                            pane_mode.set(PaneMode::Preset(Some(pid)));
                                                                        },
                                                                        onkeydown: move |ev| {
                                                                            if vboard.handle_button_row_keydown(
                                                                                &ev,
                                                                                row_idx,
                                                                                total_presets,
                                                                                "preset-row",
                                                                            ) {
                                                                                pane_mode.set(PaneMode::Closed);
                                                                            }
                                                                        },
                                                                        span { class: "row-primary text-sm font-medium",
                                                                            "{p.name}"
                                                                        }
                                                                        if !p.notes.is_empty() {
                                                                            span { class: "text-xs text-muted", "{p.notes}" }
                                                                        }
                                                                    }
                                                                }
                                                                td { class: "board-detail text-xs text-body",
                                                                    if loadout_summary.is_empty() {
                                                                        span { class: "text-faint",
                                                                            if p.extra_cost_per_map_base > 0.0 {
                                                                                "Flat {format_amount(p.extra_cost_per_map_base)} {league_base_unit}/map"
                                                                            } else {
                                                                                "—"
                                                                            }
                                                                        }
                                                                    } else {
                                                                        span { "{loadout_summary}" }
                                                                        if more_count > 0 {
                                                                            span { class: "text-faint", " +{more_count}" }
                                                                        }
                                                                    }
                                                                }
                                                                td { class: "text-right",
                                                                    PriceFigure {
                                                                        value: p.cost_per_map_base(),
                                                                        unit: league_base_unit.clone(),
                                                                        size: FigureSize::Cell,
                                                                    }
                                                                }
                                                                td {
                                                                    class: "text-right",
                                                                    onclick: move |ev| ev.stop_propagation(),
                                                                    div { class: "inline-flex items-center gap-1.5",
                                                                        button {
                                                                            r#type: "button",
                                                                            class: "btn-ghost btn-sm",
                                                                            disabled: price_index.is_none(),
                                                                            title: "Refresh live loadout prices",
                                                                            onclick: move |_| {
                                                                                let n = sh_rp.refresh_preset_live_prices(pid);
                                                                                sh_rp.emit_toast(if n == 0 {
                                                                                    "Preset prices are already up to date.".to_owned()
                                                                                } else {
                                                                                    format!("Updated {n} preset price{}.", if n == 1 { "" } else { "s" })
                                                                                });
                                                                            },
                                                                            Glyph { kind: GlyphKind::Refresh, size: 12 }
                                                                        }
                                                                        button {
                                                                            r#type: "button",
                                                                            class: "btn-bronze btn-sm",
                                                                            onclick: move |_| pane_mode.set(PaneMode::StartSession(Some(pid))),
                                                                            "Start"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                if vwin.bottom_spacer_px > 0 {
                                                    BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Configure your Avarum server URL and API token to select a league and auto-price loadouts and loot.".to_owned()),
                        button {
                            r#type: "button",
                            class: "btn-bronze",
                            onclick: move |_| on_open_settings.call(SettingsTab::Connection),
                            "Open Settings"
                        }
                    }
                } else {
                    LeagueUnavailableState {
                        game,
                        on_retry: move |()| on_retry_leagues.call(()),
                        on_open_settings: move |()| on_open_settings.call(SettingsTab::Connection),
                    }
                }
            }

            // Docked DetailPane (one window per tool, retained across parent-initiated closures)
            if let Some((pane, pane_phase)) = present_pane {
                match pane {
                    SessionsOpenPane::Session(sess) => rsx! {
                        SessionDetailPane {
                            session: *sess,
                            client_log_enabled,
                            sessions_handle: sessions_handle.clone(),
                            history,
                            client: api_client.clone(),
                            phase: Some(pane_phase),
                            on_delete: move |id| trigger_delete_session.call(id),
                            on_close: move |()| pane_mode.set(PaneMode::Closed),
                        }
                    },
                    SessionsOpenPane::StartSession { league: lg, preset_id } => rsx! {
                        StartSessionPane {
                            game,
                            league: lg,
                            presets: all_presets.clone(),
                            initial_preset_id: preset_id,
                            sessions_handle: sessions_handle.clone(),
                            client: api_client.clone(),
                            phase: Some(pane_phase),
                            on_started: move |sid| {
                                active_tab.set(SessionsTab::Sessions);
                                pane_mode.set(PaneMode::Session(sid));
                            },
                            on_close: move |()| pane_mode.set(PaneMode::Closed),
                        }
                    },
                    SessionsOpenPane::Preset { league: lg, editing } => rsx! {
                        PresetEditorPane {
                            game,
                            league: lg,
                            editing,
                            sessions_handle: sessions_handle.clone(),
                            client: api_client.clone(),
                            phase: Some(pane_phase),
                            on_saved: move |()| pane_mode.set(PaneMode::Closed),
                            on_deleted: move |pid| {
                                trigger_delete_preset.call(pid);
                            },
                            on_close: move |()| pane_mode.set(PaneMode::Closed),
                        }
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_strategy(
        name: &str,
        sessions: usize,
        maps: u32,
        div_hr: Option<f64>,
        roi: Option<f64>,
        net_div: Option<f64>,
    ) -> StrategyComparisonRow {
        StrategyComparisonRow {
            strategy_name: name.to_owned(),
            base_unit: "c".to_owned(),
            session_count: sessions,
            total_maps: maps,
            total_active_secs: u64::from(maps) * 180,
            active_map_secs: u64::from(maps) * 150,
            total_investment_base: f64::from(maps) * 20.0,
            gross_loot_base: f64::from(maps) * 60.0,
            net_profit_base: f64::from(maps) * 40.0,
            net_profit_div: net_div,
            profit_per_map_base: Some(40.0),
            profit_per_map_div: net_div.map(|d| d / f64::from(maps.max(1))),
            roi,
            base_per_hour: Some(800.0),
            div_per_hour: div_hr,
            maps_per_hour: Some(20.0),
        }
    }

    #[test]
    fn sort_strategies_handles_option_fields_and_tie_breakers() {
        let mut rows = vec![
            sample_strategy("Harbinger", 3, 40, Some(6.5), Some(1.2), Some(8.0)),
            sample_strategy("Ambush", 2, 20, None, None, None),
            sample_strategy("Breach", 5, 30, Some(10.0), Some(2.5), Some(12.0)),
        ];

        sort_strategies(&mut rows, StrategySortCol::DivHr, SortDir::Desc);
        assert_eq!(
            rows.iter()
                .map(|r| r.strategy_name.as_str())
                .collect::<Vec<_>>(),
            vec!["Breach", "Harbinger", "Ambush"]
        );

        sort_strategies(&mut rows, StrategySortCol::Strategy, SortDir::Asc);
        assert_eq!(
            rows.iter()
                .map(|r| r.strategy_name.as_str())
                .collect::<Vec<_>>(),
            vec!["Ambush", "Breach", "Harbinger"]
        );

        sort_strategies(&mut rows, StrategySortCol::Maps, SortDir::Desc);
        assert_eq!(rows[0].strategy_name, "Harbinger");

        sort_strategies(&mut rows, StrategySortCol::Roi, SortDir::Asc);
        // None sorts last regardless of direction
        assert_eq!(
            rows.iter()
                .map(|r| r.strategy_name.as_str())
                .collect::<Vec<_>>(),
            vec!["Harbinger", "Breach", "Ambush"]
        );
    }
}

//! Daily (hour-of-day UTC) and Weekly (day-of-week UTC) seasonal swings view.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::api::SwingsResponse;
use avarum_core::swings::{DailySwingRow, WeeklySwingRow};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    format_freshness, format_local_hour, format_local_timestamp, format_signed_percent,
    format_utc_day, local_utc_offset_secs, sell_wraps_next_day, utc_hour_to_local_hm,
    weekday_short,
};
use crate::orders::OrderDraft;
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, search_hides_market,
    should_reset_on_scope_change,
};
use crate::ui::charts::ProfileBarChart;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FigureSize,
    FocusNoticeBanner, FreshnessNote, ItemLabel, LeagueUnavailableState, MarketCrossLinks,
    PresencePhase, PriceFigure, SEARCH_DEBOUNCE_MS, SignedPercent, SkeletonBoard, SortDir,
    SortableColHead, WindowStat, cmp_f64, cmp_str_ci, next_sort_state, use_debounced_query,
    use_presence_value, use_virtual_board,
};

#[derive(Clone)]
enum SwingOpenPane {
    Daily(Box<DailySwingRow>),
    Weekly(Box<WeeklySwingRow>),
}
use crate::views::invest_orders::PinOrderAction;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SwingsSortCol {
    Item,
    Buy,
    Sell,
    Wait,
    Wins,
    #[default]
    Gain,
}

impl SwingsSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Item | Self::Buy | Self::Sell | Self::Wait => SortDir::Asc,
            Self::Wins | Self::Gain => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwingPeriod {
    Daily,
    Weekly,
}

fn swings_figure_snapshot(resp: &SwingsResponse) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity((resp.daily.rows.len() + resp.weekly.rows.len()) * 5);
    for row in &resp.daily.rows {
        let id = format!("d:{}", row.market.id);
        map.insert(figure_key(&id, "buy"), format_local_hour(row.buy_hour));
        map.insert(
            figure_key(&id, "sell"),
            format!(
                "{}:{}",
                format_local_hour(row.sell_hour),
                sell_wraps_next_day(row.buy_hour, row.wait_hours)
            ),
        );
        map.insert(figure_key(&id, "wait"), format!("{}h", row.wait_hours));
        map.insert(figure_key(&id, "wins"), format!("{}/{}", row.won, row.days));
        map.insert(figure_key(&id, "gain"), format_signed_percent(row.gain));
    }
    for row in &resp.weekly.rows {
        let id = format!("w:{}", row.market.id);
        map.insert(
            figure_key(&id, "buy"),
            weekday_short(row.buy_day).to_owned(),
        );
        map.insert(
            figure_key(&id, "sell"),
            weekday_short(row.sell_day).to_owned(),
        );
        map.insert(figure_key(&id, "wait"), format!("{}d", row.wait_days));
        map.insert(
            figure_key(&id, "wins"),
            format!("{}/{}", row.won, row.weeks),
        );
        map.insert(figure_key(&id, "gain"), format_signed_percent(row.gain));
    }
    map
}

/// Seasonal Swings board view (Daily hour-of-day + Weekly day-of-week).
#[component]
pub fn SwingsView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    focus_market_id: Option<i64>,
    close_detail_seq: u64,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Swings, game)));

    let mut period = use_signal(|| {
        if focus_market_id.is_some() {
            SwingPeriod::Daily
        } else if init_saved.mode == Some(1) {
            SwingPeriod::Weekly
        } else {
            SwingPeriod::Daily
        }
    });
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut sort_col = use_signal(|| SwingsSortCol::Gain);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let vboard = use_virtual_board("swings-board");
    let mut selected_id = use_signal(|| {
        focus_market_id.or_else(|| init_saved.selected.as_deref().and_then(|s| s.parse().ok()))
    });
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut resp_state = use_signal(|| Option::<Arc<SwingsResponse>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut period_swapped = use_signal(|| false);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Swings,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(u8::from(period() == SwingPeriod::Weekly)),
                selected: selected_id().map(|id| id.to_string()),
                ..SavedViewState::default()
            },
        );
    }));

    let mut last_close = use_signal(|| close_detail_seq);
    let mut last_focus = use_signal(|| focus_market_id);
    let mut pending_focus_market = use_signal(|| focus_market_id);
    let mut expired_focus_notice = use_signal(|| Option::<String>::None);
    let mut last_game = use_signal(|| game);

    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            last_game.set(cur_game);
            selected_id.set(None);
            pending_focus_market.set(None);
            expired_focus_notice.set(None);
        }
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_id.set(None);
            pending_focus_market.set(None);
            expired_focus_notice.set(None);
        }
    }));

    use_effect(use_reactive(&focus_market_id, move |target| {
        if *last_focus.peek() != target {
            last_focus.set(target);
            pending_focus_market.set(target);
            expired_focus_notice.set(None);
            if target.is_some() {
                selected_id.set(target);
            }
        }
    }));

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let scope_key = format!("{game}:{}", league.as_deref().unwrap_or(""));

    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, _rev, manual)| {
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                period_swapped.set(false);
                resp_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Swings);
            }

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            if !same_scope {
                last_scope.set(scope_now.clone());
                resp_state.set(None);
                expired_focus_notice.set(None);
                diff_tracker.write().reset();
                period_swapped.set(false);
                if scope_changed {
                    vboard.reset();
                }
                loading.set(true);
            } else if resp_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.swings(cur_game, &league_name).await {
                    Ok(resp) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            swings_figure_snapshot(&resp),
                        );
                        resp_state.set(Some(Arc::new(resp)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load swings board");
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        error_msg.set(Some(err.user_message()));
                        loading.set(false);
                    }
                }
            });
            inflight.set(Some(task));
        },
    ));

    // Resolve deep-linked `focus_market_id` after the board-fetch effect so
    // cross-league / cross-game switches clear stale snapshots before matching.
    use_effect(move || {
        let Some(mid) = pending_focus_market() else {
            return;
        };
        if loading() {
            return;
        }
        let resp_ref = resp_state.read();
        let Some(resp) = resp_ref.as_ref() else {
            return;
        };
        if let Some(row) = resp.daily.rows.iter().find(|r| r.market.id == mid) {
            if *period.peek() != SwingPeriod::Daily {
                period.set(SwingPeriod::Daily);
            }
            if search_hides_market(search.draft.peek().as_str(), &row.market.item, None)
                || search_hides_market(search.committed.peek().as_str(), &row.market.item, None)
            {
                search.clear();
            }
            vboard.reset();
            selected_id.set(Some(mid));
            expired_focus_notice.set(None);
        } else if let Some(row) = resp.weekly.rows.iter().find(|r| r.market.id == mid) {
            if *period.peek() != SwingPeriod::Weekly {
                period.set(SwingPeriod::Weekly);
            }
            if search_hides_market(search.draft.peek().as_str(), &row.market.item, None)
                || search_hides_market(search.committed.peek().as_str(), &row.market.item, None)
            {
                search.clear();
            }
            vboard.reset();
            selected_id.set(Some(mid));
            expired_focus_notice.set(None);
        } else {
            selected_id.set(None);
            expired_focus_notice.set(Some(
                "That market is no longer active on the Swings board.".to_owned(),
            ));
        }
        pending_focus_market.set(None);
    });

    use_effect(move || {
        if selected_id().is_some() && expired_focus_notice.peek().is_some() {
            expired_focus_notice.set(None);
        }
    });

    let daily_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if period() != SwingPeriod::Daily {
            return Arc::from([]);
        }
        let resp_ref = resp_state.read();
        let Some(resp) = resp_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let mut indices: Vec<usize> = resp
            .daily
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                needle.is_empty() || r.market.item.to_ascii_lowercase().contains(&needle)
            })
            .map(|(idx, _)| idx)
            .collect();
        if !(cur_sort_col == SwingsSortCol::Gain && cur_sort_dir == SortDir::Desc) {
            sort_daily_swing_indices(
                &resp.daily.rows,
                &mut indices,
                cur_sort_col,
                cur_sort_dir,
                local_utc_offset_secs(),
            );
        }
        Arc::from(indices)
    });

    let weekly_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if period() != SwingPeriod::Weekly {
            return Arc::from([]);
        }
        let resp_ref = resp_state.read();
        let Some(resp) = resp_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let mut indices: Vec<usize> = resp
            .weekly
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                needle.is_empty() || r.market.item.to_ascii_lowercase().contains(&needle)
            })
            .map(|(idx, _)| idx)
            .collect();
        if !(cur_sort_col == SwingsSortCol::Gain && cur_sort_dir == SortDir::Desc) {
            indices.sort_by(|&ai, &bi| {
                let a = &resp.weekly.rows[ai];
                let b = &resp.weekly.rows[bi];
                let ord = match cur_sort_col {
                    SwingsSortCol::Item => cmp_str_ci(&a.market.item, &b.market.item, cur_sort_dir),
                    SwingsSortCol::Buy => cur_sort_dir.apply(a.buy_day.cmp(&b.buy_day)),
                    SwingsSortCol::Sell => cur_sort_dir.apply(a.sell_day.cmp(&b.sell_day)),
                    SwingsSortCol::Wait => cur_sort_dir.apply(a.wait_days.cmp(&b.wait_days)),
                    SwingsSortCol::Wins => {
                        let lhs = u128::try_from(a.won).unwrap_or(0)
                            * u128::try_from(b.weeks.max(1)).unwrap_or(1);
                        let rhs = u128::try_from(b.won).unwrap_or(0)
                            * u128::try_from(a.weeks.max(1)).unwrap_or(1);
                        cur_sort_dir
                            .apply(lhs.cmp(&rhs))
                            .then_with(|| cur_sort_dir.apply(a.won.cmp(&b.won)))
                    }
                    SwingsSortCol::Gain => cmp_f64(a.gain, b.gain, cur_sort_dir),
                };
                ord.then_with(|| b.gain.total_cmp(&a.gain))
                    .then_with(|| a.market.id.cmp(&b.market.id))
            });
        }
        Arc::from(indices)
    });

    let snap = resp_state();
    let newest_hour = snap.as_ref().and_then(|s| match period() {
        SwingPeriod::Daily => s.daily.newest_hour,
        SwingPeriod::Weekly => s.weekly.newest_hour,
    });
    let freshness = newest_hour.map(|h| format_freshness(Some(h), Utc::now().timestamp()));
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let daily_indices = daily_indices_memo();
    let weekly_indices = weekly_indices_memo();

    let open_daily = if period() == SwingPeriod::Daily {
        selected_id().and_then(|id| {
            snap.as_ref()
                .and_then(|s| s.daily.rows.iter().find(|r| r.market.id == id).cloned())
        })
    } else {
        None
    };

    let open_weekly = if period() == SwingPeriod::Weekly {
        selected_id().and_then(|id| {
            snap.as_ref()
                .and_then(|s| s.weekly.rows.iter().find(|r| r.market.id == id).cloned())
        })
    } else {
        None
    };

    let cur_period = period();
    let active_len = match cur_period {
        SwingPeriod::Daily => daily_indices.len(),
        SwingPeriod::Weekly => weekly_indices.len(),
    };
    let vwin = vboard.window(active_len);
    let view_key = format!(
        "{cur_period:?}|{cur_sort_col:?}|{cur_sort_dir:?}|{needle}|{}..{}",
        vwin.start, vwin.end
    );
    use_effect(use_reactive(&view_key, move |vk| {
        if *latest_view_key.peek() != vk {
            latest_view_key.set(vk.clone());
        }
        if diff_tracker.peek().needs_view_sync(&vk) {
            diff_tracker.write().sync_view(&vk);
        }
    }));
    let diff_snap = diff_tracker.read();
    let board_enter_cls = if period_swapped() {
        "board-tab-settle"
    } else {
        "board-enter"
    };

    let open_pane = open_daily
        .map(|row| SwingOpenPane::Daily(Box::new(row)))
        .or_else(|| open_weekly.map(|row| SwingOpenPane::Weekly(Box::new(row))));
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Swings"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "Exchange".to_owned() }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: loading() || !has_client,
                            onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "swings-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter seasonal swings…".to_owned(),
                        aria_label: "Filter swings".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    div { class: "seg", role: "group", aria_label: "Swing period",
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (period() == SwingPeriod::Daily).to_string(),
                            onclick: move |_| {
                                if *period.peek() != SwingPeriod::Daily {
                                    period.set(SwingPeriod::Daily);
                                    period_swapped.set(true);
                                    vboard.reset();
                                    let cur_sel = *selected_id.peek();
                                    if let Some(id) = cur_sel {
                                        let missing_in_daily = resp_state
                                            .peek()
                                            .as_ref()
                                            .is_some_and(|s| !s.daily.rows.iter().any(|r| r.market.id == id));
                                        if missing_in_daily {
                                            selected_id.set(None);
                                        }
                                    }
                                }
                            },
                            "Daily (Local)"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (period() == SwingPeriod::Weekly).to_string(),
                            onclick: move |_| {
                                if *period.peek() != SwingPeriod::Weekly {
                                    period.set(SwingPeriod::Weekly);
                                    period_swapped.set(true);
                                    vboard.reset();
                                    let cur_sel = *selected_id.peek();
                                    if let Some(id) = cur_sel {
                                        let missing_in_weekly = resp_state
                                            .peek()
                                            .as_ref()
                                            .is_some_and(|s| !s.weekly.rows.iter().any(|r| r.market.id == id));
                                        if missing_in_weekly {
                                            selected_id.set(None);
                                        }
                                    }
                                }
                            },
                            "Weekly (UTC)"
                        }
                    }
                }

                BoardRefreshErrorBanner {
                    error: if has_client && snap.is_some() {
                        error_msg()
                    } else {
                        None
                    },
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_dismiss: move |()| error_msg.set(None),
                    on_open_settings: Some(on_open_settings),
                }
                FocusNoticeBanner {
                    message: expired_focus_notice(),
                    on_dismiss: move |()| expired_focus_notice.set(None),
                }

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Configure your Avarum server URL and API token to load Swings.".to_owned()),
                        button {
                            r#type: "button",
                            class: "btn-bronze",
                            onclick: move |_| on_open_settings.call(()),
                            "Open Settings"
                        }
                    }
                } else if league.is_none() {
                    LeagueUnavailableState {
                        game,
                        on_retry: on_retry_leagues,
                        on_open_settings,
                    }
                } else if snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load Swings".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if let Some(data) = snap.as_ref() {
                    if period() == SwingPeriod::Daily {
                        if !data.daily.enough {
                            EmptyState {
                                title: "Not enough league history yet".to_owned(),
                                note: data.daily.opens.map(|ts| format!("Opens {}", format_local_timestamp(ts, true))),
                                AlternateLeagueButton { game, current_league: league.clone() }
                            }
                        } else if daily_indices.is_empty() {
                            if !needle.is_empty() {
                                EmptyState {
                                    title: "No daily swings match".to_owned(),
                                    note: None,
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost",
                                        onclick: move |_| search.clear(),
                                        "Clear search"
                                    }
                                }
                            } else {
                                EmptyState {
                                    title: "No daily swing data for this league yet".to_owned(),
                                    note: None,
                                    AlternateLeagueButton { game, current_league: league.clone() }
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost",
                                        onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                                        "Refresh"
                                    }
                                }
                            }
                        } else {
                            div {
                                class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                                "data-vboard": vboard.id(),
                                onmounted: move |_| vboard.measure(),
                                table {
                                    class: "board",
                                    aria_rowcount: (daily_indices.len() + 1).to_string(),
                                    thead {
                                        tr {
                                            SortableColHead {
                                                label: "Item".to_owned(),
                                                active: cur_sort_col == SwingsSortCol::Item,
                                                sort_dir: cur_sort_dir,
                                                align_right: false,
                                                onclick: move |()| {
                                                    let (col, dir) = next_sort_state(
                                                        *sort_col.peek(),
                                                        *sort_dir.peek(),
                                                        SwingsSortCol::Item,
                                                        SwingsSortCol::Item.default_dir(),
                                                    );
                                                    sort_col.set(col);
                                                    sort_dir.set(dir);
                                                    vboard.reset();
                                                },
                                            }
                                            SortableColHead {
                                                label: "Buy".to_owned(),
                                                active: cur_sort_col == SwingsSortCol::Buy,
                                                sort_dir: cur_sort_dir,
                                                onclick: move |()| {
                                                    let (col, dir) = next_sort_state(
                                                        *sort_col.peek(),
                                                        *sort_dir.peek(),
                                                        SwingsSortCol::Buy,
                                                        SwingsSortCol::Buy.default_dir(),
                                                    );
                                                    sort_col.set(col);
                                                    sort_dir.set(dir);
                                                    vboard.reset();
                                                },
                                            }
                                            SortableColHead {
                                                label: "Sell".to_owned(),
                                                active: cur_sort_col == SwingsSortCol::Sell,
                                                sort_dir: cur_sort_dir,
                                                onclick: move |()| {
                                                    let (col, dir) = next_sort_state(
                                                        *sort_col.peek(),
                                                        *sort_dir.peek(),
                                                        SwingsSortCol::Sell,
                                                        SwingsSortCol::Sell.default_dir(),
                                                    );
                                                    sort_col.set(col);
                                                    sort_dir.set(dir);
                                                    vboard.reset();
                                                },
                                            }
                                            SortableColHead {
                                                label: "Wait".to_owned(),
                                                active: cur_sort_col == SwingsSortCol::Wait,
                                                sort_dir: cur_sort_dir,
                                                detail_col: cur_sort_col != SwingsSortCol::Wait,
                                                onclick: move |()| {
                                                    let (col, dir) = next_sort_state(
                                                        *sort_col.peek(),
                                                        *sort_dir.peek(),
                                                        SwingsSortCol::Wait,
                                                        SwingsSortCol::Wait.default_dir(),
                                                    );
                                                    sort_col.set(col);
                                                    sort_dir.set(dir);
                                                    vboard.reset();
                                                },
                                            }
                                            SortableColHead {
                                                label: "Wins".to_owned(),
                                                active: cur_sort_col == SwingsSortCol::Wins,
                                                sort_dir: cur_sort_dir,
                                                onclick: move |()| {
                                                    let (col, dir) = next_sort_state(
                                                        *sort_col.peek(),
                                                        *sort_dir.peek(),
                                                        SwingsSortCol::Wins,
                                                        SwingsSortCol::Wins.default_dir(),
                                                    );
                                                    sort_col.set(col);
                                                    sort_dir.set(dir);
                                                    vboard.reset();
                                                },
                                            }
                                            SortableColHead {
                                                label: "Gain".to_owned(),
                                                active: cur_sort_col == SwingsSortCol::Gain,
                                                sort_dir: cur_sort_dir,
                                                onclick: move |()| {
                                                    let (col, dir) = next_sort_state(
                                                        *sort_col.peek(),
                                                        *sort_dir.peek(),
                                                        SwingsSortCol::Gain,
                                                        SwingsSortCol::Gain.default_dir(),
                                                    );
                                                    sort_col.set(col);
                                                    sort_dir.set(dir);
                                                    vboard.reset();
                                                },
                                            }
                                        }
                                    }
                                    tbody {
                                        if vwin.top_spacer_px > 0 {
                                            BoardSpacerRow { height_px: vwin.top_spacer_px }
                                        }
                                        for (offset, &src_idx) in daily_indices[vwin.start..vwin.end].iter().enumerate() {
                                            {
                                                let row = &data.daily.rows[src_idx];
                                                let row_idx = vwin.start + offset;
                                                let total_len = daily_indices.len();
                                                let mid = row.market.id;
                                                let row_key = format!("d:{mid}");
                                                let is_open = selected_id() == Some(mid);
                                                let unit = row
                                                    .market
                                                    .pricing_unit()
                                                    .to_owned();
                                                let buy_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "buy"));
                                                let sell_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "sell"));
                                                let wait_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "wait"));
                                                let wins_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "wins"));
                                                let gain_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "gain"));

                                                rsx! {
                                                    tr {
                                                        id: "swings-daily-row-{row_idx}",
                                                        key: "{mid}",
                                                        tabindex: "0",
                                                        aria_rowindex: (row_idx + 2).to_string(),
                                                        aria_current: is_open.then_some("true"),
                                                        "data-lit": is_open.to_string(),
                                                        onclick: move |_| {
                                                            if selected_id() == Some(mid) {
                                                                selected_id.set(None);
                                                            } else {
                                                                selected_id.set(Some(mid));
                                                            }
                                                        },
                                                        onkeydown: move |ev| match vboard.handle_row_keydown(
                                                            &ev,
                                                            row_idx,
                                                            total_len,
                                                            "swings-daily-row",
                                                        ) {
                                                            Some(BoardRowAction::Activate) => {
                                                                if selected_id() == Some(mid) {
                                                                    selected_id.set(None);
                                                                } else {
                                                                    selected_id.set(Some(mid));
                                                                }
                                                            }
                                                            Some(BoardRowAction::Close) => selected_id.set(None),
                                                            None => {}
                                                        },
                                                        td { class: "max-w-[300px]",
                                                            div { class: "flex items-center gap-2 min-w-0",
                                                                ItemLabel {
                                                                    name: row.market.item.clone(),
                                                                    icon: row.market.item_icon.clone(),
                                                                    client: client.clone(),
                                                                }
                                                                span { class: "text-xs text-muted shrink-0", "{unit}" }
                                                            }
                                                        }
                                                        td { class: "nums text-right text-sm text-buy",
                                                            span { class: "{buy_tint}", "{format_local_hour(row.buy_hour)}" }
                                                        }
                                                        td { class: "nums text-right text-sm text-sell",
                                                            span { class: "{sell_tint}",
                                                                "{format_local_hour(row.sell_hour)}"
                                                                if sell_wraps_next_day(row.buy_hour, row.wait_hours) {
                                                                    span { class: "ml-1 text-xs text-muted", "+1d" }
                                                                }
                                                            }
                                                        }
                                                        td {
                                                            class: if cur_sort_col == SwingsSortCol::Wait {
                                                                "nums text-right text-sm text-muted"
                                                            } else {
                                                                "board-detail nums text-right text-sm text-muted"
                                                            },
                                                            span { class: "{wait_tint}", "{row.wait_hours}h" }
                                                        }
                                                        td { class: "nums text-right text-sm text-value",
                                                            span { class: "{wins_tint}", "{row.won}/{row.days}" }
                                                        }
                                                        td { class: "text-right",
                                                            SignedPercent { ratio: row.gain, change_gen: gain_gen }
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
                    } else if !data.weekly.enough {
                        EmptyState {
                            title: "Not enough weeks recorded yet".to_owned(),
                            note: data.weekly.opens.map(|ts| format!("Opens {}", format_utc_day(ts))),
                            AlternateLeagueButton { game, current_league: league.clone() }
                        }
                    } else if weekly_indices.is_empty() {
                        if !needle.is_empty() {
                            EmptyState {
                                title: "No weekly swings match".to_owned(),
                                note: None,
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| search.clear(),
                                    "Clear search"
                                }
                            }
                        } else {
                            EmptyState {
                                title: "No weekly swing data for this league yet".to_owned(),
                                note: None,
                                AlternateLeagueButton { game, current_league: league.clone() }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                                    "Refresh"
                                }
                            }
                        }
                    } else {
                        div {
                            class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (weekly_indices.len() + 1).to_string(),
                                thead {
                                    tr {
                                        SortableColHead {
                                            label: "Item".to_owned(),
                                            active: cur_sort_col == SwingsSortCol::Item,
                                            sort_dir: cur_sort_dir,
                                            align_right: false,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    SwingsSortCol::Item,
                                                    SwingsSortCol::Item.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Buy".to_owned(),
                                            active: cur_sort_col == SwingsSortCol::Buy,
                                            sort_dir: cur_sort_dir,
                                            align_right: false,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    SwingsSortCol::Buy,
                                                    SwingsSortCol::Buy.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Sell".to_owned(),
                                            active: cur_sort_col == SwingsSortCol::Sell,
                                            sort_dir: cur_sort_dir,
                                            align_right: false,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    SwingsSortCol::Sell,
                                                    SwingsSortCol::Sell.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Wait".to_owned(),
                                            active: cur_sort_col == SwingsSortCol::Wait,
                                            sort_dir: cur_sort_dir,
                                            detail_col: cur_sort_col != SwingsSortCol::Wait,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    SwingsSortCol::Wait,
                                                    SwingsSortCol::Wait.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Wins".to_owned(),
                                            active: cur_sort_col == SwingsSortCol::Wins,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    SwingsSortCol::Wins,
                                                    SwingsSortCol::Wins.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Gain".to_owned(),
                                            active: cur_sort_col == SwingsSortCol::Gain,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    SwingsSortCol::Gain,
                                                    SwingsSortCol::Gain.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                    }
                                }
                                tbody {
                                    if vwin.top_spacer_px > 0 {
                                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                                    }
                                    for (offset, &src_idx) in weekly_indices[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let row = &data.weekly.rows[src_idx];
                                            let row_idx = vwin.start + offset;
                                            let total_len = weekly_indices.len();
                                            let mid = row.market.id;
                                            let row_key = format!("w:{mid}");
                                            let is_open = selected_id() == Some(mid);
                                            let unit = row
                                                .market
                                                .pricing_unit()
                                                .to_owned();
                                            let buy_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "buy"));
                                            let sell_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "sell"));
                                            let wait_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "wait"));
                                            let wins_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "wins"));
                                            let gain_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "gain"));

                                            rsx! {
                                                tr {
                                                    id: "swings-weekly-row-{row_idx}",
                                                    key: "{mid}",
                                                    tabindex: "0",
                                                    aria_rowindex: (row_idx + 2).to_string(),
                                                    aria_current: is_open.then_some("true"),
                                                    "data-lit": is_open.to_string(),
                                                    onclick: move |_| {
                                                        if selected_id() == Some(mid) {
                                                            selected_id.set(None);
                                                        } else {
                                                            selected_id.set(Some(mid));
                                                        }
                                                    },
                                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                                        &ev,
                                                        row_idx,
                                                        total_len,
                                                        "swings-weekly-row",
                                                    ) {
                                                        Some(BoardRowAction::Activate) => {
                                                            if selected_id() == Some(mid) {
                                                                selected_id.set(None);
                                                            } else {
                                                                selected_id.set(Some(mid));
                                                            }
                                                        }
                                                        Some(BoardRowAction::Close) => selected_id.set(None),
                                                        None => {}
                                                    },
                                                    td { class: "max-w-[300px]",
                                                        div { class: "flex items-center gap-2 min-w-0",
                                                            ItemLabel {
                                                                name: row.market.item.clone(),
                                                                icon: row.market.item_icon.clone(),
                                                                client: client.clone(),
                                                            }
                                                            span { class: "text-xs text-muted shrink-0", "{unit}" }
                                                        }
                                                    }
                                                    td { class: "nums text-sm text-buy",
                                                        span { class: "{buy_tint}", "{weekday_short(row.buy_day)}" }
                                                    }
                                                    td { class: "nums text-sm text-sell",
                                                        span { class: "{sell_tint}", "{weekday_short(row.sell_day)}" }
                                                    }
                                                    td {
                                                        class: if cur_sort_col == SwingsSortCol::Wait {
                                                            "nums text-right text-sm text-muted"
                                                        } else {
                                                            "board-detail nums text-right text-sm text-muted"
                                                        },
                                                        span { class: "{wait_tint}", "{row.wait_days}d" }
                                                    }
                                                    td { class: "nums text-right text-sm text-value",
                                                        span { class: "{wins_tint}", "{row.won}/{row.weeks}" }
                                                    }
                                                    td { class: "text-right",
                                                        SignedPercent { ratio: row.gain, change_gen: gain_gen }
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

            if let Some((pane, pane_phase)) = present_pane {
                match pane {
                    SwingOpenPane::Daily(row) => rsx! {
                        DailySwingDetail {
                            row: *row,
                            game,
                            league: league.clone(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    SwingOpenPane::Weekly(row) => rsx! {
                        WeeklySwingDetail {
                            row: *row,
                            game,
                            league: league.clone(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn DailySwingDetail(
    row: DailySwingRow,
    game: Game,
    league: Option<String>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let unit = row.market.pricing_unit().to_owned();

    let stats = vec![
        WindowStat {
            label: "Wins".to_owned(),
            value: format!("{}/{} days", row.won, row.days),
        },
        WindowStat {
            label: "Hold".to_owned(),
            value: format!("{} hours", row.wait_hours),
        },
    ];

    rsx! {
        DetailPane {
            title: format!("{} in {}", row.market.item, row.market.pricing),
            swap_key: Some(format!("daily-{}", row.market.id)),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "rule-taper" }
                }

                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Median Swing" }
                    SignedPercent {
                        ratio: row.gain,
                        size: FigureSize::Glance,
                    }
                }

                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-buy", "1" }
                            span { class: "label-sc text-buy", "Buy" }
                            span { class: "nums text-sm text-value", "{format_local_hour(row.buy_hour)}" }
                        }
                        PriceFigure { value: row.buy_price, unit: unit.clone(), size: FigureSize::Base }
                    }
                    li { class: "step-sell flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-sell", "2" }
                            span { class: "label-sc text-sell", "Sell" }
                            span { class: "nums text-sm text-value",
                                "{format_local_hour(row.sell_hour)}"
                                if sell_wraps_next_day(row.buy_hour, row.wait_hours) {
                                    span { class: "ml-1 text-xs text-muted", "+1d" }
                                }
                            }
                        }
                        PriceFigure { value: row.sell_price, unit: unit.clone(), size: FigureSize::Base }
                    }
                }

                MarketCrossLinks {
                    market_id: row.market.id,
                    game,
                    current_tool: ToolId::Swings,
                    on_navigate,
                    watch_draft: league.as_deref().map(|lg| {
                        crate::views::watchlist::draft_swing(
                            game,
                            lg,
                            &row.market,
                            avarum_core::watchlist::SwingCadence::Daily,
                        )
                    }),
                }
                if let Some(lg) = league.as_deref() {
                    PinOrderAction {
                        draft: OrderDraft::from_daily_swing(game, lg, &row),
                    }
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "24h Profile (Local)" }
                    div { class: "rule-taper" }
                }
                for mk in [row.market.id] {
                    ProfileBarChart {
                        key: "swing-daily-{mk}",
                        profile: row.profile.to_vec(),
                        buy_index: usize::from(row.buy_hour),
                        sell_index: usize::from(row.sell_hour),
                        is_weekly: false,
                    }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Buy Hour Vol" }
                        dd { PriceFigure { value: row.buy_traded, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Sell Hour Vol" }
                        dd { PriceFigure { value: row.sell_traded, unit: unit.clone(), size: FigureSize::Base } }
                    }
                }
            }
        }
    }
}

#[component]
fn WeeklySwingDetail(
    row: WeeklySwingRow,
    game: Game,
    league: Option<String>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let unit = row.market.pricing_unit().to_owned();

    let stats = vec![
        WindowStat {
            label: "Wins".to_owned(),
            value: format!("{}/{} weeks", row.won, row.weeks),
        },
        WindowStat {
            label: "Hold".to_owned(),
            value: format!("{} days", row.wait_days),
        },
    ];

    rsx! {
        DetailPane {
            title: format!("{} in {}", row.market.item, row.market.pricing),
            swap_key: Some(format!("weekly-{}", row.market.id)),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "rule-taper" }
                }

                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Median Swing" }
                    SignedPercent {
                        ratio: row.gain,
                        size: FigureSize::Glance,
                    }
                }

                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-buy", "1" }
                            span { class: "label-sc text-buy", "Buy" }
                            span { class: "nums text-sm text-value", "{weekday_short(row.buy_day)}" }
                        }
                        PriceFigure { value: row.buy_price, unit: unit.clone(), size: FigureSize::Base }
                    }
                    li { class: "step-sell flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-sell", "2" }
                            span { class: "label-sc text-sell", "Sell" }
                            span { class: "nums text-sm text-value", "{weekday_short(row.sell_day)}" }
                        }
                        PriceFigure { value: row.sell_price, unit: unit.clone(), size: FigureSize::Base }
                    }
                }

                MarketCrossLinks {
                    market_id: row.market.id,
                    game,
                    current_tool: ToolId::Swings,
                    on_navigate,
                    watch_draft: league.as_deref().map(|lg| {
                        crate::views::watchlist::draft_swing(
                            game,
                            lg,
                            &row.market,
                            avarum_core::watchlist::SwingCadence::Weekly,
                        )
                    }),
                }
                if let Some(lg) = league.as_deref() {
                    PinOrderAction {
                        draft: OrderDraft::from_weekly_swing(game, lg, &row),
                    }
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Weekly Profile (UTC)" }
                    div { class: "rule-taper" }
                }
                for mk in [row.market.id] {
                    ProfileBarChart {
                        key: "swing-weekly-{mk}",
                        profile: row.profile.to_vec(),
                        buy_index: usize::from(row.buy_day),
                        sell_index: usize::from(row.sell_day),
                        is_weekly: true,
                    }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Buy Day Vol" }
                        dd { PriceFigure { value: row.buy_traded, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Sell Day Vol" }
                        dd { PriceFigure { value: row.sell_traded, unit: unit.clone(), size: FigureSize::Base } }
                    }
                }
            }
        }
    }
}

fn cmp_daily_swing_rows(
    a: &DailySwingRow,
    b: &DailySwingRow,
    sort_col: SwingsSortCol,
    sort_dir: SortDir,
    utc_offset_secs: i32,
) -> std::cmp::Ordering {
    let ord = match sort_col {
        SwingsSortCol::Item => cmp_str_ci(&a.market.item, &b.market.item, sort_dir),
        SwingsSortCol::Buy => sort_dir.apply(
            utc_hour_to_local_hm(a.buy_hour, utc_offset_secs)
                .cmp(&utc_hour_to_local_hm(b.buy_hour, utc_offset_secs)),
        ),
        SwingsSortCol::Sell => sort_dir.apply(
            utc_hour_to_local_hm(a.sell_hour, utc_offset_secs)
                .cmp(&utc_hour_to_local_hm(b.sell_hour, utc_offset_secs)),
        ),
        SwingsSortCol::Wait => sort_dir.apply(a.wait_hours.cmp(&b.wait_hours)),
        SwingsSortCol::Wins => {
            let lhs =
                u128::try_from(a.won).unwrap_or(0) * u128::try_from(b.days.max(1)).unwrap_or(1);
            let rhs =
                u128::try_from(b.won).unwrap_or(0) * u128::try_from(a.days.max(1)).unwrap_or(1);
            sort_dir
                .apply(lhs.cmp(&rhs))
                .then_with(|| sort_dir.apply(a.won.cmp(&b.won)))
        }
        SwingsSortCol::Gain => cmp_f64(a.gain, b.gain, sort_dir),
    };
    ord.then_with(|| b.gain.total_cmp(&a.gain))
        .then_with(|| a.market.id.cmp(&b.market.id))
}

fn sort_daily_swing_indices(
    rows: &[DailySwingRow],
    indices: &mut [usize],
    sort_col: SwingsSortCol,
    sort_dir: SortDir,
    utc_offset_secs: i32,
) {
    indices.sort_by(|&ai, &bi| {
        cmp_daily_swing_rows(&rows[ai], &rows[bi], sort_col, sort_dir, utc_offset_secs)
    });
}

#[cfg(test)]
fn sort_daily_swings(
    rows: &mut [DailySwingRow],
    sort_col: SwingsSortCol,
    sort_dir: SortDir,
    utc_offset_secs: i32,
) {
    rows.sort_by(|a, b| cmp_daily_swing_rows(a, b, sort_col, sort_dir, utc_offset_secs));
}

#[cfg(test)]
mod tests {
    use avarum_core::exchange::ResolvedMarket;
    use avarum_core::pricing::{Orientation, Side};

    use super::*;

    fn sample_daily_row(
        id: i64,
        item: &str,
        buy_hour: u8,
        won: usize,
        days: usize,
    ) -> DailySwingRow {
        DailySwingRow {
            market: ResolvedMarket {
                id,
                ggg_id: format!("item-{id}|chaos"),
                orientation: Orientation {
                    item: format!("Metadata/Items/{item}"),
                    pricing: "Metadata/Items/Currency/CurrencyRerollRare".to_owned(),
                    currency: None,
                    side: Side::Quote,
                },
                item: item.to_owned(),
                pricing: "Chaos Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            buy_hour,
            sell_hour: (buy_hour + 6) % 24,
            wait_hours: 6,
            buy_price: 100.0,
            sell_price: 110.0,
            gain: 0.1,
            won,
            days,
            buy_traded: 1000.0,
            sell_traded: 1000.0,
            profile: [Some(1.0); 24],
        }
    }

    #[test]
    fn daily_buy_sort_follows_displayed_local_clock() {
        // UTC-5: 00:00 UTC -> 19:00 local, 04:00 UTC -> 23:00 local, 06:00 UTC -> 01:00 local.
        let mut rows = vec![
            sample_daily_row(1, "Alpha", 0, 5, 10),
            sample_daily_row(2, "Beta", 4, 5, 10),
            sample_daily_row(3, "Gamma", 6, 5, 10),
        ];
        sort_daily_swings(&mut rows, SwingsSortCol::Buy, SortDir::Asc, -5 * 3600);
        let ids: Vec<i64> = rows.into_iter().map(|r| r.market.id).collect();
        assert_eq!(ids, vec![3, 1, 2]);
    }

    #[test]
    fn daily_wins_sort_orders_by_ratio_then_count() {
        let mut rows = vec![
            sample_daily_row(1, "Alpha", 0, 4, 8), // 50% (4)
            sample_daily_row(2, "Beta", 0, 8, 16), // 50% (8)
            sample_daily_row(3, "Gamma", 0, 3, 4), // 75% (3)
        ];
        sort_daily_swings(&mut rows, SwingsSortCol::Wins, SortDir::Desc, 0);
        let ids: Vec<i64> = rows.into_iter().map(|r| r.market.id).collect();
        assert_eq!(ids, vec![3, 2, 1]);
    }
}

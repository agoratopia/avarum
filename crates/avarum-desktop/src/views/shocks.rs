//! Demand-squeeze and supply-dump shock radar board view.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::radar::{ForbiddenPairRow, ItemDrainRow, RadarBoard};
use avarum_core::shocks::{DumpRow, ShockRow, ShocksBoard};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

#[derive(Clone)]
enum ShocksOpenPane {
    Squeeze(Box<ShockRow>),
    Dump(Box<DumpRow>),
    Drain(Box<ItemDrainRow>),
    Forbidden(Box<ForbiddenPairRow>),
}

use crate::api::ApiClient;
use crate::format::{
    format_amount, format_freshness, format_local_timestamp, format_ratio, format_signed_percent,
    format_timestamp_freshness,
};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, search_hides_market,
    should_reset_on_scope_change,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::primitives::{
    AlternateLeagueButton, BOARD_TALL_ROW_HEIGHT_PX, BoardErrorState, BoardRefreshErrorBanner,
    BoardRowAction, BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState,
    FigureSize, FocusNoticeBanner, FreshnessNote, ItemLabel, LeagueUnavailableState,
    MarketCrossLinks, PresencePhase, PriceFigure, SEARCH_DEBOUNCE_MS, SignedPercent, SkeletonBoard,
    SortDir, SortableColHead, SwitchToggle, Tip, WindowStat, cmp_f64, cmp_str_ci, next_sort_state,
    use_debounced_query, use_presence_value, use_virtual_board, use_virtual_board_with_row_height,
};
use crate::views::shocks_radar::{
    DrainSortCol, ForbiddenDetailPane, ForbiddenPairsTable, ForbiddenSortCol, ItemDrainDetailPane,
    ItemDrainTable, filter_and_sort_drain_indices, filter_and_sort_forbidden_indices,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ShockSortCol {
    Item,
    VolSurge,
    Stock,
    PriceChange,
    Trend7d,
    Vol4h,
    #[default]
    Score,
}

impl ShockSortCol {
    const fn default_dir(self, tab: ShocksTab) -> SortDir {
        match (self, tab) {
            (Self::Item, _)
            | (Self::Stock, ShocksTab::Squeezes)
            | (Self::PriceChange | Self::Trend7d, ShocksTab::Dumps) => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShocksTab {
    Squeezes,
    Dumps,
    ItemDrain,
    Forbidden,
}

impl ShocksTab {
    const fn code(self) -> u8 {
        match self {
            Self::Squeezes => 0,
            Self::Dumps => 1,
            Self::ItemDrain => 2,
            Self::Forbidden => 3,
        }
    }

    const fn from_code(code: Option<u8>, game: Game) -> Self {
        match code {
            Some(1) => Self::Dumps,
            Some(3) if matches!(game, Game::Poe1) => Self::Forbidden,
            Some(2 | 3) => Self::ItemDrain,
            _ => Self::Squeezes,
        }
    }

    const fn is_radar(self) -> bool {
        matches!(self, Self::ItemDrain | Self::Forbidden)
    }
}

fn shocks_figure_snapshot(board: &ShocksBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(board.rows.len() * 5 + board.dumps.len() * 6);
    for row in &board.rows {
        let id = format!("s:{}", row.market.id);
        map.insert(figure_key(&id, "vol"), format_ratio(row.vol_ratio));
        map.insert(figure_key(&id, "stock"), format_ratio(row.stock_ratio));
        map.insert(
            figure_key(&id, "price"),
            format_signed_percent(row.price_change),
        );
        map.insert(figure_key(&id, "vol4h"), format_amount(row.recent_divines));
        map.insert(figure_key(&id, "score"), format_amount(row.score));
    }
    for row in &board.dumps {
        let id = format!("d:{}", row.market.id);
        map.insert(figure_key(&id, "vol"), format_ratio(row.vol_ratio));
        map.insert(figure_key(&id, "stock"), format_ratio(row.stock_ratio));
        map.insert(
            figure_key(&id, "price"),
            format_signed_percent(row.price_change),
        );
        map.insert(
            figure_key(&id, "trend"),
            format_signed_percent(row.baseline_trend),
        );
        map.insert(figure_key(&id, "vol4h"), format_amount(row.recent_divines));
        map.insert(figure_key(&id, "score"), format_amount(row.score));
    }
    map
}

/// Demand-squeeze and supply-dump Shock Radar view.
#[component]
pub fn ShocksView(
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
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Shocks, game)));

    let mut tab = use_signal(|| ShocksTab::from_code(init_saved.mode, game));
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut include_downtrends = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut include_thin_forbidden = use_signal(|| init_saved.sub_mode.is_some_and(|m| m != 0));
    let mut sort_col = use_signal(|| ShockSortCol::Score);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let vboard = use_virtual_board("shocks-board");
    let radar_vboard =
        use_virtual_board_with_row_height("shocks-radar-board", BOARD_TALL_ROW_HEIGHT_PX);
    let mut selected_id = use_signal(|| {
        focus_market_id.or_else(|| init_saved.selected.as_deref().and_then(|s| s.parse().ok()))
    });
    let mut selected_radar_key = use_signal(|| {
        if focus_market_id.is_none() && ShocksTab::from_code(init_saved.mode, game).is_radar() {
            init_saved.selected.clone()
        } else {
            None
        }
    });
    let mut pending_focus_tab = use_signal(|| focus_market_id);
    let mut expired_focus_notice = use_signal(|| Option::<String>::None);
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<ShocksBoard>>::None);
    let mut radar_state = use_signal(|| Option::<Arc<RadarBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut radar_loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut radar_error = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut radar_fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut radar_inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut last_radar_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut last_radar_manual = use_signal(|| 0u64);
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut tab_swapped = use_signal(|| false);
    let drain_sort_col = use_signal(DrainSortCol::default);
    let drain_sort_dir = use_signal(|| SortDir::Desc);
    let forbidden_sort_col = use_signal(ForbiddenSortCol::default);
    let forbidden_sort_dir = use_signal(|| SortDir::Desc);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        let cur_tab = tab();
        let selected = if cur_tab.is_radar() {
            selected_radar_key()
        } else {
            selected_id().map(|id| id.to_string())
        };
        mem_save.set_board(
            ToolId::Shocks,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(cur_tab.code()),
                sub_mode: Some(u8::from(include_thin_forbidden())),
                flag: Some(include_downtrends()),
                selected,
                ..SavedViewState::default()
            },
        );
    }));

    let mut last_close = use_signal(|| close_detail_seq);
    let mut last_focus = use_signal(|| focus_market_id);
    let mut last_game = use_signal(|| game);

    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            last_game.set(cur_game);
            selected_id.set(None);
            selected_radar_key.set(None);
            pending_focus_tab.set(None);
            expired_focus_notice.set(None);
            if cur_game != Game::Poe1 && *tab.peek() == ShocksTab::Forbidden {
                tab.set(ShocksTab::ItemDrain);
            }
        }
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_id.set(None);
            selected_radar_key.set(None);
            pending_focus_tab.set(None);
            expired_focus_notice.set(None);
        }
    }));

    use_effect(use_reactive(&focus_market_id, move |target| {
        if *last_focus.peek() != target {
            last_focus.set(target);
            pending_focus_tab.set(target);
            expired_focus_notice.set(None);
            if let Some(mid) = target {
                selected_radar_key.set(None);
                selected_id.set(Some(mid));
            }
        }
    }));

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let client_for_radar = client.clone();
    let is_radar_tab = tab().is_radar();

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
                tab_swapped.set(false);
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Shocks);
            }

            let scope_now = format!("{cur_game}:{league_name}");
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            if !same_scope {
                last_scope.set(scope_now.clone());
                board_state.set(None);
                expired_focus_notice.set(None);
                diff_tracker.write().reset();
                tab_swapped.set(false);
                if scope_changed {
                    vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.shocks(cur_game, &league_name).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            shocks_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load shocks board");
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
        let Some(mid) = pending_focus_tab() else {
            return;
        };
        if loading() {
            return;
        }
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return;
        };
        selected_radar_key.set(None);
        if let Some(row) = board.rows.iter().find(|r| r.market.id == mid) {
            tab.set(ShocksTab::Squeezes);
            if search_hides_market(
                search.draft.peek().as_str(),
                &row.market.item,
                Some(&row.market.pricing),
            ) || search_hides_market(
                search.committed.peek().as_str(),
                &row.market.item,
                Some(&row.market.pricing),
            ) {
                search.clear();
            }
            vboard.reset();
            selected_id.set(Some(mid));
            expired_focus_notice.set(None);
        } else if let Some(dump) = board.dumps.iter().find(|r| r.market.id == mid) {
            tab.set(ShocksTab::Dumps);
            if dump.downtrend {
                include_downtrends.set(true);
            }
            if search_hides_market(
                search.draft.peek().as_str(),
                &dump.market.item,
                Some(&dump.market.pricing),
            ) || search_hides_market(
                search.committed.peek().as_str(),
                &dump.market.item,
                Some(&dump.market.pricing),
            ) {
                search.clear();
            }
            vboard.reset();
            selected_id.set(Some(mid));
            expired_focus_notice.set(None);
        } else {
            selected_id.set(None);
            expired_focus_notice.set(Some(
                "That market is no longer active on the Shocks board.".to_owned(),
            ));
        }
        pending_focus_tab.set(None);
    });

    use_effect(move || {
        if (selected_id().is_some() || selected_radar_key().is_some())
            && expired_focus_notice.peek().is_some()
        {
            expired_focus_notice.set(None);
        }
    });

    use_effect(use_reactive(
        &(
            client_for_radar,
            game,
            league.clone(),
            board_rev,
            manual_reload(),
            is_radar_tab,
        ),
        move |(cur_client, cur_game, cur_league, _rev, manual, on_radar)| {
            if !on_radar {
                return;
            }
            if let Some(prev) = radar_inflight.write().take() {
                prev.cancel();
            }
            let seq = radar_fetch_seq.peek().wrapping_add(1);
            radar_fetch_seq.set(seq);

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                radar_state.set(None);
                radar_error.set(None);
                radar_loading.set(false);
                return;
            };
            if manual != *last_radar_manual.peek() {
                last_radar_manual.set(manual);
                api.invalidate_board(BoardEventKind::Radar);
            }

            let scope_now = format!("{cur_game}:{league_name}");
            let prev_scope = last_radar_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            if !same_scope {
                last_radar_scope.set(scope_now);
                radar_state.set(None);
                if scope_changed {
                    selected_radar_key.set(None);
                    radar_vboard.reset();
                }
                radar_loading.set(true);
            } else if radar_state.peek().is_none() {
                radar_loading.set(true);
            }
            radar_error.set(None);

            let task = spawn(async move {
                match api.radar(cur_game, &league_name).await {
                    Ok(board) => {
                        if *radar_fetch_seq.peek() != seq {
                            return;
                        }
                        radar_state.set(Some(Arc::new(board)));
                        radar_error.set(None);
                        radar_loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load radar board");
                        if *radar_fetch_seq.peek() != seq {
                            return;
                        }
                        radar_error.set(Some(err.user_message()));
                        radar_loading.set(false);
                    }
                }
            });
            radar_inflight.set(Some(task));
        },
    ));

    let squeeze_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if tab() != ShocksTab::Squeezes {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let mut indices: Vec<usize> = board
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                needle.is_empty()
                    || r.market.item.to_ascii_lowercase().contains(&needle)
                    || r.market.pricing.to_ascii_lowercase().contains(&needle)
            })
            .map(|(idx, _)| idx)
            .collect();
        if !(cur_sort_col == ShockSortCol::Score && cur_sort_dir == SortDir::Desc) {
            indices.sort_by(|&ai, &bi| {
                let a = &board.rows[ai];
                let b = &board.rows[bi];
                let ord = match cur_sort_col {
                    ShockSortCol::Item => cmp_str_ci(&a.market.item, &b.market.item, cur_sort_dir),
                    ShockSortCol::VolSurge => cmp_f64(a.vol_ratio, b.vol_ratio, cur_sort_dir),
                    ShockSortCol::Stock => cmp_f64(a.stock_ratio, b.stock_ratio, cur_sort_dir),
                    ShockSortCol::PriceChange => {
                        cmp_f64(a.price_change, b.price_change, cur_sort_dir)
                    }
                    ShockSortCol::Vol4h => {
                        cmp_f64(a.recent_divines, b.recent_divines, cur_sort_dir)
                    }
                    ShockSortCol::Trend7d | ShockSortCol::Score => {
                        cmp_f64(a.score, b.score, cur_sort_dir)
                    }
                };
                ord.then_with(|| b.score.total_cmp(&a.score))
                    .then_with(|| a.market.id.cmp(&b.market.id))
            });
        }
        Arc::from(indices)
    });

    let dump_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if tab() != ShocksTab::Dumps {
            return Arc::from([]);
        }
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_downtrends = include_downtrends();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let mut indices: Vec<usize> = board
            .dumps
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                (show_downtrends || !r.downtrend)
                    && (needle.is_empty()
                        || r.market.item.to_ascii_lowercase().contains(&needle)
                        || r.market.pricing.to_ascii_lowercase().contains(&needle))
            })
            .map(|(idx, _)| idx)
            .collect();
        if !(cur_sort_col == ShockSortCol::Score && cur_sort_dir == SortDir::Desc) {
            indices.sort_by(|&ai, &bi| {
                let a = &board.dumps[ai];
                let b = &board.dumps[bi];
                let ord = a
                    .downtrend
                    .cmp(&b.downtrend)
                    .then_with(|| match cur_sort_col {
                        ShockSortCol::Item => {
                            cmp_str_ci(&a.market.item, &b.market.item, cur_sort_dir)
                        }
                        ShockSortCol::VolSurge => cmp_f64(a.vol_ratio, b.vol_ratio, cur_sort_dir),
                        ShockSortCol::Stock => cmp_f64(a.stock_ratio, b.stock_ratio, cur_sort_dir),
                        ShockSortCol::PriceChange => {
                            cmp_f64(a.price_change, b.price_change, cur_sort_dir)
                        }
                        ShockSortCol::Trend7d => {
                            cmp_f64(a.baseline_trend, b.baseline_trend, cur_sort_dir)
                        }
                        ShockSortCol::Vol4h => {
                            cmp_f64(a.recent_divines, b.recent_divines, cur_sort_dir)
                        }
                        ShockSortCol::Score => cmp_f64(a.score, b.score, cur_sort_dir),
                    });
                ord.then_with(|| b.score.total_cmp(&a.score))
                    .then_with(|| a.market.id.cmp(&b.market.id))
            });
        }
        Arc::from(indices)
    });

    let drain_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if tab() != ShocksTab::ItemDrain {
            return Arc::from([]);
        }
        let radar_ref = radar_state.read();
        let Some(board) = radar_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        Arc::from(filter_and_sort_drain_indices(
            &board.drain,
            &needle,
            drain_sort_col(),
            drain_sort_dir(),
        ))
    });

    let forbidden_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if tab() != ShocksTab::Forbidden {
            return Arc::from([]);
        }
        let radar_ref = radar_state.read();
        let Some(board) = radar_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        Arc::from(filter_and_sort_forbidden_indices(
            &board.forbidden,
            &needle,
            include_thin_forbidden(),
            forbidden_sort_col(),
            forbidden_sort_dir(),
        ))
    });

    let snap = board_state();
    let radar_snap = radar_state();
    let active_tab = tab();
    let freshness = if active_tab.is_radar() {
        radar_snap
            .as_ref()
            .map(|b| format_timestamp_freshness(b.fetched_at, Utc::now().timestamp()))
    } else {
        snap.as_ref()
            .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()))
    };
    let freshness_source = if active_tab.is_radar() {
        "poe.ninja"
    } else {
        "Exchange"
    };
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let show_downtrends = include_downtrends();
    let show_thin_forbidden = include_thin_forbidden();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();

    let matches_needle = |item: &str, pricing: &str| {
        needle.is_empty()
            || item.to_ascii_lowercase().contains(&needle)
            || pricing.to_ascii_lowercase().contains(&needle)
    };

    let squeeze_indices = squeeze_indices_memo();
    let dump_indices = dump_indices_memo();
    let drain_indices = drain_indices_memo();
    let forbidden_indices = forbidden_indices_memo();

    let open_squeeze = (active_tab == ShocksTab::Squeezes)
        .then(|| {
            selected_id().and_then(|id| {
                snap.as_ref()
                    .and_then(|b| b.rows.iter().find(|r| r.market.id == id).cloned())
            })
        })
        .flatten();
    let open_dump = (active_tab == ShocksTab::Dumps)
        .then(|| {
            selected_id().and_then(|id| {
                snap.as_ref()
                    .and_then(|b| b.dumps.iter().find(|r| r.market.id == id).cloned())
            })
        })
        .flatten();
    let open_drain = (active_tab == ShocksTab::ItemDrain)
        .then(|| {
            selected_radar_key().and_then(|k| {
                radar_snap
                    .as_ref()
                    .and_then(|b| b.drain.iter().find(|r| r.id == k).cloned())
            })
        })
        .flatten();
    let open_forbidden = (active_tab == ShocksTab::Forbidden)
        .then(|| {
            selected_radar_key().and_then(|k| {
                radar_snap
                    .as_ref()
                    .and_then(|b| b.forbidden.iter().find(|r| r.notable == k).cloned())
            })
        })
        .flatten();
    let open_pane = open_squeeze
        .map(|row| ShocksOpenPane::Squeeze(Box::new(row)))
        .or_else(|| open_dump.map(|row| ShocksOpenPane::Dump(Box::new(row))))
        .or_else(|| open_drain.map(|row| ShocksOpenPane::Drain(Box::new(row))))
        .or_else(|| open_forbidden.map(|row| ShocksOpenPane::Forbidden(Box::new(row))));
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let has_hidden_downtrends = active_tab == ShocksTab::Dumps
        && !show_downtrends
        && snap.as_ref().is_some_and(|b| {
            b.dumps
                .iter()
                .any(|r| r.downtrend && matches_needle(&r.market.item, &r.market.pricing))
        });
    let has_hidden_thin_forbidden = active_tab == ShocksTab::Forbidden
        && !show_thin_forbidden
        && radar_snap.as_ref().is_some_and(|b| {
            b.forbidden.iter().any(|r| {
                r.thin && (needle.is_empty() || r.notable.to_ascii_lowercase().contains(&needle))
            })
        });

    let active_len = match active_tab {
        ShocksTab::Squeezes => squeeze_indices.len(),
        ShocksTab::Dumps => dump_indices.len(),
        ShocksTab::ItemDrain => drain_indices.len(),
        ShocksTab::Forbidden => forbidden_indices.len(),
    };
    let active_loading = if active_tab.is_radar() {
        radar_loading()
    } else {
        loading()
    };
    let active_error = if active_tab.is_radar() {
        radar_error()
    } else {
        error_msg()
    };
    let active_has_data = if active_tab.is_radar() {
        radar_snap.is_some()
    } else {
        snap.is_some()
    };
    let active_empty = active_len == 0;
    let vwin = vboard.window(active_len);

    let view_key = format!(
        "{active_tab:?}|{cur_sort_col:?}|{cur_sort_dir:?}|{show_downtrends}|{needle}|{}..{}",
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
    let board_enter_cls = if tab_swapped() {
        "board-tab-settle"
    } else {
        "board-enter"
    };

    let first_downtrend_idx = (active_tab == ShocksTab::Dumps)
        .then(|| {
            snap.as_ref().and_then(|board| {
                dump_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&src_idx| board.dumps[src_idx].downtrend)
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Shocks"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: freshness_source.to_owned() }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: active_loading || !has_client,
                            onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    div { class: "seg", role: "group", aria_label: "Shock regime",
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (active_tab == ShocksTab::Squeezes).to_string(),
                            onclick: move |_| {
                                pending_focus_tab.set(None);
                                if *tab.peek() != ShocksTab::Squeezes {
                                    tab.set(ShocksTab::Squeezes);
                                    tab_swapped.set(true);
                                    sort_col.set(ShockSortCol::Score);
                                    sort_dir.set(SortDir::Desc);
                                }
                                selected_id.set(None);
                                selected_radar_key.set(None);
                                vboard.reset();
                            },
                            "Squeezes"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (active_tab == ShocksTab::Dumps).to_string(),
                            onclick: move |_| {
                                pending_focus_tab.set(None);
                                if *tab.peek() != ShocksTab::Dumps {
                                    tab.set(ShocksTab::Dumps);
                                    tab_swapped.set(true);
                                    sort_col.set(ShockSortCol::Score);
                                    sort_dir.set(SortDir::Desc);
                                }
                                selected_id.set(None);
                                selected_radar_key.set(None);
                                vboard.reset();
                            },
                            "Dumps"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (active_tab == ShocksTab::ItemDrain).to_string(),
                            onclick: move |_| {
                                pending_focus_tab.set(None);
                                if *tab.peek() != ShocksTab::ItemDrain {
                                    tab.set(ShocksTab::ItemDrain);
                                    tab_swapped.set(true);
                                }
                                selected_id.set(None);
                                selected_radar_key.set(None);
                                radar_vboard.reset();
                            },
                            "Item Drain"
                        }
                        if game == Game::Poe1 {
                            button {
                                r#type: "button",
                                class: "seg-btn",
                                aria_pressed: (active_tab == ShocksTab::Forbidden).to_string(),
                                onclick: move |_| {
                                    pending_focus_tab.set(None);
                                    if *tab.peek() != ShocksTab::Forbidden {
                                        tab.set(ShocksTab::Forbidden);
                                        tab_swapped.set(true);
                                    }
                                    selected_id.set(None);
                                    selected_radar_key.set(None);
                                    radar_vboard.reset();
                                },
                                "Forbidden"
                            }
                        }
                    }

                    BoardSearchInput {
                        id: "shocks-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: match active_tab {
                            ShocksTab::Squeezes => "Filter demand squeezes…".to_owned(),
                            ShocksTab::Dumps => "Filter supply dumps…".to_owned(),
                            ShocksTab::ItemDrain => "Filter draining items…".to_owned(),
                            ShocksTab::Forbidden => "Filter ascendancy notables…".to_owned(),
                        },
                        aria_label: match active_tab {
                            ShocksTab::Squeezes => "Filter demand squeezes".to_owned(),
                            ShocksTab::Dumps => "Filter supply dumps".to_owned(),
                            ShocksTab::ItemDrain => "Filter draining items".to_owned(),
                            ShocksTab::Forbidden => "Filter ascendancy notables".to_owned(),
                        },
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                            radar_vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                            radar_vboard.reset();
                        },
                    }

                    if active_tab == ShocksTab::Dumps {
                        div { class: "toolbar-reveal inline-flex items-center",
                            SwitchToggle {
                                label: "Downtrends".to_owned(),
                                checked: show_downtrends,
                                onchange: move |v| {
                                    include_downtrends.set(v);
                                    vboard.reset();
                                },
                            }
                        }
                    } else if active_tab == ShocksTab::Forbidden {
                        div { class: "toolbar-reveal inline-flex items-center",
                            SwitchToggle {
                                label: "Thin".to_owned(),
                                checked: show_thin_forbidden,
                                onchange: move |v| {
                                    include_thin_forbidden.set(v);
                                    radar_vboard.reset();
                                },
                            }
                        }
                    }
                }

                BoardRefreshErrorBanner {
                    error: (has_client && active_has_data)
                        .then(|| active_error.clone())
                        .flatten(),
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_dismiss: move |()| {
                        if active_tab.is_radar() {
                            radar_error.set(None);
                        } else {
                            error_msg.set(None);
                        }
                    },
                    on_open_settings: Some(on_open_settings),
                }
                FocusNoticeBanner {
                    message: expired_focus_notice(),
                    on_dismiss: move |()| expired_focus_notice.set(None),
                }

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Configure your Avarum server URL and API token to load Shocks.".to_owned()),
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
                } else if !active_has_data && let Some(err) = active_error {
                    BoardErrorState {
                        title: if active_tab.is_radar() {
                            "Could not load Item Radar".to_owned()
                        } else {
                            "Could not load Shocks".to_owned()
                        },
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if active_loading && !active_has_data {
                    SkeletonBoard {}
                } else if !active_tab.is_radar() && snap.as_ref().is_some_and(|b| !b.enough) {
                    EmptyState {
                        title: "Not enough league history yet".to_owned(),
                        note: snap
                            .as_ref()
                            .and_then(|b| b.opens)
                            .map(|ts| format!("Opens {}", format_local_timestamp(ts, true))),
                        AlternateLeagueButton { game, current_league: league.clone() }
                    }
                } else if active_tab == ShocksTab::ItemDrain
                    && radar_snap.as_ref().is_some_and(|b| !b.enough_history)
                {
                    EmptyState {
                        title: "Collecting item listing history".to_owned(),
                        note: radar_snap.as_ref().map(|b| {
                            format!(
                                "{}/{} hourly snapshots collected.",
                                b.history_hours,
                                avarum_core::radar::MIN_RADAR_HISTORY_HOURS
                            )
                        }),
                        button {
                            r#type: "button",
                            class: "btn-ghost",
                            onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                            "Refresh"
                        }
                    }
                } else if active_empty {
                    EmptyState {
                        title: match active_tab {
                            ShocksTab::Squeezes => "No demand squeezes right now".to_owned(),
                            ShocksTab::Dumps if has_hidden_downtrends => {
                                "No abrupt supply dumps right now".to_owned()
                            }
                            ShocksTab::Dumps => "No supply dumps right now".to_owned(),
                            ShocksTab::ItemDrain => "No non-CX listing drains right now".to_owned(),
                            ShocksTab::Forbidden if has_hidden_thin_forbidden => {
                                "No solid Forbidden pairs match".to_owned()
                            }
                            ShocksTab::Forbidden => "No Forbidden Jewel pairs right now".to_owned(),
                        },
                        note: None,
                        div { class: "flex flex-wrap items-center justify-center gap-2",
                            if !needle.is_empty() {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| search.clear(),
                                    "Clear search"
                                }
                            }
                            if has_hidden_downtrends {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| include_downtrends.set(true),
                                    "Show downtrends"
                                }
                            }
                            if has_hidden_thin_forbidden {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| include_thin_forbidden.set(true),
                                    "Show thin"
                                }
                            }
                        }
                    }
                } else if active_tab == ShocksTab::ItemDrain {
                    if let Some(rboard) = radar_snap.clone() {
                        ItemDrainTable {
                            board: rboard,
                            indices: drain_indices,
                            board_enter_cls: board_enter_cls.to_owned(),
                            vboard: radar_vboard,
                            sort_col: drain_sort_col,
                            sort_dir: drain_sort_dir,
                            selected_key: selected_radar_key,
                        }
                    }
                } else if active_tab == ShocksTab::Forbidden {
                    if let Some(rboard) = radar_snap.clone() {
                        ForbiddenPairsTable {
                            board: rboard,
                            indices: forbidden_indices,
                            board_enter_cls: board_enter_cls.to_owned(),
                            vboard: radar_vboard,
                            sort_col: forbidden_sort_col,
                            sort_dir: forbidden_sort_dir,
                            selected_key: selected_radar_key,
                        }
                    }
                } else if active_tab == ShocksTab::Squeezes {
                    div {
                        class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                        "data-vboard": vboard.id(),
                        onmounted: move |_| vboard.measure(),
                        table {
                            class: "board",
                            aria_rowcount: (squeeze_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Item".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Item,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Item,
                                                ShockSortCol::Item.default_dir(ShocksTab::Squeezes),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Vol Surge".to_owned(),
                                        active: cur_sort_col == ShockSortCol::VolSurge,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::VolSurge,
                                                ShockSortCol::VolSurge.default_dir(ShocksTab::Squeezes),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Stock".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Stock,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Stock,
                                                ShockSortCol::Stock.default_dir(ShocksTab::Squeezes),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Price Lift".to_owned(),
                                        active: cur_sort_col == ShockSortCol::PriceChange,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::PriceChange,
                                                ShockSortCol::PriceChange.default_dir(ShocksTab::Squeezes),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "4h Vol".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Vol4h,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != ShockSortCol::Vol4h,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Vol4h,
                                                ShockSortCol::Vol4h.default_dir(ShocksTab::Squeezes),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Score".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Score,
                                        sort_dir: cur_sort_dir,
                                        tip: Some("Composite demand-squeeze intensity combining volume surge, stock drawdown, and recent price lift.".to_owned()),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Score,
                                                ShockSortCol::Score.default_dir(ShocksTab::Squeezes),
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
                                if let Some(board) = snap.as_ref() {
                                    for (offset, &src_idx) in squeeze_indices[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let row = &board.rows[src_idx];
                                            let row_idx = vwin.start + offset;
                                            let total_len = squeeze_indices.len();
                                        let mid = row.market.id;
                                        let row_key = format!("s:{mid}");
                                        let is_open = selected_id() == Some(mid);
                                        let unit = row
                                            .market
                                            .pricing_unit()
                                            .to_owned();
                                        let vol_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "vol"));
                                        let stock_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "stock"));
                                        let price_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "price"));
                                        let vol4h_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "vol4h"));
                                        let score_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "score"));

                                        rsx! {
                                            tr {
                                                id: "shocks-row-{row_idx}",
                                                key: "squeeze-{mid}",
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
                                                    "shocks-row",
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
                                                td { class: "nums text-right text-sm text-value",
                                                    span { class: "inline-flex items-center justify-end gap-1 {vol_tint}",
                                                        Glyph { kind: GlyphKind::ArrowUp, size: 12, class: "text-muted".to_owned() }
                                                        "{format_ratio(row.vol_ratio)}"
                                                    }
                                                }
                                                td { class: "nums text-right text-sm text-muted",
                                                    span { class: "inline-flex items-center justify-end gap-1 {stock_tint}",
                                                        Glyph { kind: GlyphKind::ArrowDown, size: 12 }
                                                        "{format_ratio(row.stock_ratio)}"
                                                    }
                                                }
                                                td { class: "text-right",
                                                    SignedPercent { ratio: row.price_change, change_gen: price_gen }
                                                }
                                                td { class: if cur_sort_col == ShockSortCol::Vol4h { "text-right" } else { "board-detail text-right" },
                                                    PriceFigure { value: row.recent_divines, unit: "div".to_owned(), change_gen: vol4h_gen }
                                                }
                                                td { class: "nums text-right text-sm font-medium text-value",
                                                    span { class: "{score_tint}", "{format_amount(row.score)}" }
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
                } else {
                    div {
                        class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                        "data-vboard": vboard.id(),
                        onmounted: move |_| vboard.measure(),
                        table {
                            class: "board",
                            aria_rowcount: (dump_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Item".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Item,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Item,
                                                ShockSortCol::Item.default_dir(ShocksTab::Dumps),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Vol Surge".to_owned(),
                                        active: cur_sort_col == ShockSortCol::VolSurge,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::VolSurge,
                                                ShockSortCol::VolSurge.default_dir(ShocksTab::Dumps),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Stock Surge".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Stock,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Stock,
                                                ShockSortCol::Stock.default_dir(ShocksTab::Dumps),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Price Drop".to_owned(),
                                        active: cur_sort_col == ShockSortCol::PriceChange,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::PriceChange,
                                                ShockSortCol::PriceChange.default_dir(ShocksTab::Dumps),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "7d Trend".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Trend7d,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != ShockSortCol::Trend7d,
                                        tip: Some("Early-to-late median price drift across the preceding 7-day baseline.".to_owned()),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Trend7d,
                                                ShockSortCol::Trend7d.default_dir(ShocksTab::Dumps),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "4h Vol".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Vol4h,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != ShockSortCol::Vol4h,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Vol4h,
                                                ShockSortCol::Vol4h.default_dir(ShocksTab::Dumps),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Score".to_owned(),
                                        active: cur_sort_col == ShockSortCol::Score,
                                        sort_dir: cur_sort_dir,
                                        tip: Some("Composite supply-dump intensity combining volume surge, stock buildup, and price drop.".to_owned()),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ShockSortCol::Score,
                                                ShockSortCol::Score.default_dir(ShocksTab::Dumps),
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
                                if let Some(board) = snap.as_ref() {
                                    for (offset, &src_idx) in dump_indices[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let row = &board.dumps[src_idx];
                                            let row_idx = vwin.start + offset;
                                            let total_len = dump_indices.len();
                                        let mid = row.market.id;
                                        let row_key = format!("d:{mid}");
                                        let is_open = selected_id() == Some(mid);
                                        let unit = row
                                            .market
                                            .pricing_unit()
                                            .to_owned();
                                        let vol_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "vol"));
                                        let stock_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "stock"));
                                        let price_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "price"));
                                        let trend_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "trend"));
                                        let vol4h_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "vol4h"));
                                        let score_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "score"));

                                        rsx! {
                                            tr {
                                                id: "shocks-row-{row_idx}",
                                                key: "dump-{mid}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": row.downtrend.to_string(),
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
                                                    "shocks-row",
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
                                                td { class: "max-w-[320px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        ItemLabel {
                                                            name: row.market.item.clone(),
                                                            icon: row.market.item_icon.clone(),
                                                            client: client.clone(),
                                                        }
                                                        span { class: "text-xs text-muted shrink-0", "{unit}" }
                                                        if row.downtrend {
                                                            span { class: "tag tag-stale shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Downtrend".to_owned(),
                                                                    detail: "Preceding 7-day baseline dropped ≥15%; may be secular decay rather than an abrupt dump.".to_owned(),
                                                                    focusable: first_downtrend_idx == Some(row_idx),
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                td { class: "nums text-right text-sm text-value",
                                                    span { class: "inline-flex items-center justify-end gap-1 {vol_tint}",
                                                        Glyph { kind: GlyphKind::ArrowUp, size: 12, class: "text-muted".to_owned() }
                                                        "{format_ratio(row.vol_ratio)}"
                                                    }
                                                }
                                                td { class: "nums text-right text-sm text-value",
                                                    span { class: "inline-flex items-center justify-end gap-1 {stock_tint}",
                                                        Glyph { kind: GlyphKind::ArrowUp, size: 12 }
                                                        "{format_ratio(row.stock_ratio)}"
                                                    }
                                                }
                                                td { class: "text-right",
                                                    SignedPercent { ratio: row.price_change, change_gen: price_gen }
                                                }
                                                td { class: if cur_sort_col == ShockSortCol::Trend7d { "text-right" } else { "board-detail text-right" },
                                                    SignedPercent { ratio: row.baseline_trend, change_gen: trend_gen, muted: !row.downtrend }
                                                }
                                                td { class: if cur_sort_col == ShockSortCol::Vol4h { "text-right" } else { "board-detail text-right" },
                                                    PriceFigure { value: row.recent_divines, unit: "div".to_owned(), change_gen: vol4h_gen }
                                                }
                                                td { class: "nums text-right text-sm font-medium text-value",
                                                    span { class: "{score_tint}", "{format_amount(row.score)}" }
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

            if let Some((pane, pane_phase)) = present_pane {
                match pane {
                    ShocksOpenPane::Squeeze(row) => rsx! {
                        ShockDetailPane {
                            row: *row,
                            game,
                            league: league.clone(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    ShocksOpenPane::Dump(row) => rsx! {
                        DumpDetailPane {
                            row: *row,
                            game,
                            league: league.clone(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    },
                    ShocksOpenPane::Drain(row) => rsx! {
                        ItemDrainDetailPane {
                            row: *row,
                            phase: Some(pane_phase),
                            onclose: move |()| selected_radar_key.set(None),
                        }
                    },
                    ShocksOpenPane::Forbidden(row) => rsx! {
                        ForbiddenDetailPane {
                            row: *row,
                            phase: Some(pane_phase),
                            onclose: move |()| selected_radar_key.set(None),
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn ShockDetailPane(
    row: ShockRow,
    game: Game,
    league: Option<String>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let unit = row.market.pricing_unit().to_owned();

    let stats = vec![
        WindowStat {
            label: "Vol Surge".to_owned(),
            value: format_ratio(row.vol_ratio),
        },
        WindowStat {
            label: "Stock Ratio".to_owned(),
            value: format_ratio(row.stock_ratio),
        },
        WindowStat {
            label: "Price Lift".to_owned(),
            value: format_signed_percent(row.price_change),
        },
    ];

    rsx! {
        DetailPane {
            title: format!("{} in {}", row.market.item, row.market.pricing),
            swap_key: Some(format!("shock-{}", row.market.id)),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Shock Score" }
                    div { class: "rule-taper" }
                }
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Composite Score" }
                    span { class: "figure-glance text-value",
                        "{format_amount(row.score)}"
                    }
                }

                MarketCrossLinks {
                    market_id: row.market.id,
                    game,
                    current_tool: ToolId::Shocks,
                    on_navigate,
                    watch_draft: league.as_deref().map(|lg| {
                        crate::views::watchlist::draft_shock(
                            game,
                            lg,
                            &row.market,
                            avarum_core::watchlist::ShockWatchKind::Squeeze,
                        )
                    }),
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "4h vs 7d Baseline" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Recent Price" }
                        dd { PriceFigure { value: row.recent_price, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "7d Baseline Price" }
                        dd { PriceFigure { value: row.baseline_price, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Recent Hourly Vol" }
                        dd { PriceFigure { value: row.recent_vol, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "7d Median Vol" }
                        dd { PriceFigure { value: row.baseline_vol, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Recent Seller Stock" }
                        dd { class: "nums text-sm text-value", "{format_amount(row.recent_stock)}" }
                    }
                    div {
                        dt { class: "label-sc", "7d Baseline Stock" }
                        dd { class: "nums text-sm text-value", "{format_amount(row.baseline_stock)}" }
                    }
                }
            }
        }
    }
}

#[component]
fn DumpDetailPane(
    row: DumpRow,
    game: Game,
    league: Option<String>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let unit = row.market.pricing_unit().to_owned();

    let stats = vec![
        WindowStat {
            label: "Vol Surge".to_owned(),
            value: format_ratio(row.vol_ratio),
        },
        WindowStat {
            label: "Stock Surge".to_owned(),
            value: format_ratio(row.stock_ratio),
        },
        WindowStat {
            label: "Price Drop".to_owned(),
            value: format_signed_percent(row.price_change),
        },
    ];

    rsx! {
        DetailPane {
            title: format!("{} in {}", row.market.item, row.market.pricing),
            swap_key: Some(format!("dump-{}", row.market.id)),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    div { class: "flex items-center justify-between gap-2",
                        h3 { class: "label-sc", "Dump Score" }
                        if row.downtrend {
                            span { class: "tag tag-stale",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Downtrend"
                            }
                        }
                    }
                    div { class: "rule-taper" }
                }
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Composite Score" }
                    span { class: "figure-glance text-value",
                        "{format_amount(row.score)}"
                    }
                }

                MarketCrossLinks {
                    market_id: row.market.id,
                    game,
                    current_tool: ToolId::Shocks,
                    on_navigate,
                    watch_draft: league.as_deref().map(|lg| {
                        crate::views::watchlist::draft_shock(
                            game,
                            lg,
                            &row.market,
                            avarum_core::watchlist::ShockWatchKind::Dump,
                        )
                    }),
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "4h vs 7d Baseline" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Recent Price" }
                        dd { PriceFigure { value: row.recent_price, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "7d Baseline Price" }
                        dd { PriceFigure { value: row.baseline_price, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Recent Hourly Vol" }
                        dd { PriceFigure { value: row.recent_vol, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "7d Median Vol" }
                        dd { PriceFigure { value: row.baseline_vol, unit: unit.clone(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Recent Seller Stock" }
                        dd { class: "nums text-sm text-value", "{format_amount(row.recent_stock)}" }
                    }
                    div {
                        dt { class: "label-sc", "7d Baseline Stock" }
                        dd { class: "nums text-sm text-value", "{format_amount(row.baseline_stock)}" }
                    }
                    div {
                        dt { class: "label-sc", "7d Baseline Trend" }
                        dd {
                            SignedPercent {
                                ratio: row.baseline_trend,
                                size: FigureSize::Base,
                                muted: !row.downtrend,
                            }
                        }
                    }
                    div {
                        dt { class: "label-sc", "4h Traded Vol" }
                        dd {
                            PriceFigure {
                                value: row.recent_divines,
                                unit: "div".to_owned(),
                                size: FigureSize::Base,
                            }
                        }
                    }
                }
            }
        }
    }
}

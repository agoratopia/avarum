//! Single-market and cross-quote maker spreads board view.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::spreads::{CrossSpreadRow, SpreadRow, SpreadSort, SpreadsBoard, order_spread};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    format_amount, format_freshness, format_int, format_signed, format_signed_percent,
};
use crate::orders::OrderDraft;
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, search_hides_market,
    should_reset_on_scope_change,
};
use crate::ui::faustus_ratio::{
    FaustusLegSide, FaustusRatioSection, cross_spread_ratios, direct_spread_ratios,
    use_faustus_sizer,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key, league_scope_prefix};
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, BudgetErrorStrip, BudgetWell, DEFAULT_EXIT_MS, DetailPane,
    EmptyState, FigureSize, FocusNoticeBanner, FreshnessNote, GoldBudgetErrorStrip, GoldBudgetWell,
    ItemLabel, LeagueUnavailableState, MarketCrossLinks, PresencePhase, PriceFigure,
    SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SkeletonBoard, SortDir, SortableColHead, Tip,
    VelocityDetailSection, WindowStat, cmp_f64, cmp_opt_f64, market_jargon_tip, next_sort_state,
    sell_trap_tooltip, use_budget_state, use_debounced_query, use_gold_budget_state,
    use_presence_value, use_virtual_board,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};

#[derive(Clone)]
enum SpreadOpenPane {
    Direct(Box<SpreadRow>),
    Cross(Box<CrossSpreadRow>),
}
use crate::views::invest_orders::PinOrderAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpreadMode {
    Direct,
    Cross,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectedSpread {
    Direct(i64),
    Cross(String),
}

impl SelectedSpread {
    fn encode(&self) -> String {
        match self {
            Self::Direct(id) => format!("d:{id}"),
            Self::Cross(id) => format!("c:{id}"),
        }
    }

    fn decode(raw: &str) -> Option<Self> {
        if let Some(id) = raw.strip_prefix("d:") {
            id.parse::<i64>().ok().map(Self::Direct)
        } else {
            raw.strip_prefix("c:").map(|id| Self::Cross(id.to_owned()))
        }
    }
}

fn spreads_figure_snapshot(board: &SpreadsBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(board.rows.len() * 7 + board.cross.len() * 6);
    for row in &board.rows {
        let id = format!("d:{}", row.market.id);
        let order_spread = if row.buy > 0.0 {
            row.sell / row.buy - 1.0
        } else {
            row.spread
        };
        map.insert(figure_key(&id, "buy"), format_amount(row.buy));
        map.insert(figure_key(&id, "sell"), format_amount(row.sell));
        map.insert(
            figure_key(&id, "spread"),
            format_signed_percent(order_spread),
        );
        map.insert(
            figure_key(&id, "held"),
            format!("{}/{}h", row.held, row.hours),
        );
        map.insert(
            figure_key(&id, "pass"),
            row.margin.map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&id, "p10k"),
            row.gold
                .profit_per_10k_gold
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&id, "pph"),
            row.est_profit_per_hour
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&id, "daily"),
            row.daily.map_or_else(String::new, format_signed),
        );
    }
    for row in &board.cross {
        let id = format!("c:{}", row.id);
        map.insert(figure_key(&id, "buy"), format_amount(row.buy_rate));
        map.insert(figure_key(&id, "sell"), format_amount(row.sell_rate));
        map.insert(figure_key(&id, "spread"), format_signed_percent(row.spread));
        map.insert(
            figure_key(&id, "items"),
            row.items.map_or_else(String::new, format_int),
        );
        map.insert(
            figure_key(&id, "p10k"),
            row.gold
                .profit_per_10k_gold
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&id, "pph"),
            row.est_profit_per_hour
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&id, "pass"),
            row.margin.map_or_else(String::new, format_signed),
        );
    }
    map
}

/// Filters and sorts direct single-market spread row indices, matching
/// `avarum_core::spreads::sort_rows` ranking buckets and secondary tie-breakers
/// while supporting bidirectional (`Desc` / `Asc`) column sorting.
fn filter_and_sort_direct_indices(
    rows: &[SpreadRow],
    needle: &str,
    hide_traps: bool,
    sort: SpreadSort,
    sort_dir: SortDir,
) -> Vec<usize> {
    let mut indices: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            !(hide_traps && r.sell_trap)
                && (needle.is_empty()
                    || r.market.item.to_ascii_lowercase().contains(needle)
                    || r.market.pricing.to_ascii_lowercase().contains(needle))
        })
        .map(|(i, _)| i)
        .collect();
    indices.sort_by(|&ia, &ib| {
        let a = &rows[ia];
        let b_row = &rows[ib];
        let a_blocked = a.unexecutable || a.gold_capped_out;
        let b_blocked = b_row.unexecutable || b_row.gold_capped_out;
        let order_sp_a = order_spread(a.buy, a.sell);
        let order_sp_b = order_spread(b_row.buy, b_row.sell);
        a_blocked
            .cmp(&b_blocked)
            .then_with(|| a.thin.cmp(&b_row.thin))
            .then_with(|| match sort {
                SpreadSort::Margin => a
                    .margin
                    .is_none()
                    .cmp(&b_row.margin.is_none())
                    .then_with(|| {
                        cmp_f64(a.daily.unwrap_or(0.0), b_row.daily.unwrap_or(0.0), sort_dir)
                    })
                    .then_with(|| order_sp_b.total_cmp(&order_sp_a))
                    .then_with(|| a.market.item.cmp(&b_row.market.item)),
                SpreadSort::Spread => cmp_f64(order_sp_a, order_sp_b, sort_dir)
                    .then_with(|| a.market.item.cmp(&b_row.market.item)),
                SpreadSort::Gold => a
                    .gold
                    .profit_per_10k_gold
                    .is_none()
                    .cmp(&b_row.gold.profit_per_10k_gold.is_none())
                    .then_with(|| {
                        cmp_opt_f64(
                            a.gold.profit_per_10k_gold,
                            b_row.gold.profit_per_10k_gold,
                            sort_dir,
                        )
                    })
                    .then_with(|| {
                        b_row
                            .daily
                            .unwrap_or(0.0)
                            .total_cmp(&a.daily.unwrap_or(0.0))
                    })
                    .then_with(|| order_sp_b.total_cmp(&order_sp_a))
                    .then_with(|| a.market.item.cmp(&b_row.market.item)),
                SpreadSort::ProfitPerHour => {
                    cmp_opt_f64(a.est_profit_per_hour, b_row.est_profit_per_hour, sort_dir)
                        .then_with(|| {
                            b_row
                                .daily
                                .unwrap_or(0.0)
                                .total_cmp(&a.daily.unwrap_or(0.0))
                        })
                        .then_with(|| order_sp_b.total_cmp(&order_sp_a))
                        .then_with(|| a.market.item.cmp(&b_row.market.item))
                }
            })
            .then_with(|| a.market.id.cmp(&b_row.market.id))
    });
    indices
}

/// Filters and sorts cross-quote spread row indices, matching
/// `avarum_core::spreads::sort_cross_rows_by` ranking buckets and secondary
/// tie-breakers while supporting bidirectional (`Desc` / `Asc`) column sorting.
fn filter_and_sort_cross_indices(
    rows: &[CrossSpreadRow],
    needle: &str,
    hide_traps: bool,
    sort: SpreadSort,
    sort_dir: SortDir,
) -> Vec<usize> {
    let mut indices: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            !(hide_traps && r.sell_trap)
                && (needle.is_empty() || r.item.to_ascii_lowercase().contains(needle))
        })
        .map(|(i, _)| i)
        .collect();
    indices.sort_by(|&ia, &ib| {
        let a = &rows[ia];
        let b_row = &rows[ib];
        let a_blocked = a.unexecutable || a.gold_capped_out;
        let b_blocked = b_row.unexecutable || b_row.gold_capped_out;
        a_blocked
            .cmp(&b_blocked)
            .then_with(|| a.thin.cmp(&b_row.thin))
            .then_with(|| match sort {
                SpreadSort::Margin => {
                    let eff_a = a.margin.unwrap_or(0.0)
                        * f64::from(u32::try_from(a.held).unwrap_or(u32::MAX))
                        / 24.0;
                    let eff_b = b_row.margin.unwrap_or(0.0)
                        * f64::from(u32::try_from(b_row.held).unwrap_or(u32::MAX))
                        / 24.0;
                    a.margin
                        .is_none()
                        .cmp(&b_row.margin.is_none())
                        .then_with(|| cmp_f64(eff_a, eff_b, sort_dir))
                        .then_with(|| {
                            cmp_f64(
                                a.margin.unwrap_or(0.0),
                                b_row.margin.unwrap_or(0.0),
                                sort_dir,
                            )
                        })
                        .then_with(|| b_row.spread.total_cmp(&a.spread))
                        .then_with(|| a.item.cmp(&b_row.item))
                }
                SpreadSort::Spread => cmp_f64(a.spread, b_row.spread, sort_dir)
                    .then_with(|| {
                        b_row
                            .margin
                            .unwrap_or(0.0)
                            .total_cmp(&a.margin.unwrap_or(0.0))
                    })
                    .then_with(|| a.item.cmp(&b_row.item)),
                SpreadSort::Gold => a
                    .gold
                    .profit_per_10k_gold
                    .is_none()
                    .cmp(&b_row.gold.profit_per_10k_gold.is_none())
                    .then_with(|| {
                        cmp_opt_f64(
                            a.gold.profit_per_10k_gold,
                            b_row.gold.profit_per_10k_gold,
                            sort_dir,
                        )
                    })
                    .then_with(|| {
                        b_row
                            .margin
                            .unwrap_or(0.0)
                            .total_cmp(&a.margin.unwrap_or(0.0))
                    })
                    .then_with(|| b_row.spread.total_cmp(&a.spread))
                    .then_with(|| a.item.cmp(&b_row.item)),
                SpreadSort::ProfitPerHour => {
                    cmp_opt_f64(a.est_profit_per_hour, b_row.est_profit_per_hour, sort_dir)
                        .then_with(|| {
                            b_row
                                .margin
                                .unwrap_or(0.0)
                                .total_cmp(&a.margin.unwrap_or(0.0))
                        })
                        .then_with(|| b_row.spread.total_cmp(&a.spread))
                        .then_with(|| a.item.cmp(&b_row.item))
                }
            })
            .then_with(|| a.id.cmp(&b_row.id))
    });
    indices
}

/// Maker spreads board (Direct + Cross-quote tabs, budget in Divine Orbs).
#[component]
pub fn SpreadsView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    initial_budget: Option<String>,
    initial_gold: Option<String>,
    focus_market_id: Option<i64>,
    close_detail_seq: u64,
    on_budget_change: EventHandler<(Game, Option<String>)>,
    on_gold_change: EventHandler<(Game, Option<String>)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Spreads, game)));

    let mut mode = use_signal(|| {
        if focus_market_id.is_some() {
            SpreadMode::Direct
        } else if init_saved.mode == Some(1) {
            SpreadMode::Cross
        } else {
            SpreadMode::Direct
        }
    });
    let mut sort = use_signal(|| match init_saved.sort {
        Some(1) => SpreadSort::Spread,
        Some(2) => SpreadSort::Gold,
        Some(3) => SpreadSort::ProfitPerHour,
        _ => SpreadSort::Margin,
    });
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut hide_traps = use_signal(|| init_saved.flag.unwrap_or(false));
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut budget = use_budget_state(game, initial_budget.as_deref(), on_budget_change);
    let mut gold = use_gold_budget_state(game, initial_gold.as_deref(), on_gold_change);
    let vboard = use_virtual_board("spreads-board");
    let mut selected = use_signal(|| {
        let init_mode = *mode.peek();
        focus_market_id.map(SelectedSpread::Direct).or_else(|| {
            init_saved
                .selected
                .as_deref()
                .and_then(SelectedSpread::decode)
                .filter(|sel| {
                    matches!(
                        (init_mode, sel),
                        (SpreadMode::Direct, SelectedSpread::Direct(_))
                            | (SpreadMode::Cross, SelectedSpread::Cross(_))
                    )
                })
        })
    });
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<SpreadsBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut refetching_in_place = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut last_league_scope = use_signal(|| {
        init_saved
            .scope_key
            .as_deref()
            .map_or_default(league_scope_prefix)
    });
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut mode_swapped = use_signal(|| false);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Spreads,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(u8::from(mode() == SpreadMode::Cross)),
                sort: Some(match sort() {
                    SpreadSort::Margin => 0,
                    SpreadSort::Spread => 1,
                    SpreadSort::Gold => 2,
                    SpreadSort::ProfitPerHour => 3,
                }),
                flag: Some(hide_traps()),
                selected: selected().as_ref().map(SelectedSpread::encode),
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
            selected.set(None);
            pending_focus_market.set(None);
            expired_focus_notice.set(None);
        }
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected.set(None);
            pending_focus_market.set(None);
            expired_focus_notice.set(None);
        }
    }));

    use_effect(use_reactive(&focus_market_id, move |target| {
        if *last_focus.peek() != target {
            last_focus.set(target);
            pending_focus_market.set(target);
            expired_focus_notice.set(None);
            if let Some(id) = target {
                mode.set(SpreadMode::Direct);
                selected.set(Some(SelectedSpread::Direct(id)));
            }
        }
    }));

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let league_scope = format!("{game}:{}", league.as_deref().unwrap_or(""));
    let scope_key = format!(
        "{league_scope}:{:?}:{:?}:{:?}",
        budget.applied(),
        gold.applied(),
        sort()
    );

    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            budget.applied(),
            gold.applied(),
            sort(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, cur_budget, cur_gold, cur_sort, _rev, manual)| {
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                mode_swapped.set(false);
                refetching_in_place.set(false);
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Spreads);
            }

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            let prev_league_scope = last_league_scope.peek().clone();
            let same_league = prev_league_scope == league_scope;
            if !same_league {
                last_league_scope.set(league_scope.clone());
                expired_focus_notice.set(None);
            }
            if !same_scope {
                last_scope.set(scope_now.clone());
                diff_tracker.write().reset();
                if scope_changed {
                    vboard.reset();
                }
                if !same_league || board_state.peek().is_none() {
                    board_state.set(None);
                    refetching_in_place.set(false);
                    mode_swapped.set(false);
                } else {
                    // Same league, sort or budget changed: keep existing rows dimmed in-place.
                    refetching_in_place.set(true);
                }
                loading.set(true);
            } else if board_state.peek().is_none() {
                refetching_in_place.set(false);
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api
                    .spreads(cur_game, &league_name, cur_budget, cur_gold, cur_sort)
                    .await
                {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            spreads_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        refetching_in_place.set(false);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load spreads board");
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        error_msg.set(Some(err.user_message()));
                        refetching_in_place.set(false);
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
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return;
        };
        if let Some(row) = board.rows.iter().find(|r| r.market.id == mid) {
            mode.set(SpreadMode::Direct);
            if row.sell_trap && *hide_traps.peek() {
                hide_traps.set(false);
            }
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
            selected.set(Some(SelectedSpread::Direct(mid)));
            expired_focus_notice.set(None);
        } else {
            selected.set(None);
            expired_focus_notice.set(Some(
                "That market is no longer active on the Spreads board.".to_owned(),
            ));
        }
        pending_focus_market.set(None);
    });

    use_effect(move || {
        if selected().is_some() && expired_focus_notice.peek().is_some() {
            expired_focus_notice.set(None);
        }
    });

    let direct_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let indices =
            filter_and_sort_direct_indices(&b.rows, &needle, hide_traps(), sort(), sort_dir());
        Arc::from(indices)
    });

    let cross_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let indices =
            filter_and_sort_cross_indices(&b.cross, &needle, hide_traps(), sort(), sort_dir());
        Arc::from(indices)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let cur_sort = sort();
    let cur_sort_dir = sort_dir();
    let direct_indices = direct_indices_memo();
    let cross_indices = cross_indices_memo();

    let open_direct = if mode() == SpreadMode::Direct {
        match selected() {
            Some(SelectedSpread::Direct(id)) => snap
                .as_ref()
                .and_then(|b| b.rows.iter().find(|r| r.market.id == id).cloned()),
            _ => None,
        }
    } else {
        None
    };
    let open_cross = if mode() == SpreadMode::Cross {
        match selected() {
            Some(SelectedSpread::Cross(id)) => snap
                .as_ref()
                .and_then(|b| b.cross.iter().find(|r| r.id == id).cloned()),
            _ => None,
        }
    } else {
        None
    };

    let cur_mode = mode();
    let active_len = match cur_mode {
        SpreadMode::Direct => direct_indices.len(),
        SpreadMode::Cross => cross_indices.len(),
    };
    let vwin = vboard.window(active_len);
    let first_direct_thin_idx = (cur_mode == SpreadMode::Direct)
        .then(|| {
            snap.as_ref().and_then(|b| {
                direct_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| b.rows.get(idx).is_some_and(|r| r.thin))
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let first_direct_gold_idx = (cur_mode == SpreadMode::Direct)
        .then(|| {
            snap.as_ref().and_then(|b| {
                direct_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| b.rows.get(idx).is_some_and(|r| r.gold_capped_out))
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let first_direct_unexec_idx = (cur_mode == SpreadMode::Direct)
        .then(|| {
            snap.as_ref().and_then(|b| {
                direct_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| {
                        b.rows
                            .get(idx)
                            .is_some_and(|r| !r.gold_capped_out && r.unexecutable)
                    })
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let first_direct_trap_idx = (cur_mode == SpreadMode::Direct)
        .then(|| {
            snap.as_ref().and_then(|b| {
                direct_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| b.rows.get(idx).is_some_and(|r| r.sell_trap))
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let first_cross_gold_idx = (cur_mode == SpreadMode::Cross)
        .then(|| {
            snap.as_ref().and_then(|b| {
                cross_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| b.cross.get(idx).is_some_and(|r| r.gold_capped_out))
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let first_cross_thin_idx = (cur_mode == SpreadMode::Cross)
        .then(|| {
            snap.as_ref().and_then(|b| {
                cross_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| b.cross.get(idx).is_some_and(|r| r.thin))
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let first_cross_unexec_idx = (cur_mode == SpreadMode::Cross)
        .then(|| {
            snap.as_ref().and_then(|b| {
                cross_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| {
                        b.cross
                            .get(idx)
                            .is_some_and(|r| !r.gold_capped_out && r.unexecutable)
                    })
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let first_cross_trap_idx = (cur_mode == SpreadMode::Cross)
        .then(|| {
            snap.as_ref().and_then(|b| {
                cross_indices[vwin.start..vwin.end]
                    .iter()
                    .position(|&idx| b.cross.get(idx).is_some_and(|r| r.sell_trap))
                    .map(|i| vwin.start + i)
            })
        })
        .flatten();
    let cur_hide_traps = hide_traps();
    let view_key = format!(
        "{cur_mode:?}|{cur_sort:?}|{cur_sort_dir:?}|{cur_hide_traps}|{needle}|{}..{}",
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
    let board_enter_cls = if mode_swapped() {
        "board-tab-settle"
    } else {
        "board-enter"
    };
    let dim_cls = if refetching_in_place() {
        "refetch-dim"
    } else {
        ""
    };

    let open_pane = open_direct
        .map(|row| SpreadOpenPane::Direct(Box::new(row)))
        .or_else(|| open_cross.map(|row| SpreadOpenPane::Cross(Box::new(row))));
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Spreads"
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

                // Toolbar
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "spreads-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter spreads…".to_owned(),
                        aria_label: "Filter spreads".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    // Budget in Divine Orbs
                    BudgetWell {
                        id: "spreads-budget".to_owned(),
                        state: budget,
                    }

                    GoldBudgetWell {
                        id: "spreads-gold".to_owned(),
                        state: gold,
                    }

                    SegmentedTablist {
                        id_prefix: "spreads-mode".to_owned(),
                        aria_label: "Spread mode".to_owned(),
                        tabs: vec![
                            TabItem::new("direct", "Direct"),
                            TabItem::new("cross", "Cross-quote"),
                        ],
                        active_key: match mode() {
                            SpreadMode::Direct => "direct",
                            SpreadMode::Cross => "cross",
                        }
                        .to_owned(),
                        on_select: move |key: String| {
                            let target = match key.as_str() {
                                "cross" => SpreadMode::Cross,
                                _ => SpreadMode::Direct,
                            };
                            if *mode.peek() != target {
                                mode.set(target);
                                mode_swapped.set(true);
                                selected.set(None);
                                vboard.reset();
                            }
                        },
                    }

                    div { class: "inline-flex items-center gap-1",
                        button {
                            r#type: "button",
                            class: "pill-toggle",
                            aria_pressed: cur_hide_traps.to_string(),
                            onclick: move |_| {
                                let next = !*hide_traps.peek();
                                hide_traps.set(next);
                                vboard.reset();
                            },
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            span { "Hide traps" }
                        }
                        Tip {
                            label: "About Hide traps".to_owned(),
                            detail: "Hide markets whose sell queue clears 3× slower than the buy queue.".to_owned(),
                            icon: Some(GlyphKind::Info),
                        }
                    }
                }

                BudgetErrorStrip {
                    id: "spreads-budget".to_owned(),
                    state: budget,
                }
                GoldBudgetErrorStrip {
                    id: "spreads-gold".to_owned(),
                    state: gold,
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

                // Content
                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Spreads.".to_owned()),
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
                        title: "Could not load Spreads".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if mode() == SpreadMode::Direct {
                    if direct_indices.is_empty() {
                        if !needle.is_empty()
                            || budget.applied().is_some()
                            || gold.applied().is_some()
                            || cur_hide_traps
                        {
                            EmptyState {
                                title: "No maker spreads match".to_owned(),
                                note: None,
                                if !needle.is_empty() {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost",
                                        onclick: move |_| {
                                            search.clear();
                                            vboard.reset();
                                        },
                                        "Clear search"
                                    }
                                }
                                if cur_hide_traps {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost",
                                        onclick: move |_| {
                                            hide_traps.set(false);
                                            vboard.reset();
                                        },
                                        "Show traps"
                                    }
                                }
                                if budget.applied().is_some() {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost",
                                        onclick: move |_| budget.clear(),
                                        "Clear budget"
                                    }
                                }
                                if gold.applied().is_some() {
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost",
                                        onclick: move |_| gold.clear(),
                                        "Clear gold"
                                    }
                                }
                            }
                        } else {
                            EmptyState {
                                title: "No maker spread data for this league yet".to_owned(),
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
                            class: "board-card short-vp-board {board_enter_cls} refetch-dim-wrap {dim_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            aria_busy: refetching_in_place().to_string(),
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (direct_indices.len() + 1).to_string(),
                                thead {
                                    tr {
                                        th { scope: "col", "Item" }
                                        th { scope: "col", class: "text-right", "Buy" }
                                        th { scope: "col", class: "text-right", "Sell" }
                                        SortableColHead {
                                            label: "Spread".to_owned(),
                                            active: cur_sort == SpreadSort::Spread,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort.peek(),
                                                    *sort_dir.peek(),
                                                    SpreadSort::Spread,
                                                    SortDir::Desc,
                                                );
                                                sort.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        th { scope: "col", class: "board-detail text-right", "Held" }
                                        th { scope: "col", class: "board-detail text-right",
                                            Tip {
                                                label: "Pass".to_owned(),
                                                detail: market_jargon_tip("Pass")
                                                    .unwrap_or_default()
                                                    .to_owned(),
                                            }
                                        }
                                        SortableColHead {
                                            label: "Profit / 10k Gold".to_owned(),
                                            active: cur_sort == SpreadSort::Gold,
                                            sort_dir: cur_sort_dir,
                                            tip: market_jargon_tip("Profit / 10k Gold").map(str::to_owned),
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort.peek(),
                                                    *sort_dir.peek(),
                                                    SpreadSort::Gold,
                                                    SortDir::Desc,
                                                );
                                                sort.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Est. Profit / hr".to_owned(),
                                            active: cur_sort == SpreadSort::ProfitPerHour,
                                            sort_dir: cur_sort_dir,
                                            tip: market_jargon_tip("Est. Profit / hr").map(str::to_owned),
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort.peek(),
                                                    *sort_dir.peek(),
                                                    SpreadSort::ProfitPerHour,
                                                    SortDir::Desc,
                                                );
                                                sort.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Daily".to_owned(),
                                            active: cur_sort == SpreadSort::Margin,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort.peek(),
                                                    *sort_dir.peek(),
                                                    SpreadSort::Margin,
                                                    SortDir::Desc,
                                                );
                                                sort.set(col);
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
                                    for (offset, row) in direct_indices[vwin.start..vwin.end]
                                        .iter()
                                        .filter_map(|&idx| snap.as_ref().and_then(|b| b.rows.get(idx)))
                                        .enumerate()
                                    {
                                        {
                                            let row_idx = vwin.start + offset;
                                            let total_len = direct_indices.len();
                                            let first_thin_idx = first_direct_thin_idx;
                                            let first_gold_idx = first_direct_gold_idx;
                                            let first_unexec_idx = first_direct_unexec_idx;
                                            let mid = row.market.id;
                                            let row_key = format!("d:{mid}");
                                            let is_open = selected() == Some(SelectedSpread::Direct(mid));
                                            let is_muted = row.thin || row.unexecutable || row.gold_capped_out;
                                            let unit = row
                                                .market
                                                .pricing_unit()
                                                .to_owned();
                                            let order_spread = if row.buy > 0.0 {
                                                row.sell / row.buy - 1.0
                                            } else {
                                                row.spread
                                            };
                                            let buy_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "buy"));
                                            let sell_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "sell"));
                                            let spread_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "spread"));
                                            let held_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "held"));
                                            let pass_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "pass"));
                                            let p10k_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "p10k"));
                                            let pph_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "pph"));
                                            let daily_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "daily"));
                                            let p10k_col_cls = "text-right";
                                            let pph_col_cls = "text-right";

                                            rsx! {
                                                tr {
                                                    id: "spreads-direct-row-{row_idx}",
                                                    key: "{mid}",
                                                    tabindex: "0",
                                                    aria_rowindex: (row_idx + 2).to_string(),
                                                    aria_current: is_open.then_some("true"),
                                                    "data-lit": is_open.to_string(),
                                                    "data-muted": is_muted.to_string(),
                                                    onclick: move |_| {
                                                        if selected() == Some(SelectedSpread::Direct(mid)) {
                                                            selected.set(None);
                                                        } else {
                                                            selected.set(Some(SelectedSpread::Direct(mid)));
                                                        }
                                                    },
                                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                                        &ev,
                                                        row_idx,
                                                        total_len,
                                                        "spreads-direct-row",
                                                    ) {
                                                        Some(BoardRowAction::Activate) => {
                                                            if selected() == Some(SelectedSpread::Direct(mid)) {
                                                                selected.set(None);
                                                            } else {
                                                                selected.set(Some(SelectedSpread::Direct(mid)));
                                                            }
                                                        }
                                                        Some(BoardRowAction::Close) => selected.set(None),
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
                                                            if row.gold_capped_out {
                                                                span { class: "tag tag-warn shrink-0",
                                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                    Tip {
                                                                        label: "Gold".to_owned(),
                                                                        detail: "Exceeds active gold budget.".to_owned(),
                                                                        focusable: first_gold_idx == Some(row_idx),
                                                                    }
                                                                }
                                                            } else if row.unexecutable {
                                                                span { class: "tag tag-warn shrink-0",
                                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                    Tip {
                                                                        label: "Unexecutable".to_owned(),
                                                                        detail: if budget.applied().is_some() || gold.applied().is_some() {
                                                                            "No integer Faustus ratio fits this budget with positive spread.".to_owned()
                                                                        } else {
                                                                            "No integer Faustus ratio fits current market liquidity with positive spread.".to_owned()
                                                                        },
                                                                        focusable: first_unexec_idx == Some(row_idx),
                                                                    }
                                                                }
                                                            }
                                                            if row.sell_trap {
                                                                span { class: "tag tag-warn shrink-0",
                                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                    Tip {
                                                                        label: "Sell trap".to_owned(),
                                                                        detail: sell_trap_tooltip(row.velocity),
                                                                        focusable: first_direct_trap_idx == Some(row_idx),
                                                                    }
                                                                }
                                                            }
                                                            if row.thin {
                                                                span { class: "tag tag-warn shrink-0",
                                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                    Tip {
                                                                        label: "Thin".to_owned(),
                                                                        detail: "Low recent Exchange volume; limit orders fill slowly.".to_owned(),
                                                                        focusable: first_thin_idx == Some(row_idx),
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        PriceFigure {
                                                            value: row.buy,
                                                            unit: unit.clone(),
                                                            change_gen: buy_gen,
                                                            muted: row.unexecutable || row.gold_capped_out,
                                                            class: if row.unexecutable || row.gold_capped_out { String::new() } else { "text-buy".to_owned() },
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        PriceFigure {
                                                            value: row.sell,
                                                            unit: unit.clone(),
                                                            change_gen: sell_gen,
                                                            muted: row.unexecutable || row.gold_capped_out,
                                                            class: if row.unexecutable || row.gold_capped_out { String::new() } else { "text-sell".to_owned() },
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        SignedPercent { ratio: order_spread, change_gen: spread_gen, muted: is_muted }
                                                    }
                                                    td { class: "board-detail nums text-right text-sm text-muted",
                                                        span { class: "{held_tint}", "{row.held}/{row.hours}h" }
                                                    }
                                                    td { class: "board-detail text-right",
                                                        if let Some(m) = row.margin {
                                                            SignedFigure { value: m, unit: "div".to_owned(), change_gen: pass_gen, muted: is_muted }
                                                        } else {
                                                            span { class: "nums text-sm text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "{p10k_col_cls}",
                                                        if let Some(p10k) = row.gold.profit_per_10k_gold {
                                                            SignedFigure { value: p10k, unit: "div".to_owned(), change_gen: p10k_gen, muted: is_muted }
                                                        } else {
                                                            span { class: "nums text-sm text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "{pph_col_cls}",
                                                        if let Some(pph) = row.est_profit_per_hour {
                                                            SignedFigure { value: pph, unit: "div/h".to_owned(), change_gen: pph_gen, muted: is_muted }
                                                        } else {
                                                            span { class: "nums text-sm text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "text-right",
                                                        if let Some(d) = row.daily {
                                                            SignedFigure { value: d, unit: "div".to_owned(), change_gen: daily_gen, muted: is_muted }
                                                        } else {
                                                            span { class: "nums text-sm text-faint", "—" }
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
                } else if cross_indices.is_empty() {
                    if !needle.is_empty()
                        || budget.applied().is_some()
                        || gold.applied().is_some()
                        || cur_hide_traps
                    {
                        EmptyState {
                            title: "No cross-quote spreads match".to_owned(),
                            note: None,
                            if !needle.is_empty() {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| {
                                        search.clear();
                                        vboard.reset();
                                    },
                                    "Clear search"
                                }
                            }
                            if cur_hide_traps {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| {
                                        hide_traps.set(false);
                                        vboard.reset();
                                    },
                                    "Show traps"
                                }
                            }
                            if budget.applied().is_some() {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| budget.clear(),
                                    "Clear budget"
                                }
                            }
                            if gold.applied().is_some() {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| gold.clear(),
                                    "Clear gold"
                                }
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No cross-quote spread data for this league yet".to_owned(),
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
                        class: "board-card short-vp-board {board_enter_cls} refetch-dim-wrap {dim_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                        aria_busy: refetching_in_place().to_string(),
                        "data-vboard": vboard.id(),
                        onmounted: move |_| vboard.measure(),
                        table {
                            class: "board",
                            aria_rowcount: (cross_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    th { scope: "col", "Item" }
                                    th { scope: "col", class: "text-right", "Buy" }
                                    th { scope: "col", class: "text-right", "Sell" }
                                    SortableColHead {
                                        label: "Spread".to_owned(),
                                        active: cur_sort == SpreadSort::Spread,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                SpreadSort::Spread,
                                                SortDir::Desc,
                                            );
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    th { scope: "col", class: "board-detail text-right", "Items" }
                                    SortableColHead {
                                        label: "Profit / 10k Gold".to_owned(),
                                        active: cur_sort == SpreadSort::Gold,
                                        sort_dir: cur_sort_dir,
                                        tip: market_jargon_tip("Profit / 10k Gold").map(str::to_owned),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                SpreadSort::Gold,
                                                SortDir::Desc,
                                            );
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Est. Profit / hr".to_owned(),
                                        active: cur_sort == SpreadSort::ProfitPerHour,
                                        sort_dir: cur_sort_dir,
                                        tip: market_jargon_tip("Est. Profit / hr").map(str::to_owned),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                SpreadSort::ProfitPerHour,
                                                SortDir::Desc,
                                            );
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Pass Profit".to_owned(),
                                        active: cur_sort == SpreadSort::Margin,
                                        sort_dir: cur_sort_dir,
                                        tip: market_jargon_tip("Pass Profit").map(str::to_owned),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                SpreadSort::Margin,
                                                SortDir::Desc,
                                            );
                                            sort.set(col);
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
                                for (offset, row) in cross_indices[vwin.start..vwin.end]
                                    .iter()
                                    .filter_map(|&idx| snap.as_ref().and_then(|b| b.cross.get(idx)))
                                    .enumerate()
                                {
                                    {
                                        let row_idx = vwin.start + offset;
                                        let total_len = cross_indices.len();
                                        let first_thin_idx = first_cross_thin_idx;
                                        let first_gold_idx = first_cross_gold_idx;
                                        let first_unexec_idx = first_cross_unexec_idx;
                                        let cid = row.id.clone();
                                        let cid_key = row.id.clone();
                                        let row_key = format!("c:{cid}");
                                        let is_open = selected() == Some(SelectedSpread::Cross(cid.clone()));
                                        let buy_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "buy"));
                                        let sell_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "sell"));
                                        let spread_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "spread"));
                                        let items_tint = diff_snap.tint_class(&view_key, &figure_key(&row_key, "items"));
                                        let p10k_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "p10k"));
                                        let pph_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "pph"));
                                        let pass_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "pass"));
                                        let is_muted = row.thin || row.unexecutable || row.gold_capped_out;
                                        let p10k_col_cls = "text-right";
                                        let pph_col_cls = "text-right";

                                        rsx! {
                                            tr {
                                                id: "spreads-cross-row-{row_idx}",
                                                key: "{cid}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": is_muted.to_string(),
                                                onclick: move |_| {
                                                    if selected() == Some(SelectedSpread::Cross(cid.clone())) {
                                                        selected.set(None);
                                                    } else {
                                                        selected.set(Some(SelectedSpread::Cross(cid.clone())));
                                                    }
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "spreads-cross-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        if selected() == Some(SelectedSpread::Cross(cid_key.clone())) {
                                                            selected.set(None);
                                                        } else {
                                                            selected.set(Some(SelectedSpread::Cross(cid_key.clone())));
                                                        }
                                                    }
                                                    Some(BoardRowAction::Close) => selected.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[300px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        ItemLabel {
                                                            name: row.item.clone(),
                                                            icon: row.item_icon.clone(),
                                                            client: client.clone(),
                                                        }
                                                        if row.gold_capped_out {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Gold".to_owned(),
                                                                    detail: "Exceeds active gold budget.".to_owned(),
                                                                    focusable: first_gold_idx == Some(row_idx),
                                                                }
                                                            }
                                                        } else if row.unexecutable {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Unexecutable".to_owned(),
                                                                    detail: if budget.applied().is_some() || gold.applied().is_some() {
                                                                        "No integer Faustus ratio fits this budget with positive spread.".to_owned()
                                                                    } else {
                                                                        "No integer Faustus ratio fits current market liquidity with positive spread.".to_owned()
                                                                    },
                                                                    focusable: first_unexec_idx == Some(row_idx),
                                                                }
                                                            }
                                                        }
                                                        if row.sell_trap {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Sell trap".to_owned(),
                                                                    detail: sell_trap_tooltip(row.velocity),
                                                                    focusable: first_cross_trap_idx == Some(row_idx),
                                                                }
                                                            }
                                                        }
                                                        if row.thin {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Thin".to_owned(),
                                                                    detail: "Low recent Exchange volume; cross-quote fills may slip.".to_owned(),
                                                                    focusable: first_thin_idx == Some(row_idx),
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure {
                                                        value: row.buy_rate,
                                                        unit: row.buy_currency.unit().to_owned(),
                                                        change_gen: buy_gen,
                                                        muted: row.unexecutable || row.gold_capped_out,
                                                        class: if row.unexecutable || row.gold_capped_out { String::new() } else { "text-buy".to_owned() },
                                                    }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure {
                                                        value: row.sell_rate,
                                                        unit: row.sell_currency.unit().to_owned(),
                                                        change_gen: sell_gen,
                                                        muted: row.unexecutable || row.gold_capped_out,
                                                        class: if row.unexecutable || row.gold_capped_out { String::new() } else { "text-sell".to_owned() },
                                                    }
                                                }
                                                td { class: "text-right",
                                                    SignedPercent { ratio: row.spread, change_gen: spread_gen, muted: is_muted }
                                                }
                                                td { class: "board-detail nums text-right text-sm text-muted",
                                                    if let Some(items) = row.items {
                                                        span { class: "{items_tint}", "{format_int(items)}" }
                                                    } else {
                                                        "—"
                                                    }
                                                }
                                                td { class: "{p10k_col_cls}",
                                                    if let Some(p10k) = row.gold.profit_per_10k_gold {
                                                        SignedFigure { value: p10k, unit: "div".to_owned(), change_gen: p10k_gen, muted: is_muted }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "{pph_col_cls}",
                                                    if let Some(pph) = row.est_profit_per_hour {
                                                        SignedFigure { value: pph, unit: "div/h".to_owned(), change_gen: pph_gen, muted: is_muted }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    if let Some(m) = row.margin {
                                                        SignedFigure { value: m, unit: "div".to_owned(), change_gen: pass_gen, muted: is_muted }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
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
                    SpreadOpenPane::Direct(row) => rsx! {
                        DirectSpreadDetail {
                            row: *row,
                            game,
                            league: league.clone(),
                            budget: budget.applied(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected.set(None),
                        }
                    },
                    SpreadOpenPane::Cross(row) => rsx! {
                        CrossSpreadDetail {
                            row: *row,
                            game,
                            league: league.clone(),
                            budget: budget.applied(),
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected.set(None),
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn DirectSpreadDetail(
    row: SpreadRow,
    game: Game,
    league: Option<String>,
    budget: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let unit = row.market.pricing_unit().to_owned();
    let row_key = format!("d:{}", row.market.id);
    let size_state = use_faustus_sizer(&row_key);
    let (custom_size, _) = size_state.parsed();
    let faustus_data = direct_spread_ratios(&row, budget, custom_size);

    let stats = vec![
        WindowStat {
            label: "Median".to_owned(),
            value: format_signed_percent(row.spread),
        },
        WindowStat {
            label: "Held".to_owned(),
            value: format!("{}/{}h", row.held, row.hours),
        },
    ];

    rsx! {
        DetailPane {
            title: format!("{} in {}", row.market.item, row.market.pricing),
            swap_key: Some(row_key.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "rule-taper" }
                }

                if let Some(daily) = row.daily {
                    div { class: "flex items-baseline justify-between gap-3 py-1",
                        span { class: "label-sc", "Daily Profit" }
                        SignedFigure {
                            value: daily,
                            unit: "div".to_owned(),
                            size: FigureSize::Glance,
                            muted: row.thin,
                        }
                    }
                }

                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-buy", "1" }
                            span { class: "label-sc text-buy", "Buy" }
                            span { class: "truncate text-sm text-value", "Place buy order" }
                        }
                        PriceFigure { value: row.buy, unit: unit.clone(), size: FigureSize::Base }
                    }
                    li { class: "step-sell flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-sell", "2" }
                            span { class: "label-sc text-sell", "Sell" }
                            span { class: "truncate text-sm text-value", "Place sell order" }
                        }
                        PriceFigure { value: row.sell, unit: unit.clone(), size: FigureSize::Base }
                    }
                }

                MarketCrossLinks {
                    market_id: row.market.id,
                    game,
                    current_tool: ToolId::Spreads,
                    on_navigate,
                    watch_draft: league.as_deref().map(|lg| {
                        crate::views::watchlist::draft_spread(game, lg, &row)
                    }),
                }
            }

            if let Some(ratios) = faustus_data {
                {
                    let buy_pair = ratios.leg_pair(FaustusLegSide::Buy);
                    let sell_pair = ratios.leg_pair(FaustusLegSide::Sell);
                    let sizer = size_state.sizer_for("spreads-direct", &ratios, &unit);
                    let pin_draft = league.as_deref().map(|lg| {
                        OrderDraft::from_direct_spread(game, lg, &row, buy_pair, sell_pair)
                    });
                    let ratio_muted = row.thin || ratios.unexecutable;
                    rsx! {
                        FaustusRatioSection {
                            data: ratios,
                            muted: ratio_muted,
                            sizer: Some(sizer),
                            pin_draft,
                        }
                    }
                }
            } else if let Some(lg) = league.as_deref() {
                PinOrderAction {
                    draft: OrderDraft::from_direct_spread(game, lg, &row, None, None),
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Figures" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "24h IQR" }
                        dd { class: "nums text-sm text-value",
                            "{format_signed_percent(row.middle.0)} – {format_signed_percent(row.middle.1)}"
                        }
                    }
                    if let Some(items) = row.items {
                        div {
                            dt { class: "label-sc", "Pass Items" }
                            dd { class: "nums text-sm text-value", "{format_int(items)}" }
                        }
                    }
                    if let Some(margin) = row.margin {
                        div {
                            dt { class: "label-sc",
                                Tip {
                                    label: "Pass Profit".to_owned(),
                                    detail: market_jargon_tip("Pass Profit")
                                        .unwrap_or_default()
                                        .to_owned(),
                                }
                            }
                            dd { SignedFigure { value: margin, unit: "div".to_owned(), size: FigureSize::Base, muted: row.thin } }
                        }
                    }
                    if let Some(turnover) = row.turnover {
                        div {
                            dt { class: "label-sc", "24h Turnover" }
                            dd { PriceFigure { value: turnover, unit: "div".to_owned(), size: FigureSize::Base } }
                        }
                    }
                    if let Some(listed) = row.listed {
                        div {
                            dt { class: "label-sc", "Listed Cap" }
                            dd { PriceFigure { value: listed, unit: "div".to_owned(), size: FigureSize::Base } }
                        }
                    }
                    if let Some(entry) = row.entry {
                        div {
                            dt { class: "label-sc", "Min Entry" }
                            dd { PriceFigure { value: entry, unit: "div".to_owned(), size: FigureSize::Base } }
                        }
                    }
                    if let Some(gold_spent) = row.gold.gold {
                        div {
                            dt { class: "label-sc", "Gold" }
                            dd { class: "nums text-sm text-value", "{format_int(gold_spent)} g" }
                        }
                        if let Some(p10k) = row.gold.profit_per_10k_gold {
                            div {
                                dt { class: "label-sc",
                                    Tip {
                                        label: "Profit / 10k Gold".to_owned(),
                                        detail: market_jargon_tip("Profit / 10k Gold")
                                            .unwrap_or_default()
                                            .to_owned(),
                                    }
                                }
                                dd { SignedFigure { value: p10k, unit: "div".to_owned(), size: FigureSize::Base, muted: row.thin } }
                            }
                        }
                    }
                }
            }

            if let Some(velocity) = row.velocity {
                VelocityDetailSection {
                    velocity,
                    est_profit_per_hour: row.est_profit_per_hour,
                    unit: "div".to_owned(),
                    muted: row.thin || row.unexecutable || row.gold_capped_out,
                    bid_ask_wall_ratio: row.bid_ask_wall_ratio,
                }
            }
        }
    }
}

#[component]
fn CrossSpreadDetail(
    row: CrossSpreadRow,
    game: Game,
    league: Option<String>,
    budget: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let row_key = format!("c:{}-{}", row.buy_market_id, row.sell_market_id);
    let size_state = use_faustus_sizer(&row_key);
    let (custom_size, _) = size_state.parsed();
    let faustus_data = cross_spread_ratios(&row, budget, custom_size);
    let stats = vec![
        WindowStat {
            label: "Spread".to_owned(),
            value: format_signed_percent(row.spread),
        },
        WindowStat {
            label: "Min Bundle".to_owned(),
            value: format_int(row.min_bundle),
        },
    ];

    rsx! {
        DetailPane {
            title: format!(
                "{} ({} → {})",
                row.item,
                row.buy_currency.unit(),
                row.sell_currency.unit()
            ),
            swap_key: Some(row_key.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "rule-taper" }
                }

                if let Some(margin) = row.margin {
                    div { class: "flex items-baseline justify-between gap-3 py-1",
                        span { class: "label-sc",
                            Tip {
                                label: "Pass Profit".to_owned(),
                                detail: market_jargon_tip("Pass Profit")
                                    .unwrap_or_default()
                                    .to_owned(),
                            }
                        }
                        SignedFigure {
                            value: margin,
                            unit: "div".to_owned(),
                            size: FigureSize::Glance,
                            muted: row.thin,
                        }
                    }
                }

                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-buy", "1" }
                            span { class: "label-sc text-buy", "Buy" }
                            span { class: "truncate text-sm text-value", "In {row.buy_currency.name()}" }
                        }
                        PriceFigure { value: row.buy_rate, unit: row.buy_currency.unit().to_owned(), size: FigureSize::Base }
                    }
                    li { class: "step-sell flex items-center justify-between gap-3 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-sell", "2" }
                            span { class: "label-sc text-sell", "Sell" }
                            span { class: "truncate text-sm text-value", "In {row.sell_currency.name()}" }
                        }
                        PriceFigure { value: row.sell_rate, unit: row.sell_currency.unit().to_owned(), size: FigureSize::Base }
                    }
                }

                div { class: "flex flex-wrap gap-2 pt-1",
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm",
                        onclick: move |_| on_navigate.call(MarketNavTarget {
                            tool: ToolId::Exchange,
                            market_id: Some(row.buy_market_id),
                        }),
                        "Buy chart"
                        Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                    }
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm",
                        onclick: move |_| on_navigate.call(MarketNavTarget {
                            tool: ToolId::Exchange,
                            market_id: Some(row.sell_market_id),
                        }),
                        "Sell chart"
                        Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                    }
                }
            }

            if let Some(ratios) = faustus_data {
                {
                    let buy_pair = ratios.leg_pair(FaustusLegSide::Buy);
                    let sell_pair = ratios.leg_pair(FaustusLegSide::Sell);
                    let sizer = size_state.sizer_for(
                        "spreads-cross",
                        &ratios,
                        row.buy_currency.unit(),
                    );
                    let pin_draft = league.as_deref().map(|lg| {
                        OrderDraft::from_cross_spread(game, lg, &row, buy_pair, sell_pair)
                    });
                    let ratio_muted = row.thin || ratios.unexecutable;
                    rsx! {
                        FaustusRatioSection {
                            data: ratios,
                            muted: ratio_muted,
                            sizer: Some(sizer),
                            pin_draft,
                        }
                    }
                }
            } else if let Some(lg) = league.as_deref() {
                PinOrderAction {
                    draft: OrderDraft::from_cross_spread(game, lg, &row, None, None),
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Figures" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Entry" }
                        dd { PriceFigure { value: row.entry, unit: "div".to_owned(), size: FigureSize::Base } }
                    }
                    div {
                        dt { class: "label-sc", "Buy / Sell Cap" }
                        dd { class: "nums text-sm text-value",
                            "{format_amount(row.buy_cap)} / {format_amount(row.sell_cap)} div"
                        }
                    }
                    if let Some(gold_spent) = row.gold.gold {
                        div {
                            dt { class: "label-sc", "Gold" }
                            dd { class: "nums text-sm text-value", "{format_int(gold_spent)} g" }
                        }
                        if let Some(p10k) = row.gold.profit_per_10k_gold {
                            div {
                                dt { class: "label-sc",
                                    Tip {
                                        label: "Profit / 10k Gold".to_owned(),
                                        detail: market_jargon_tip("Profit / 10k Gold")
                                            .unwrap_or_default()
                                            .to_owned(),
                                    }
                                }
                                dd { SignedFigure { value: p10k, unit: "div".to_owned(), size: FigureSize::Base, muted: row.thin } }
                            }
                        }
                    }
                }
            }

            if let Some(velocity) = row.velocity {
                VelocityDetailSection {
                    velocity,
                    est_profit_per_hour: row.est_profit_per_hour,
                    unit: "div".to_owned(),
                    muted: row.thin || row.unexecutable || row.gold_capped_out,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avarum_core::exchange::ResolvedMarket;
    use avarum_core::pricing::{Orientation, PricingCurrency, Side};
    use avarum_core::quotes::GoldCost;
    use avarum_core::spreads::FarFlags;

    fn sample_direct_row(
        id: i64,
        item: &str,
        quotes: (f64, f64),
        daily: Option<f64>,
        p10k: Option<f64>,
        thin: bool,
    ) -> SpreadRow {
        let (buy, sell) = quotes;
        SpreadRow {
            market: ResolvedMarket {
                id,
                ggg_id: format!("Currency/{item}|Currency/Chaos"),
                orientation: Orientation {
                    item: format!("Currency/{item}"),
                    pricing: "Currency/Chaos".to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Quote,
                },
                item: item.to_owned(),
                pricing: "Chaos Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            at: 0,
            hour: 0,
            best: sell,
            worst: buy,
            buy,
            sell,
            spread: if buy > 0.0 { sell / buy - 1.0 } else { 0.0 },
            middle: (0.0, 0.0),
            now: None,
            hours: 24,
            held: 20,
            far: FarFlags::default(),
            each: Some(0.01),
            turnover: Some(100.0),
            listed: Some(50.0),
            entry: Some(1.0),
            items: Some(100),
            margin: daily,
            daily,
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost {
                gold: Some(1000),
                profit_per_10k_gold: p10k,
            },
            velocity: None,
            est_profit_per_hour: daily.map(|d| d / 4.0),
            sell_trap: false,
            bid_ask_wall_ratio: None,
            thin,
            unexecutable: false,
            gold_capped_out: false,
            effective_cap_div: None,
            day: Vec::new(),
        }
    }

    #[test]
    fn selected_spread_codec_round_trips_and_rejects_invalid() {
        assert_eq!(
            SelectedSpread::decode(&SelectedSpread::Direct(42).encode()),
            Some(SelectedSpread::Direct(42))
        );
        assert_eq!(
            SelectedSpread::decode(&SelectedSpread::Cross("div-c".to_owned()).encode()),
            Some(SelectedSpread::Cross("div-c".to_owned()))
        );
        assert_eq!(SelectedSpread::decode("d:notanumber"), None);
        assert_eq!(SelectedSpread::decode("x:42"), None);
    }

    #[test]
    fn direct_spreads_sort_toggles_direction_and_ranks_solid_before_thin() {
        let rows = vec![
            sample_direct_row(1, "Alpha", (10.0, 12.0), Some(2.0), Some(1.0), false),
            sample_direct_row(2, "Beta", (10.0, 15.0), Some(8.0), Some(3.0), false),
            sample_direct_row(3, "Gamma", (10.0, 11.0), Some(5.0), Some(2.0), false),
            sample_direct_row(4, "ThinItem", (10.0, 20.0), Some(99.0), Some(99.0), true),
        ];

        // Column header toggle behavior: clicking active Daily toggles Desc -> Asc,
        // clicking a different column (Spread) resets to Desc.
        let (col, dir) = next_sort_state(
            SpreadSort::Margin,
            SortDir::Desc,
            SpreadSort::Margin,
            SortDir::Desc,
        );
        assert_eq!((col, dir), (SpreadSort::Margin, SortDir::Asc));
        let (col2, dir2) = next_sort_state(col, dir, SpreadSort::Spread, SortDir::Desc);
        assert_eq!((col2, dir2), (SpreadSort::Spread, SortDir::Desc));

        // Daily (Margin) Desc: Beta (8), Gamma (5), Alpha (2), then ThinItem (99) last.
        assert_eq!(
            filter_and_sort_direct_indices(&rows, "", false, SpreadSort::Margin, SortDir::Desc),
            vec![1, 2, 0, 3]
        );
        // Daily (Margin) Asc: Alpha (2), Gamma (5), Beta (8), then ThinItem (99) last.
        assert_eq!(
            filter_and_sort_direct_indices(&rows, "", false, SpreadSort::Margin, SortDir::Asc),
            vec![0, 2, 1, 3]
        );
        // Spread Desc: Beta (50%), Alpha (20%), Gamma (10%), ThinItem last.
        assert_eq!(
            filter_and_sort_direct_indices(&rows, "", false, SpreadSort::Spread, SortDir::Desc),
            vec![1, 0, 2, 3]
        );
        // Profit / 10k Gold Asc: Alpha (1), Gamma (2), Beta (3), ThinItem last.
        assert_eq!(
            filter_and_sort_direct_indices(&rows, "", false, SpreadSort::Gold, SortDir::Asc),
            vec![0, 2, 1, 3]
        );
    }

    #[test]
    fn direct_spreads_desc_matches_core_sort_rows_buckets_and_tie_breakers() {
        let mut no_margin = sample_direct_row(10, "Zeroed", (10.0, 14.0), None, None, false);
        no_margin.margin = None;
        no_margin.est_profit_per_hour = Some(-1.0);

        let mut tie_low_sp =
            sample_direct_row(11, "Bravo", (10.0, 11.0), Some(5.0), Some(2.0), false);
        tie_low_sp.est_profit_per_hour = Some(0.0);

        let mut tie_high_sp =
            sample_direct_row(12, "Alpha", (10.0, 15.0), Some(5.0), Some(2.0), false);
        tie_high_sp.est_profit_per_hour = Some(1.5);

        let mut tie_same_sp =
            sample_direct_row(13, "Alpha", (10.0, 15.0), Some(5.0), Some(2.0), false);
        tie_same_sp.est_profit_per_hour = Some(1.5);

        let rows = vec![no_margin, tie_low_sp, tie_same_sp, tie_high_sp];

        for sort in [
            SpreadSort::Margin,
            SpreadSort::Spread,
            SpreadSort::Gold,
            SpreadSort::ProfitPerHour,
        ] {
            let mut expected_rows = rows.clone();
            avarum_core::spreads::sort_rows(&mut expected_rows, sort);
            let expected_ids: Vec<i64> = expected_rows.iter().map(|r| r.market.id).collect();
            let actual_ids: Vec<i64> =
                filter_and_sort_direct_indices(&rows, "", false, sort, SortDir::Desc)
                    .into_iter()
                    .map(|idx| rows[idx].market.id)
                    .collect();
            assert_eq!(actual_ids, expected_ids, "mismatch for {sort:?}");
        }

        // ProfitPerHour Asc orders negative < zero < positive, with None last.
        let mut missing_pph = sample_direct_row(14, "Delta", (10.0, 12.0), Some(1.0), None, false);
        missing_pph.est_profit_per_hour = None;
        let mut asc_rows = rows;
        asc_rows.push(missing_pph);
        let asc_ids: Vec<i64> = filter_and_sort_direct_indices(
            &asc_rows,
            "",
            false,
            SpreadSort::ProfitPerHour,
            SortDir::Asc,
        )
        .into_iter()
        .map(|idx| asc_rows[idx].market.id)
        .collect();
        assert_eq!(asc_ids, vec![10, 11, 12, 13, 14]);
    }

    fn sample_cross_row(
        id: &str,
        item: &str,
        spread: f64,
        margin: Option<f64>,
        p10k: Option<f64>,
        pph: Option<f64>,
    ) -> CrossSpreadRow {
        CrossSpreadRow {
            id: id.to_owned(),
            item_path: format!("Currency/{item}"),
            item: item.to_owned(),
            item_icon: None,
            buy_market_id: 1,
            buy_currency: PricingCurrency::Chaos,
            buy_rate: 100.0,
            buy_div: 1.0,
            buy_each: 0.01,
            buy_cap: 50.0,
            sell_market_id: 2,
            sell_currency: PricingCurrency::Divine,
            sell_rate: 1.0 + spread,
            sell_div: 1.0 + spread,
            sell_each: 1.0,
            sell_cap: 50.0,
            min_bundle: 1,
            entry: 1.0,
            spread,
            items: Some(10),
            margin,
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost {
                gold: Some(1000),
                profit_per_10k_gold: p10k,
            },
            velocity: None,
            est_profit_per_hour: pph,
            sell_trap: false,
            far: avarum_core::spreads::CrossFarFlags::default(),
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            effective_cap_div: None,
            hours: 24,
            held: 20,
            at: 0,
        }
    }

    #[test]
    fn cross_spreads_desc_matches_core_and_pph_asc_orders_neg_zero_pos_none() {
        let rows = vec![
            sample_cross_row("1->2", "Zeroed", 0.30, None, None, Some(-0.5)),
            sample_cross_row("2->3", "Bravo", 0.10, Some(4.0), Some(2.0), Some(0.0)),
            sample_cross_row("3->4", "Alpha", 0.25, Some(4.0), Some(2.0), Some(1.2)),
            sample_cross_row("4->5", "Alpha", 0.25, Some(4.0), Some(2.0), Some(1.2)),
            sample_cross_row("5->6", "Delta", 0.20, Some(2.0), Some(1.0), None),
        ];

        for sort in [
            SpreadSort::Margin,
            SpreadSort::Spread,
            SpreadSort::Gold,
            SpreadSort::ProfitPerHour,
        ] {
            let mut expected = rows.clone();
            avarum_core::spreads::sort_cross_rows_by(&mut expected, sort);
            let expected_ids: Vec<&str> = expected.iter().map(|r| r.id.as_str()).collect();
            let actual_ids: Vec<&str> =
                filter_and_sort_cross_indices(&rows, "", false, sort, SortDir::Desc)
                    .into_iter()
                    .map(|idx| rows[idx].id.as_str())
                    .collect();
            assert_eq!(actual_ids, expected_ids, "cross mismatch for {sort:?}");
        }

        let asc_ids: Vec<&str> = filter_and_sort_cross_indices(
            &rows,
            "",
            false,
            SpreadSort::ProfitPerHour,
            SortDir::Asc,
        )
        .into_iter()
        .map(|idx| rows[idx].id.as_str())
        .collect();
        assert_eq!(asc_ids, vec!["1->2", "2->3", "3->4", "4->5", "5->6"]);
    }
}

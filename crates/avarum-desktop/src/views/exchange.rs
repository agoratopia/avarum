//! Currency Exchange 24-hour rate board and docked single-market history chart view.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::{BoardEventKind, ExchangeRange};
use avarum_core::api::{ExchangeResponse, MarketDetailResponse};
use avarum_core::exchange::{BoardRow, ChartSeries, ChartStep};
use avarum_core::league_curves::DayNCurveOverlay;
use avarum_core::pricing::PricingCurrency;
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    STALE_AFTER_SECS, format_amount, format_freshness, format_local_timestamp, format_signed_int,
    format_utc_day, is_unnamed_path, short_metadata_path,
};
use crate::orders::OrderDraft;
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, search_hides_market,
    should_reset_on_scope_change,
};
use crate::ui::charts::{
    ChartOverlaySeries, ExchangeChart, OVERLAY_CURVE_COLORS, day_offset_for_bucket,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FigureSize,
    FocusNoticeBanner, FreshnessNote, ItemLabel, LeagueUnavailableState, MarketCrossLinks,
    PriceFigure, SEARCH_DEBOUNCE_MS, SkeletonBoard, SortDir, SortableColHead, Tip, WindowStat,
    cmp_opt_f64, cmp_str_ci, next_sort_state, use_debounced_query, use_presence_value,
    use_virtual_board,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};
use crate::views::exchange_playbook::ExchangePlaybookPanel;
use crate::views::invest_orders::PinOrderAction;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ExchangeTab {
    #[default]
    Board,
    Playbook,
}

/// Aligns prior same-mode challenge-league Day-N curves onto `series.hours` using
/// `overlay.current_league_start` as Day 0.
pub fn build_chart_overlays(
    series: &ChartSeries,
    overlay: &DayNCurveOverlay,
    hidden_leagues: &HashSet<String>,
) -> Vec<ChartOverlaySeries> {
    if overlay.pricing_currency == PricingCurrency::Unknown {
        return Vec::new();
    }
    let use_div = overlay.pricing_currency == PricingCurrency::Divine;
    overlay
        .prior_leagues
        .iter()
        .enumerate()
        .filter(|(_, curve)| !hidden_leagues.contains(&curve.league))
        .map(|(idx, curve)| {
            let mut by_day: HashMap<u32, f64> = HashMap::with_capacity(curve.points.len());
            for pt in &curve.points {
                let price = if use_div {
                    pt.median_div
                } else {
                    pt.median_base
                };
                if let Some(v) = price.filter(|v| v.is_finite() && *v > 0.0) {
                    by_day.insert(pt.day, v);
                }
            }
            let values: Vec<Option<f64>> = series
                .hours
                .iter()
                .map(|&ts| {
                    let day = day_offset_for_bucket(series.step, ts, overlay.current_league_start);
                    by_day.get(&day).copied()
                })
                .collect();
            let color = OVERLAY_CURVE_COLORS[idx % OVERLAY_CURVE_COLORS.len()];
            ChartOverlaySeries {
                label: curve.league.clone(),
                color,
                values,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ExchangeSortCol {
    Item,
    #[default]
    Volume,
    Buy,
    Sell,
    Traded,
}

impl ExchangeSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Item => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

fn pricing_unit(row: &BoardRow) -> String {
    row.market.pricing_unit().to_owned()
}

fn group_label(group: &avarum_core::exchange::BoardGroup) -> String {
    match group.currency {
        None => "Item pairs".to_owned(),
        Some(PricingCurrency::Unknown) => group
            .rows
            .first()
            .map(|r| r.market.pricing.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
            .to_owned(),
        Some(ccy) => ccy.name().to_owned(),
    }
}

fn exchange_figure_snapshot(resp: &ExchangeResponse) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for row in resp.board.all_rows() {
        let id = row.market.id.to_string();
        let unit = pricing_unit(row);
        map.insert(
            figure_key(&id, "vol"),
            format!("{} {unit}", format_signed_int(row.volume)),
        );
        map.insert(
            figure_key(&id, "buy"),
            row.best.map_or_else(String::new, format_amount),
        );
        map.insert(
            figure_key(&id, "sell"),
            row.worst.map_or_else(String::new, format_amount),
        );
        map.insert(
            figure_key(&id, "traded"),
            row.traded.map_or_else(String::new, format_amount),
        );
    }
    map
}

/// Filters a currency group's exchange rows by item/pricing name.
#[derive(Clone, PartialEq)]
struct ExchangeBadges {
    shocked: Arc<HashSet<i64>>,
    dumped: Arc<HashSet<i64>>,
}

/// Filters `BoardRow` slices case-insensitively by item or pricing currency name.
#[cfg(test)]
pub fn filter_exchange_rows<'a>(rows: &'a [BoardRow], search: &str) -> Vec<&'a BoardRow> {
    let needle = search.trim().to_ascii_lowercase();
    rows.iter()
        .filter(|row| {
            if needle.is_empty() {
                return true;
            }
            row.market.item.to_ascii_lowercase().contains(&needle)
                || row.market.pricing.to_ascii_lowercase().contains(&needle)
        })
        .collect()
}

/// Main Currency Exchange board + docked market history chart view.
#[component]
pub fn ExchangeView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    focus_market_id: Option<i64>,
    close_detail_seq: u64,
    #[props(default = None)] on_selected_market_change: Option<EventHandler<Option<i64>>>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Exchange, game)));

    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut active_tab = use_signal(|| match init_saved.mode {
        Some(1) if focus_market_id.is_none() => ExchangeTab::Playbook,
        _ => ExchangeTab::Board,
    });
    let mut show_prior_leagues = use_signal(|| true);
    let mut hidden_prior_leagues = use_signal(HashSet::<String>::new);
    let mut selected_group = use_signal(|| init_saved.option_num.unwrap_or(0));
    let mut sort_col = use_signal(|| ExchangeSortCol::Volume);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let vboard = use_virtual_board("exchange-board");
    let mut selected_market_id = use_signal(|| {
        focus_market_id.or_else(|| init_saved.selected.as_deref().and_then(|s| s.parse().ok()))
    });
    let mut chart_range = use_signal(|| match init_saved.sub_mode {
        Some(1) => ExchangeRange::League,
        _ => ExchangeRange::Hours48,
    });
    let mut chart_scrub_idx = use_signal(|| Option::<usize>::None);
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut response = use_signal(|| Option::<Arc<ExchangeResponse>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight_task = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut group_swapped = use_signal(|| false);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Exchange,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(u8::from(active_tab() == ExchangeTab::Playbook)),
                sub_mode: Some(u8::from(chart_range() == ExchangeRange::League)),
                option_num: Some(selected_group()),
                selected: selected_market_id().map(|id| id.to_string()),
                ..SavedViewState::default()
            },
        );
    }));

    let mut detail_state = use_signal(|| Option::<MarketDetailResponse>::None);
    let mut detail_loading = use_signal(|| false);
    let mut detail_error = use_signal(|| Option::<String>::None);
    let mut detail_reload = use_signal(|| 0u64);
    let mut detail_seq = use_signal(|| 0u64);
    let mut detail_render_gen = use_signal(|| 0u64);
    let mut detail_task = use_signal(|| Option::<Task>::None);
    let mut last_detail_target = use_signal(|| Option::<(Game, String, i64)>::None);
    let mut last_detail_range = use_signal(|| *chart_range.peek());
    let mut last_rendered_detail =
        use_signal(|| Option::<((Game, String, i64), ExchangeRange)>::None);

    let mut last_close_seq = use_signal(|| close_detail_seq);
    let mut last_focus_id = use_signal(|| focus_market_id);
    let mut pending_focus_market = use_signal(|| focus_market_id);
    let mut expired_focus_notice = use_signal(|| Option::<String>::None);
    let mut last_game = use_signal(|| game);

    let mut select_market_from_user = move |next: Option<i64>| {
        pending_focus_market.set(None);
        expired_focus_notice.set(None);
        last_focus_id.set(next);
        selected_market_id.set(next);
        if let Some(cb) = on_selected_market_change {
            cb.call(next);
        }
    };

    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            last_game.set(cur_game);
            selected_market_id.set(None);
            pending_focus_market.set(None);
            expired_focus_notice.set(None);
            detail_state.set(None);
            last_detail_target.set(None);
            last_rendered_detail.set(None);
        }
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close_seq.peek() != seq {
            last_close_seq.set(seq);
            selected_market_id.set(None);
            pending_focus_market.set(None);
            expired_focus_notice.set(None);
        }
    }));

    use_effect(use_reactive(&focus_market_id, move |target| {
        if *last_focus_id.peek() != target {
            last_focus_id.set(target);
            pending_focus_market.set(target);
            expired_focus_notice.set(None);
            if target.is_some() {
                active_tab.set(ExchangeTab::Board);
                selected_market_id.set(target);
            } else {
                selected_market_id.set(None);
            }
        }
    }));

    let has_client = client.is_some();
    let client_for_board = client.clone();
    let scope_key = format!("{game}:{}", league.as_deref().unwrap_or(""));

    // Load Exchange board
    use_effect(use_reactive(
        &(
            client_for_board,
            game,
            league.clone(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, _rev, manual)| {
            if let Some(prev) = inflight_task.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            let Some(api) = cur_client else {
                diff_tracker.write().reset();
                group_swapped.set(false);
                response.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Exchange);
            }
            let Some(league_name) = cur_league else {
                diff_tracker.write().reset();
                group_swapped.set(false);
                response.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            if !same_scope {
                last_scope.set(scope_now.clone());
                response.set(None);
                expired_focus_notice.set(None);
                diff_tracker.write().reset();
                group_swapped.set(false);
                if scope_changed {
                    selected_group.set(0);
                    vboard.reset();
                }
                loading.set(true);
            } else if response.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.exchange(cur_game, &league_name).await {
                    Ok(resp) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            exchange_figure_snapshot(&resp),
                        );
                        response.set(Some(Arc::new(resp)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load exchange board");
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        error_msg.set(Some(err.user_message()));
                        loading.set(false);
                    }
                }
            });
            inflight_task.set(Some(task));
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
        let resp_ref = response.read();
        let Some(resp) = resp_ref.as_ref() else {
            return;
        };
        let found = resp.board.groups.iter().enumerate().find_map(|(gi, grp)| {
            grp.rows
                .iter()
                .find(|r| r.market.id == mid)
                .map(|row| (gi, row))
        });
        if let Some((gi, row)) = found {
            active_tab.set(ExchangeTab::Board);
            if *selected_group.peek() != gi {
                selected_group.set(gi);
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
            selected_market_id.set(Some(mid));
            expired_focus_notice.set(None);
        } else {
            selected_market_id.set(None);
            expired_focus_notice.set(Some(
                "That market is no longer active on the Exchange board.".to_owned(),
            ));
        }
        pending_focus_market.set(None);
    });

    // Load single-market chart detail whenever a market is open or range/board_rev/manual_reload/detail_reload changes
    let client_for_detail = client.clone();
    use_effect(use_reactive(
        &(
            client_for_detail,
            game,
            league.clone(),
            selected_market_id(),
            chart_range(),
            board_rev,
            manual_reload(),
            detail_reload(),
        ),
        move |(
            cur_client,
            cur_game,
            cur_league,
            market_opt,
            range,
            _rev,
            _manual,
            _detail_manual,
        )| {
            if let Some(prev) = detail_task.write().take() {
                prev.cancel();
            }
            let seq = detail_seq.peek().wrapping_add(1);
            detail_seq.set(seq);

            let (Some(api), Some(league_name), Some(market_id)) =
                (cur_client, cur_league, market_opt)
            else {
                last_detail_target.set(None);
                last_rendered_detail.set(None);
                detail_state.set(None);
                detail_error.set(None);
                detail_loading.set(false);
                return;
            };

            let target = (cur_game, league_name.clone(), market_id);
            let target_changed = last_detail_target.peek().as_ref() != Some(&target);
            let range_changed = *last_detail_range.peek() != range;
            let same_target_and_range = !target_changed && !range_changed;
            let render_key = (target.clone(), range);
            let should_reveal = last_rendered_detail.peek().as_ref() != Some(&render_key)
                || detail_state.peek().is_none();
            if target_changed {
                last_detail_target.set(Some(target));
                detail_state.set(None);
            }
            if target_changed || range_changed {
                last_detail_range.set(range);
                chart_scrub_idx.set(None);
            }
            detail_loading.set(true);
            detail_error.set(None);

            let task = spawn(async move {
                match api
                    .market_detail(cur_game, &league_name, market_id, range)
                    .await
                {
                    Ok(detail) => {
                        if *detail_seq.peek() != seq {
                            return;
                        }
                        if should_reveal {
                            let next_gen = detail_render_gen.peek().wrapping_add(1);
                            detail_render_gen.set(next_gen);
                        }
                        last_rendered_detail.set(Some(render_key));
                        detail_state.set(Some(detail));
                        detail_error.set(None);
                        detail_loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load exchange market detail");
                        if *detail_seq.peek() != seq {
                            return;
                        }
                        if !same_target_and_range {
                            detail_state.set(None);
                            last_rendered_detail.set(None);
                        }
                        detail_error.set(Some(err.user_message()));
                        detail_loading.set(false);
                    }
                }
            });
            detail_task.set(Some(task));
        },
    ));

    let badges_memo: Memo<ExchangeBadges> = use_memo(move || {
        let resp = response();
        let shocked: HashSet<i64> = resp
            .as_ref()
            .and_then(|r| r.shocks.as_ref())
            .map_or_default(|s| s.rows.iter().map(|row| row.market.id).collect());
        let dumped: HashSet<i64> = resp
            .as_ref()
            .and_then(|r| r.shocks.as_ref())
            .map_or_default(|s| {
                s.dumps
                    .iter()
                    .filter(|row| !row.downtrend)
                    .map(|row| row.market.id)
                    .collect()
            });
        ExchangeBadges {
            shocked: Arc::new(shocked),
            dumped: Arc::new(dumped),
        }
    });

    let filtered_indices_memo: Memo<Arc<[(usize, usize)]>> = use_memo(move || {
        let Some(resp) = response() else {
            return Arc::from([]);
        };
        let groups = &resp.board.groups;
        let active_group_idx = if groups.is_empty() {
            0
        } else {
            selected_group().min(groups.len() - 1)
        };
        let cur_search = search.committed_value();
        let needle = cur_search.trim().to_ascii_lowercase();
        let mut indices: Vec<(usize, usize)> = if needle.is_empty() {
            groups
                .get(active_group_idx)
                .map_or_default(|g| (0..g.rows.len()).map(|ri| (active_group_idx, ri)).collect())
        } else {
            let mut out = Vec::new();
            for (gi, grp) in groups.iter().enumerate() {
                for (ri, row) in grp.rows.iter().enumerate() {
                    if row.market.item.to_ascii_lowercase().contains(&needle)
                        || row.market.pricing.to_ascii_lowercase().contains(&needle)
                    {
                        out.push((gi, ri));
                    }
                }
            }
            out
        };
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        if !(cur_sort_col == ExchangeSortCol::Volume && cur_sort_dir == SortDir::Desc) {
            let multi_unit = indices.first().is_some_and(|&(gi, ri)| {
                let first_u = pricing_unit(&groups[gi].rows[ri]);
                indices
                    .iter()
                    .any(|&(g2, r2)| pricing_unit(&groups[g2].rows[r2]) != first_u)
            });
            indices.sort_by(|&(ga, ra), &(gb, rb)| {
                let a = &groups[ga].rows[ra];
                let b = &groups[gb].rows[rb];
                let unit_group = if multi_unit && cur_sort_col != ExchangeSortCol::Item {
                    cmp_str_ci(&pricing_unit(a), &pricing_unit(b), SortDir::Asc)
                } else {
                    std::cmp::Ordering::Equal
                };
                let ord = unit_group.then_with(|| match cur_sort_col {
                    ExchangeSortCol::Item => {
                        cmp_str_ci(&a.market.item, &b.market.item, cur_sort_dir)
                    }
                    ExchangeSortCol::Volume => cur_sort_dir.apply(a.volume.cmp(&b.volume)),
                    ExchangeSortCol::Buy => cmp_opt_f64(a.best, b.best, cur_sort_dir),
                    ExchangeSortCol::Sell => cmp_opt_f64(a.worst, b.worst, cur_sort_dir),
                    ExchangeSortCol::Traded => cmp_opt_f64(a.traded, b.traded, cur_sort_dir),
                });
                ord.then_with(|| b.volume.cmp(&a.volume))
                    .then_with(|| a.market.id.cmp(&b.market.id))
            });
        }
        Arc::from(indices)
    });

    let resp_snap = response();
    let now_unix = Utc::now().timestamp();
    let freshness = resp_snap
        .as_ref()
        .map(|r| format_freshness(r.board.newest_hour, now_unix));
    let badges = badges_memo();
    let shocked_ids = &badges.shocked;
    let dumped_ids = &badges.dumped;
    let group_count = resp_snap.as_ref().map_or(0, |r| r.board.groups.len());
    let active_group_idx = if group_count == 0 {
        0
    } else {
        selected_group().min(group_count - 1)
    };
    let cur_search = search.committed_value();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let filtered_indices = filtered_indices_memo();
    let vwin = vboard.window(filtered_indices.len());

    let view_key = format!(
        "{active_group_idx}|{cur_sort_col:?}|{cur_sort_dir:?}|{cur_search}|{}..{}",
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
    let group_key = format!("grp-{active_group_idx}");
    let board_enter_cls = if group_swapped() {
        "board-tab-settle"
    } else {
        "board-enter"
    };

    let open_row = selected_market_id().and_then(|id| {
        resp_snap
            .as_ref()
            .and_then(|r| r.board.all_rows().find(|row| row.market.id == id).cloned())
    });
    let matching_detail =
        selected_market_id().and_then(|id| detail_state().filter(|d| d.market.id == id));
    let open_exchange_pane = (active_tab() == ExchangeTab::Board
        && (open_row.is_some() || matching_detail.is_some()))
    .then(|| selected_market_id().map(|mid| (mid, open_row, matching_detail)))
    .flatten();
    let present_exchange_pane = use_presence_value(open_exchange_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_exchange_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    div { class: "flex items-center gap-3",
                        h1 { class: "title-page",
                            "Exchange"
                        }
                        if resp_snap.as_ref().is_some_and(|r| r.ended) {
                            span { class: "tag tag-stale", "Ended" }
                        }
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

                // Persistent view tablist mounted above the Board / Playbook split
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    SegmentedTablist {
                        id_prefix: "exchange-view".to_owned(),
                        aria_label: "Exchange view".to_owned(),
                        tabs: vec![
                            TabItem::new("board", "Board"),
                            TabItem::new("playbook", "Playbook"),
                        ],
                        active_key: match active_tab() {
                            ExchangeTab::Board => "board",
                            ExchangeTab::Playbook => "playbook",
                        }
                        .to_owned(),
                        on_select: move |key: String| match key.as_str() {
                            "playbook" => active_tab.set(ExchangeTab::Playbook),
                            _ => active_tab.set(ExchangeTab::Board),
                        },
                    }
                }

                if active_tab() == ExchangeTab::Playbook {
                    ExchangePlaybookPanel {
                        client: client.clone(),
                        game,
                        league: league.clone(),
                        board_rev,
                        manual_reload: manual_reload(),
                        close_detail_seq,
                        on_open_market_chart: move |mid| {
                            active_tab.set(ExchangeTab::Board);
                            select_market_from_user(Some(mid));
                            pending_focus_market.set(Some(mid));
                            chart_range.set(ExchangeRange::League);
                            show_prior_leagues.set(true);
                            chart_scrub_idx.set(None);
                        },
                        on_retry_leagues,
                        on_open_settings,
                    }
                } else {
                // Toolbar
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "exchange-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter items or pairs…".to_owned(),
                        aria_label: "Search exchange markets".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    if let Some(ref resp) = resp_snap
                        && !resp.board.groups.is_empty()
                        && cur_search.trim().is_empty()
                    {
                        {
                            let group_tabs: Vec<TabItem> = resp
                                .board
                                .groups
                                .iter()
                                .enumerate()
                                .map(|(idx, grp)| TabItem::new(idx.to_string(), group_label(grp)))
                                .collect();
                            rsx! {
                                SegmentedTablist {
                                    id_prefix: "exchange-currency".to_owned(),
                                    aria_label: "Pricing currency".to_owned(),
                                    class: "toolbar-reveal".to_owned(),
                                    tabs: group_tabs,
                                    active_key: active_group_idx.to_string(),
                                    on_select: move |key: String| {
                                        if let Ok(idx) = key.parse::<usize>()
                                            && *selected_group.peek() != idx
                                        {
                                            selected_group.set(idx);
                                            group_swapped.set(true);
                                            vboard.reset();
                                        }
                                    },
                                }
                            }
                        }
                    }
                }

                // Stale-safe inline refresh error banner when prior snapshot is loaded
                BoardRefreshErrorBanner {
                    error: if has_client && resp_snap.is_some() {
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

                // Board region
                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Exchange data.".to_owned()),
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
                } else if resp_snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load Exchange".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && resp_snap.is_none() {
                    SkeletonBoard {}
                } else if filtered_indices.is_empty() {
                    if !cur_search.trim().is_empty() {
                        EmptyState {
                            title: format!("No market matches \"{}\"", cur_search.trim()),
                            note: None,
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
                    } else {
                        EmptyState {
                            title: "No rated markets yet".to_owned(),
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
                    for gk in [group_key] {
                        div {
                            key: "{gk}",
                            class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (filtered_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Item".to_owned(),
                                        active: cur_sort_col == ExchangeSortCol::Item,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ExchangeSortCol::Item,
                                                ExchangeSortCol::Item.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "24h Vol".to_owned(),
                                        active: cur_sort_col == ExchangeSortCol::Volume,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != ExchangeSortCol::Volume,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ExchangeSortCol::Volume,
                                                ExchangeSortCol::Volume.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Buy".to_owned(),
                                        active: cur_sort_col == ExchangeSortCol::Buy,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ExchangeSortCol::Buy,
                                                ExchangeSortCol::Buy.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Sell".to_owned(),
                                        active: cur_sort_col == ExchangeSortCol::Sell,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ExchangeSortCol::Sell,
                                                ExchangeSortCol::Sell.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Traded".to_owned(),
                                        active: cur_sort_col == ExchangeSortCol::Traded,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                ExchangeSortCol::Traded,
                                                ExchangeSortCol::Traded.default_dir(),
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
                                for (offset, row) in filtered_indices[vwin.start..vwin.end]
                                    .iter()
                                    .filter_map(|&(gi, ri)| {
                                        resp_snap
                                            .as_ref()
                                            .and_then(|r| r.board.groups.get(gi))
                                            .and_then(|g| g.rows.get(ri))
                                    })
                                    .enumerate()
                                {
                                    {
                                        let row_idx = vwin.start + offset;
                                        let total_len = filtered_indices.len();
                                        let mid = row.market.id;
                                        let mid_str = mid.to_string();
                                        let is_open = selected_market_id() == Some(mid);
                                        let is_stale = now_unix.saturating_sub(row.hour + 3_600) > STALE_AFTER_SECS;
                                        let is_shock = shocked_ids.contains(&mid);
                                        let is_dump = dumped_ids.contains(&mid);
                                        let unit = pricing_unit(row);
                                        let vol_tint = diff_snap.tint_class(&view_key, &figure_key(&mid_str, "vol"));
                                        let buy_gen = diff_snap.gen_for(&view_key, &figure_key(&mid_str, "buy"));
                                        let sell_gen = diff_snap.gen_for(&view_key, &figure_key(&mid_str, "sell"));
                                        let traded_gen = diff_snap.gen_for(&view_key, &figure_key(&mid_str, "traded"));

                                        rsx! {
                                            tr {
                                                id: "exchange-row-{row_idx}",
                                                key: "{mid}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-stale": is_stale.to_string(),
                                                onclick: move |_| {
                                                    if selected_market_id() == Some(mid) {
                                                        select_market_from_user(None);
                                                    } else {
                                                        select_market_from_user(Some(mid));
                                                    }
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "exchange-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        if selected_market_id() == Some(mid) {
                                                            select_market_from_user(None);
                                                        } else {
                                                            select_market_from_user(Some(mid));
                                                        }
                                                    }
                                                    Some(BoardRowAction::Close) => select_market_from_user(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[340px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        ItemLabel {
                                                            name: row.market.item.clone(),
                                                            icon: row.market.item_icon.clone(),
                                                            client: client.clone(),
                                                        }
                                                        if row.market.orientation.currency.and_then(PricingCurrency::known_unit).is_none() || !cur_search.trim().is_empty() {
                                                            span { class: "text-xs text-muted shrink-0",
                                                                "in {row.market.pricing}"
                                                            }
                                                        }
                                                        if is_shock {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Shock, size: 11 }
                                                                "Shock"
                                                            }
                                                        }
                                                        if is_dump {
                                                            span { class: "tag border-danger-edge text-loss shrink-0",
                                                                Glyph { kind: GlyphKind::ArrowDown, size: 11 }
                                                                "Dump"
                                                            }
                                                        }
                                                        if is_stale {
                                                            span { class: "inline-flex items-center text-stale shrink-0", title: "Stale (>2h old)",
                                                                Glyph { kind: GlyphKind::Clock, size: 12 }
                                                                span { class: "sr-only", " (stale)" }
                                                            }
                                                        }
                                                    }
                                                }
                                                td {
                                                    class: if cur_sort_col == ExchangeSortCol::Volume {
                                                        "nums text-right text-sm text-currency-text"
                                                    } else {
                                                        "board-detail nums text-right text-sm text-currency-text"
                                                    },
                                                    span { class: "{vol_tint}", "{format_signed_int(row.volume)} {unit}" }
                                                }
                                                td { class: "text-right",
                                                    if let Some(best) = row.best {
                                                        PriceFigure {
                                                            value: best,
                                                            unit: unit.clone(),
                                                            change_gen: buy_gen,
                                                            class: "text-buy".to_owned(),
                                                        }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    if let Some(worst) = row.worst {
                                                        PriceFigure {
                                                            value: worst,
                                                            unit: unit.clone(),
                                                            change_gen: sell_gen,
                                                            class: "text-sell".to_owned(),
                                                        }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    if let Some(traded) = row.traded {
                                                        PriceFigure {
                                                            value: traded,
                                                            unit: unit.clone(),
                                                            change_gen: traded_gen,
                                                            class: "text-value".to_owned(),
                                                        }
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
                }
            }

            // Docked Market Detail + SVG Chart Pane (retained across parent-initiated closures)
            if let Some(((mid, open_row, detail), pane_phase)) = present_exchange_pane {
                {
                    let title_item = detail
                        .as_ref()
                        .map(|d| d.market.item.as_str())
                        .or_else(|| open_row.as_ref().map(|r| r.market.item.as_str()))
                        .unwrap_or("Market");
                    let title_pricing = detail
                        .as_ref()
                        .map(|d| d.market.pricing.as_str())
                        .or_else(|| open_row.as_ref().map(|r| r.market.pricing.as_str()))
                        .unwrap_or("");
                    let clean_item = if is_unnamed_path(title_item) {
                        short_metadata_path(title_item)
                    } else {
                        title_item.to_owned()
                    };
                    let pane_title = if title_pricing.is_empty() {
                        clean_item.clone()
                    } else {
                        format!("{clean_item} in {title_pricing}")
                    };
                    let unit = detail
                        .as_ref()
                        .map(|d| d.market.pricing_unit().to_owned())
                        .or_else(|| open_row.as_ref().map(pricing_unit))
                        .unwrap_or_else(|| title_pricing.to_owned());

                    let mut stats = Vec::new();
                    if let Some(r) = open_row.as_ref() {
                        stats.push(WindowStat {
                            label: "24h Vol".to_owned(),
                            value: format!("{} {unit}", format_signed_int(r.volume)),
                        });
                        stats.push(WindowStat {
                            label: "Updated".to_owned(),
                            value: format_freshness(Some(r.hour), now_unix).label,
                        });
                    }

                    rsx! {
                        DetailPane {
                            title: pane_title,
                            swap_key: Some(format!("cx-{mid}")),
                            phase: Some(pane_phase),
                            stats,
                            onclose: move |()| select_market_from_user(None),

                            // Hero + Rate plates
                            if let Some(r) = open_row.as_ref() {
                                section { class: "space-y-3",
                                    div { class: "flex items-baseline justify-between gap-3 py-1",
                                        span { class: "label-sc", "Traded 24h" }
                                        if let Some(traded) = r.traded {
                                            PriceFigure {
                                                value: traded,
                                                unit: unit.clone(),
                                                size: FigureSize::Glance,
                                            }
                                        } else {
                                            span { class: "nums text-2xl text-faint", "—" }
                                        }
                                    }

                                    div { class: "grid grid-cols-2 gap-2.5",
                                        div { class: "step-buy px-3 py-2.5 space-y-1",
                                            span { class: "label-sc block text-buy", "Buy at once" }
                                            if let Some(best) = r.best {
                                                PriceFigure {
                                                    value: best,
                                                    unit: unit.clone(),
                                                    size: FigureSize::Base,
                                                    class: "text-buy".to_owned(),
                                                }
                                            } else {
                                                span { class: "nums text-sm text-faint", "—" }
                                            }
                                        }
                                        div { class: "step-sell px-3 py-2.5 space-y-1",
                                            span { class: "label-sc block text-sell", "Sell at once" }
                                            if let Some(worst) = r.worst {
                                                PriceFigure {
                                                    value: worst,
                                                    unit: unit.clone(),
                                                    size: FigureSize::Base,
                                                    class: "text-sell".to_owned(),
                                                }
                                            } else {
                                                span { class: "nums text-sm text-faint", "—" }
                                            }
                                        }
                                    }

                                    if let Some(ninja) = detail.as_ref().and_then(|d| d.ninja.as_ref()) {
                                        {
                                            let ninja_stale = now_unix.saturating_sub(ninja.fetched_at) > STALE_AFTER_SECS;
                                            rsx! {
                                                div { class: "step-neutral flex items-center justify-between px-3 py-2",
                                                    div { class: "flex items-center gap-2",
                                                        span { class: "label-sc", "poe.ninja" }
                                                        if ninja_stale {
                                                            span { class: "tag tag-stale",
                                                                Glyph { kind: GlyphKind::Clock, size: 11 }
                                                                "Stale"
                                                            }
                                                        }
                                                    }
                                                    PriceFigure {
                                                        value: ninja.price,
                                                        unit: unit.clone(),
                                                        size: FigureSize::Base,
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            // Range toggle + pure-Rust interactive SVG chart
                            section { class: "space-y-3",
                                div { class: "flex items-center justify-between gap-2",
                                    h3 { class: "label-sc", "History" }
                                    div { class: "seg", role: "group", aria_label: "Chart range",
                                        button {
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: (chart_range() == ExchangeRange::Hours48).to_string(),
                                            onclick: move |_| {
                                                chart_scrub_idx.set(None);
                                                chart_range.set(ExchangeRange::Hours48);
                                            },
                                            "48 hours"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "seg-btn",
                                            aria_pressed: (chart_range() == ExchangeRange::League).to_string(),
                                            onclick: move |_| {
                                                chart_scrub_idx.set(None);
                                                chart_range.set(ExchangeRange::League);
                                            },
                                            "League"
                                        }
                                    }
                                }

                                BoardRefreshErrorBanner {
                                    error: if detail.is_some() {
                                        detail_error()
                                    } else {
                                        None
                                    },
                                    banner_gap: "0.75rem".to_owned(),
                                    on_retry: {
                                        let api_retry = client.clone();
                                        move |()| {
                                            if let Some(ref api) = api_retry {
                                                api.invalidate_board(BoardEventKind::Exchange);
                                            }
                                            detail_reload.set(detail_reload().wrapping_add(1));
                                        }
                                    },
                                    on_dismiss: move |()| detail_error.set(None),
                                }

                                if detail.is_none() && let Some(err) = detail_error() {
                                    div {
                                        class: "pane-content-reveal flex flex-wrap items-center justify-between gap-2 rounded-sm border border-danger-edge bg-sunken px-3 py-2 text-xs text-danger-text",
                                        role: "alert",
                                        div { class: "flex min-w-0 flex-1 items-center gap-2",
                                            Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0".to_owned() }
                                            span { class: "min-w-0", "{err}" }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm shrink-0",
                                            onclick: {
                                                let api_retry = client.clone();
                                                move |_| {
                                                    if let Some(ref api) = api_retry {
                                                        api.invalidate_board(BoardEventKind::Exchange);
                                                    }
                                                    detail_reload.set(detail_reload().wrapping_add(1));
                                                }
                                            },
                                            "Retry"
                                        }
                                    }
                                } else if detail_loading() && detail.is_none() {
                                    div {
                                        class: "h-48 rounded-sm border border-line bg-sunken p-4 space-y-3",
                                        aria_busy: "true",
                                        div { class: "skeleton-bar w-32" }
                                        div { class: "skeleton-bar h-32 w-full" }
                                    }
                                } else if let Some(series) = detail.as_ref().and_then(|d| d.series.clone()) {
                                    {
                                        let chart_gen = detail_render_gen();
                                        let day_n_ref = detail.as_ref().and_then(|d| d.day_n.as_ref());
                                        let hidden_snap = hidden_prior_leagues();
                                        let overlays = if chart_range() == ExchangeRange::League
                                            && show_prior_leagues()
                                            && let Some(dn) = day_n_ref
                                        {
                                            build_chart_overlays(&series, dn, &hidden_snap)
                                        } else {
                                            Vec::new()
                                        };
                                        let league_start_ts = if chart_range() == ExchangeRange::League {
                                            day_n_ref
                                                .filter(|dn| dn.pricing_currency != PricingCurrency::Unknown)
                                                .map(|dn| dn.current_league_start)
                                        } else {
                                            None
                                        };
                                        rsx! {
                                            if chart_range() == ExchangeRange::League
                                                && let Some(dn) = day_n_ref
                                                && dn.pricing_currency != PricingCurrency::Unknown
                                                && !dn.prior_leagues.is_empty()
                                            {
                                                div { class: "flex flex-wrap items-center gap-1.5",
                                                    button {
                                                        r#type: "button",
                                                        class: "chip",
                                                        aria_pressed: show_prior_leagues().to_string(),
                                                        onclick: move |_| {
                                                            let next = !*show_prior_leagues.peek();
                                                            show_prior_leagues.set(next);
                                                        },
                                                        "Prior leagues"
                                                    }
                                                    if show_prior_leagues() {
                                                        for (idx, curve) in dn.prior_leagues.iter().enumerate() {
                                                            {
                                                                let lg_name = curve.league.clone();
                                                                let lg_toggle = lg_name.clone();
                                                                let active = !hidden_snap.contains(&lg_name);
                                                                let color = OVERLAY_CURVE_COLORS[idx % OVERLAY_CURVE_COLORS.len()];
                                                                let swatch_opacity = if active { "1" } else { "0.35" };
                                                                rsx! {
                                                                    button {
                                                                        key: "{lg_name}",
                                                                        r#type: "button",
                                                                        class: "chip",
                                                                        aria_pressed: active.to_string(),
                                                                        onclick: move |_| {
                                                                            let mut set = hidden_prior_leagues.write();
                                                                            if set.contains(&lg_toggle) {
                                                                                set.remove(&lg_toggle);
                                                                            } else {
                                                                                set.insert(lg_toggle.clone());
                                                                            }
                                                                        },
                                                                        span {
                                                                            class: "inline-block h-1.5 w-2.5 rounded-full shrink-0",
                                                                            style: "background: {color}; opacity: {swatch_opacity};",
                                                                            "aria-hidden": "true",
                                                                        }
                                                                        span { "{lg_name}" }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            div {
                                                class: if detail_loading() {
                                                    "refetch-dim-wrap refetch-dim"
                                                } else {
                                                    "refetch-dim-wrap"
                                                },
                                                aria_busy: detail_loading().to_string(),
                                                for gen_id in [chart_gen] {
                                                    div {
                                                        key: "{mid}-{gen_id}",
                                                        class: "pane-content-reveal",
                                                        ExchangeChart {
                                                            series: series.clone(),
                                                            pricing_unit: unit.clone(),
                                                            on_active_index: move |idx| chart_scrub_idx.set(Some(idx)),
                                                            overlays: overlays.clone(),
                                                            league_start_ts,
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    div {
                                        class: "pane-content-reveal rounded-sm border border-line bg-sunken px-4 py-6 text-center text-sm text-muted",
                                        "No chart series for this window."
                                    }
                                }
                            }

                            // Listed order-book stock midpoints (synced to active chart point when scrubbed)
                            if let Some(r) = open_row.as_ref() {
                                {
                                    let active_series = detail.as_ref().and_then(|d| d.series.as_ref());
                                    let scrubbed_point = chart_scrub_idx().and_then(|idx| {
                                        active_series.and_then(|s| {
                                            let st = s.stock.get(idx).copied()?;
                                            let ts = s.hours.get(idx).copied()?;
                                            let ts_lbl = if s.step == ChartStep::Hour {
                                                format_local_timestamp(ts, true)
                                            } else {
                                                format_utc_day(ts)
                                            };
                                            Some((st, ts_lbl))
                                        })
                                    });
                                    let (active_stock, stock_when) = match scrubbed_point {
                                        Some((st, lbl)) => (st, Some(lbl)),
                                        None => (r.stock, None),
                                    };
                                    #[allow(clippy::cast_precision_loss)]
                                    let item_mid =
                                        active_stock.item_low.saturating_add(active_stock.item_high) as f64 * 0.5;
                                    #[allow(clippy::cast_precision_loss)]
                                    let pricing_mid =
                                        active_stock.pricing_low.saturating_add(active_stock.pricing_high) as f64 * 0.5;
                                    let item_range_tip = format!(
                                        "Listed range: {}–{} {}",
                                        format_signed_int(active_stock.item_low),
                                        format_signed_int(active_stock.item_high),
                                        clean_item,
                                    );
                                    let pricing_range_tip = format!(
                                        "Listed range: {}–{} {}",
                                        format_signed_int(active_stock.pricing_low),
                                        format_signed_int(active_stock.pricing_high),
                                        unit,
                                    );
                                    rsx! {
                                        section { class: "space-y-2.5",
                                            div { class: "space-y-1",
                                                div { class: "flex items-center justify-between gap-2",
                                                    h3 { class: "label-sc", "Listed Stock" }
                                                    if let Some(when_lbl) = stock_when {
                                                        span { class: "nums text-xs text-faint", "{when_lbl}" }
                                                    }
                                                }
                                                div { class: "rule-taper" }
                                            }
                                            dl { class: "grid grid-cols-2 gap-4",
                                                div {
                                                    dt { class: "label-sc",
                                                        Tip {
                                                            label: "Sellers list".to_owned(),
                                                            detail: item_range_tip,
                                                        }
                                                    }
                                                    dd {
                                                        class: "nums text-sm text-value truncate",
                                                        title: format!("{} {}", format_amount(item_mid), clean_item),
                                                        "{format_amount(item_mid)} "
                                                        span { class: "text-xs text-muted", "{clean_item}" }
                                                    }
                                                }
                                                div {
                                                    dt { class: "label-sc",
                                                        Tip {
                                                            label: "Buyers want".to_owned(),
                                                            detail: pricing_range_tip,
                                                        }
                                                    }
                                                    dd {
                                                        class: "nums text-sm text-value truncate",
                                                        title: format!("{} {}", format_amount(pricing_mid), unit),
                                                        "{format_amount(pricing_mid)} "
                                                        span { class: "text-xs text-muted", "{unit}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            if let (Some(r), Some(lg)) = (open_row.as_ref(), league.as_deref()) {
                                PinOrderAction {
                                    draft: OrderDraft::from_exchange(game, lg, r),
                                }
                            }

                            // Cross-tool market links
                            section { class: "space-y-2",
                                div { class: "space-y-1",
                                    h3 { class: "label-sc", "Other tools" }
                                    div { class: "rule-taper" }
                                }
                                MarketCrossLinks {
                                    market_id: mid,
                                    game,
                                    current_tool: ToolId::Exchange,
                                    on_navigate,
                                    watch_draft: open_row
                                        .as_ref()
                                        .zip(league.as_deref())
                                        .map(|(r, lg)| crate::views::watchlist::draft_exchange_rate(game, lg, r)),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::exchange::ResolvedMarket;
    use avarum_core::pricing::{Orientation, OrientedStock, PricingCurrency, Side};

    use super::*;

    fn row(id: i64, item: &str, pricing: &str) -> BoardRow {
        BoardRow {
            market: ResolvedMarket {
                id,
                ggg_id: format!("{item}|{pricing}"),
                orientation: Orientation {
                    item: item.to_owned(),
                    pricing: pricing.to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Quote,
                },
                item: item.to_owned(),
                pricing: pricing.to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            hour: 1_700_000_000,
            best: Some(10.0),
            worst: Some(9.0),
            outliers: avarum_core::exchange::RowOutliers::default(),
            usual: None,
            stock: OrientedStock {
                item_low: 1,
                item_high: 2,
                pricing_low: 10,
                pricing_high: 20,
            },
            volume: 500,
            item_volume: 50,
            traded: Some(10.0),
        }
    }

    #[test]
    fn filter_exchange_rows_matches_item_or_pricing_case_insensitively() {
        let rows = vec![
            row(1, "Divine Orb", "Chaos Orb"),
            row(2, "Mirror Shard", "Divine Orb"),
        ];
        assert_eq!(filter_exchange_rows(&rows, "").len(), 2);
        let div = filter_exchange_rows(&rows, "divine");
        assert_eq!(div.len(), 2);
        let shard = filter_exchange_rows(&rows, "SHARD");
        assert_eq!(shard.len(), 1);
        assert_eq!(shard[0].market.id, 2);
    }

    #[test]
    fn build_chart_overlays_aligns_midday_launch_daily_buckets_and_preserves_colors() {
        use avarum_core::league_curves::{DayPoint, PriorLeagueCurve};

        // League launches at 2024-07-26 20:00:00 UTC (day 19930 + 20h).
        let day0_midnight = 19_930 * 86_400;
        let launch_ts = day0_midnight + 20 * 3_600;
        let daily_series = ChartSeries {
            step: ChartStep::Day,
            hours: vec![
                day0_midnight,
                day0_midnight + 86_400,
                day0_midnight + 2 * 86_400,
            ],
            best: vec![Some(100.0), Some(115.0), Some(130.0)],
            worst: vec![Some(95.0), Some(110.0), Some(125.0)],
            outlier_best: vec![None; 3],
            outlier_worst: vec![None; 3],
            volume: vec![1_000; 3],
            item_volume: vec![10; 3],
            stock: vec![OrientedStock::default(); 3],
            daily_from: None,
        };
        let overlay = DayNCurveOverlay {
            current_day: 2,
            current_league_start: launch_ts,
            pricing_currency: PricingCurrency::Chaos,
            base_unit: "c".to_owned(),
            prior_leagues: vec![
                PriorLeagueCurve {
                    league: "Keepers".to_owned(),
                    started_at: Some(1_700_000_000),
                    points: vec![
                        DayPoint {
                            day: 0,
                            median_div: Some(1.0),
                            median_base: Some(90.0),
                            volume_base: 1000,
                            midpoint_stock: 10,
                        },
                        DayPoint {
                            day: 1,
                            median_div: Some(1.0),
                            median_base: Some(110.0),
                            volume_base: 1000,
                            midpoint_stock: 10,
                        },
                        DayPoint {
                            day: 2,
                            median_div: Some(1.0),
                            median_base: Some(125.0),
                            volume_base: 1000,
                            midpoint_stock: 10,
                        },
                    ],
                },
                PriorLeagueCurve {
                    league: "Settlers".to_owned(),
                    started_at: Some(1_690_000_000),
                    points: vec![DayPoint {
                        day: 0,
                        median_div: Some(1.0),
                        median_base: Some(80.0),
                        volume_base: 1000,
                        midpoint_stock: 10,
                    }],
                },
            ],
        };

        // Daily buckets map cleanly to Day 0, Day 1, Day 2 (never repeating Day 0).
        let all = build_chart_overlays(&daily_series, &overlay, &HashSet::new());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].values, vec![Some(90.0), Some(110.0), Some(125.0)]);
        assert_eq!(all[0].color, OVERLAY_CURVE_COLORS[0]);
        assert_eq!(all[1].color, OVERLAY_CURVE_COLORS[1]);

        // Hiding the first league keeps the second league's original palette color.
        let mut hidden = HashSet::new();
        hidden.insert("Keepers".to_owned());
        let filtered = build_chart_overlays(&daily_series, &overlay, &hidden);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "Settlers");
        assert_eq!(filtered[0].color, OVERLAY_CURVE_COLORS[1]);

        // Hourly series uses exact 24h offsets from launch timestamp.
        let hourly_series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![launch_ts, launch_ts + 23 * 3_600, launch_ts + 24 * 3_600],
            ..daily_series
        };
        let hourly = build_chart_overlays(&hourly_series, &overlay, &HashSet::new());
        assert_eq!(hourly[0].values, vec![Some(90.0), Some(90.0), Some(110.0)]);
    }

    #[test]
    fn unknown_pricing_currency_suppresses_overlays_and_uses_pricing_name() {
        use avarum_core::exchange::{BoardGroup, ChartStep, RowOutliers};
        use avarum_core::league_curves::{DayPoint, PriorLeagueCurve};

        let launch_ts = 1_700_000_000i64;
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![launch_ts],
            best: vec![Some(5.0)],
            worst: vec![Some(4.0)],
            outlier_best: vec![None],
            outlier_worst: vec![None],
            volume: vec![100],
            item_volume: vec![20],
            stock: vec![OrientedStock::default()],
            daily_from: None,
        };
        let unknown_overlay = DayNCurveOverlay {
            current_day: 3,
            current_league_start: launch_ts,
            pricing_currency: PricingCurrency::Unknown,
            base_unit: "c".to_owned(),
            prior_leagues: vec![PriorLeagueCurve {
                league: "Keepers".to_owned(),
                started_at: Some(1_695_000_000),
                points: vec![DayPoint {
                    day: 0,
                    median_div: Some(1.0),
                    median_base: Some(90.0),
                    volume_base: 1000,
                    midpoint_stock: 10,
                }],
            }],
        };
        assert_eq!(
            build_chart_overlays(&series, &unknown_overlay, &HashSet::new()),
            Vec::new()
        );

        let unknown_row = BoardRow {
            market: ResolvedMarket {
                id: 99,
                ggg_id: "item|regal".to_owned(),
                orientation: Orientation {
                    item: "Metadata/Items/A".to_owned(),
                    pricing: "Metadata/Items/Currency/Regal".to_owned(),
                    currency: Some(PricingCurrency::Unknown),
                    side: Side::Quote,
                },
                item: "Sample Item".to_owned(),
                pricing: "Regal Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            hour: launch_ts,
            best: Some(5.0),
            worst: Some(4.0),
            outliers: RowOutliers::default(),
            usual: None,
            stock: OrientedStock::default(),
            volume: 100,
            item_volume: 20,
            traded: Some(4.5),
        };
        assert_eq!(pricing_unit(&unknown_row), "Regal Orb");
        let unknown_group = BoardGroup {
            currency: Some(PricingCurrency::Unknown),
            rows: vec![unknown_row],
        };
        assert_eq!(group_label(&unknown_group), "Regal Orb");
    }
}

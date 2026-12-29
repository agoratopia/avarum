//! Multi-leg instant Currency Exchange arbitrage loops board view.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::loops::{LoopLegKind, LoopRow, LoopSort, LoopsBoard, MAX_LEGS};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    format_amount, format_freshness, format_int, format_signed, format_signed_percent,
};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key, league_scope_prefix};
use crate::ui::path_chain::{
    LegItemPair, PathChain, display_hop_name, loop_leg_icons, loop_matches_query,
    loop_path_sequence, loop_path_summary,
};
use crate::ui::primitives::{
    BoardErrorState, BoardRefreshErrorBanner, BoardRowAction, BoardSearchInput, BudgetErrorStrip,
    BudgetWell, DEFAULT_EXIT_MS, DetailPane, EmptyState, FigureSize, FreshnessNote,
    GoldBudgetErrorStrip, GoldBudgetWell, LeagueUnavailableState, PresencePhase, PriceFigure,
    SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SkeletonBoard, SortDir, SortableColHead, Tip,
    WindowStat, cmp_f64, cmp_opt_f64, handle_board_row_keydown, market_jargon_tip, next_sort_state,
    use_budget_state, use_debounced_query, use_gold_budget_state, use_presence_value,
};

const LOOPS_PAGE_SIZE: usize = 120;

fn effective_max_legs(board: Option<&LoopsBoard>) -> usize {
    board
        .and_then(|b| b.loops.iter().map(|r| r.legs.len()).max())
        .unwrap_or(MAX_LEGS)
        .max(MAX_LEGS)
}

fn active_leg_cap(max_legs: Option<usize>, max_cap: usize) -> Option<usize> {
    max_legs.filter(|&cap| cap < max_cap)
}

fn loop_tier(row: &LoopRow) -> u8 {
    if row.gold_capped_out {
        return 2;
    }
    match row.profit.filter(|p| p.is_finite()) {
        Some(p) if p > 0.0 => 0,
        Some(_) => 1,
        None => 2,
    }
}

fn sort_loop_indices(
    loops: &[LoopRow],
    mut indices: Vec<usize>,
    col: LoopSort,
    dir: SortDir,
) -> Vec<usize> {
    indices.sort_by(|&ai, &bi| {
        let a = &loops[ai];
        let b = &loops[bi];
        let ta = loop_tier(a);
        let tb = loop_tier(b);
        let a_profit = a.profit.filter(|p| p.is_finite());
        let b_profit = b.profit.filter(|p| p.is_finite());
        let a_gold = a.gold.profit_per_10k_gold.filter(|g| g.is_finite());
        let b_gold = b.gold.profit_per_10k_gold.filter(|g| g.is_finite());

        ta.cmp(&tb)
            .then_with(|| match (ta, dir, col) {
                (0, SortDir::Desc, LoopSort::Profit) => {
                    cmp_opt_f64(a_profit, b_profit, SortDir::Desc)
                        .then_with(|| cmp_f64(a.instant, b.instant, SortDir::Desc))
                }
                (0, SortDir::Desc, LoopSort::Instant) => {
                    cmp_f64(a.instant, b.instant, SortDir::Desc)
                        .then_with(|| cmp_opt_f64(a_profit, b_profit, SortDir::Desc))
                }
                (0, SortDir::Desc, LoopSort::Gold) => cmp_opt_f64(a_gold, b_gold, SortDir::Desc)
                    .then_with(|| cmp_opt_f64(a_profit, b_profit, SortDir::Desc))
                    .then_with(|| cmp_f64(a.instant, b.instant, SortDir::Desc)),
                (_, SortDir::Desc, _) => cmp_opt_f64(a_profit, b_profit, SortDir::Desc)
                    .then_with(|| cmp_f64(a.instant, b.instant, SortDir::Desc)),
                (_, SortDir::Asc, LoopSort::Profit) => {
                    cmp_opt_f64(a_profit, b_profit, SortDir::Asc)
                }
                (_, SortDir::Asc, LoopSort::Instant) => cmp_f64(a.instant, b.instant, SortDir::Asc),
                (_, SortDir::Asc, LoopSort::Gold) => cmp_opt_f64(a_gold, b_gold, SortDir::Asc),
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    indices
}

fn loops_figure_snapshot(board: &LoopsBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(board.loops.len() * 5);
    for row in &board.loops {
        map.insert(
            figure_key(&row.id, "held"),
            format!("{}/{}h", row.held, row.hours),
        );
        map.insert(figure_key(&row.id, "entry"), format_amount(row.entry));
        map.insert(
            figure_key(&row.id, "instant"),
            format_signed_percent(row.instant),
        );
        map.insert(
            figure_key(&row.id, "p10k"),
            row.gold
                .profit_per_10k_gold
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&row.id, "profit"),
            row.profit.map_or_else(String::new, format_signed),
        );
    }
    map
}

/// Arbitrage Loops board view.
#[component]
pub fn LoopsView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    initial_budget: Option<String>,
    initial_gold: Option<String>,
    close_detail_seq: u64,
    on_budget_change: EventHandler<(Game, Option<String>)>,
    on_gold_change: EventHandler<(Game, Option<String>)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Loops, game)));

    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut sort = use_signal(|| match init_saved.sort {
        Some(1) => LoopSort::Instant,
        Some(2) => LoopSort::Gold,
        _ => LoopSort::Profit,
    });
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut max_legs = use_signal(|| init_saved.option_num);
    let mut budget = use_budget_state(game, initial_budget.as_deref(), on_budget_change);
    let mut gold = use_gold_budget_state(game, initial_gold.as_deref(), on_gold_change);
    let mut visible_limit = use_signal(|| LOOPS_PAGE_SIZE);
    let mut selected_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<LoopsBoard>>::None);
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
    let mut last_close = use_signal(|| close_detail_seq);
    let mut last_game = use_signal(|| game);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Loops,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                sort: Some(match sort() {
                    LoopSort::Profit => 0,
                    LoopSort::Instant => 1,
                    LoopSort::Gold => 2,
                }),
                option_num: max_legs(),
                selected: selected_id(),
                ..SavedViewState::default()
            },
        );
    }));

    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            last_game.set(cur_game);
            selected_id.set(None);
        }
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_id.set(None);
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
                refetching_in_place.set(false);
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Loops);
            }

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            let prev_league_scope = last_league_scope.peek().clone();
            let same_league = prev_league_scope == league_scope;
            if !same_league {
                last_league_scope.set(league_scope.clone());
            }
            if !same_scope {
                last_scope.set(scope_now.clone());
                diff_tracker.write().reset();
                if scope_changed {
                    visible_limit.set(LOOPS_PAGE_SIZE);
                }
                if !same_league || board_state.peek().is_none() {
                    board_state.set(None);
                    refetching_in_place.set(false);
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
                    .loops(cur_game, &league_name, cur_budget, cur_gold, cur_sort)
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
                            loops_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        refetching_in_place.set(false);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load loops board");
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

    let filtered_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let leg_ceiling = effective_max_legs(Some(board));
        let leg_cap = active_leg_cap(max_legs(), leg_ceiling);
        let cur_sort = sort();
        let cur_sort_dir = sort_dir();
        let indices: Vec<usize> = board
            .loops
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                if let Some(cap) = leg_cap
                    && row.legs.len() > cap
                {
                    return false;
                }
                loop_matches_query(row, &needle)
            })
            .map(|(idx, _)| idx)
            .collect();
        Arc::from(sort_loop_indices(
            &board.loops,
            indices,
            cur_sort,
            cur_sort_dir,
        ))
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let leg_ceiling = effective_max_legs(snap.as_deref());
    let leg_cap = active_leg_cap(max_legs(), leg_ceiling);
    let selected_leg_cap = leg_cap.unwrap_or(leg_ceiling);
    let cur_sort = sort();
    let cur_sort_dir = sort_dir();
    let filtered_indices = filtered_indices_memo();

    let visible_count = filtered_indices.len().min(visible_limit());
    let remaining_count = filtered_indices.len().saturating_sub(visible_count);
    let first_gold_idx = snap.as_ref().and_then(|board| {
        filtered_indices[..visible_count]
            .iter()
            .position(|&src_idx| board.loops[src_idx].gold_capped_out)
    });
    let view_key = format!("{cur_sort:?}|{cur_sort_dir:?}|{needle}|{leg_cap:?}|0..{visible_count}");
    use_effect(use_reactive(&view_key, move |vk| {
        if *latest_view_key.peek() != vk {
            latest_view_key.set(vk.clone());
        }
        if diff_tracker.peek().needs_view_sync(&vk) {
            diff_tracker.write().sync_view(&vk);
        }
    }));
    let diff_snap = diff_tracker.read();
    let dim_cls = if refetching_in_place() {
        "refetch-dim"
    } else {
        ""
    };

    let open_row = selected_id().and_then(|id| {
        snap.as_ref()
            .and_then(|b| b.loops.iter().find(|r| r.id == id).cloned())
    });
    let present_row = use_presence_value(open_row, DEFAULT_EXIT_MS);
    let pane_cls = if present_row.is_some() {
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
                        "Loops"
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
                        id: "loops-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter items in loop…".to_owned(),
                        aria_label: "Filter loops".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            visible_limit.set(LOOPS_PAGE_SIZE);
                        },
                        onclear: move |()| {
                            search.clear();
                            visible_limit.set(LOOPS_PAGE_SIZE);
                        },
                    }

                    // Budget in Divine Orbs
                    BudgetWell {
                        id: "loops-budget".to_owned(),
                        state: budget,
                    }

                    GoldBudgetWell {
                        id: "loops-gold".to_owned(),
                        state: gold,
                    }

                    // Max legs filter aligned with MAX_LEGS (and any larger board count)
                    div { class: "flex items-center gap-2",
                        span { class: "label-sc", "Legs" }
                        div { class: "seg", role: "group", aria_label: "Maximum legs",
                            for n in 2..=leg_ceiling {
                                {
                                    let active = selected_leg_cap == n;
                                    let opt = (n < leg_ceiling).then_some(n);
                                    let lbl = format!("≤{n}");
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "seg-btn nums",
                                            aria_pressed: active.to_string(),
                                            onclick: move |_| {
                                                max_legs.set(opt);
                                                visible_limit.set(LOOPS_PAGE_SIZE);
                                            },
                                            "{lbl}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                BudgetErrorStrip {
                    id: "loops-budget".to_owned(),
                    state: budget,
                }
                GoldBudgetErrorStrip {
                    id: "loops-gold".to_owned(),
                    state: gold,
                }

                // Content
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

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Loops.".to_owned()),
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
                        title: "Could not load Loops".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if filtered_indices.is_empty() {
                    if !needle.is_empty()
                        || leg_cap.is_some()
                        || budget.applied().is_some()
                        || gold.applied().is_some()
                    {
                        EmptyState {
                            title: "No arbitrage loops match".to_owned(),
                            note: None,
                            if !needle.is_empty() || leg_cap.is_some() {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| {
                                        search.clear();
                                        max_legs.set(None);
                                    },
                                    "Clear filters"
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
                            title: "No arbitrage loop data for this league yet".to_owned(),
                            note: None,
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
                        class: "board-card short-vp-board board-enter refetch-dim-wrap {dim_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                        aria_busy: refetching_in_place().to_string(),
                        table {
                            class: "board board-path-fluid",
                            aria_rowcount: (filtered_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    th { scope: "col", "Path" }
                                    th { scope: "col", class: "board-detail text-right", "Held" }
                                    th { scope: "col", class: "board-detail text-right", "Entry" }
                                    SortableColHead {
                                        label: "Instant".to_owned(),
                                        active: cur_sort == LoopSort::Instant,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                LoopSort::Instant,
                                                SortDir::Desc,
                                            );
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            visible_limit.set(LOOPS_PAGE_SIZE);
                                        },
                                    }
                                    SortableColHead {
                                        label: "Profit / 10k Gold".to_owned(),
                                        active: cur_sort == LoopSort::Gold,
                                        sort_dir: cur_sort_dir,
                                        tip: market_jargon_tip("Profit / 10k Gold").map(str::to_owned),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                LoopSort::Gold,
                                                SortDir::Desc,
                                            );
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            visible_limit.set(LOOPS_PAGE_SIZE);
                                        },
                                    }
                                    SortableColHead {
                                        label: "Profit".to_owned(),
                                        active: cur_sort == LoopSort::Profit,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                LoopSort::Profit,
                                                SortDir::Desc,
                                            );
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            visible_limit.set(LOOPS_PAGE_SIZE);
                                        },
                                    }
                                }
                            }
                            tbody {
                                if let Some(board) = snap.as_ref() {
                                    for (row_idx, &src_idx) in filtered_indices[..visible_count].iter().enumerate() {
                                        {
                                            let row = &board.loops[src_idx];
                                            let id = row.id.clone();
                                            let id_key = row.id.clone();
                                            let is_open = selected_id().as_deref() == Some(id.as_str());
                                            let path_seq = loop_path_sequence(row, client.as_ref());
                                            let is_muted = row.gold_capped_out || row.profit.is_none_or(|p| p <= 0.0);
                                            let held_tint = diff_snap.tint_class(&view_key, &figure_key(&id, "held"));
                                            let entry_gen = diff_snap.gen_for(&view_key, &figure_key(&id, "entry"));
                                            let instant_gen = diff_snap.gen_for(&view_key, &figure_key(&id, "instant"));
                                            let p10k_gen = diff_snap.gen_for(&view_key, &figure_key(&id, "p10k"));
                                            let profit_gen = diff_snap.gen_for(&view_key, &figure_key(&id, "profit"));

                                            rsx! {
                                                tr {
                                                    id: "loops-row-{row_idx}",
                                                    key: "{id}",
                                                    tabindex: "0",
                                                    aria_rowindex: (row_idx + 2).to_string(),
                                                    aria_current: is_open.then_some("true"),
                                                    "data-lit": is_open.to_string(),
                                                    "data-muted": is_muted.to_string(),
                                                    onclick: move |_| {
                                                        if selected_id().as_deref() == Some(id.as_str()) {
                                                            selected_id.set(None);
                                                        } else {
                                                            selected_id.set(Some(id.clone()));
                                                        }
                                                    },
                                                    onkeydown: move |ev| match handle_board_row_keydown(
                                                        &ev,
                                                        row_idx,
                                                        visible_count,
                                                        "loops-row",
                                                    ) {
                                                        Some(BoardRowAction::Activate) => {
                                                            if selected_id().as_deref() == Some(id_key.as_str()) {
                                                                selected_id.set(None);
                                                            } else {
                                                                selected_id.set(Some(id_key.clone()));
                                                            }
                                                        }
                                                        Some(BoardRowAction::Close) => selected_id.set(None),
                                                        None => {}
                                                    },
                                                td {
                                                    PathChain {
                                                        sequence: path_seq,
                                                        is_loop_style: true,
                                                        span { class: "tag nums shrink-0", "{row.legs.len()} legs" }
                                                        if row.gold_capped_out {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Gold".to_owned(),
                                                                    detail: "Exceeds active gold budget.".to_owned(),
                                                                    focusable: first_gold_idx == Some(row_idx),
                                                                }
                                                            }
                                                        }
                                                        if row.is_new {
                                                            span { class: "text-xs text-new shrink-0", "new" }
                                                        }
                                                    }
                                                }
                                                td { class: "board-detail nums text-right text-sm text-muted",
                                                    span { class: "{held_tint}", "{row.held}/{row.hours}h" }
                                                }
                                                td { class: "board-detail text-right",
                                                    PriceFigure { value: row.entry, unit: "div".to_owned(), change_gen: entry_gen, muted: is_muted }
                                                }
                                                td { class: "text-right",
                                                    SignedPercent { ratio: row.instant, change_gen: instant_gen, muted: is_muted }
                                                }
                                                td { class: "text-right",
                                                    if let Some(p10k) = row.gold.profit_per_10k_gold {
                                                        SignedFigure { value: p10k, unit: "div".to_owned(), change_gen: p10k_gen, muted: is_muted }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    if let Some(p) = row.profit {
                                                        SignedFigure { value: p, unit: "div".to_owned(), change_gen: profit_gen, muted: is_muted }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                }
                            }
                        }
                        if remaining_count > 0 {
                            div { class: "flex items-center justify-center border-t border-line py-2.5",
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        let next = visible_limit.peek().saturating_add(LOOPS_PAGE_SIZE);
                                        visible_limit.set(next);
                                    },
                                    "Show more ({remaining_count} remaining)"
                                }
                            }
                        }
                    }
                }
            }

            if let Some((row, pane_phase)) = present_row {
                LoopDetailPane {
                    row,
                    client: client.clone(),
                    phase: Some(pane_phase),
                    on_navigate,
                    onclose: move |()| selected_id.set(None),
                }
            }
        }
    }
}

#[component]
fn LoopDetailPane(
    row: LoopRow,
    client: Option<ApiClient>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let stats = vec![
        WindowStat {
            label: "Legs".to_owned(),
            value: row.legs.len().to_string(),
        },
        WindowStat {
            label: "Instant".to_owned(),
            value: format_signed_percent(row.instant),
        },
        WindowStat {
            label: "Held".to_owned(),
            value: format!("{}/{}h", row.held, row.hours),
        },
    ];

    rsx! {
        DetailPane {
            title: loop_path_summary(&row),
            swap_key: Some(row.id.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "rule-taper" }
                }

                if let Some(profit) = row.profit {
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
                            value: profit,
                            unit: "div".to_owned(),
                            size: FigureSize::Glance,
                            muted: profit <= 0.0,
                        }
                    }
                }

                ol { class: "space-y-2",
                    for (idx, leg) in row.legs.iter().enumerate() {
                        {
                            let step_cls = match leg.kind {
                                LoopLegKind::Buy => "step-buy",
                                LoopLegKind::Sell | LoopLegKind::TradeSite => "step-sell",
                                LoopLegKind::TurnIn | LoopLegKind::Unknown => "step-neutral",
                            };
                            let action = match leg.kind {
                                LoopLegKind::Buy => ("Buy", "text-buy"),
                                LoopLegKind::Sell => ("Sell", "text-sell"),
                                LoopLegKind::TurnIn => ("Turn in", "text-label"),
                                LoopLegKind::TradeSite => ("Trade", "text-sell"),
                                LoopLegKind::Unknown => ("Step", "text-label"),
                            };
                            let in_qty = row.run.as_ref().and_then(|r| r.amounts.get(idx).copied());
                            let out_qty = row.run.as_ref().and_then(|r| r.amounts.get(idx + 1).copied());
                            let market_id = leg.market.as_ref().map(|m| m.id);
                            let (from_icon_file, to_icon_file) = loop_leg_icons(leg);
                            let from_icon = from_icon_file
                                .and_then(|f| client.as_ref().map(|api| api.icon_url(f)));
                            let to_icon = to_icon_file
                                .and_then(|f| client.as_ref().map(|api| api.icon_url(f)));
                            let from_name = display_hop_name(&leg.from_name);
                            let to_name = display_hop_name(&leg.to_name);

                            rsx! {
                                li { class: "{step_cls} space-y-1.5 px-3 py-2.5",
                                    div { class: "flex items-center justify-between gap-2",
                                        div { class: "flex items-center gap-1.5 min-w-0",
                                            span { class: "nums text-xs font-medium {action.1}", "{idx + 1}" }
                                            span { class: "label-sc {action.1}", "{action.0}" }
                                        }
                                        if let Some(mid) = market_id {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm shrink-0",
                                                onclick: move |_| on_navigate.call(MarketNavTarget {
                                                    tool: ToolId::Exchange,
                                                    market_id: Some(mid),
                                                }),
                                                "Chart"
                                                Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                            }
                                        }
                                    }
                                    LegItemPair {
                                        from_name,
                                        from_full: leg.from_name.clone(),
                                        from_icon,
                                        to_name,
                                        to_full: leg.to_name.clone(),
                                        to_icon,
                                    }
                                    if let (Some(q_in), Some(q_out)) = (in_qty, out_qty) {
                                        div { class: "nums text-xs text-muted",
                                            "{format_int(q_in)} → {format_int(q_out)}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Figures" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "Min Entry" }
                        dd { PriceFigure { value: row.entry, unit: "div".to_owned(), size: FigureSize::Base } }
                    }
                    if let Some(run) = &row.run {
                        div {
                            dt { class: "label-sc", "Discrete Gain" }
                            dd {
                                SignedPercent {
                                    ratio: run.gain,
                                    size: FigureSize::Base,
                                    muted: row.profit.is_none_or(|p| p <= 0.0),
                                }
                            }
                        }
                    }
                    if let Some(t) = row.turnover {
                        div {
                            dt { class: "label-sc", "Bottleneck 24h Vol" }
                            dd { PriceFigure { value: t, unit: "div".to_owned(), size: FigureSize::Base } }
                        }
                    }
                    if let Some(l) = row.listed {
                        div {
                            dt { class: "label-sc", "Bottleneck Listed" }
                            dd { PriceFigure { value: l, unit: "div".to_owned(), size: FigureSize::Base } }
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
                                dd {
                                    SignedFigure {
                                        value: p10k,
                                        unit: "div".to_owned(),
                                        size: FigureSize::Base,
                                        muted: row.profit.is_none_or(|p| p <= 0.0),
                                    }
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
    use std::collections::HashMap;

    use avarum_core::loops::{LegRates, LoopLeg};
    use avarum_core::quotes::GoldCost;

    use super::*;

    fn mk_leg(from: &str, to: &str) -> LoopLeg {
        LoopLeg {
            kind: LoopLegKind::Buy,
            from: from.to_owned(),
            to: to.to_owned(),
            from_name: from.to_owned(),
            to_name: to.to_owned(),
            market: None,
            latest: LegRates {
                best: 1.0,
                worst: 1.0,
            },
            day: LegRates {
                best: 1.0,
                worst: 1.0,
            },
            turnover: None,
            listed: None,
            history: HashMap::new(),
            at: None,
            stack: 1,
            count: 1,
            listings: None,
            receive_gold_fee: None,
        }
    }

    fn mk_row(
        id: &str,
        leg_count: usize,
        instant: f64,
        profit: Option<f64>,
        p10k: Option<f64>,
        gold_capped_out: bool,
    ) -> LoopRow {
        let legs = (0..leg_count)
            .map(|i| mk_leg(&format!("n{i}"), &format!("n{}", (i + 1) % leg_count)))
            .collect();
        LoopRow {
            id: id.to_owned(),
            legs,
            instant,
            conversion: 1.0 + instant,
            start_worth: 1.0,
            turnover: None,
            listed: None,
            entry: 1.0,
            run: None,
            profit,
            gold: GoldCost {
                gold: Some(10_000),
                profit_per_10k_gold: p10k,
            },
            gold_capped_out,
            hours: 24,
            held: 12,
            is_new: false,
        }
    }

    #[test]
    fn leg_filter_ceiling_aligns_with_max_legs_and_larger_boards() {
        assert_eq!(effective_max_legs(None), MAX_LEGS);
        assert_eq!(active_leg_cap(Some(MAX_LEGS), MAX_LEGS), None);
        assert_eq!(active_leg_cap(Some(4), MAX_LEGS), Some(4));

        let board = LoopsBoard {
            newest_hour: None,
            divine_worth: None,
            loops: vec![mk_row("six", 6, 0.05, Some(1.0), Some(1.0), false)],
        };
        assert_eq!(effective_max_legs(Some(&board)), 6);
        assert_eq!(active_leg_cap(Some(5), 6), Some(5));
        assert_eq!(active_leg_cap(Some(6), 6), None);
    }

    #[test]
    fn sort_loop_indices_orders_profit_instant_and_gold_bidirectionally() {
        let rows = vec![
            mk_row("low", 2, 0.12, Some(1.0), Some(0.5), false),
            mk_row("high", 3, 0.04, Some(5.0), Some(0.2), false),
            mk_row("gold", 5, 0.08, Some(2.0), Some(4.0), false),
            mk_row("capped", 2, 0.50, Some(9.0), Some(9.0), true),
        ];
        let all = vec![0, 1, 2, 3];

        assert_eq!(
            sort_loop_indices(&rows, all.clone(), LoopSort::Profit, SortDir::Desc),
            vec![1, 2, 0, 3]
        );
        assert_eq!(
            sort_loop_indices(&rows, all.clone(), LoopSort::Profit, SortDir::Asc),
            vec![0, 2, 1, 3]
        );
        assert_eq!(
            sort_loop_indices(&rows, all.clone(), LoopSort::Instant, SortDir::Desc),
            vec![0, 2, 1, 3]
        );
        assert_eq!(
            sort_loop_indices(&rows, all.clone(), LoopSort::Instant, SortDir::Asc),
            vec![1, 2, 0, 3]
        );
        assert_eq!(
            sort_loop_indices(&rows, all.clone(), LoopSort::Gold, SortDir::Desc),
            vec![2, 0, 1, 3]
        );
        assert_eq!(
            sort_loop_indices(&rows, all, LoopSort::Gold, SortDir::Asc),
            vec![1, 0, 2, 3]
        );
    }
}

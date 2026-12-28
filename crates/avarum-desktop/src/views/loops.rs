//! Multi-leg instant Currency Exchange arbitrage loops board view.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::loops::{LoopLegKind, LoopRow, LoopSort, LoopsBoard};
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
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, BudgetErrorStrip, BudgetWell, DEFAULT_EXIT_MS, DetailPane,
    EmptyState, FigureSize, FreshnessNote, GoldBudgetErrorStrip, GoldBudgetWell,
    LeagueUnavailableState, PresencePhase, PriceFigure, SEARCH_DEBOUNCE_MS, SignedFigure,
    SignedPercent, SkeletonBoard, SortDir, SortableColHead, Tip, WindowStat, cmp_f64, cmp_opt_f64,
    market_jargon_tip, next_sort_state, use_budget_state, use_debounced_query,
    use_gold_budget_state, use_presence_value, use_virtual_board,
};

fn loop_path_summary(row: &LoopRow) -> String {
    if row.legs.is_empty() {
        return row.id.clone();
    }
    let mut parts = Vec::with_capacity(row.legs.len() + 1);
    parts.push(row.legs[0].from_name.as_str());
    for leg in &row.legs {
        parts.push(leg.to_name.as_str());
    }
    parts.join(" → ")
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
    let vboard = use_virtual_board("loops-board");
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
                    vboard.reset();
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
        let leg_cap = max_legs();
        let cur_sort = sort();
        let cur_sort_dir = sort_dir();
        let mut indices: Vec<usize> = board
            .loops
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                if let Some(cap) = leg_cap
                    && row.legs.len() > cap
                {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                loop_path_summary(row)
                    .to_ascii_lowercase()
                    .contains(&needle)
            })
            .map(|(idx, _)| idx)
            .collect();
        if cur_sort_dir == SortDir::Asc {
            indices.sort_by(|&ai, &bi| {
                let a = &board.loops[ai];
                let b = &board.loops[bi];
                let tier = |r: &LoopRow| {
                    if r.gold_capped_out {
                        return 2u8;
                    }
                    match r.profit {
                        Some(p) if p > 0.0 => 0u8,
                        Some(_) => 1u8,
                        None => 2u8,
                    }
                };
                tier(a)
                    .cmp(&tier(b))
                    .then_with(|| match cur_sort {
                        LoopSort::Profit => cmp_opt_f64(a.profit, b.profit, SortDir::Asc),
                        LoopSort::Instant => cmp_f64(a.instant, b.instant, SortDir::Asc),
                        LoopSort::Gold => cmp_opt_f64(
                            a.gold.profit_per_10k_gold,
                            b.gold.profit_per_10k_gold,
                            SortDir::Asc,
                        ),
                    })
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        Arc::from(indices)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let leg_cap = max_legs();
    let cur_sort = sort();
    let cur_sort_dir = sort_dir();
    let filtered_indices = filtered_indices_memo();

    let vwin = vboard.window(filtered_indices.len());
    let first_gold_idx = snap.as_ref().and_then(|board| {
        filtered_indices[vwin.start..vwin.end]
            .iter()
            .position(|&src_idx| board.loops[src_idx].gold_capped_out)
            .map(|i| vwin.start + i)
    });
    let view_key = format!(
        "{cur_sort:?}|{cur_sort_dir:?}|{needle}|{leg_cap:?}|{}..{}",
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
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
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

                    // Max legs filter
                    div { class: "flex items-center gap-2",
                        span { class: "label-sc", "Legs" }
                        div { class: "seg", role: "group", aria_label: "Maximum legs",
                            for opt in [None, Some(2usize), Some(3), Some(4)] {
                                {
                                    let active = max_legs() == opt;
                                    let lbl = opt.map_or_else(|| "Any".to_owned(), |n| format!("≤{n}"));
                                    rsx! {
                                        button {
                                            r#type: "button",
                                            class: "seg-btn nums",
                                            aria_pressed: active.to_string(),
                                            onclick: move |_| {
                                                max_legs.set(opt);
                                                vboard.reset();
                                            },
                                            "{lbl}"
                                        }
                                    }
                                }
                            }
                        }
                    }

                    div { class: "seg seg-wrap", role: "group", aria_label: "Sort loops",
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (cur_sort == LoopSort::Profit).to_string(),
                            onclick: move |_| {
                                sort.set(LoopSort::Profit);
                                sort_dir.set(SortDir::Desc);
                                vboard.reset();
                            },
                            "Profit"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (cur_sort == LoopSort::Instant).to_string(),
                            onclick: move |_| {
                                sort.set(LoopSort::Instant);
                                sort_dir.set(SortDir::Desc);
                                vboard.reset();
                            },
                            "Instant %"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (cur_sort == LoopSort::Gold).to_string(),
                            onclick: move |_| {
                                sort.set(LoopSort::Gold);
                                sort_dir.set(SortDir::Desc);
                                vboard.reset();
                            },
                            "Profit / 10k Gold"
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
                        || max_legs().is_some()
                        || budget.applied().is_some()
                        || gold.applied().is_some()
                    {
                        EmptyState {
                            title: "No arbitrage loops match".to_owned(),
                            note: None,
                            if !needle.is_empty() || max_legs().is_some() {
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
                        class: "board-card short-vp-board board-enter refetch-dim-wrap {dim_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                        aria_busy: refetching_in_place().to_string(),
                        "data-vboard": vboard.id(),
                        onmounted: move |_| vboard.measure(),
                        table {
                            class: "board",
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
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Profit / 10k Gold".to_owned(),
                                        active: cur_sort == LoopSort::Gold,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort != LoopSort::Gold,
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
                                            vboard.reset();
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
                                    for (offset, &src_idx) in filtered_indices[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let row = &board.loops[src_idx];
                                            let row_idx = vwin.start + offset;
                                            let total_len = filtered_indices.len();
                                        let id = row.id.clone();
                                        let id_key = row.id.clone();
                                        let is_open = selected_id().as_deref() == Some(id.as_str());
                                        let path = loop_path_summary(row);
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
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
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
                                                td { class: "max-w-[380px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        span { class: "row-primary truncate", title: "{path}", "{path}" }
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
                                                td { class: if cur_sort == LoopSort::Gold { "text-right" } else { "board-detail text-right" },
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
                                if vwin.bottom_spacer_px > 0 {
                                    BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                                }
                            }
                        }
                    }
                }
            }

            if let Some((row, pane_phase)) = present_row {
                LoopDetailPane {
                    row,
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

                            rsx! {
                                li { class: "{step_cls} flex items-center justify-between gap-2 px-3 py-2.5",
                                    div { class: "min-w-0 space-y-0.5",
                                        div { class: "flex items-center gap-2",
                                            span { class: "nums text-xs font-medium {action.1}", "{idx + 1}" }
                                            span { class: "label-sc {action.1}", "{action.0}" }
                                            span { class: "truncate text-sm text-value",
                                                "{leg.from_name} → {leg.to_name}"
                                            }
                                        }
                                        if let (Some(q_in), Some(q_out)) = (in_qty, out_qty) {
                                            div { class: "nums text-xs text-muted",
                                                "{format_int(q_in)} → {format_int(q_out)}"
                                            }
                                        }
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

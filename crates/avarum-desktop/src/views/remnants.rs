//! PoE 2 Expedition Remnant / Runeshape recipes board with category, slot,
//! rune/reward search, liquidity, and pool filters.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::remnants::{RemnantRecipeRow, RemnantRecipeValuation, RemnantsBoard};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    format_amount, format_clean_amount, format_signed_int, format_timestamp_freshness,
};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::price_check_parts::format_dual_price_parts;
use crate::ui::primitives::{
    AlternateLeagueButton, BOARD_TALL_ROW_HEIGHT_PX, BoardErrorState, BoardRefreshErrorBanner,
    BoardRowAction, BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState,
    FigureSize, FreshnessNote, ItemIcon, LeagueUnavailableState, PriceFigure, SEARCH_DEBOUNCE_MS,
    SkeletonBoard, SortDir, SortableColHead, SwitchToggle, WindowStat, cmp_opt_f64, cmp_str_ci,
    next_sort_state, use_debounced_query, use_presence_value, use_virtual_board_with_row_height,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum RemnantsSortCol {
    Reward,
    Slots,
    Runes,
    Category,
    #[default]
    Value,
}

impl RemnantsSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Reward | Self::Runes | Self::Category => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

fn remnant_value_base(row: &RemnantRecipeRow) -> Option<f64> {
    match row.valuation {
        RemnantRecipeValuation::Priced { total_base, .. } => Some(total_base),
        RemnantRecipeValuation::UnpricedPool { .. } => None,
    }
}

fn remnant_is_thin(row: &RemnantRecipeRow) -> bool {
    match row.valuation {
        RemnantRecipeValuation::Priced { thin, .. } => thin,
        RemnantRecipeValuation::UnpricedPool { .. } => true,
    }
}

fn top_pick_recipe_id_by_indices(
    recipes: &[RemnantRecipeRow],
    indices: &[usize],
) -> Option<String> {
    indices
        .iter()
        .filter_map(|&idx| recipes.get(idx))
        .filter_map(|r| match r.valuation {
            RemnantRecipeValuation::Priced {
                thin: false,
                total_base,
                ..
            } if total_base.is_finite() => Some((&r.recipe_id, total_base)),
            _ => None,
        })
        .max_by(|(id_a, val_a), (id_b, val_b)| val_a.total_cmp(val_b).then_with(|| id_b.cmp(id_a)))
        .map(|(id, _)| id.clone())
}

#[cfg(test)]
fn top_pick_recipe_id(recipes: &[RemnantRecipeRow]) -> Option<String> {
    let indices: Vec<usize> = (0..recipes.len()).collect();
    top_pick_recipe_id_by_indices(recipes, &indices)
}

fn remnants_figure_snapshot(board: &RemnantsBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(board.recipes.len());
    for row in &board.recipes {
        if let RemnantRecipeValuation::Priced {
            total_base,
            total_divine,
            ..
        } = &row.valuation
        {
            let (_, primary_unit, _) =
                format_dual_price_parts(*total_base, &board.base_unit, board.divine_rate);
            let primary_val = if primary_unit == "div" {
                total_divine.unwrap_or(*total_base)
            } else {
                *total_base
            };
            map.insert(
                figure_key(&row.recipe_id, "value"),
                format!("{} {primary_unit}", format_amount(primary_val)),
            );
        }
    }
    map
}

#[derive(Clone, Copy)]
struct RemnantsQuery<'a> {
    category: Option<&'a str>,
    slot_count: Option<u8>,
    include_thin: bool,
    include_pools: bool,
    needle: &'a str,
    sort_col: RemnantsSortCol,
    sort_dir: SortDir,
}

fn filter_and_sort_remnant_indices(
    recipes: &[RemnantRecipeRow],
    query: RemnantsQuery<'_>,
) -> Vec<usize> {
    let RemnantsQuery {
        category,
        slot_count,
        include_thin,
        include_pools,
        needle,
        sort_col,
        sort_dir,
    } = query;
    let q = needle.trim().to_ascii_lowercase();
    let mut indices: Vec<usize> = recipes
        .iter()
        .enumerate()
        .filter(|(_, r)| category.is_none_or(|c| r.category.eq_ignore_ascii_case(c)))
        .filter(|(_, r)| slot_count.is_none_or(|s| r.rune_count == s))
        .filter(|(_, r)| match &r.valuation {
            RemnantRecipeValuation::Priced { thin, .. } => include_thin || !thin,
            RemnantRecipeValuation::UnpricedPool { .. } => include_pools,
        })
        .filter(|(_, r)| {
            q.is_empty()
                || r.reward_name.to_ascii_lowercase().contains(&q)
                || r.category.to_ascii_lowercase().contains(&q)
                || r.runes
                    .iter()
                    .any(|rn| rn.to_ascii_lowercase().contains(&q))
        })
        .map(|(idx, _)| idx)
        .collect();
    if !(sort_col == RemnantsSortCol::Value && sort_dir == SortDir::Desc) {
        indices.sort_by(|&ai, &bi| {
            let a = &recipes[ai];
            let b = &recipes[bi];
            let ord = match sort_col {
                RemnantsSortCol::Reward => cmp_str_ci(&a.reward_name, &b.reward_name, sort_dir),
                RemnantsSortCol::Slots => sort_dir.apply(a.rune_count.cmp(&b.rune_count)),
                RemnantsSortCol::Runes => {
                    cmp_str_ci(&a.runes.join(" "), &b.runes.join(" "), sort_dir)
                }
                RemnantsSortCol::Category => cmp_str_ci(&a.category, &b.category, sort_dir),
                RemnantsSortCol::Value => {
                    remnant_is_thin(a).cmp(&remnant_is_thin(b)).then_with(|| {
                        cmp_opt_f64(remnant_value_base(a), remnant_value_base(b), sort_dir)
                    })
                }
            };
            ord.then_with(|| {
                cmp_opt_f64(remnant_value_base(a), remnant_value_base(b), SortDir::Desc)
            })
            .then_with(|| a.recipe_id.cmp(&b.recipe_id))
        });
    }
    indices
}

/// Pure filter helper applied to [`RemnantsBoard::recipes`] for testing and rendering.
#[cfg(test)]
#[must_use]
pub fn filter_remnant_rows(
    recipes: &[RemnantRecipeRow],
    category: Option<&str>,
    slot_count: Option<u8>,
    include_thin: bool,
    include_pools: bool,
    needle: &str,
) -> Vec<RemnantRecipeRow> {
    filter_and_sort_remnant_indices(
        recipes,
        RemnantsQuery {
            category,
            slot_count,
            include_thin,
            include_pools,
            needle,
            sort_col: RemnantsSortCol::Value,
            sort_dir: SortDir::Desc,
        },
    )
    .into_iter()
    .map(|idx| recipes[idx].clone())
    .collect()
}

/// PoE 2 Expedition Remnant / Runeshape recipes board view.
#[allow(clippy::too_many_lines)]
#[component]
pub fn RemnantsView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    close_detail_seq: u64,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Remnants, game)));

    let mut category_filter = use_signal(|| init_saved.tags_a.first().cloned());
    let mut slot_filter = use_signal(|| init_saved.sub_mode);
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut include_pools = use_signal(|| init_saved.mode.is_none_or(|m| m != 0));
    let mut sort_col = use_signal(|| RemnantsSortCol::Value);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let vboard = use_virtual_board_with_row_height("remnants-board", BOARD_TALL_ROW_HEIGHT_PX);
    let mut selected_recipe_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<RemnantsBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut last_close = use_signal(|| close_detail_seq);
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Remnants,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(u8::from(include_pools())),
                sub_mode: slot_filter(),
                flag: Some(include_thin()),
                tags_a: category_filter().into_iter().collect(),
                selected: selected_recipe_id(),
                ..SavedViewState::default()
            },
        );
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_recipe_id.set(None);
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

            if cur_game != Game::Poe2 {
                last_scope.set(String::new());
                diff_tracker.write().reset();
                board_state.set(None);
                selected_recipe_id.set(None);
                loading.set(false);
                error_msg.set(None);
                return;
            }

            let is_manual = manual != *last_manual.peek();
            if is_manual {
                last_manual.set(manual);
            }

            let (Some(c), Some(lg)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                board_state.set(None);
                loading.set(false);
                error_msg.set(None);
                return;
            };

            if should_reset_on_scope_change(last_scope.peek().as_str(), &scope_key) {
                diff_tracker.write().reset();
                board_state.set(None);
                selected_recipe_id.set(None);
                vboard.reset();
                error_msg.set(None);
            }
            let scope_now = scope_key.clone();
            last_scope.set(scope_now.clone());

            if is_manual {
                c.invalidate_board(BoardEventKind::Remnants);
            }
            error_msg.set(None);
            loading.set(true);
            let task = spawn(async move {
                match c.remnants(cur_game, &lg).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            remnants_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load remnants board");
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

    let recipes_memo: Memo<(Arc<[usize]>, Option<String>)> = use_memo(move || {
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return (Arc::from([]), None);
        };
        let active_cat = category_filter();
        let active_slots = slot_filter();
        let show_thin = include_thin();
        let show_pools = include_pools();
        let cur_search = search.committed_value();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let indices = filter_and_sort_remnant_indices(
            &board.recipes,
            RemnantsQuery {
                category: active_cat.as_deref(),
                slot_count: active_slots,
                include_thin: show_thin,
                include_pools: show_pools,
                needle: &cur_search,
                sort_col: cur_sort_col,
                sort_dir: cur_sort_dir,
            },
        );
        let top_id = top_pick_recipe_id_by_indices(&board.recipes, &indices);
        (Arc::from(indices), top_id)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_timestamp_freshness(b.market_updated_at, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let active_cat = category_filter();
    let active_slots = slot_filter();
    let show_thin = include_thin();
    let show_pools = include_pools();
    let cur_search = search.committed_value();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let (recipe_indices, top_pick_id) = recipes_memo();

    let categories: Vec<String> = snap
        .as_ref()
        .map_or_else(Vec::new, |b| b.categories.clone());
    let base_unit = snap
        .as_ref()
        .map_or_else(|| "ex".to_owned(), |b| b.base_unit.clone());
    let divine_rate = snap.as_ref().and_then(|b| b.divine_rate);

    let open_recipe = selected_recipe_id().and_then(|id| {
        snap.as_ref()
            .and_then(|b| b.recipes.iter().find(|r| r.recipe_id == id).cloned())
    });
    let present_recipe = use_presence_value(open_recipe, DEFAULT_EXIT_MS);
    let pane_cls = if present_recipe.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let has_filters = !cur_search.trim().is_empty()
        || !show_thin
        || !show_pools
        || active_cat.is_some()
        || active_slots.is_some();

    let vwin = vboard.window(recipe_indices.len());
    let view_key = format!(
        "{}|{}|{cur_sort_col:?}|{cur_sort_dir:?}|{}|{}|{}|{}..{}",
        active_cat.as_deref().unwrap_or(""),
        active_slots.map_or_else(String::new, |s| s.to_string()),
        show_thin,
        show_pools,
        cur_search,
        vwin.start,
        vwin.end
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

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Remnants"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "Exchange + poe.ninja".to_owned() }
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

                // Toolbar: search, slot count selector, Thin & Pools toggles
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "remnants-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter reward or rune…".to_owned(),
                        aria_label: "Filter Remnant recipes by reward or rune".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    div { class: "relative w-30",
                        select {
                            class: "field field-select nums w-full",
                            aria_label: "Filter by rune slot count",
                            value: active_slots.map_or_else(String::new, |s| s.to_string()),
                            onchange: move |ev| {
                                let next = ev.value().parse::<u8>().ok().filter(|&s| (2..=10).contains(&s));
                                slot_filter.set(next);
                                vboard.reset();
                            },
                            option { value: "", "All slots" }
                            for slots in 2u8..=10u8 {
                                option { value: "{slots}", "{slots} slots" }
                            }
                        }
                        span { class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-faint",
                            Glyph { kind: GlyphKind::ChevronDown, size: 13 }
                        }
                    }

                    SwitchToggle {
                        label: "Thin".to_owned(),
                        checked: show_thin,
                        onchange: move |v| {
                            include_thin.set(v);
                            vboard.reset();
                        },
                    }

                    SwitchToggle {
                        label: "Pools".to_owned(),
                        checked: show_pools,
                        onchange: move |v| {
                            include_pools.set(v);
                            vboard.reset();
                        },
                    }
                }

                // Category filter pills
                if !categories.is_empty() {
                    div { class: "flex shrink-0 flex-wrap gap-1.5",
                        button {
                            r#type: "button",
                            class: "pill-toggle",
                            aria_pressed: active_cat.is_none().to_string(),
                            onclick: move |_| {
                                category_filter.set(None);
                                vboard.reset();
                            },
                            "All"
                        }
                        for cat in categories {
                            {
                                let active = active_cat.as_deref() == Some(cat.as_str());
                                let cat_click = cat.clone();
                                rsx! {
                                    button {
                                        key: "{cat}",
                                        r#type: "button",
                                        class: "pill-toggle",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            category_filter.set(Some(cat_click.clone()));
                                            vboard.reset();
                                        },
                                        "{cat}"
                                    }
                                }
                            }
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

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Configure your Avarum server URL and API token to load Remnants.".to_owned()),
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
                        title: Some("No active PoE 2 league".to_owned()),
                        on_retry: on_retry_leagues,
                        on_open_settings,
                    }
                } else if snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load Remnants".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if recipe_indices.is_empty() {
                    if has_filters {
                        EmptyState {
                            title: "No Remnant recipes match".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| {
                                    search.clear();
                                    category_filter.set(None);
                                    slot_filter.set(None);
                                    include_thin.set(true);
                                    include_pools.set(true);
                                    vboard.reset();
                                },
                                "Clear filters"
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No Remnant data for this league yet".to_owned(),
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
                        class: "board-card short-vp-board board-enter min-h-[200px] min-[1120px]:min-h-0 flex-1",
                        "data-vboard": vboard.id(),
                        "data-vboard-row-h": "48",
                        onmounted: move |_| vboard.measure(),
                        table {
                            class: "board",
                            aria_rowcount: (recipe_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Reward".to_owned(),
                                        active: cur_sort_col == RemnantsSortCol::Reward,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                RemnantsSortCol::Reward,
                                                RemnantsSortCol::Reward.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Slots".to_owned(),
                                        active: cur_sort_col == RemnantsSortCol::Slots,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != RemnantsSortCol::Slots,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                RemnantsSortCol::Slots,
                                                RemnantsSortCol::Slots.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Runes".to_owned(),
                                        active: cur_sort_col == RemnantsSortCol::Runes,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        detail_col: cur_sort_col != RemnantsSortCol::Runes,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                RemnantsSortCol::Runes,
                                                RemnantsSortCol::Runes.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Category".to_owned(),
                                        active: cur_sort_col == RemnantsSortCol::Category,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        detail_col: cur_sort_col != RemnantsSortCol::Category,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                RemnantsSortCol::Category,
                                                RemnantsSortCol::Category.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Value".to_owned(),
                                        active: cur_sort_col == RemnantsSortCol::Value,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                RemnantsSortCol::Value,
                                                RemnantsSortCol::Value.default_dir(),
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
                                    for (offset, &src_idx) in recipe_indices[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let row = &board.recipes[src_idx];
                                            let row_idx = vwin.start + offset;
                                            let total_len = recipe_indices.len();
                                        let id = row.recipe_id.clone();
                                        let id_key = row.recipe_id.clone();
                                        let is_open = selected_recipe_id().as_deref() == Some(id.as_str());
                                        let is_top_pick =
                                            top_pick_id.as_deref() == Some(row.recipe_id.as_str());
                                        let (row_muted, row_stale, icon_url) = match &row.valuation {
                                            RemnantRecipeValuation::Priced {
                                                thin,
                                                stale,
                                                icon_file,
                                                ..
                                            } => (
                                                *thin,
                                                is_stale || *stale,
                                                icon_file.as_deref().and_then(|f| {
                                                    client.as_ref().map(|c| c.icon_url(f))
                                                }),
                                            ),
                                            RemnantRecipeValuation::UnpricedPool { .. } => {
                                                (true, false, None)
                                            }
                                        };
                                        let runes_preview = row.runes.join(" · ");
                                        rsx! {
                                            tr {
                                                id: "remnants-row-{row_idx}",
                                                key: "{id}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": row_muted.to_string(),
                                                "data-stale": row_stale.to_string(),
                                                onclick: move |_| {
                                                    selected_recipe_id.set(if is_open { None } else { Some(id.clone()) });
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "remnants-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        selected_recipe_id.set(if is_open { None } else { Some(id_key.clone()) });
                                                    }
                                                    Some(BoardRowAction::Close) => selected_recipe_id.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[360px]",
                                                    div { class: "flex min-w-0 max-w-[360px] items-center gap-2",
                                                        if let Some(url) = icon_url {
                                                            ItemIcon {
                                                                src: url,
                                                                size: 20,
                                                                lazy: true,
                                                                class: "h-5 w-5".to_owned(),
                                                            }
                                                        }
                                                        if row.reward_count > 1 {
                                                            span { class: "tag-count",
                                                                "{row.reward_count}×"
                                                            }
                                                        }
                                                        span { class: "row-primary truncate", title: "{row.reward_name}",
                                                            "{row.reward_name}"
                                                        }
                                                        if is_top_pick {
                                                            span { class: "nums inline-flex shrink-0 items-center gap-0.5 text-xs font-medium text-profit",
                                                                Glyph { kind: GlyphKind::ArrowUp, size: 11 }
                                                                span { "Best" }
                                                            }
                                                        }
                                                        match &row.valuation {
                                                            RemnantRecipeValuation::Priced {
                                                                thin,
                                                                stale,
                                                                from_exchange_bid,
                                                                ..
                                                            } => rsx! {
                                                                if *thin {
                                                                    span {
                                                                        class: "tag tag-warn",
                                                                        title: "Thin market liquidity (< 5 listings or < 1 div 24h turnover).",
                                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                        "Thin"
                                                                    }
                                                                }
                                                                if *stale {
                                                                    span {
                                                                        class: "tag",
                                                                        title: "Stale market quote.",
                                                                        Glyph { kind: GlyphKind::Clock, size: 11 }
                                                                        "Stale"
                                                                    }
                                                                }
                                                                if !*from_exchange_bid {
                                                                    span { class: "tag", "Ninja" }
                                                                }
                                                            },
                                                            RemnantRecipeValuation::UnpricedPool {
                                                                is_random_pool,
                                                            } => rsx! {
                                                                span { class: "tag",
                                                                    if *is_random_pool { "Pool" } else { "Unpriced" }
                                                                }
                                                            },
                                                        }
                                                    }
                                                }
                                                td {
                                                    class: if cur_sort_col == RemnantsSortCol::Slots {
                                                        "nums text-right text-sm text-muted"
                                                    } else {
                                                        "board-detail nums text-right text-sm text-muted"
                                                    },
                                                    "{row.rune_count}"
                                                }
                                                td {
                                                    class: if cur_sort_col == RemnantsSortCol::Runes {
                                                        "text-xs text-muted"
                                                    } else {
                                                        "board-detail text-xs text-muted"
                                                    },
                                                    div { class: "max-w-[260px] truncate", title: "{runes_preview}",
                                                        "{runes_preview}"
                                                    }
                                                }
                                                td { class: if cur_sort_col == RemnantsSortCol::Category { "" } else { "board-detail" },
                                                    span { class: "tag", "{row.category}" }
                                                }
                                                td { class: "text-right",
                                                    match &row.valuation {
                                                        RemnantRecipeValuation::Priced {
                                                            total_base,
                                                            total_divine,
                                                            thin,
                                                            ..
                                                        } => {
                                                            let (_, primary_unit, sec) =
                                                                format_dual_price_parts(
                                                                    *total_base,
                                                                    &base_unit,
                                                                    divine_rate,
                                                                );
                                                            let primary_val = if primary_unit == "div" {
                                                                total_divine.unwrap_or(*total_base)
                                                            } else {
                                                                *total_base
                                                            };
                                                            let val_gen = diff_snap.gen_for(
                                                                &view_key,
                                                                &figure_key(&row.recipe_id, "value"),
                                                            );
                                                            rsx! {
                                                                div { class: "flex flex-col items-end",
                                                                    PriceFigure {
                                                                        value: primary_val,
                                                                        unit: primary_unit,
                                                                        change_gen: val_gen,
                                                                        muted: *thin,
                                                                    }
                                                                    if let Some(base_label) = sec {
                                                                        span { class: "nums text-xs text-faint", "{base_label}" }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        RemnantRecipeValuation::UnpricedPool { .. } => rsx! {
                                                            span { class: "nums text-sm text-faint", "—" }
                                                        },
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

            if let Some((recipe, pane_phase)) = present_recipe {
                {
                    let lvl_range = format!("{}–{}", recipe.min_level, recipe.max_level);
                    let title = if recipe.reward_count > 1 {
                        format!("{}× {}", recipe.reward_count, recipe.reward_name)
                    } else {
                        recipe.reward_name.clone()
                    };
                    rsx! {
                        DetailPane {
                            title,
                            swap_key: Some(recipe.recipe_id.clone()),
                            phase: Some(pane_phase),
                            stats: vec![
                                WindowStat { label: "Slots".to_owned(), value: recipe.rune_count.to_string() },
                                WindowStat { label: "Area Level".to_owned(), value: lvl_range },
                                WindowStat { label: "Category".to_owned(), value: recipe.category.clone() },
                            ],
                            onclose: move |()| selected_recipe_id.set(None),

                            section { class: "space-y-2.5",
                                h3 { class: "label-sc", "Runeshape Sequence" }
                                div { class: "flex flex-wrap gap-1.5",
                                    for (idx, rune) in recipe.runes.iter().enumerate() {
                                        span {
                                            key: "{idx}-{rune}",
                                            class: "tag nums",
                                            "{idx + 1}. {rune}"
                                        }
                                    }
                                }
                            }

                            div { class: "rule-taper" }

                            section { class: "space-y-3",
                                match &recipe.valuation {
                                    RemnantRecipeValuation::Priced {
                                        unit_base,
                                        total_base,
                                        total_divine,
                                        from_exchange_bid,
                                        thin,
                                        stale,
                                        listings,
                                        volume_24h,
                                        ..
                                    } => {
                                        let (_, primary_unit, sec) = format_dual_price_parts(
                                            *total_base,
                                            &base_unit,
                                            divine_rate,
                                        );
                                        let primary_val = if primary_unit == "div" {
                                            total_divine.unwrap_or(*total_base)
                                        } else {
                                            *total_base
                                        };
                                        rsx! {
                                            div { class: "flex items-center justify-between gap-2",
                                                h3 { class: "label-sc", "Liquidation" }
                                                div { class: "flex items-center gap-1.5",
                                                    span { class: "tag",
                                                        if *from_exchange_bid { "Exchange Bid" } else { "poe.ninja" }
                                                    }
                                                    if *thin {
                                                        span { class: "tag tag-warn",
                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                            "Thin"
                                                        }
                                                    }
                                                    if *stale {
                                                        span { class: "tag",
                                                            Glyph { kind: GlyphKind::Clock, size: 11 }
                                                            "Stale"
                                                        }
                                                    }
                                                }
                                            }
                                            div { class: "flex items-baseline justify-between",
                                                span { class: "label-sc", "Total" }
                                                div { class: "text-right",
                                                    PriceFigure {
                                                        value: primary_val,
                                                        unit: primary_unit,
                                                        size: FigureSize::Glance,
                                                        muted: *thin,
                                                    }
                                                    if let Some(base_label) = sec {
                                                        div { class: "nums text-xs text-faint", "{base_label}" }
                                                    }
                                                }
                                            }
                                            if recipe.reward_count > 1 {
                                                div { class: "flex items-baseline justify-between text-xs",
                                                    span { class: "label-sc", "Unit" }
                                                    span { class: "nums text-muted",
                                                        "{format_clean_amount(*unit_base)} {base_unit}"
                                                    }
                                                }
                                            }
                                            if let Some(vol) = volume_24h {
                                                div { class: "flex items-baseline justify-between text-xs",
                                                    span { class: "label-sc", "24h Turnover" }
                                                    span { class: "nums text-muted",
                                                        "{format_clean_amount(*vol)} div"
                                                    }
                                                }
                                            }
                                            if let Some(n) = listings {
                                                div { class: "flex items-baseline justify-between text-xs",
                                                    span { class: "label-sc", "Listings" }
                                                    span { class: "nums text-muted",
                                                        "{format_signed_int(*n)}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    RemnantRecipeValuation::UnpricedPool { is_random_pool } => rsx! {
                                        div { class: "flex items-center justify-between gap-2",
                                            h3 { class: "label-sc", "Liquidation" }
                                            span { class: "tag",
                                                if *is_random_pool { "Random Pool" } else { "Unpriced" }
                                            }
                                        }
                                        div { class: "flex items-baseline justify-between",
                                            span { class: "label-sc", "Total" }
                                            span { class: "nums text-sm text-faint", "—" }
                                        }
                                    },
                                }
                                div { class: "flex flex-wrap items-center gap-2 pt-1",
                                    if matches!(
                                        recipe.valuation,
                                        RemnantRecipeValuation::Priced {
                                            from_exchange_bid: true,
                                            ..
                                        }
                                    ) {
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            onclick: move |_| on_navigate.call(MarketNavTarget {
                                                tool: ToolId::Exchange,
                                                market_id: None,
                                            }),
                                            span { "Exchange" }
                                            Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                        }
                                    }
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| on_navigate.call(MarketNavTarget {
                                            tool: ToolId::BestCrafts,
                                            market_id: None,
                                        }),
                                        span { "Best Crafts" }
                                        Glyph { kind: GlyphKind::ArrowRight, size: 11 }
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
    use super::*;

    fn sample_rows() -> Vec<RemnantRecipeRow> {
        vec![
            RemnantRecipeRow {
                recipe_id: "6SlotDivine".to_owned(),
                category: "Currency".to_owned(),
                rune_count: 6,
                runes: vec!["Fire".to_owned(), "Celestial".to_owned()],
                min_level: 1,
                max_level: 100,
                reward_name: "Divine Orb".to_owned(),
                reward_count: 1,
                reward_gem_level: 0,
                valuation: RemnantRecipeValuation::Priced {
                    entry_key: "item:divine orb".to_owned(),
                    icon_file: None,
                    unit_base: 200.0,
                    total_base: 200.0,
                    total_divine: Some(1.0),
                    from_exchange_bid: true,
                    thin: false,
                    stale: false,
                    listings: None,
                    volume_24h: Some(50.0),
                },
            },
            RemnantRecipeRow {
                recipe_id: "3SlotThinAlloy".to_owned(),
                category: "Alloys".to_owned(),
                rune_count: 3,
                runes: vec!["Adaptive".to_owned(), "Rebirth".to_owned()],
                min_level: 1,
                max_level: 100,
                reward_name: "Runic Alloy".to_owned(),
                reward_count: 2,
                reward_gem_level: 0,
                valuation: RemnantRecipeValuation::Priced {
                    entry_key: "item:runic alloy".to_owned(),
                    icon_file: None,
                    unit_base: 40.0,
                    total_base: 80.0,
                    total_divine: Some(0.4),
                    from_exchange_bid: true,
                    thin: true,
                    stale: false,
                    listings: None,
                    volume_24h: Some(0.5),
                },
            },
            RemnantRecipeRow {
                recipe_id: "4SlotUniqueBelt".to_owned(),
                category: "Uniques".to_owned(),
                rune_count: 4,
                runes: vec!["Celestial".to_owned(), "Wisdom".to_owned()],
                min_level: 1,
                max_level: 100,
                reward_name: "Unique Belt".to_owned(),
                reward_count: 1,
                reward_gem_level: 0,
                valuation: RemnantRecipeValuation::UnpricedPool {
                    is_random_pool: true,
                },
            },
        ]
    }

    #[test]
    fn filters_by_category_slots_rune_name_thin_and_pools() {
        let rows = sample_rows();

        assert_eq!(
            filter_remnant_rows(&rows, None, None, true, true, "").len(),
            3
        );
        assert_eq!(
            filter_remnant_rows(&rows, None, None, false, false, "")
                .into_iter()
                .map(|r| r.recipe_id)
                .collect::<Vec<_>>(),
            vec!["6SlotDivine"]
        );
        assert_eq!(
            filter_remnant_rows(&rows, Some("Alloys"), None, true, true, "")
                .into_iter()
                .map(|r| r.recipe_id)
                .collect::<Vec<_>>(),
            vec!["3SlotThinAlloy"]
        );
        assert_eq!(
            filter_remnant_rows(&rows, None, Some(4), true, true, "")
                .into_iter()
                .map(|r| r.recipe_id)
                .collect::<Vec<_>>(),
            vec!["4SlotUniqueBelt"]
        );
        // Rune search matches required runes as well as reward names.
        assert_eq!(
            filter_remnant_rows(&rows, None, None, true, true, "celestial")
                .into_iter()
                .map(|r| r.recipe_id)
                .collect::<Vec<_>>(),
            vec!["6SlotDivine", "4SlotUniqueBelt"]
        );
    }

    #[test]
    fn top_pick_ignores_row_order_thin_and_unpriced_rows() {
        let mut rows = sample_rows();
        // Put a higher-value thin row first, followed by an unpriced row and two normal rows.
        if let RemnantRecipeValuation::Priced {
            ref mut total_base, ..
        } = rows[1].valuation
        {
            *total_base = 500.0;
        }
        rows.push(RemnantRecipeRow {
            recipe_id: "2SlotChaos".to_owned(),
            category: "Currency".to_owned(),
            rune_count: 2,
            runes: vec!["Fire".to_owned()],
            min_level: 1,
            max_level: 100,
            reward_name: "Chaos Orb".to_owned(),
            reward_count: 1,
            reward_gem_level: 0,
            valuation: RemnantRecipeValuation::Priced {
                entry_key: "item:chaos orb".to_owned(),
                icon_file: None,
                unit_base: 50.0,
                total_base: 50.0,
                total_divine: Some(0.25),
                from_exchange_bid: true,
                thin: false,
                stale: false,
                listings: None,
                volume_24h: Some(100.0),
            },
        });
        // Reverse so the true highest non-thin priced recipe is last.
        rows.reverse();

        assert_eq!(top_pick_recipe_id(&rows).as_deref(), Some("6SlotDivine"));
    }
}

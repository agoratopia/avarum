//! PoE 1 6-Links unique calculator board (Crafting Bench vs. Bestiary routes)
//! with live bridge into the Corrupted 6-Link Markov optimizer.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::links::{LinkMaterials, LinkRouteKind, LinkRow, LinksBoard, SocketMethod};
use avarum_core::tainted_fusing::Prices as TaintedPrices;
use avarum_core::trade_query::CraftTradeTarget;
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::floor_verify::{FloorHeadlineMode, FloorLegRole, FloorLegSpec};
use crate::format::{format_amount, format_signed, format_signed_int, format_timestamp_freshness};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::floor_verify_panel::FloorVerifySection;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FigureSize,
    FreshnessNote, LeagueUnavailableState, PresencePhase, PriceFigure, SEARCH_DEBOUNCE_MS,
    SignedFigure, SkeletonBoard, SortDir, SortableColHead, SwitchToggle, WindowStat, cmp_f64,
    cmp_str_ci, next_sort_state, use_debounced_query, use_presence_value, use_virtual_board,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum LinksSortCol {
    Unique,
    Route,
    Cost,
    Price,
    #[default]
    Profit,
}

impl LinksSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Unique | Self::Route => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

const fn route_label(kind: LinkRouteKind) -> &'static str {
    match kind {
        LinkRouteKind::Bench => "Bench",
        LinkRouteKind::Beasts => "Bestiary",
        LinkRouteKind::Unknown => "Other",
    }
}

const fn socket_method_label(method: SocketMethod) -> &'static str {
    match method {
        SocketMethod::BenchJewellers => "350× Jeweller's",
        SocketMethod::OmenOfTheJeweller => "Omen of the Jeweller",
        SocketMethod::Unknown => "6-Socket",
    }
}

/// Stable domain identity key for a unique 6-link row across live SSE refreshes.
pub fn link_row_key(row: &LinkRow) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        row.overview_type,
        row.name,
        row.base_type.as_deref().unwrap_or(""),
        row.variant.as_deref().unwrap_or(""),
        row.item_class.unwrap_or(-1)
    )
}

fn links_figure_snapshot(board: &LinksBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(board.rows.len() * 3 + 3);
    if let Some(ref mat) = board.materials {
        map.insert("mat:socket".to_owned(), format_amount(mat.socket_cost));
        if let Some(fus) = mat.fusing {
            map.insert("mat:bench6l".to_owned(), format_amount(fus * 1500.0));
        }
        if let (Some(bm), Some(cs)) = (mat.black_morrigan, mat.craicic_sand_spitter) {
            map.insert(
                "mat:beasts6l".to_owned(),
                format_amount(bm.chaos + cs.chaos),
            );
        }
    }
    for row in &board.rows {
        let key = link_row_key(row);
        map.insert(figure_key(&key, "cost"), format_amount(row.best.total_cost));
        map.insert(figure_key(&key, "price"), format_amount(row.linked_chaos));
        map.insert(figure_key(&key, "profit"), format_signed(row.best.profit));
    }
    map
}

/// PoE 1 6-Links unique board view.
#[component]
pub fn LinksView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    close_detail_seq: u64,
    on_open_corrupted: EventHandler<Option<TaintedPrices>>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Links, game)));

    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut sort_col = use_signal(|| LinksSortCol::Profit);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let vboard = use_virtual_board("links-board");
    let mut selected_key = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<LinksBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut last_close = use_signal(|| close_detail_seq);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Links,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                flag: Some(include_thin()),
                selected: selected_key(),
                ..SavedViewState::default()
            },
        );
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_key.set(None);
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

            if cur_game != Game::Poe1 {
                last_scope.set(String::new());
                diff_tracker.write().reset();
                board_state.set(None);
                selected_key.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            }
            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Links);
            }

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            if !same_scope {
                last_scope.set(scope_now.clone());
                board_state.set(None);
                diff_tracker.write().reset();
                if scope_changed {
                    selected_key.set(None);
                    vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.links(cur_game, &league_name).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            links_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load 6-links board");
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

    let row_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        let board_ref = board_state.read();
        let Some(board) = board_ref.as_ref() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let mut indices: Vec<usize> = board
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| show_thin || !r.thin)
            .filter(|(_, r)| {
                needle.is_empty()
                    || r.name.to_ascii_lowercase().contains(&needle)
                    || r.base_type
                        .as_deref()
                        .is_some_and(|bt| bt.to_ascii_lowercase().contains(&needle))
            })
            .map(|(idx, _)| idx)
            .collect();
        if !(cur_sort_col == LinksSortCol::Profit && cur_sort_dir == SortDir::Desc) {
            indices.sort_by(|&ai, &bi| {
                let a = &board.rows[ai];
                let b = &board.rows[bi];
                let ord = match cur_sort_col {
                    LinksSortCol::Unique => cmp_str_ci(&a.name, &b.name, cur_sort_dir),
                    LinksSortCol::Route => cmp_str_ci(
                        route_label(a.best.kind),
                        route_label(b.best.kind),
                        cur_sort_dir,
                    ),
                    LinksSortCol::Cost => a
                        .thin
                        .cmp(&b.thin)
                        .then_with(|| cmp_f64(a.best.total_cost, b.best.total_cost, cur_sort_dir)),
                    LinksSortCol::Price => a
                        .thin
                        .cmp(&b.thin)
                        .then_with(|| cmp_f64(a.linked_chaos, b.linked_chaos, cur_sort_dir)),
                    LinksSortCol::Profit => a
                        .thin
                        .cmp(&b.thin)
                        .then_with(|| cmp_f64(a.best.profit, b.best.profit, cur_sort_dir)),
                };
                ord.then_with(|| b.best.profit.total_cmp(&a.best.profit))
                    .then_with(|| a.name.cmp(&b.name))
            });
        }
        Arc::from(indices)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_timestamp_freshness(b.fetched_at, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let show_thin = include_thin();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let row_indices = row_indices_memo();

    let open_row = selected_key().and_then(|k| {
        snap.as_ref()
            .and_then(|b| b.rows.iter().find(|r| link_row_key(r) == k).cloned())
    });
    let materials = snap.as_ref().and_then(|b| b.materials.clone());
    let present_row = use_presence_value(open_row, DEFAULT_EXIT_MS);
    let pane_cls = if present_row.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let vwin = vboard.window(row_indices.len());
    let view_key = format!(
        "{cur_sort_col:?}|{cur_sort_dir:?}|{show_thin}|{needle}|{}..{}",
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
    let mat_socket_tint = diff_snap.tint_class(&view_key, "mat:socket");
    let mat_bench_tint = diff_snap.tint_class(&view_key, "mat:bench6l");
    let mat_beasts_tint = diff_snap.tint_class(&view_key, "mat:beasts6l");

    let corrupted_prices = snap
        .as_ref()
        .and_then(|b| b.corrupted.as_ref().map(|c| c.prices));

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "6-Links"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "poe.ninja".to_owned() }
                        }
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            onclick: move |_| on_open_corrupted.call(corrupted_prices),
                            span { "Corrupted 6L" }
                            Glyph { kind: GlyphKind::ArrowRight, size: 12 }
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

                // Compact material strip
                if let Some(ref mat) = materials {
                    div { class: "flex shrink-0 flex-wrap items-center gap-x-5 gap-y-1.5 rounded-sm border border-line bg-raised px-4 py-2 text-xs",
                        span { class: "inline-flex items-center gap-1.5 text-muted",
                            "6S: "
                            strong { class: "font-normal text-value",
                                "{socket_method_label(mat.socket_method)} "
                                span { class: "nums {mat_socket_tint}", "({format_amount(mat.socket_cost)} c)" }
                            }
                            if let Some(min_ilvl) = mat.socket_min_ilvl.or_else(|| mat.socket_method.min_item_level()) {
                                span {
                                    class: "tag tag-warn shrink-0",
                                    title: "Omen of the Jeweller respects item level and cannot roll 6 sockets below ilvl 50.",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "ilvl {min_ilvl}+"
                                }
                            }
                        }
                        if let Some(fus) = mat.fusing {
                            span { class: "text-muted",
                                "Bench 6L: "
                                strong { class: "nums font-normal text-value {mat_bench_tint}", "{format_amount(fus * 1500.0)} c" }
                            }
                        }
                        if let (Some(bm), Some(cs)) = (mat.black_morrigan, mat.craicic_sand_spitter) {
                            span { class: "text-muted",
                                "Bestiary 6L: "
                                strong { class: "nums font-normal text-value {mat_beasts_tint}", "{format_amount(bm.chaos + cs.chaos)} c" }
                            }
                        }
                    }
                }

                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "links-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter uniques or base types…".to_owned(),
                        aria_label: "Filter 6-link uniques".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }
                    SwitchToggle {
                        label: "Thin".to_owned(),
                        checked: include_thin(),
                        onchange: move |v| {
                            include_thin.set(v);
                            vboard.reset();
                        },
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
                        note: Some("Configure your Avarum server URL and API token to load 6-Links.".to_owned()),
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
                        title: Some("No active PoE 1 league".to_owned()),
                        on_retry: on_retry_leagues,
                        on_open_settings,
                    }
                } else if snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load 6-Links".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if row_indices.is_empty() {
                    if !needle.is_empty() || !include_thin() {
                        EmptyState {
                            title: "No 6-link uniques match".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| {
                                    search.clear();
                                    include_thin.set(true);
                                    vboard.reset();
                                },
                                "Clear filters"
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No 6-link data for this league yet".to_owned(),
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
                        onmounted: move |_| vboard.measure(),
                        table {
                            class: "board",
                            aria_rowcount: (row_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Unique".to_owned(),
                                        active: cur_sort_col == LinksSortCol::Unique,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                LinksSortCol::Unique,
                                                LinksSortCol::Unique.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Route".to_owned(),
                                        active: cur_sort_col == LinksSortCol::Route,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        detail_col: cur_sort_col != LinksSortCol::Route,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                LinksSortCol::Route,
                                                LinksSortCol::Route.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Cost".to_owned(),
                                        active: cur_sort_col == LinksSortCol::Cost,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                LinksSortCol::Cost,
                                                LinksSortCol::Cost.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "6L Price".to_owned(),
                                        active: cur_sort_col == LinksSortCol::Price,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                LinksSortCol::Price,
                                                LinksSortCol::Price.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Profit".to_owned(),
                                        active: cur_sort_col == LinksSortCol::Profit,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                LinksSortCol::Profit,
                                                LinksSortCol::Profit.default_dir(),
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
                                    for (offset, &src_idx) in row_indices[vwin.start..vwin.end].iter().enumerate() {
                                        {
                                            let row = &board.rows[src_idx];
                                            let row_key = link_row_key(row);
                                            let row_idx = vwin.start + offset;
                                            let total_len = row_indices.len();
                                        let key_click = row_key.clone();
                                        let key_kbd = row_key.clone();
                                        let is_open = selected_key().as_deref() == Some(row_key.as_str());
                                        let is_muted = row.thin || row.best.profit <= 0.0;
                                        let cost_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "cost"));
                                        let price_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "price"));
                                        let profit_gen = diff_snap.gen_for(&view_key, &figure_key(&row_key, "profit"));
                                        let name_cls = if is_muted || is_stale {
                                            "row-primary truncate text-muted"
                                        } else {
                                            "row-primary truncate text-unique-text"
                                        };
                                        let is_relic = row.item_class == Some(9);

                                        rsx! {
                                            tr {
                                                id: "links-row-{row_idx}",
                                                key: "{row_key}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": is_muted.to_string(),
                                                "data-stale": is_stale.to_string(),
                                                onclick: move |_| {
                                                    selected_key.set(if is_open { None } else { Some(key_click.clone()) });
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "links-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        selected_key.set(if is_open { None } else { Some(key_kbd.clone()) });
                                                    }
                                                    Some(BoardRowAction::Close) => selected_key.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[340px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        span { class: "{name_cls}", title: "{row.name}", "{row.name}" }
                                                        if let Some(v) = &row.variant {
                                                            span { class: "text-xs text-muted shrink-0", "({v})" }
                                                        }
                                                        if is_relic {
                                                            span { class: "tag shrink-0", "Relic" }
                                                        }
                                                        if row.thin {
                                                            span {
                                                                class: "tag tag-warn shrink-0",
                                                                title: "Fewer than 5 listings on unique or linking material.",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Thin"
                                                            }
                                                        }
                                                        if is_stale {
                                                            span { class: "sr-only", " (stale)" }
                                                        }
                                                    }
                                                }
                                                td { class: if cur_sort_col == LinksSortCol::Route { "" } else { "board-detail" },
                                                    span { class: "tag", "{route_label(row.best.kind)}" }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure { value: row.best.total_cost, unit: "c".to_owned(), change_gen: cost_gen, muted: is_muted }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure { value: row.linked_chaos, unit: "c".to_owned(), change_gen: price_gen, muted: is_muted }
                                                }
                                                td { class: "text-right",
                                                    SignedFigure { value: row.best.profit, unit: "c".to_owned(), change_gen: profit_gen, muted: is_muted }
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
                LinkDetailPane {
                    row,
                    game,
                    league: league.clone(),
                    materials,
                    phase: Some(pane_phase),
                    on_navigate,
                    onclose: move |()| selected_key.set(None),
                }
            }
        }
    }
}

#[component]
fn LinkDetailPane(
    row: LinkRow,
    game: Game,
    league: Option<String>,
    materials: Option<LinkMaterials>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let mut stats = vec![
        WindowStat {
            label: "Best Route".to_owned(),
            value: route_label(row.best.kind).to_owned(),
        },
        WindowStat {
            label: "Base".to_owned(),
            value: row.base_type.clone().unwrap_or_else(|| "—".to_owned()),
        },
    ];
    let is_relic = row.item_class == Some(9);
    if is_relic {
        stats.push(WindowStat {
            label: "Edition".to_owned(),
            value: "Relic".to_owned(),
        });
    }

    let socket_desc = materials
        .as_ref()
        .map_or("6-Socket", |m| socket_method_label(m.socket_method));
    let socket_min_ilvl = materials.as_ref().and_then(|m| {
        m.socket_min_ilvl
            .or_else(|| m.socket_method.min_item_level())
    });
    let link_desc = match row.best.kind {
        LinkRouteKind::Bench => "1,500× Orb of Fusing",
        LinkRouteKind::Beasts => "Black Mórrigan + Craicic Sand Spitter",
        LinkRouteKind::Unknown => "6-Link",
    };

    let row_scope_key = link_row_key(&row);
    let has_variant = row.variant.as_deref().is_some_and(|v| !v.trim().is_empty());
    let variant_suffix = if has_variant { " (any variant)" } else { "" };
    let mut verify_legs = vec![
        FloorLegSpec {
            id: "buy-unlinked".to_owned(),
            role: if has_variant {
                FloorLegRole::Reference
            } else {
                FloorLegRole::Buy
            },
            label: format!("Unlinked {}{variant_suffix}", row.name),
            target: CraftTradeTarget::Unique {
                name: row.name.clone(),
                base_type: row.base_type.clone(),
                variant: row.variant.clone(),
                min_links: None,
                max_links: Some(5),
                corrupted: Some(false),
                relic: is_relic,
            },
            estimate_base: (!has_variant).then_some(row.unlinked_chaos),
            qty: 1.0,
            primary: true,
        },
        FloorLegSpec {
            id: "sell-6l".to_owned(),
            role: if has_variant {
                FloorLegRole::Reference
            } else {
                FloorLegRole::Sell
            },
            label: format!("6L {}{variant_suffix}", row.name),
            target: CraftTradeTarget::Unique {
                name: row.name.clone(),
                base_type: row.base_type.clone(),
                variant: row.variant.clone(),
                min_links: Some(6),
                max_links: None,
                corrupted: Some(false),
                relic: is_relic,
            },
            estimate_base: (!has_variant).then_some(row.linked_chaos),
            qty: 1.0,
            primary: true,
        },
    ];
    if row.best.kind == LinkRouteKind::Beasts
        && let Some(ref mat) = materials
    {
        if let Some(bm) = mat.black_morrigan {
            verify_legs.push(FloorLegSpec {
                id: "buy-morrigan".to_owned(),
                role: FloorLegRole::Buy,
                label: "Black Mórrigan".to_owned(),
                target: CraftTradeTarget::Beast {
                    name: "Black Mórrigan".to_owned(),
                },
                estimate_base: Some(bm.chaos),
                qty: 1.0,
                primary: false,
            });
        }
        if let Some(cs) = mat.craicic_sand_spitter {
            verify_legs.push(FloorLegSpec {
                id: "buy-spitter".to_owned(),
                role: FloorLegRole::Buy,
                label: "Craicic Sand Spitter".to_owned(),
                target: CraftTradeTarget::Beast {
                    name: "Craicic Sand Spitter".to_owned(),
                },
                estimate_base: Some(cs.chaos),
                qty: 1.0,
                primary: false,
            });
        }
    }
    let verify_headline = FloorHeadlineMode::Profit {
        estimate: row.best.profit,
        unit: "c".to_owned(),
        delta_scale: 1.0,
    };

    rsx! {
        DetailPane {
            title: row.name.clone(),
            swap_key: Some(row_scope_key.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Do this" }
                    if row.thin {
                        span { class: "tag tag-warn",
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            "Thin"
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between",
                    span { class: "label-sc", "Net Profit" }
                    SignedFigure {
                        value: row.best.profit,
                        unit: "c".to_owned(),
                        size: FigureSize::Glance,
                        muted: row.thin || row.best.profit <= 0.0,
                    }
                }
                ol { class: "space-y-2",
                    li { class: "step-buy flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span { class: "nums text-xs font-medium text-buy", "1" }
                                span { class: "label-sc text-buy", "Buy" }
                                span { class: "truncate text-sm text-value", "Unlinked {row.name}" }
                            }
                            if let Some(l) = row.unlinked_listings {
                                div { class: "nums text-xs text-muted", "{format_signed_int(l)} listed" }
                            }
                        }
                        PriceFigure { value: row.unlinked_chaos, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                    li { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-muted", "2" }
                            span { class: "label-sc", "6-Socket" }
                            span { class: "truncate text-sm text-value", "{socket_desc}" }
                            if let Some(min_ilvl) = socket_min_ilvl {
                                span {
                                    class: "tag tag-warn shrink-0",
                                    title: "Omen of the Jeweller respects item level and cannot roll 6 sockets below ilvl 50.",
                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                    "ilvl {min_ilvl}+"
                                }
                            }
                        }
                        PriceFigure { value: row.best.socket_cost, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                    li { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "flex items-center gap-2 min-w-0",
                            span { class: "nums text-xs font-medium text-muted", "3" }
                            span { class: "label-sc", "6-Link" }
                            span { class: "truncate text-sm text-value", "{link_desc}" }
                        }
                        PriceFigure { value: row.best.link_cost, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                    li { class: "step-sell flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span { class: "nums text-xs font-medium text-sell", "4" }
                                span { class: "label-sc text-sell", "Sell" }
                                span { class: "truncate text-sm text-value", "6-Linked {row.name}" }
                            }
                            if let Some(l) = row.linked_listings {
                                div { class: "nums text-xs text-muted", "{format_signed_int(l)} listed" }
                            }
                        }
                        PriceFigure { value: row.linked_chaos, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                }
                div { class: "flex flex-wrap items-center gap-2 pt-1",
                    if row.best.kind == LinkRouteKind::Beasts
                        || row.routes.iter().any(|r| r.kind == LinkRouteKind::Beasts)
                    {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_navigate.call(MarketNavTarget {
                                tool: ToolId::Beasts,
                                market_id: None,
                            }),
                            span { "Beasts" }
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

            FloorVerifySection {
                row_scope_key,
                game,
                league,
                base_unit: "c".to_owned(),
                headline: verify_headline,
                legs: verify_legs,
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Route Comparison" }
                    div { class: "rule-taper" }
                }
                div { class: "space-y-2",
                    for route in row.routes {
                        div { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2 text-sm",
                            div {
                                div { class: "flex items-center gap-1.5",
                                    span { class: "text-value", "{route_label(route.kind)}" }
                                    if route.thin {
                                        span { class: "tag tag-warn",
                                            Glyph { kind: GlyphKind::Warn, size: 10 }
                                            "Thin"
                                        }
                                    }
                                }
                                div { class: "text-xs text-muted",
                                    "Total "
                                    span { class: "nums", "{format_amount(route.total_cost)} c" }
                                }
                            }
                            SignedFigure { value: route.profit, unit: "c".to_owned(), muted: route.thin || route.profit <= 0.0 }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::links::LinkRoute;

    use super::*;

    #[test]
    fn link_row_key_distinguishes_variants_and_relics() {
        let route = LinkRoute {
            kind: LinkRouteKind::Bench,
            socket_cost: 50.0,
            link_cost: 200.0,
            total_cost: 300.0,
            profit: 100.0,
            thin: false,
        };
        let base = LinkRow {
            overview_type: "UniqueArmour".to_owned(),
            name: "Shavronne's Wrappings".to_owned(),
            base_type: Some("Occultist's Vestment".to_owned()),
            variant: None,
            item_class: Some(3),
            unlinked_chaos: 50.0,
            unlinked_listings: Some(20),
            linked_chaos: 400.0,
            linked_listings: Some(15),
            best: route.clone(),
            routes: vec![route],
            thin: false,
        };
        let relic = LinkRow {
            item_class: Some(9),
            ..base.clone()
        };
        assert_ne!(link_row_key(&base), link_row_key(&relic));
    }
}

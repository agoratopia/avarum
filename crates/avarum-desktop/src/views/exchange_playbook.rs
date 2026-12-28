//! Cross-league Historical Movers playbook tab embedded inside `Exchange`.
//!
//! Ranks items that consistently appreciated between `Day N` and `Day N + K` across
//! consecutive prior same-mode challenge leagues, paired with live current-league
//! pricing, 24h liquidity, and 1-click navigation into the Exchange Day-N chart.

use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::league_curves::{HistoricalMoverRow, PlaybookBoard};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{format_amount, format_signed_int, is_unnamed_path, short_metadata_path};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardErrorState, BoardRefreshErrorBanner, BoardRowAction, BoardSearchInput, BoardSpacerRow,
    DEFAULT_EXIT_MS, DetailPane, EmptyState, FigureSize, ItemLabel, LeagueUnavailableState,
    PriceFigure, SEARCH_DEBOUNCE_MS, SignedPercent, SkeletonBoard, SortDir, SortableColHead,
    WindowStat, cmp_f64, cmp_opt_f64, cmp_str_ci, next_sort_state, use_debounced_query,
    use_presence_value, use_virtual_board,
};

/// Sortable column selector for the cross-league Historical Movers table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PlaybookSortCol {
    /// Item display name.
    Item,
    /// Historical consistency (`prior_leagues_up / prior_leagues_matched`).
    HitRate,
    /// Median percentage appreciation across matched prior challenge leagues (default).
    #[default]
    MedianDelta,
    /// Current-league 24h price in `price_unit`.
    Now,
    /// Current-league 24h base-currency traded volume.
    Volume,
}

impl PlaybookSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Item => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Filters and sorts playbook rows according to search text, thin visibility, and sort column.
pub fn filter_and_sort_playbook_rows(
    rows: &[HistoricalMoverRow],
    search: &str,
    include_thin: bool,
    sort_col: PlaybookSortCol,
    sort_dir: SortDir,
) -> Vec<usize> {
    let needle = search.trim().to_ascii_lowercase();
    let mut indices: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            if !include_thin && r.thin {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            r.item.to_ascii_lowercase().contains(&needle)
                || r.item_path.to_ascii_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect();

    if !(sort_col == PlaybookSortCol::MedianDelta && sort_dir == SortDir::Desc) {
        indices.sort_by(|&ia, &ib| {
            let a = &rows[ia];
            let b = &rows[ib];
            let ord = match sort_col {
                PlaybookSortCol::Item => cmp_str_ci(&a.item, &b.item, sort_dir),
                PlaybookSortCol::HitRate => {
                    #[allow(clippy::cast_precision_loss)]
                    let ra = a.prior_leagues_up as f64 / a.prior_leagues_matched.max(1) as f64;
                    #[allow(clippy::cast_precision_loss)]
                    let rb = b.prior_leagues_up as f64 / b.prior_leagues_matched.max(1) as f64;
                    cmp_f64(ra, rb, sort_dir).then_with(|| {
                        sort_dir.apply(a.prior_leagues_matched.cmp(&b.prior_leagues_matched))
                    })
                }
                PlaybookSortCol::MedianDelta => {
                    cmp_f64(a.median_change_pct, b.median_change_pct, sort_dir)
                }
                PlaybookSortCol::Now => {
                    let pa = display_now_price(a);
                    let pb = display_now_price(b);
                    cmp_opt_f64(pa, pb, sort_dir)
                }
                PlaybookSortCol::Volume => {
                    sort_dir.apply(a.current_volume_24h.cmp(&b.current_volume_24h))
                }
            };
            a.thin
                .cmp(&b.thin)
                .then(ord)
                .then_with(|| b.median_change_pct.total_cmp(&a.median_change_pct))
                .then_with(|| a.item.cmp(&b.item))
        });
    }
    indices
}

fn display_now_price(row: &HistoricalMoverRow) -> Option<f64> {
    if row.price_unit == "div" {
        row.current_price_div
    } else {
        row.current_price_base
    }
}

fn format_pct_range(min_pct: f64, max_pct: f64) -> String {
    let fmt = |v: f64| {
        if v > 0.0 {
            format!("+{v:.0}%")
        } else {
            format!("{v:.0}%")
        }
    };
    if (max_pct - min_pct).abs() < 0.5 {
        fmt(min_pct)
    } else {
        format!("{} .. {}", fmt(min_pct), fmt(max_pct))
    }
}

/// Cross-league Historical Movers board + docked per-league breakdown pane.
#[component]
pub fn ExchangePlaybookPanel(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    manual_reload: u64,
    close_detail_seq: u64,
    tab_strip: Element,
    on_open_market_chart: EventHandler<i64>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let mut search = use_debounced_query(String::new, SEARCH_DEBOUNCE_MS);
    let mut from_day_preset = use_signal(|| Option::<u32>::None); // None = Today (current league day)
    let mut window_days = use_signal(|| 14u32);
    let mut include_thin = use_signal(|| false);
    let mut sort_col = use_signal(|| PlaybookSortCol::MedianDelta);
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut selected_item_path = use_signal(|| Option::<String>::None);
    let vboard = use_virtual_board("playbook-board");

    let mut board = use_signal(|| Option::<Arc<PlaybookBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut local_reload = use_signal(|| 0u64);
    let mut last_local_reload = use_signal(|| 0u64);
    let mut inflight_task = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| Option::<(Game, String)>::None);
    let mut last_manual = use_signal(|| manual_reload);
    let mut last_close_seq = use_signal(|| close_detail_seq);

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close_seq.peek() != seq {
            last_close_seq.set(seq);
            selected_item_path.set(None);
        }
    }));

    let has_client = client.is_some();
    let client_for_fetch = client.clone();

    use_effect(use_reactive(
        &(
            client_for_fetch,
            game,
            league.clone(),
            from_day_preset(),
            window_days(),
            board_rev,
            manual_reload,
            local_reload(),
        ),
        move |(cur_client, cur_game, cur_league, from_day, win_days, _rev, manual, local_rev)| {
            if let Some(prev) = inflight_task.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            let Some(api) = cur_client else {
                last_scope.set(None);
                board.set(None);
                selected_item_path.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::Playbook);
            }
            if local_rev != *last_local_reload.peek() {
                last_local_reload.set(local_rev);
                api.invalidate_board(BoardEventKind::Playbook);
            }
            let Some(league_name) = cur_league else {
                last_scope.set(None);
                board.set(None);
                selected_item_path.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };

            let next_scope = (cur_game, league_name.clone());
            if last_scope.peek().as_ref() != Some(&next_scope) {
                last_scope.set(Some(next_scope));
                board.set(None);
                selected_item_path.set(None);
                error_msg.set(None);
                vboard.reset();
            }

            loading.set(true);
            let task = spawn(async move {
                let res = api
                    .playbook(cur_game, &league_name, from_day, Some(win_days))
                    .await;
                if *fetch_seq.peek() != seq {
                    return;
                }
                match res {
                    Ok(pb) => {
                        board.set(Some(Arc::new(pb)));
                        error_msg.set(None);
                    }
                    Err(err) => {
                        error_msg.set(Some(err.user_message()));
                    }
                }
                loading.set(false);
            });
            inflight_task.set(Some(task));
        },
    ));

    let board_snap = board();
    let cur_search = search.committed_value();
    let cur_thin = include_thin();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();

    let filtered_indices: Vec<usize> = board_snap.as_ref().map_or_default(|b| {
        filter_and_sort_playbook_rows(&b.rows, &cur_search, cur_thin, cur_sort_col, cur_sort_dir)
    });

    let vwin = vboard.window(filtered_indices.len());
    let open_row: Option<HistoricalMoverRow> = selected_item_path().and_then(|path| {
        board_snap
            .as_ref()
            .and_then(|b| b.rows.iter().find(|r| r.item_path == path).cloned())
    });
    let present_row = use_presence_value(open_row, DEFAULT_EXIT_MS);
    let pane_cls = if present_row.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let day_presets: [(Option<u32>, &str); 5] = [
        (None, "Today"),
        (Some(0), "Day 0"),
        (Some(3), "Day 3"),
        (Some(7), "Day 7"),
        (Some(14), "Day 14"),
    ];

    rsx! {
        div { class: "flex min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden space-y-4",
                // Playbook toolbar
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    {tab_strip}
                    BoardSearchInput {
                        id: "playbook-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter items…".to_owned(),
                        aria_label: "Search historical movers".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    div { class: "seg", role: "group", aria_label: "Starting day",
                        for (preset_val, label) in day_presets {
                            button {
                                r#type: "button",
                                class: "seg-btn",
                                aria_pressed: (from_day_preset() == preset_val).to_string(),
                                onclick: move |_| {
                                    from_day_preset.set(preset_val);
                                    vboard.reset();
                                },
                                "{label}"
                            }
                        }
                    }

                    div { class: "seg", role: "group", aria_label: "Horizon",
                        for win in [7u32, 14, 30] {
                            button {
                                r#type: "button",
                                class: "seg-btn",
                                aria_pressed: (window_days() == win).to_string(),
                                onclick: move |_| {
                                    window_days.set(win);
                                    vboard.reset();
                                },
                                "+{win}d"
                            }
                        }
                    }

                    button {
                        r#type: "button",
                        class: "chip",
                        aria_pressed: cur_thin.to_string(),
                        onclick: move |_| {
                            let next = !*include_thin.peek();
                            include_thin.set(next);
                            vboard.reset();
                        },
                        "Thin"
                    }

                    if let Some(ref b) = board_snap
                        && !b.prior_leagues.is_empty()
                    {
                        span { class: "nums text-xs text-muted",
                            "Day {b.from_day} → {b.to_day} · {b.prior_leagues.join(\", \")}"
                        }
                    }
                }

                BoardRefreshErrorBanner {
                    error: if has_client && board_snap.is_some() {
                        error_msg()
                    } else {
                        None
                    },
                    on_retry: move |()| {
                        let next = local_reload.peek().wrapping_add(1);
                        local_reload.set(next);
                    },
                    on_dismiss: move |()| error_msg.set(None),
                    on_open_settings: Some(on_open_settings),
                }

                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: None,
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
                } else if board_snap.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load Playbook".to_owned(),
                        error: err,
                        on_retry: move |()| {
                            let next = local_reload.peek().wrapping_add(1);
                            local_reload.set(next);
                        },
                        on_open_settings,
                    }
                } else if loading() && board_snap.is_none() {
                    SkeletonBoard {}
                } else if let Some(ref b) = board_snap
                    && b.prior_leagues.is_empty()
                {
                    EmptyState {
                        title: if b.league_mode.is_comparable_challenge() {
                            "No archived prior challenge leagues yet".to_owned()
                        } else {
                            format!("Playbook compares challenge leagues only ({})", b.league)
                        },
                        note: None,
                    }
                } else if filtered_indices.is_empty() {
                    EmptyState {
                        title: if cur_search.trim().is_empty() {
                            "No historical movers in this window".to_owned()
                        } else {
                            format!("No mover matches \"{}\"", cur_search.trim())
                        },
                        note: None,
                        if !cur_search.trim().is_empty() {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| search.clear(),
                                "Clear search"
                            }
                        } else if !cur_thin {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| include_thin.set(true),
                                "Include thin"
                            }
                        }
                    }
                } else {
                    div {
                        class: if loading() {
                            "refetch-dim-wrap refetch-dim flex-1 min-h-0 flex flex-col"
                        } else {
                            "refetch-dim-wrap flex-1 min-h-0 flex flex-col"
                        },
                        aria_busy: loading().to_string(),
                        div {
                            class: "board-card short-vp-board board-enter min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (filtered_indices.len() + 1).to_string(),
                                thead {
                                    tr {
                                        SortableColHead {
                                            label: "Item".to_owned(),
                                            align_right: false,
                                            active: cur_sort_col == PlaybookSortCol::Item,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    PlaybookSortCol::Item,
                                                    PlaybookSortCol::Item.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Hit Rate".to_owned(),
                                            active: cur_sort_col == PlaybookSortCol::HitRate,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    PlaybookSortCol::HitRate,
                                                    PlaybookSortCol::HitRate.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "Median Δ".to_owned(),
                                            active: cur_sort_col == PlaybookSortCol::MedianDelta,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    PlaybookSortCol::MedianDelta,
                                                    PlaybookSortCol::MedianDelta.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        th { class: "board-detail text-right", "Range" }
                                        SortableColHead {
                                            label: "Now".to_owned(),
                                            active: cur_sort_col == PlaybookSortCol::Now,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    PlaybookSortCol::Now,
                                                    PlaybookSortCol::Now.default_dir(),
                                                );
                                                sort_col.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: "24h Vol".to_owned(),
                                            active: cur_sort_col == PlaybookSortCol::Volume,
                                            sort_dir: cur_sort_dir,
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort_col.peek(),
                                                    *sort_dir.peek(),
                                                    PlaybookSortCol::Volume,
                                                    PlaybookSortCol::Volume.default_dir(),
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
                                        .filter_map(|&idx| board_snap.as_ref().and_then(|b| b.rows.get(idx)))
                                        .enumerate()
                                    {
                                        {
                                            let row_idx = vwin.start + offset;
                                            let total_len = filtered_indices.len();
                                            let path_key = row.item_path.clone();
                                            let path_click = path_key.clone();
                                            let path_key_down = path_key.clone();
                                            let is_open = selected_item_path().as_deref() == Some(path_key.as_str());
                                            let now_price = display_now_price(row);
                                            let range_str = format_pct_range(row.min_change_pct, row.max_change_pct);
                                            let hit_cls = if row.prior_leagues_up == row.prior_leagues_matched {
                                                "nums text-right text-sm text-profit"
                                            } else {
                                                "nums text-right text-sm text-body"
                                            };

                                            rsx! {
                                                tr {
                                                    id: "playbook-row-{row_idx}",
                                                    key: "{path_key}",
                                                    tabindex: "0",
                                                    aria_rowindex: (row_idx + 2).to_string(),
                                                    aria_current: is_open.then_some("true"),
                                                    "data-lit": is_open.to_string(),
                                                    "data-thin": row.thin.to_string(),
                                                    onclick: move |_| {
                                                        if selected_item_path().as_deref() == Some(path_click.as_str()) {
                                                            selected_item_path.set(None);
                                                        } else {
                                                            selected_item_path.set(Some(path_click.clone()));
                                                        }
                                                    },
                                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                                        &ev,
                                                        row_idx,
                                                        total_len,
                                                        "playbook-row",
                                                    ) {
                                                        Some(BoardRowAction::Activate) => {
                                                            if selected_item_path().as_deref() == Some(path_key_down.as_str()) {
                                                                selected_item_path.set(None);
                                                            } else {
                                                                selected_item_path.set(Some(path_key_down.clone()));
                                                            }
                                                        }
                                                        Some(BoardRowAction::Close) => selected_item_path.set(None),
                                                        None => {}
                                                    },
                                                    td { class: "max-w-[300px]",
                                                        div { class: "flex items-center gap-2 min-w-0",
                                                            ItemLabel {
                                                                name: row.item.clone(),
                                                                icon: row.item_icon.clone(),
                                                                client: client.clone(),
                                                            }
                                                            if row.thin {
                                                                span { class: "tag tag-stale shrink-0", "Thin" }
                                                            }
                                                        }
                                                    }
                                                    td { class: "{hit_cls}",
                                                        "{row.prior_leagues_up}/{row.prior_leagues_matched}"
                                                    }
                                                    td { class: "text-right",
                                                        SignedPercent { ratio: row.median_change_pct / 100.0 }
                                                    }
                                                    td { class: "board-detail nums text-right text-xs text-muted",
                                                        "{range_str}"
                                                    }
                                                    td { class: "text-right",
                                                        if let Some(p) = now_price {
                                                            PriceFigure {
                                                                value: p,
                                                                unit: row.price_unit.clone(),
                                                                class: "text-value".to_owned(),
                                                            }
                                                        } else {
                                                            span { class: "nums text-sm text-faint", "—" }
                                                        }
                                                    }
                                                    td { class: "nums text-right text-sm text-currency-text",
                                                        "{format_signed_int(row.current_volume_24h)} {row.current_base_unit}"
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

            // Docked Per-League Breakdown Pane
            if let Some((row, pane_phase)) = present_row {
                {
                    let clean_name = if is_unnamed_path(&row.item) {
                        short_metadata_path(&row.item)
                    } else {
                        row.item.clone()
                    };
                    let now_price = display_now_price(&row);
                    let stats = vec![
                        WindowStat {
                            label: "Window".to_owned(),
                            value: format!("Day {} → {}", row.from_day, row.to_day),
                        },
                        WindowStat {
                            label: "Hit Rate".to_owned(),
                            value: format!("{}/{}", row.prior_leagues_up, row.prior_leagues_matched),
                        },
                    ];

                    rsx! {
                        DetailPane {
                            title: clean_name,
                            swap_key: Some(row.item_path.clone()),
                            phase: Some(pane_phase),
                            stats,
                            onclose: move |()| selected_item_path.set(None),

                            section { class: "space-y-3",
                                div { class: "flex items-baseline justify-between gap-3 py-1",
                                    span { class: "label-sc", "Median Δ" }
                                    SignedPercent {
                                        ratio: row.median_change_pct / 100.0,
                                        size: FigureSize::Glance,
                                    }
                                }

                                div { class: "grid grid-cols-2 gap-2.5",
                                    div { class: "step-neutral px-3 py-2.5 space-y-1",
                                        span { class: "label-sc block", "Current" }
                                        if let Some(p) = now_price {
                                            PriceFigure {
                                                value: p,
                                                unit: row.price_unit.clone(),
                                                size: FigureSize::Base,
                                            }
                                        } else {
                                            span { class: "nums text-sm text-faint", "—" }
                                        }
                                    }
                                    div { class: "step-neutral px-3 py-2.5 space-y-1",
                                        span { class: "label-sc block", "24h Vol" }
                                        span { class: "nums text-sm text-currency-text",
                                            "{format_signed_int(row.current_volume_24h)} {row.current_base_unit}"
                                        }
                                    }
                                }
                            }

                            section { class: "space-y-2.5",
                                h3 { class: "label-sc", "Prior Leagues" }
                                div { class: "well overflow-hidden",
                                    table { class: "board",
                                        thead {
                                            tr {
                                                th { class: "text-left", "League" }
                                                th { class: "text-right", "Start" }
                                                th { class: "text-right", "End" }
                                                th { class: "text-right", "Δ" }
                                            }
                                        }
                                        tbody {
                                            for sample in &row.per_league {
                                                tr { key: "{sample.league}",
                                                    td { class: "text-sm text-body", "{sample.league}" }
                                                    td { class: "nums text-right text-xs text-muted",
                                                        "{format_amount(sample.start_price)} {row.price_unit}"
                                                    }
                                                    td { class: "nums text-right text-xs text-value",
                                                        "{format_amount(sample.end_price)} {row.price_unit}"
                                                    }
                                                    td { class: "text-right",
                                                        SignedPercent { ratio: sample.change_pct / 100.0 }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            if let Some(mid) = row.market_id {
                                div { class: "flex items-center gap-2 pt-1",
                                    button {
                                        r#type: "button",
                                        class: "btn-bronze w-full",
                                        onclick: move |_| on_open_market_chart.call(mid),
                                        Glyph { kind: GlyphKind::Chart, size: 14 }
                                        span { "Open Day-N Chart" }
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
    use avarum_core::league_curves::MoverLeagueSample;

    use super::*;

    fn sample_row(
        name: &str,
        median_change_pct: f64,
        up: usize,
        matched: usize,
        thin: bool,
    ) -> HistoricalMoverRow {
        HistoricalMoverRow {
            item_path: format!("Metadata/Items/Currency/{name}"),
            item: name.to_owned(),
            item_icon: None,
            market_id: Some(1),
            from_day: 1,
            to_day: 15,
            price_unit: "div".to_owned(),
            prior_leagues_matched: matched,
            prior_leagues_up: up,
            median_change_pct,
            min_change_pct: median_change_pct - 10.0,
            max_change_pct: median_change_pct + 10.0,
            per_league: vec![MoverLeagueSample {
                league: "Keepers".to_owned(),
                start_day: 1,
                end_day: 15,
                start_price: 10.0,
                end_price: 10.0 * (1.0 + median_change_pct / 100.0),
                change_pct: median_change_pct,
                avg_daily_volume_base: 50_000,
            }],
            current_price_div: Some(11.0),
            current_price_base: Some(1100.0),
            current_volume_24h: 100_000,
            current_base_unit: "c".to_owned(),
            thin,
        }
    }

    #[test]
    fn filter_and_sort_playbook_respects_thin_and_search() {
        let rows = vec![
            sample_row("Hinekora's Lock", 120.0, 3, 3, false),
            sample_row("Mirror Shard", 80.0, 2, 3, false),
            sample_row("Rare Scarab", 200.0, 2, 2, true),
        ];

        let default_ids = filter_and_sort_playbook_rows(
            &rows,
            "",
            false,
            PlaybookSortCol::MedianDelta,
            SortDir::Desc,
        );
        assert_eq!(default_ids, vec![0, 1]);

        let with_thin = filter_and_sort_playbook_rows(
            &rows,
            "",
            true,
            PlaybookSortCol::MedianDelta,
            SortDir::Desc,
        );
        assert_eq!(with_thin, vec![0, 1, 2]);

        let searched = filter_and_sort_playbook_rows(
            &rows,
            "mirror",
            false,
            PlaybookSortCol::MedianDelta,
            SortDir::Desc,
        );
        assert_eq!(searched, vec![1]);
    }
}

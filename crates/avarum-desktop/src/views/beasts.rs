//! PoE 1 Bestiary priced beasts board with family filter pills.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::beasts::{BeastKin, BeastsBoard};
use avarum_core::regex_builder::{MAX_SEARCH_REGEX_LEN, PackCandidate, pack_unambiguous_regex};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{format_amount, format_signed_int, format_timestamp_freshness};
use crate::notifications::NotificationBus;
use crate::notifications::system::{clipboard_error_alert, ephemeral_info, system_warning};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::price_check_parts::copy_to_clipboard;
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FieldErrorBanner,
    FigureSize, FreshnessNote, LeagueUnavailableState, PriceFigure, SEARCH_DEBOUNCE_MS,
    SkeletonBoard, SortDir, SortableColHead, SwitchToggle, WindowStat, cmp_f64, cmp_opt_u64,
    cmp_str_ci, next_sort_state, use_debounced_query, use_presence_value, use_virtual_board,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum BeastsSortCol {
    Beast,
    Family,
    Listings,
    #[default]
    Price,
}

impl BeastsSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Beast | Self::Family => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}
use crate::views::regex_builder::{format_copy_toast, parse_threshold_input};

const fn encode_kin(kin: BeastKin) -> u8 {
    match kin {
        BeastKin::Wilds => 1,
        BeastKin::Sands => 2,
        BeastKin::Caverns => 3,
        BeastKin::Deep => 4,
        BeastKin::Threads => 5,
        BeastKin::Other => 6,
    }
}

const fn decode_kin(code: u8) -> Option<BeastKin> {
    match code {
        1 => Some(BeastKin::Wilds),
        2 => Some(BeastKin::Sands),
        3 => Some(BeastKin::Caverns),
        4 => Some(BeastKin::Deep),
        5 => Some(BeastKin::Threads),
        6 => Some(BeastKin::Other),
        _ => None,
    }
}

fn beasts_figure_snapshot(board: &BeastsBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(board.beasts.len() * 2);
    for beast in &board.beasts {
        map.insert(
            figure_key(&beast.details_id, "listings"),
            beast.listings.map_or_else(String::new, format_signed_int),
        );
        map.insert(
            figure_key(&beast.details_id, "price"),
            format_amount(beast.chaos),
        );
    }
    map
}

/// PoE 1 Bestiary board view with family filter tags.
#[component]
pub fn BeastsView(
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
    let notif_bus = use_context::<NotificationBus>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Beasts, game)));

    let mut kin_filter = use_signal(|| init_saved.sub_mode.and_then(decode_kin));
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut regex_min_chaos = use_signal(|| "10".to_owned());
    let vboard = use_virtual_board("beasts-board");
    let mut selected_beast_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<BeastsBoard>>::None);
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
            ToolId::Beasts,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                sub_mode: kin_filter().map(encode_kin),
                flag: Some(include_thin()),
                selected: selected_beast_id(),
                ..SavedViewState::default()
            },
        );
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_beast_id.set(None);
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
                selected_beast_id.set(None);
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
                api.invalidate_board(BoardEventKind::Beasts);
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
                    selected_beast_id.set(None);
                    vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.beasts(cur_game, &league_name).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            beasts_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load beasts board");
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

    let mut sort_col = use_signal(|| BeastsSortCol::Price);
    let mut sort_dir = use_signal(|| SortDir::Desc);

    let beast_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let show_thin = include_thin();
        let active_kin = kin_filter();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let mut indices: Vec<usize> = b
            .beasts
            .iter()
            .enumerate()
            .filter(|(_, r)| show_thin || !r.thin)
            .filter(|(_, r)| active_kin.is_none_or(|k| r.kin == k))
            .filter(|(_, r)| needle.is_empty() || r.name.to_ascii_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect();
        if !(cur_sort_col == BeastsSortCol::Price && cur_sort_dir == SortDir::Desc) {
            indices.sort_by(|&ia, &ib| {
                let a = &b.beasts[ia];
                let b_row = &b.beasts[ib];
                let ord = match cur_sort_col {
                    BeastsSortCol::Beast => cmp_str_ci(&a.name, &b_row.name, cur_sort_dir),
                    BeastsSortCol::Family => {
                        cmp_str_ci(a.kin.label(), b_row.kin.label(), cur_sort_dir)
                    }
                    BeastsSortCol::Listings => cmp_opt_u64(
                        a.listings.and_then(|v| u64::try_from(v).ok()),
                        b_row.listings.and_then(|v| u64::try_from(v).ok()),
                        cur_sort_dir,
                    ),
                    BeastsSortCol::Price => a
                        .thin
                        .cmp(&b_row.thin)
                        .then_with(|| cmp_f64(a.chaos, b_row.chaos, cur_sort_dir)),
                };
                ord.then_with(|| b_row.chaos.total_cmp(&a.chaos))
                    .then_with(|| a.name.cmp(&b_row.name))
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
    let active_kin = kin_filter();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let beast_indices = beast_indices_memo();

    let open_beast = selected_beast_id().and_then(|id| {
        snap.as_ref()
            .and_then(|b| b.beasts.iter().find(|r| r.details_id == id).cloned())
    });
    let present_beast = use_presence_value(open_beast, DEFAULT_EXIT_MS);
    let pane_cls = if present_beast.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let vwin = vboard.window(beast_indices.len());
    let view_key = format!(
        "{active_kin:?}|{cur_sort_col:?}|{cur_sort_dir:?}|{show_thin}|{needle}|{}..{}",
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

    let has_filters = !needle.is_empty() || !show_thin || active_kin.is_some();
    let regex_min_parsed = parse_threshold_input(&regex_min_chaos());
    let regex_min_invalid = regex_min_parsed.is_err();

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Beasts"
                    }
                    div { class: "flex flex-wrap items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "poe.ninja".to_owned() }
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

                // Toolbar: search, Thin toggle, and Menagerie regex export
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "beasts-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter beasts…".to_owned(),
                        aria_label: "Filter beasts".to_owned(),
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

                    div { class: "flex items-center gap-1.5",
                        label {
                            r#for: "beasts-regex-min",
                            class: "label-sc",
                            title: "Minimum Chaos value for Menagerie regex",
                            "Min c"
                        }
                        input {
                            id: "beasts-regex-min",
                            r#type: "text",
                            inputmode: "decimal",
                            class: if regex_min_invalid {
                                "field field-sm field-error nums w-18 text-right"
                            } else {
                                "field field-sm nums w-18 text-right"
                            },
                            aria_invalid: regex_min_invalid.to_string(),
                            aria_describedby: if regex_min_invalid {
                                Some("beasts-regex-min-err")
                            } else {
                                None
                            },
                            placeholder: "10",
                            value: "{regex_min_chaos}",
                            oninput: move |ev| regex_min_chaos.set(ev.value()),
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: snap.is_none() || regex_min_invalid,
                            title: "Copy Menagerie search regex for beasts at or above threshold",
                            onclick: {
                                let snap_for_copy = snap.clone();
                                move |_| {
                                    let Some(board) = snap_for_copy.as_ref() else {
                                        return;
                                    };
                                    let min_c = match parse_threshold_input(&regex_min_chaos()) {
                                        Ok(v) => v,
                                        Err(err) => {
                                            notif_bus.emit(system_warning(err, None, true));
                                            return;
                                        }
                                    };
                                    let mut included = Vec::new();
                                    let mut excluded = Vec::new();
                                    for b in &board.beasts {
                                        let in_filter = (show_thin || !b.thin)
                                            && active_kin.is_none_or(|k| b.kin == k);
                                        let cand = PackCandidate {
                                            name: b.name.clone(),
                                            base_type: None,
                                            value: b.chaos,
                                        };
                                        if in_filter && b.chaos >= min_c {
                                            included.push(cand);
                                        } else {
                                            excluded.push(cand);
                                        }
                                    }
                                    let built = pack_unambiguous_regex(
                                        &included,
                                        &excluded,
                                        MAX_SEARCH_REGEX_LEN,
                                    );
                                    if built.regex.is_empty() {
                                        notif_bus.emit(ephemeral_info(format!(
                                            "No beasts at or above {} c.",
                                            format_amount(min_c)
                                        )));
                                    } else if copy_to_clipboard(&built.regex) {
                                        notif_bus.emit(ephemeral_info(format_copy_toast(
                                            "Menagerie regex",
                                            &built,
                                            "beasts",
                                        )));
                                    } else {
                                        notif_bus.emit(clipboard_error_alert());
                                    }
                                }
                            },
                            Glyph { kind: GlyphKind::Copy, size: 13 }
                            span { "Copy Regex" }
                        }
                    }
                }

                FieldErrorBanner {
                    id: Some("beasts-regex-min-err".to_owned()),
                    error: regex_min_parsed.as_ref().err().cloned(),
                }

                // Family filter pills
                div { class: "flex shrink-0 flex-wrap gap-1.5",
                    for opt in [
                        None,
                        Some(BeastKin::Wilds),
                        Some(BeastKin::Sands),
                        Some(BeastKin::Caverns),
                        Some(BeastKin::Deep),
                        Some(BeastKin::Threads),
                        Some(BeastKin::Other),
                    ] {
                        {
                            let active = kin_filter() == opt;
                            let label = opt.map_or("All", BeastKin::label);
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "pill-toggle",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| {
                                        kin_filter.set(opt);
                                        vboard.reset();
                                    },
                                    "{label}"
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
                        note: Some("Configure your Avarum server URL and API token to load Beasts.".to_owned()),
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
                        title: "Could not load Beasts".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if beast_indices.is_empty() {
                    if has_filters {
                        EmptyState {
                            title: "No beasts match".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| {
                                    search.clear();
                                    include_thin.set(true);
                                    kin_filter.set(None);
                                    vboard.reset();
                                },
                                "Clear filters"
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No beast data for this league yet".to_owned(),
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
                            aria_rowcount: (beast_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Beast".to_owned(),
                                        active: cur_sort_col == BeastsSortCol::Beast,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                BeastsSortCol::Beast,
                                                BeastsSortCol::Beast.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Family".to_owned(),
                                        active: cur_sort_col == BeastsSortCol::Family,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        detail_col: cur_sort_col != BeastsSortCol::Family,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                BeastsSortCol::Family,
                                                BeastsSortCol::Family.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Listings".to_owned(),
                                        active: cur_sort_col == BeastsSortCol::Listings,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != BeastsSortCol::Listings,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                BeastsSortCol::Listings,
                                                BeastsSortCol::Listings.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Price".to_owned(),
                                        active: cur_sort_col == BeastsSortCol::Price,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                BeastsSortCol::Price,
                                                BeastsSortCol::Price.default_dir(),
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
                                for (offset, beast) in beast_indices[vwin.start..vwin.end]
                                    .iter()
                                    .filter_map(|&idx| snap.as_ref().and_then(|b| b.beasts.get(idx)))
                                    .enumerate()
                                {
                                    {
                                        let row_idx = vwin.start + offset;
                                        let total_len = beast_indices.len();
                                        let id = beast.details_id.clone();
                                        let id_key = beast.details_id.clone();
                                        let is_open = selected_beast_id().as_deref() == Some(id.as_str());
                                        let listings_tint = diff_snap.tint_class(&view_key, &figure_key(&id, "listings"));
                                        let price_gen = diff_snap.gen_for(&view_key, &figure_key(&id, "price"));
                                        rsx! {
                                            tr {
                                                id: "beasts-row-{row_idx}",
                                                key: "{id}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": beast.thin.to_string(),
                                                "data-stale": is_stale.to_string(),
                                                onclick: move |_| {
                                                    selected_beast_id.set(if is_open { None } else { Some(id.clone()) });
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "beasts-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        selected_beast_id.set(if is_open { None } else { Some(id_key.clone()) });
                                                    }
                                                    Some(BoardRowAction::Close) => selected_beast_id.set(None),
                                                    None => {}
                                                },
                                                td {
                                                    div { class: "flex items-center gap-2",
                                                        span { class: "row-primary", "{beast.name}" }
                                                        if beast.thin {
                                                            span {
                                                                class: "tag tag-warn",
                                                                title: "Fewer than 5 listings on poe.ninja.",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Thin"
                                                            }
                                                        }
                                                        if is_stale {
                                                            span { class: "sr-only", " (stale)" }
                                                        }
                                                    }
                                                }
                                                td { class: if cur_sort_col == BeastsSortCol::Family { "" } else { "board-detail" },
                                                    span { class: "tag", "{beast.kin.label()}" }
                                                }
                                                td {
                                                    class: if cur_sort_col == BeastsSortCol::Listings {
                                                        "nums text-right text-sm text-muted"
                                                    } else {
                                                        "board-detail nums text-right text-sm text-muted"
                                                    },
                                                    if let Some(l) = beast.listings {
                                                        span { class: "{listings_tint}", "{format_signed_int(l)}" }
                                                    } else {
                                                        "—"
                                                    }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure { value: beast.chaos, unit: "c".to_owned(), change_gen: price_gen, muted: beast.thin }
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

            if let Some((beast, pane_phase)) = present_beast {
                {
                    let listings_str = beast
                        .listings
                        .map_or_else(|| "—".to_owned(), format_signed_int);
                    rsx! {
                        DetailPane {
                            title: beast.name.clone(),
                            swap_key: Some(beast.details_id.clone()),
                            phase: Some(pane_phase),
                            stats: vec![
                                WindowStat { label: "Family".to_owned(), value: beast.kin.label().to_owned() },
                                WindowStat { label: "Listings".to_owned(), value: listings_str },
                            ],
                            onclose: move |()| selected_beast_id.set(None),
                            section { class: "space-y-3",
                                div { class: "flex items-center justify-between gap-2",
                                    h3 { class: "label-sc", "Sell Beast" }
                                    if beast.thin {
                                        span { class: "tag tag-warn",
                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                            "Thin"
                                        }
                                    }
                                }
                                div { class: "rule-taper" }
                                div { class: "flex items-baseline justify-between",
                                    span { class: "label-sc", "Price" }
                                    PriceFigure {
                                        value: beast.chaos,
                                        unit: "c".to_owned(),
                                        size: FigureSize::Glance,
                                        muted: beast.thin,
                                    }
                                }
                                div { class: "flex flex-wrap items-center gap-2 pt-1",
                                    button {
                                        r#type: "button",
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| on_navigate.call(MarketNavTarget {
                                            tool: ToolId::RegexBuilder,
                                            market_id: None,
                                        }),
                                        span { "Menagerie regex" }
                                        Glyph { kind: GlyphKind::ArrowRight, size: 11 }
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

    #[test]
    fn beast_kin_codec_round_trips_and_rejects_unknown() {
        for kin in [
            BeastKin::Wilds,
            BeastKin::Sands,
            BeastKin::Caverns,
            BeastKin::Deep,
            BeastKin::Threads,
            BeastKin::Other,
        ] {
            assert_eq!(decode_kin(encode_kin(kin)), Some(kin));
        }
        assert_eq!(decode_kin(0), None);
        assert_eq!(decode_kin(99), None);
    }
}

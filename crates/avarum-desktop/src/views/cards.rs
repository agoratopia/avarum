//! PoE 1 Divination Card single-turn-in and chained flip board view.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::cards::{CardsBoard, UniquePriceRange};
use avarum_core::loops::{LoopLegKind, LoopRow};
use avarum_core::pricing::PricingCurrency;
use avarum_core::regex_builder::{ThresholdUnit, build_value_regex};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::floor_verify::{
    FloorHeadlineMode, FloorLegRole, FloorLegSpec, FloorVerifyHandle, parse_card_trade_site_target,
};
use crate::format::{
    format_amount, format_freshness, format_int, format_signed, format_signed_int,
    format_signed_percent, is_unnamed_path, short_metadata_path,
};
use crate::notifications::NotificationBus;
use crate::notifications::system::{clipboard_error_alert, ephemeral_info, system_warning};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::floor_verify_panel::FloorVerifySection;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::price_check_parts::{copy_to_clipboard, format_dual_price_parts};
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, BudgetErrorStrip, BudgetWell, DEFAULT_EXIT_MS, DetailPane,
    EmptyState, FieldErrorBanner, FigureSize, FreshnessNote, LeagueUnavailableState, PresencePhase,
    PriceFigure, SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SkeletonBoard, SortDir,
    SortableColHead, Tip, WindowStat, cmp_f64, cmp_opt_f64, cmp_str_ci, market_jargon_tip,
    next_sort_state, use_budget_state, use_debounced_query, use_presence_value, use_virtual_board,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum CardsSortCol {
    Flip,
    Held,
    Entry,
    Return,
    #[default]
    Profit,
}

impl CardsSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Flip => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}
use crate::views::regex_builder::{format_copy_toast, parse_threshold_input};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardTab {
    One,
    Chained,
}

fn clean_leg_name(name: &str) -> String {
    if is_unnamed_path(name) {
        short_metadata_path(name)
    } else {
        name.to_owned()
    }
}

fn card_path(row: &LoopRow) -> String {
    if row.legs.is_empty() {
        return row.id.clone();
    }
    let mut parts = Vec::with_capacity(row.legs.len() + 1);
    parts.push(clean_leg_name(&row.legs[0].from_name));
    for leg in &row.legs {
        parts.push(clean_leg_name(&leg.to_name));
    }
    parts.join(" → ")
}

fn row_unique_range<'a>(
    row: &LoopRow,
    ranges: &'a BTreeMap<String, UniquePriceRange>,
) -> Option<&'a UniquePriceRange> {
    row.legs.iter().find_map(|leg| {
        (leg.kind == LoopLegKind::TradeSite)
            .then(|| leg.from.strip_prefix("site:unique:"))
            .flatten()
            .and_then(|name| ranges.get(name))
    })
}

fn format_unique_range(floor_chaos: f64, max_chaos: f64, divine_chaos: Option<f64>) -> String {
    let (lo_num, lo_unit, _) = format_dual_price_parts(floor_chaos, "c", divine_chaos);
    let (hi_num, hi_unit, _) = format_dual_price_parts(max_chaos, "c", divine_chaos);
    if lo_unit == hi_unit {
        format!("{lo_num} – {hi_num} {hi_unit}")
    } else {
        format!("{lo_num} {lo_unit} – {hi_num} {hi_unit}")
    }
}

fn cards_figure_snapshot(board: &CardsBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity((board.one.len() + board.best.len()) * 4);
    for (prefix, rows) in [("one", &board.one), ("ch", &board.best)] {
        for row in rows {
            let id = format!("{prefix}:{}", row.id);
            map.insert(
                figure_key(&id, "held"),
                format!("{}/{}h", row.held, row.hours),
            );
            map.insert(figure_key(&id, "entry"), format_amount(row.entry));
            map.insert(
                figure_key(&id, "return"),
                format_signed_percent(row.instant),
            );
            map.insert(
                figure_key(&id, "profit"),
                row.profit.map_or_else(String::new, format_signed),
            );
        }
    }
    map
}

/// PoE 1 Divination Cards flip board (`Single` turn-in + `Chained`).
#[component]
pub fn CardsView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    initial_budget: Option<String>,
    close_detail_seq: u64,
    on_budget_change: EventHandler<(Game, Option<String>)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let notif_bus = use_context::<NotificationBus>();
    let floor_verify = try_use_context::<FloorVerifyHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Cards, game)));

    let mut tab = use_signal(|| {
        if init_saved.mode == Some(1) {
            CardTab::Chained
        } else {
            CardTab::One
        }
    });
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut regex_min_chaos = use_signal(|| "10".to_owned());
    let mut copying_regex = use_signal(|| false);
    let mut budget = use_budget_state(game, initial_budget.as_deref(), on_budget_change);
    let vboard = use_virtual_board("cards-board");
    let mut selected_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<CardsBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight = use_signal(|| Option::<Task>::None);
    let mut last_scope = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut latest_view_key = use_signal(String::new);
    let mut tab_swapped = use_signal(|| false);
    let mut last_league_scope = use_signal(|| {
        init_saved
            .scope_key
            .as_deref()
            .and_then(|s| s.rsplit_once(':'))
            .map_or_default(|(ls, _)| ls.to_owned())
    });
    let mut last_close = use_signal(|| close_detail_seq);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        mem_save.set_board(
            ToolId::Cards,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(u8::from(tab() == CardTab::Chained)),
                selected: selected_id(),
                ..SavedViewState::default()
            },
        );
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
    let scope_key = format!("{league_scope}:{:?}", budget.applied());

    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            budget.applied(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, cur_budget, _rev, manual)| {
            if let Some(prev) = inflight.write().take() {
                prev.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            if cur_game != Game::Poe1 {
                last_scope.set(String::new());
                diff_tracker.write().reset();
                tab_swapped.set(false);
                board_state.set(None);
                selected_id.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            }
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
                api.invalidate_board(BoardEventKind::Cards);
            }

            let scope_now = scope_key.clone();
            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            let prev_league_scope = last_league_scope.peek().clone();
            let league_changed = should_reset_on_scope_change(&prev_league_scope, &league_scope);
            if prev_league_scope != league_scope {
                last_league_scope.set(league_scope.clone());
            }
            if !same_scope {
                last_scope.set(scope_now.clone());
                if league_changed {
                    board_state.set(None);
                    selected_id.set(None);
                }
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
                match api.cards(cur_game, &league_name, cur_budget).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            cards_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load cards board");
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

    let mut sort_col = use_signal(|| CardsSortCol::Profit);
    let mut sort_dir = use_signal(|| SortDir::Desc);

    let row_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        let cur_tab = tab();
        let needle = search.committed_value().trim().to_ascii_lowercase();
        let cur_sort_col = sort_col();
        let cur_sort_dir = sort_dir();
        let src = match cur_tab {
            CardTab::One => &b.one,
            CardTab::Chained => &b.best,
        };
        let mut indices: Vec<usize> = src
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                needle.is_empty()
                    || r.legs.iter().any(|l| {
                        l.from_name.to_ascii_lowercase().contains(&needle)
                            || l.to_name.to_ascii_lowercase().contains(&needle)
                    })
            })
            .map(|(i, _)| i)
            .collect();
        if !(cur_sort_col == CardsSortCol::Profit && cur_sort_dir == SortDir::Desc) {
            indices.sort_by(|&ia, &ib| {
                let a = &src[ia];
                let b_row = &src[ib];
                let ord = match cur_sort_col {
                    CardsSortCol::Flip => {
                        cmp_str_ci(&card_path(a), &card_path(b_row), cur_sort_dir)
                    }
                    CardsSortCol::Held => cur_sort_dir.apply(a.held.cmp(&b_row.held)),
                    CardsSortCol::Entry => cmp_f64(a.entry, b_row.entry, cur_sort_dir),
                    CardsSortCol::Return => cmp_f64(a.instant, b_row.instant, cur_sort_dir),
                    CardsSortCol::Profit => cmp_opt_f64(a.profit, b_row.profit, cur_sort_dir),
                };
                ord.then_with(|| a.id.cmp(&b_row.id))
            });
        }
        Arc::from(indices)
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let needle = search.committed_value().trim().to_ascii_lowercase();
    let cur_tab = tab();
    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let row_indices = row_indices_memo();

    let vwin = vboard.window(row_indices.len());
    let view_key = format!(
        "{cur_tab:?}|{cur_sort_col:?}|{cur_sort_dir:?}|{needle}|{}..{}",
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
    let diff_prefix = match cur_tab {
        CardTab::One => "one",
        CardTab::Chained => "ch",
    };
    let board_enter_cls = if tab_swapped() {
        "board-tab-settle"
    } else {
        "board-enter"
    };

    let unique_ranges = snap.as_ref().map_or_default(|b| b.unique_ranges.clone());
    let open_row = selected_id().and_then(|id| {
        snap.as_ref().and_then(|b| {
            let src = match cur_tab {
                CardTab::One => &b.one,
                CardTab::Chained => &b.best,
            };
            src.iter().find(|r| r.id == id).cloned()
        })
    });
    let present_row = use_presence_value(open_row, DEFAULT_EXIT_MS);
    let pane_cls = if present_row.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let regex_min_parsed = parse_threshold_input(&regex_min_chaos());
    let regex_min_invalid = regex_min_parsed.is_err();
    let mut regex_copy_seq = use_signal(|| 0u64);
    let mut active_regex_league = use_signal(|| league.clone());
    if *active_regex_league.peek() != league {
        active_regex_league.set(league.clone());
        let next = regex_copy_seq.peek().wrapping_add(1);
        regex_copy_seq.set(next);
        copying_regex.set(false);
    }

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "{ToolId::Cards.label()}"
                    }
                    div { class: "flex flex-wrap items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "Exchange · poe.ninja".to_owned() }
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
                        id: "cards-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter card or reward…".to_owned(),
                        aria_label: "Filter divination cards".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    BudgetWell {
                        id: "cards-budget".to_owned(),
                        state: budget,
                    }

                    div { class: "seg", role: "group", aria_label: "Card flip mode",
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (tab() == CardTab::One).to_string(),
                            onclick: move |_| {
                                if *tab.peek() != CardTab::One {
                                    tab.set(CardTab::One);
                                    tab_swapped.set(true);
                                }
                                selected_id.set(None);
                                vboard.reset();
                            },
                            "Single"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn",
                            aria_pressed: (tab() == CardTab::Chained).to_string(),
                            onclick: move |_| {
                                if *tab.peek() != CardTab::Chained {
                                    tab.set(CardTab::Chained);
                                    tab_swapped.set(true);
                                }
                                selected_id.set(None);
                                vboard.reset();
                            },
                            "Chained"
                        }
                    }

                    div { class: "flex items-center gap-1.5",
                        label {
                            r#for: "cards-regex-min",
                            class: "label-sc",
                            title: "Minimum Chaos value for Divination Card stash regex",
                            "Min c"
                        }
                        input {
                            id: "cards-regex-min",
                            r#type: "text",
                            inputmode: "decimal",
                            class: if regex_min_invalid {
                                "field field-sm field-error nums w-18 text-right"
                            } else {
                                "field field-sm nums w-18 text-right"
                            },
                            aria_invalid: regex_min_invalid.to_string(),
                            aria_describedby: if regex_min_invalid {
                                Some("cards-regex-min-err")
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
                            disabled: !has_client || league.is_none() || copying_regex() || regex_min_invalid,
                            title: "Copy Divination Card search regex for cards at or above threshold",
                            onclick: {
                                let fv = floor_verify.clone();
                                let api_copy = client.clone();
                                let lg_copy = league.clone();
                                move |_| {
                                    let Some(league_name) = lg_copy.clone() else {
                                        return;
                                    };
                                    let min_c = match parse_threshold_input(&regex_min_chaos()) {
                                        Ok(v) => v,
                                        Err(err) => {
                                            notif_bus.emit(system_warning(err, None, true));
                                            return;
                                        }
                                    };
                                    let fv_inner = fv.clone();
                                    let api_inner = api_copy.clone();
                                    let req_seq = regex_copy_seq.peek().wrapping_add(1);
                                    regex_copy_seq.set(req_seq);
                                    copying_regex.set(true);
                                    spawn(async move {
                                        let built = if let Some(handle) = fv_inner {
                                            handle
                                                .ensure_price_index(game, &league_name)
                                                .await
                                                .map(|lookup| {
                                                    build_value_regex(
                                                        lookup.response(),
                                                        "divination_cards",
                                                        min_c,
                                                        ThresholdUnit::Chaos,
                                                    )
                                                })
                                        } else if let Some(api) = api_inner {
                                            api.price_index(game, &league_name).await.ok().map(
                                                |idx| {
                                                    build_value_regex(
                                                        &idx,
                                                        "divination_cards",
                                                        min_c,
                                                        ThresholdUnit::Chaos,
                                                    )
                                                },
                                            )
                                        } else {
                                            None
                                        };
                                        if *regex_copy_seq.peek() != req_seq {
                                            return;
                                        }
                                        copying_regex.set(false);
                                        let Some(built) = built else {
                                            notif_bus.emit(system_warning(
                                                "Could not load Divination Card prices.",
                                                None,
                                                true,
                                            ));
                                            return;
                                        };
                                        if built.regex.is_empty() {
                                            notif_bus.emit(ephemeral_info(format!(
                                                "No cards at or above {} c.",
                                                format_amount(min_c)
                                            )));
                                        } else if copy_to_clipboard(&built.regex) {
                                            notif_bus.emit(ephemeral_info(format_copy_toast(
                                                "Divination Card regex",
                                                &built,
                                                "cards",
                                            )));
                                        } else {
                                            notif_bus.emit(clipboard_error_alert());
                                        }
                                    });
                                }
                            },
                            Glyph { kind: GlyphKind::Copy, size: 13 }
                            span { if copying_regex() { "Loading…" } else { "Copy Regex" } }
                        }
                    }
                }

                FieldErrorBanner {
                    id: Some("cards-regex-min-err".to_owned()),
                    error: regex_min_parsed.as_ref().err().cloned(),
                }

                BudgetErrorStrip {
                    id: "cards-budget".to_owned(),
                    state: budget,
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
                        note: Some("Could not connect to api.avarum.io to load Cards.".to_owned()),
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
                        title: "Could not load Divination Cards".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if row_indices.is_empty() {
                    if !needle.is_empty() || budget.applied().is_some() {
                        EmptyState {
                            title: "No card flips match".to_owned(),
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
                            if budget.applied().is_some() {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| {
                                        budget.clear();
                                        vboard.reset();
                                    },
                                    "Clear budget"
                                }
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No Divination Card data for this league yet".to_owned(),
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
                    for tab_k in [cur_tab] {
                        div {
                            key: "cards-{tab_k:?}",
                            class: if loading() && snap.is_some() {
                                "board-card short-vp-board refetch-dim-wrap refetch-dim {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1"
                            } else {
                                "board-card short-vp-board refetch-dim-wrap {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1"
                            },
                            aria_busy: (loading() && snap.is_some()).to_string(),
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (row_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: "Flip".to_owned(),
                                        active: cur_sort_col == CardsSortCol::Flip,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                CardsSortCol::Flip,
                                                CardsSortCol::Flip.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Held".to_owned(),
                                        active: cur_sort_col == CardsSortCol::Held,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != CardsSortCol::Held,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                CardsSortCol::Held,
                                                CardsSortCol::Held.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Entry".to_owned(),
                                        active: cur_sort_col == CardsSortCol::Entry,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort_col != CardsSortCol::Entry,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                CardsSortCol::Entry,
                                                CardsSortCol::Entry.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Return".to_owned(),
                                        active: cur_sort_col == CardsSortCol::Return,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                CardsSortCol::Return,
                                                CardsSortCol::Return.default_dir(),
                                            );
                                            sort_col.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Profit".to_owned(),
                                        active: cur_sort_col == CardsSortCol::Profit,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_col.peek(),
                                                *sort_dir.peek(),
                                                CardsSortCol::Profit,
                                                CardsSortCol::Profit.default_dir(),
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
                                for (offset, row) in row_indices[vwin.start..vwin.end]
                                    .iter()
                                    .filter_map(|&idx| {
                                        snap.as_ref().and_then(|b| {
                                            let src = match cur_tab {
                                                CardTab::One => &b.one,
                                                CardTab::Chained => &b.best,
                                            };
                                            src.get(idx)
                                        })
                                    })
                                    .enumerate()
                                {
                                    {
                                        let row_idx = vwin.start + offset;
                                        let total_len = row_indices.len();
                                        let id = row.id.clone();
                                        let id_key = row.id.clone();
                                        let diff_id = format!("{diff_prefix}:{id}");
                                        let is_open = selected_id().as_deref() == Some(id.as_str());
                                        let is_muted = row.profit.is_none_or(|p| p <= 0.0);
                                        let is_thin = row_unique_range(row, &unique_ranges)
                                            .is_some_and(|r| r.thin);
                                        let path = card_path(row);
                                        let held_tint = diff_snap.tint_class(&view_key, &figure_key(&diff_id, "held"));
                                        let entry_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_id, "entry"));
                                        let return_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_id, "return"));
                                        let profit_gen = diff_snap.gen_for(&view_key, &figure_key(&diff_id, "profit"));

                                        rsx! {
                                            tr {
                                                id: "cards-row-{row_idx}",
                                                key: "{id}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": is_muted.to_string(),
                                                "data-stale": is_stale.to_string(),
                                                onclick: move |_| {
                                                    selected_id.set(if is_open { None } else { Some(id.clone()) });
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "cards-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        selected_id.set(if is_open { None } else { Some(id_key.clone()) });
                                                    }
                                                    Some(BoardRowAction::Close) => selected_id.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[380px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        span { class: "row-primary truncate", title: "{path}", "{path}" }
                                                        span { class: "tag shrink-0",
                                                            span { class: "nums", "{row.legs.len()}" }
                                                            " steps"
                                                        }
                                                        if is_thin {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Thin"
                                                            }
                                                        }
                                                        if is_stale {
                                                            span { class: "sr-only", " (stale)" }
                                                        }
                                                    }
                                                }
                                                td {
                                                    class: if cur_sort_col == CardsSortCol::Held {
                                                        "nums text-right text-xs text-muted"
                                                    } else {
                                                        "board-detail nums text-right text-xs text-muted"
                                                    },
                                                    span { class: "{held_tint}", "{row.held}/{row.hours}h" }
                                                }
                                                td {
                                                    class: if cur_sort_col == CardsSortCol::Entry {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    },
                                                    PriceFigure { value: row.entry, unit: "div".to_owned(), change_gen: entry_gen, muted: is_muted }
                                                }
                                                td { class: "text-right",
                                                    SignedPercent { ratio: row.instant, change_gen: return_gen, muted: is_muted }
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
                                if vwin.bottom_spacer_px > 0 {
                                    BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                                }
                            }
                        }
                    }
                    }
                }
            }

            if let Some((row, pane_phase)) = present_row {
                {
                    let unique_range = row_unique_range(&row, &unique_ranges).copied();
                    rsx! {
                        CardDetailPane {
                            row,
                            game,
                            league: league.clone(),
                            divine_chaos: snap.as_ref().and_then(|b| {
                                b.divine_worth
                                    .filter(|d| {
                                        d.currency == PricingCurrency::Chaos
                                            && d.rate.is_finite()
                                            && d.rate > 0.0
                                    })
                                    .map(|d| d.rate)
                            }),
                            applied_budget: budget.applied(),
                            unique_range,
                            phase: Some(pane_phase),
                            on_navigate,
                            onclose: move |()| selected_id.set(None),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn CardDetailPane(
    row: LoopRow,
    game: Game,
    league: Option<String>,
    divine_chaos: Option<f64>,
    applied_budget: Option<f64>,
    unique_range: Option<UniquePriceRange>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let has_trade_site = row.legs.iter().any(|l| l.kind == LoopLegKind::TradeSite);
    let profit_label = if has_trade_site {
        "Turn-In Profit"
    } else {
        "Pass Profit"
    };
    let mut stats = vec![
        WindowStat {
            label: "Steps".to_owned(),
            value: row.legs.len().to_string(),
        },
        WindowStat {
            label: "Held".to_owned(),
            value: format!("{}/{}h", row.held, row.hours),
        },
        WindowStat {
            label: "Return".to_owned(),
            value: crate::format::format_signed_percent(row.instant),
        },
    ];
    if let Some(range) = unique_range
        && range.has_spread()
    {
        stats.push(WindowStat {
            label: "Floor – Max".to_owned(),
            value: format_unique_range(range.floor_chaos, range.max_chaos, divine_chaos),
        });
    }

    let can_recompute_div = row.profit.is_some()
        && row.run.is_some()
        && divine_chaos.is_some_and(|r| r.is_finite() && r > 0.0);
    let mut verify_legs = Vec::new();
    for (idx, leg) in row.legs.iter().enumerate() {
        if leg.kind != LoopLegKind::TradeSite {
            continue;
        }
        let Some(target) = parse_card_trade_site_target(&leg.from) else {
            continue;
        };
        #[allow(clippy::cast_precision_loss)]
        let qty = row
            .run
            .as_ref()
            .and_then(|r| r.amounts.get(idx).copied())
            .map_or(1.0, |q| q as f64);
        verify_legs.push(FloorLegSpec {
            id: format!("trade-{idx}"),
            role: if can_recompute_div {
                FloorLegRole::Sell
            } else {
                FloorLegRole::Reference
            },
            label: clean_leg_name(&leg.from_name),
            target,
            estimate_base: Some(leg.latest.best),
            qty,
            primary: true,
        });
    }
    let verify_headline = match (
        row.profit,
        divine_chaos.filter(|&r| r.is_finite() && r > 0.0),
    ) {
        (Some(p), Some(div_rate)) if can_recompute_div => FloorHeadlineMode::Profit {
            estimate: p,
            unit: "div".to_owned(),
            delta_scale: 1.0 / div_rate,
        },
        _ => FloorHeadlineMode::Profit {
            estimate: 0.0,
            unit: "c".to_owned(),
            delta_scale: 1.0,
        },
    };
    let row_scope_key = format!("card:{}", row.id);

    rsx! {
        DetailPane {
            title: card_path(&row),
            swap_key: Some(row.id.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "rule-taper" }
                }
                if let Some(p) = row.profit {
                    div { class: "flex items-baseline justify-between gap-3 py-1",
                        span { class: "label-sc",
                            if let Some(tip) = market_jargon_tip(profit_label) {
                                Tip {
                                    label: profit_label.to_owned(),
                                    detail: tip.to_owned(),
                                }
                            } else {
                                "{profit_label}"
                            }
                        }
                        SignedFigure {
                            value: p,
                            unit: "div".to_owned(),
                            size: FigureSize::Glance,
                            muted: p <= 0.0,
                        }
                    }
                } else {
                    div { class: "flex items-center justify-between gap-3 py-1",
                        span { class: "label-sc",
                            if let Some(tip) = market_jargon_tip(profit_label) {
                                Tip {
                                    label: profit_label.to_owned(),
                                    detail: tip.to_owned(),
                                }
                            } else {
                                "{profit_label}"
                            }
                        }
                        span { class: "tag tag-warn",
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            if applied_budget.is_some_and(|b| row.entry > b) {
                                "Exceeds budget"
                            } else {
                                "Below minimum stack"
                            }
                        }
                    }
                }
                ol { class: "space-y-2",
                    for (idx, leg) in row.legs.iter().enumerate() {
                        {
                            let (cls, action, color) = match leg.kind {
                                LoopLegKind::Buy => ("step-buy", "Buy", "text-buy"),
                                LoopLegKind::Sell | LoopLegKind::TradeSite => ("step-sell", "Sell", "text-sell"),
                                LoopLegKind::TurnIn => ("step-neutral", "Turn in", "text-label"),
                                LoopLegKind::Unknown => ("step-neutral", "Step", "text-label"),
                            };
                            let in_q = row.run.as_ref().and_then(|r| r.amounts.get(idx).copied());
                            let out_q = row.run.as_ref().and_then(|r| r.amounts.get(idx + 1).copied());
                            let market_id = leg.market.as_ref().map(|m| m.id);
                            let from_lbl = clean_leg_name(&leg.from_name);
                            let to_lbl = clean_leg_name(&leg.to_name);

                            rsx! {
                                li { class: "{cls} flex items-center justify-between gap-2 px-3 py-2.5",
                                    div { class: "min-w-0 space-y-0.5",
                                        div { class: "flex items-center gap-2",
                                            span { class: "nums text-xs font-medium {color}", "{idx + 1}" }
                                            span { class: "label-sc {color}", "{action}" }
                                            span { class: "truncate text-sm text-value", "{from_lbl} → {to_lbl}" }
                                        }
                                        if let (Some(qi), Some(qo)) = (in_q, out_q) {
                                            div { class: "nums text-xs text-muted",
                                                "{format_int(qi)} {from_lbl} → {format_int(qo)} {to_lbl}"
                                            }
                                        } else if leg.kind == LoopLegKind::TurnIn {
                                            div { class: "nums text-xs text-muted",
                                                "{leg.stack} cards → {leg.count}× {to_lbl}"
                                            }
                                        }
                                        if leg.kind == LoopLegKind::TradeSite || leg.listings.is_some() {
                                            div { class: "flex items-center gap-2 text-xs text-faint",
                                                if let Some(l) = leg.listings {
                                                    span {
                                                        "Trade site · "
                                                        span { class: "nums", "{format_signed_int(l)}" }
                                                        " listed"
                                                    }
                                                } else {
                                                    span { "Trade site" }
                                                }
                                                if leg.kind == LoopLegKind::TradeSite
                                                    && unique_range.is_some_and(|r| r.thin)
                                                {
                                                    span { class: "tag tag-warn",
                                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                                        "Thin"
                                                    }
                                                }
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

            if !verify_legs.is_empty() {
                FloorVerifySection {
                    row_scope_key,
                    game,
                    league,
                    base_unit: "c".to_owned(),
                    headline: verify_headline,
                    legs: verify_legs,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use avarum_core::loops::{LegRates, LoopLeg};

    use super::*;

    #[test]
    fn clean_leg_name_shortens_metadata_paths_and_card_path_joins_legs() {
        assert_eq!(
            clean_leg_name("Metadata/Items/DivinationCards/DivinationCardTheDoctor"),
            "…/DivinationCards/DivinationCardTheDoctor"
        );
        assert_eq!(clean_leg_name("The Doctor"), "The Doctor");

        let row = LoopRow {
            id: "doc".to_owned(),
            legs: vec![
                LoopLeg {
                    kind: LoopLegKind::Buy,
                    from: "c".to_owned(),
                    to: "card".to_owned(),
                    from_name: "Chaos Orb".to_owned(),
                    to_name: "The Doctor".to_owned(),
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
                    stack: 0,
                    count: 0,
                    listings: None,
                    receive_gold_fee: None,
                },
                LoopLeg {
                    kind: LoopLegKind::TurnIn,
                    from: "card".to_owned(),
                    to: "hh".to_owned(),
                    from_name: "The Doctor".to_owned(),
                    to_name: "Headhunter".to_owned(),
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
                    stack: 8,
                    count: 1,
                    listings: None,
                    receive_gold_fee: None,
                },
            ],
            instant: 0.12,
            conversion: 1.0,
            start_worth: 1.0,
            turnover: Some(10.0),
            listed: Some(10.0),
            entry: 1.0,
            held: 5,
            hours: 6,
            is_new: false,
            run: None,
            profit: None,
            gold: avarum_core::quotes::GoldCost::default(),
            gold_capped_out: false,
        };
        assert_eq!(card_path(&row), "Chaos Orb → The Doctor → Headhunter");
    }

    #[test]
    fn format_unique_range_switches_units_cleanly() {
        // Both endpoints >= 0.90 div -> shared div suffix (Mageblood).
        assert_eq!(
            format_unique_range(11_600.0, 539_168.0, Some(234.0)),
            "49.6 – 2,304 div"
        );
        // Floor in chaos, max in div -> explicit per-endpoint units (Voices).
        assert_eq!(
            format_unique_range(1.0, 372_000.0, Some(234.0)),
            "1 c – 1,590 div"
        );
        // Both in chaos when divine rate is absent.
        assert_eq!(format_unique_range(100.0, 300.0, None), "100 – 300 c");
    }
}

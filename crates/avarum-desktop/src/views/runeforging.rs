//! PoE 2 Verisium Anvil Runeforging / Runemastered unique upgrade board with
//! tier filter, search, liquidity toggle, sortable columns, and recipe detail pane.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::api::BoardEventKind;
use avarum_core::runeforging::{RuneforgingBoard, RuneforgingRow, RuneforgingTier};
use avarum_core::trade_query::CraftTradeTarget;
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::floor_verify::{FloorHeadlineMode, FloorLegRole, FloorLegSpec};
use crate::format::{
    format_amount, format_clean_amount, format_int, format_signed, format_signed_percent,
    format_timestamp_freshness,
};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::floor_verify_panel::FloorVerifySection;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key};
use crate::ui::price_check_parts::{format_dual_price_parts, scale_signed_dual_price};
use crate::ui::primitives::{
    AlternateLeagueButton, BOARD_TALL_ROW_HEIGHT_PX, BoardErrorState, BoardRefreshErrorBanner,
    BoardRowAction, BoardSearchInput, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState,
    FigureSize, FreshnessNote, ItemIcon, LeagueUnavailableState, PresencePhase, PriceFigure,
    SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SkeletonBoard, SortDir, SortableColHead,
    SwitchToggle, WindowStat, cmp_f64, cmp_opt_u64, next_sort_state, use_debounced_query,
    use_presence_value, use_virtual_board_with_row_height,
};

/// Tier filter selection for the Runeforging board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TierFilter {
    /// Show both Runeforged and Runemastered upgrades.
    #[default]
    All,
    /// Show only Runeforged upgrades.
    Runeforged,
    /// Show only Runemastered upgrades.
    Runemastered,
}

impl TierFilter {
    const ALL: [Self; 3] = [Self::All, Self::Runeforged, Self::Runemastered];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Runeforged => "Runeforged",
            Self::Runemastered => "Runemastered",
        }
    }

    const fn to_u8(self) -> u8 {
        match self {
            Self::All => 0,
            Self::Runeforged => 1,
            Self::Runemastered => 2,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Runeforged,
            2 => Self::Runemastered,
            _ => Self::All,
        }
    }

    const fn matches(self, tier: RuneforgingTier) -> bool {
        match self {
            Self::All => true,
            Self::Runeforged => matches!(tier, RuneforgingTier::Runeforged),
            Self::Runemastered => matches!(tier, RuneforgingTier::Runemastered),
        }
    }
}

/// Active sort column for the Runeforging board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RuneforgingSort {
    /// Highest net profit first (default; liquid rows ranked before thin).
    #[default]
    Profit,
    /// Highest relative margin first (liquid rows ranked before thin).
    Margin,
    /// Highest total cost first.
    Cost,
    /// Highest upgraded unique sale price first.
    Output,
    /// Deepest upgraded unique listing count first.
    Listings,
}

impl RuneforgingSort {
    const fn to_u8(self) -> u8 {
        match self {
            Self::Profit => 0,
            Self::Margin => 1,
            Self::Cost => 2,
            Self::Output => 3,
            Self::Listings => 4,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Margin,
            2 => Self::Cost,
            3 => Self::Output,
            4 => Self::Listings,
            _ => Self::Profit,
        }
    }
}

fn format_listing_count(count: i64) -> String {
    format_int(u64::try_from(count).unwrap_or(0))
}

fn format_listings_pair(base: Option<i64>, output: Option<i64>) -> String {
    let left = base.map_or_else(|| "—".to_owned(), format_listing_count);
    let right = output.map_or_else(|| "—".to_owned(), format_listing_count);
    format!("{left} → {right}")
}

/// Convenience wrapper for descending sort tests.
#[cfg(test)]
#[must_use]
fn filter_and_sort_rows(
    rows: &[RuneforgingRow],
    tier_filter: TierFilter,
    include_thin: bool,
    needle: &str,
    sort: RuneforgingSort,
) -> Vec<RuneforgingRow> {
    filter_and_sort_rows_dir(rows, tier_filter, include_thin, needle, sort, SortDir::Desc)
}

fn filter_and_sort_row_indices(
    rows: &[RuneforgingRow],
    tier_filter: TierFilter,
    include_thin: bool,
    needle: &str,
    sort: RuneforgingSort,
    sort_dir: SortDir,
) -> Vec<usize> {
    let q = needle.trim().to_ascii_lowercase();
    let mut out: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| tier_filter.matches(r.tier))
        .filter(|(_, r)| include_thin || !r.thin)
        .filter(|(_, r)| {
            q.is_empty()
                || r.unique_name.to_ascii_lowercase().contains(&q)
                || r.target_unique_name.to_ascii_lowercase().contains(&q)
                || r.orig_base_name.to_ascii_lowercase().contains(&q)
                || r.new_base_name.to_ascii_lowercase().contains(&q)
                || r.materials
                    .iter()
                    .any(|m| m.name.to_ascii_lowercase().contains(&q))
        })
        .map(|(idx, _)| idx)
        .collect();

    out.sort_by(|&ai, &bi| {
        let a = &rows[ai];
        let b = &rows[bi];
        a.thin
            .cmp(&b.thin)
            .then_with(|| match sort {
                RuneforgingSort::Profit => cmp_f64(a.profit, b.profit, sort_dir),
                RuneforgingSort::Margin => cmp_f64(a.margin, b.margin, sort_dir),
                RuneforgingSort::Cost => cmp_f64(a.total_cost, b.total_cost, sort_dir),
                RuneforgingSort::Output => cmp_f64(a.output_value, b.output_value, sort_dir),
                RuneforgingSort::Listings => {
                    let a_out = a.output_listings.and_then(|v| u64::try_from(v).ok());
                    let b_out = b.output_listings.and_then(|v| u64::try_from(v).ok());
                    let a_base = a.base_listings.and_then(|v| u64::try_from(v).ok());
                    let b_base = b.base_listings.and_then(|v| u64::try_from(v).ok());
                    cmp_opt_u64(a_out, b_out, sort_dir)
                        .then_with(|| cmp_opt_u64(a_base, b_base, sort_dir))
                }
            })
            .then_with(|| b.profit.total_cmp(&a.profit))
            .then_with(|| a.unique_name.cmp(&b.unique_name))
            .then_with(|| a.craft_key.cmp(&b.craft_key))
    });
    out
}

/// Pure filter and bidirectional sort helper applied to [`RuneforgingBoard::rows`].
#[cfg(test)]
#[must_use]
pub fn filter_and_sort_rows_dir(
    rows: &[RuneforgingRow],
    tier_filter: TierFilter,
    include_thin: bool,
    needle: &str,
    sort: RuneforgingSort,
    sort_dir: SortDir,
) -> Vec<RuneforgingRow> {
    filter_and_sort_row_indices(rows, tier_filter, include_thin, needle, sort, sort_dir)
        .into_iter()
        .map(|idx| rows[idx].clone())
        .collect()
}

/// Formats a dual currency price `(primary_value, primary_unit, secondary_label)`
/// preferring `div` when the magnitude reaches the Divine display threshold.
fn dual_price(
    amount_base: f64,
    base_unit: &str,
    divine_rate: Option<f64>,
) -> (f64, String, Option<String>) {
    let (_, primary_unit, sec) = format_dual_price_parts(amount_base, base_unit, divine_rate);
    let primary_val = if primary_unit == "div" {
        divine_rate
            .filter(|&dr| dr.is_finite() && dr > 0.0)
            .map_or(amount_base, |dr| amount_base / dr)
    } else {
        amount_base
    };
    (primary_val, primary_unit, sec)
}

/// Formats a signed dual currency delta `(primary_value, primary_unit, secondary_label)`,
/// switching both positive and negative values to `div` when magnitude reaches `DIVINE_SWITCH_RATIO`.
fn signed_dual_price(
    amount_base: f64,
    base_unit: &str,
    divine_rate: Option<f64>,
) -> (f64, String, Option<String>) {
    let (primary_val, primary_unit) = scale_signed_dual_price(amount_base, base_unit, divine_rate);
    let sec =
        (primary_unit == "div").then(|| format!("{} {base_unit}", format_signed(amount_base)));
    (primary_val, primary_unit, sec)
}

/// Builds the two live GGG Trade verification legs (base unique buy + upgraded
/// unique sell) for one PoE 2 Runeforging row.
///
/// Varianted `poe.ninja` pairs downgrade to `Reference` legs without profit
/// deltas because GGG Trade unique search does not isolate arbitrary `poe.ninja`
/// variant labels.
fn build_runeforging_verify_legs(row: &RuneforgingRow) -> Vec<FloorLegSpec> {
    let has_variant = row.variant.as_deref().is_some_and(|v| !v.trim().is_empty());
    let variant_suffix = if has_variant { " (any variant)" } else { "" };
    vec![
        FloorLegSpec {
            id: "buy-base".to_owned(),
            role: if has_variant {
                FloorLegRole::Reference
            } else {
                FloorLegRole::Buy
            },
            label: format!(
                "{} ({}){variant_suffix}",
                row.unique_name, row.orig_base_name
            ),
            target: CraftTradeTarget::Unique {
                name: row.unique_name.clone(),
                base_type: Some(row.orig_base_name.clone()),
                variant: row.variant.clone(),
                min_links: None,
                max_links: None,
                corrupted: Some(false),
                relic: false,
            },
            estimate_base: (!has_variant).then_some(row.base_cost),
            qty: 1.0,
            primary: true,
        },
        FloorLegSpec {
            id: "sell-upgraded".to_owned(),
            role: if has_variant {
                FloorLegRole::Reference
            } else {
                FloorLegRole::Sell
            },
            label: format!(
                "{} ({}){variant_suffix}",
                row.target_unique_name, row.new_base_name
            ),
            target: CraftTradeTarget::Unique {
                name: row.target_unique_name.clone(),
                base_type: Some(row.new_base_name.clone()),
                variant: row.variant.clone(),
                min_links: None,
                max_links: None,
                corrupted: Some(false),
                relic: false,
            },
            estimate_base: (!has_variant).then_some(row.output_value),
            qty: 1.0,
            primary: true,
        },
    ]
}

/// Builds the headline profit comparison mode for [`FloorVerifySection`], matched
/// to the detail pane's primary currency unit (`ex` or `div`).
fn build_runeforging_verify_headline(
    row: &RuneforgingRow,
    base_unit: &str,
    divine_rate: Option<f64>,
) -> FloorHeadlineMode {
    let (prof_val, prof_unit, _) = signed_dual_price(row.profit, base_unit, divine_rate);
    let delta_scale = if prof_unit == "div" {
        divine_rate
            .filter(|&dr| dr.is_finite() && dr > 0.0)
            .map_or(1.0, |dr| 1.0 / dr)
    } else {
        1.0
    };
    FloorHeadlineMode::Profit {
        estimate: prof_val,
        unit: prof_unit,
        delta_scale,
    }
}

fn runeforging_figure_snapshot(board: &RuneforgingBoard) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for row in &board.rows {
        let (cost_val, cost_unit, _) =
            dual_price(row.total_cost, &board.base_unit, board.divine_rate);
        let (out_val, out_unit, _) =
            dual_price(row.output_value, &board.base_unit, board.divine_rate);
        let (prof_val, prof_unit, _) =
            signed_dual_price(row.profit, &board.base_unit, board.divine_rate);
        map.insert(
            figure_key(&row.craft_key, "cost"),
            format!("{} {cost_unit}", format_amount(cost_val)),
        );
        map.insert(
            figure_key(&row.craft_key, "output"),
            format!("{} {out_unit}", format_amount(out_val)),
        );
        map.insert(
            figure_key(&row.craft_key, "profit"),
            format!("{} {prof_unit}", format_signed(prof_val)),
        );
        map.insert(
            figure_key(&row.craft_key, "margin"),
            format_signed_percent(row.margin),
        );
    }
    map
}

/// PoE 2 Verisium Anvil Runeforging unique upgrade board view.
#[allow(clippy::too_many_lines)]
#[component]
pub fn RuneforgingView(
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
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Runeforging, game)));

    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut tier_filter = use_signal(|| TierFilter::from_u8(init_saved.mode.unwrap_or(0)));
    let mut sort_by = use_signal(|| RuneforgingSort::from_u8(init_saved.sort.unwrap_or(0)));
    let mut sort_dir = use_signal(|| SortDir::Desc);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let vboard = use_virtual_board_with_row_height("runeforging-board", BOARD_TALL_ROW_HEIGHT_PX);
    let mut selected_key = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<RuneforgingBoard>>::None);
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
            ToolId::Runeforging,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(tier_filter().to_u8()),
                sort: Some(sort_by().to_u8()),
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

            if cur_game != Game::Poe2 {
                last_scope.set(String::new());
                diff_tracker.write().reset();
                board_state.set(None);
                selected_key.set(None);
                loading.set(false);
                error_msg.set(None);
                return;
            }

            let is_manual = manual != *last_manual.peek();
            if is_manual {
                last_manual.set(manual);
            }

            let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
                diff_tracker.write().reset();
                board_state.set(None);
                loading.set(false);
                error_msg.set(None);
                return;
            };

            let prev_scope = last_scope.peek().clone();
            let same_scope = prev_scope == scope_key;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_key);
            let scope_now = scope_key.clone();
            if !same_scope {
                last_scope.set(scope_now.clone());
                diff_tracker.write().reset();
                board_state.set(None);
                if scope_changed {
                    selected_key.set(None);
                    vboard.reset();
                }
                loading.set(true);
            } else if board_state.peek().is_none() || is_manual {
                loading.set(true);
            }

            if is_manual {
                api.invalidate_board(BoardEventKind::Runeforging);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.runeforging(cur_game, &league_name).await {
                    Ok(board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            runeforging_figure_snapshot(&board),
                        );
                        board_state.set(Some(Arc::new(board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load runeforging board");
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
        Arc::from(filter_and_sort_row_indices(
            &board.rows,
            tier_filter(),
            include_thin(),
            &search.committed_value(),
            sort_by(),
            sort_dir(),
        ))
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_timestamp_freshness(b.fetched_at, Utc::now().timestamp()));
    let is_stale = freshness.as_ref().is_some_and(|f| f.stale);
    let cur_tier = tier_filter();
    let cur_sort = sort_by();
    let cur_sort_dir = sort_dir();
    let show_thin = include_thin();
    let cur_search = search.committed_value();
    let row_indices = row_indices_memo();

    let base_unit = snap
        .as_ref()
        .map_or_else(|| "ex".to_owned(), |b| b.base_unit.clone());
    let divine_rate = snap.as_ref().and_then(|b| b.divine_rate);
    let key_materials = snap
        .as_ref()
        .map_or_else(Vec::new, |b| b.key_materials.clone());

    let open_row = selected_key().and_then(|key| {
        snap.as_ref()
            .and_then(|b| b.rows.iter().find(|r| r.craft_key == key).cloned())
    });
    let present_row = use_presence_value(open_row, DEFAULT_EXIT_MS);
    let pane_cls = if present_row.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let has_filters = !cur_search.trim().is_empty() || cur_tier != TierFilter::All || !show_thin;
    let vwin = vboard.window(row_indices.len());
    let view_key = format!(
        "{cur_tier:?}|{cur_sort:?}|{cur_sort_dir:?}|{show_thin}|{cur_search}|{}..{}",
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

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Runeforging"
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

                // Compact Verisium material strip
                if !key_materials.is_empty() {
                    div { class: "flex shrink-0 flex-wrap items-center gap-x-5 gap-y-1.5 rounded-sm border border-line bg-raised px-4 py-2 text-xs",
                        for mat in key_materials {
                            span {
                                key: "{mat.metadata_id}",
                                class: "inline-flex items-center gap-1.5 text-muted",
                                "{mat.name}: "
                                strong { class: "nums font-normal text-value",
                                    "{format_clean_amount(mat.unit_cost)} {base_unit}"
                                }
                                if mat.thin {
                                    span {
                                        class: "tag tag-warn shrink-0",
                                        title: "Thin market liquidity on this material.",
                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                        "Thin"
                                    }
                                }
                            }
                        }
                    }
                }

                // Toolbar: search, tier segmented filter, Thin toggle
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    BoardSearchInput {
                        id: "runeforging-search".to_owned(),
                        value: search.draft_value(),
                        placeholder: "Filter unique, base, or material…".to_owned(),
                        aria_label: "Filter Runeforging unique upgrades".to_owned(),
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    div {
                        class: "seg",
                        role: "group",
                        aria_label: "Filter by upgrade tier",
                        for tier_opt in TierFilter::ALL {
                            {
                                let active = cur_tier == tier_opt;
                                rsx! {
                                    button {
                                        key: "{tier_opt.label()}",
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: active.to_string(),
                                        onclick: move |_| {
                                            tier_filter.set(tier_opt);
                                            vboard.reset();
                                        },
                                        "{tier_opt.label()}"
                                    }
                                }
                            }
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
                        note: Some("Configure your Avarum server URL and API token to load Runeforging.".to_owned()),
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
                        title: "Could not load Runeforging".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if row_indices.is_empty() {
                    if has_filters {
                        EmptyState {
                            title: "No Runeforging upgrades match".to_owned(),
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-ghost",
                                onclick: move |_| {
                                    search.clear();
                                    tier_filter.set(TierFilter::All);
                                    include_thin.set(true);
                                    vboard.reset();
                                },
                                "Clear filters"
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No Runeforging data for this league yet".to_owned(),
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
                            aria_rowcount: (row_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    th { scope: "col", "Unique" }
                                    th { scope: "col", class: "board-detail", "Upgrade" }
                                    SortableColHead {
                                        label: "Listings".to_owned(),
                                        active: cur_sort == RuneforgingSort::Listings,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort != RuneforgingSort::Listings,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                RuneforgingSort::Listings,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Cost".to_owned(),
                                        active: cur_sort == RuneforgingSort::Cost,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                RuneforgingSort::Cost,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Output".to_owned(),
                                        active: cur_sort == RuneforgingSort::Output,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                RuneforgingSort::Output,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Profit".to_owned(),
                                        active: cur_sort == RuneforgingSort::Profit,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                RuneforgingSort::Profit,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: "Margin".to_owned(),
                                        active: cur_sort == RuneforgingSort::Margin,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort != RuneforgingSort::Margin,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort_by.peek(),
                                                *sort_dir.peek(),
                                                RuneforgingSort::Margin,
                                                SortDir::Desc,
                                            );
                                            sort_by.set(col);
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
                                            let row_idx = vwin.start + offset;
                                            let total_len = row_indices.len();
                                        let key_click = row.craft_key.clone();
                                        let key_kbd = row.craft_key.clone();
                                        let is_open = selected_key().as_deref() == Some(row.craft_key.as_str());
                                        let is_muted = row.thin || row.profit <= 0.0;
                                        let name_cls = if is_muted || is_stale {
                                            "row-primary truncate text-muted"
                                        } else {
                                            "row-primary truncate text-unique-text"
                                        };
                                        let icon_url = row.icon_file.as_deref().and_then(|f| {
                                            client.as_ref().map(|c| c.icon_url(f))
                                        });
                                        let display_title = if row.target_unique_name == row.unique_name {
                                            row.unique_name.clone()
                                        } else {
                                            format!("{} → {}", row.unique_name, row.target_unique_name)
                                        };
                                        let (cost_val, cost_unit, cost_sec) =
                                            dual_price(row.total_cost, &base_unit, divine_rate);
                                        let (out_val, out_unit, out_sec) =
                                            dual_price(row.output_value, &base_unit, divine_rate);
                                        let (prof_val, prof_unit, prof_sec) =
                                            signed_dual_price(row.profit, &base_unit, divine_rate);
                                        let cost_gen = diff_snap.gen_for(&view_key, &figure_key(&row.craft_key, "cost"));
                                        let out_gen = diff_snap.gen_for(&view_key, &figure_key(&row.craft_key, "output"));
                                        let prof_gen = diff_snap.gen_for(&view_key, &figure_key(&row.craft_key, "profit"));
                                        let margin_gen = diff_snap.gen_for(&view_key, &figure_key(&row.craft_key, "margin"));

                                        rsx! {
                                            tr {
                                                id: "runeforging-row-{row_idx}",
                                                key: "{row.craft_key}",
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
                                                    "runeforging-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        selected_key.set(if is_open { None } else { Some(key_kbd.clone()) });
                                                    }
                                                    Some(BoardRowAction::Close) => selected_key.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[320px]",
                                                    div { class: "flex min-w-0 items-center gap-2",
                                                        if let Some(url) = icon_url {
                                                            ItemIcon {
                                                                src: url,
                                                                size: 20,
                                                                lazy: true,
                                                                class: "h-5 w-5".to_owned(),
                                                            }
                                                        }
                                                        span { class: "{name_cls}", title: "{display_title}", "{display_title}" }
                                                        span { class: "tag shrink-0", "{row.tier.label()}" }
                                                        if row.thin {
                                                            span {
                                                                class: "tag tag-warn shrink-0",
                                                                title: "Thin liquidity: <10 plain listings, <20 upgraded listings, <2% upgraded share, or thin material quote.",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                "Thin"
                                                            }
                                                        }
                                                        if is_stale {
                                                            span { class: "sr-only", " (stale)" }
                                                        }
                                                    }
                                                }
                                                td { class: "board-detail max-w-[260px]",
                                                    div {
                                                        class: "flex items-center gap-1.5 truncate text-xs text-muted",
                                                        title: "{row.orig_base_name} → {row.new_base_name}",
                                                        span { class: "truncate", "{row.orig_base_name}" }
                                                        Glyph { kind: GlyphKind::ArrowRight, size: 11, class: "text-faint" }
                                                        span { class: "truncate text-body", "{row.new_base_name}" }
                                                    }
                                                }
                                                td {
                                                    class: if cur_sort == RuneforgingSort::Listings {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    },
                                                    span {
                                                        class: if is_muted {
                                                            "nums text-xs text-faint"
                                                        } else {
                                                            "nums text-xs text-muted"
                                                        },
                                                        title: "Plain → upgraded poe.ninja listings",
                                                        "{format_listings_pair(row.base_listings, row.output_listings)}"
                                                    }
                                                }
                                                td { class: "text-right",
                                                    div { class: "flex flex-col items-end",
                                                        PriceFigure { value: cost_val, unit: cost_unit, change_gen: cost_gen, muted: is_muted }
                                                        if let Some(sec) = cost_sec {
                                                            span { class: "nums text-xs text-faint", "{sec}" }
                                                        }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    div { class: "flex flex-col items-end",
                                                        PriceFigure { value: out_val, unit: out_unit, change_gen: out_gen, muted: is_muted }
                                                        if let Some(sec) = out_sec {
                                                            span { class: "nums text-xs text-faint", "{sec}" }
                                                        }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    div { class: "flex flex-col items-end",
                                                        SignedFigure { value: prof_val, unit: prof_unit, change_gen: prof_gen, muted: is_muted }
                                                        if let Some(sec) = prof_sec {
                                                            span { class: "nums text-xs text-faint", "{sec}" }
                                                        }
                                                    }
                                                }
                                                td { class: if cur_sort == RuneforgingSort::Margin { "text-right" } else { "board-detail text-right" },
                                                    SignedPercent { ratio: row.margin, change_gen: margin_gen, muted: is_muted }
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
                RuneforgingDetailPane {
                    row,
                    game,
                    league: league.clone(),
                    base_unit,
                    divine_rate,
                    phase: Some(pane_phase),
                    on_navigate,
                    onclose: move |()| selected_key.set(None),
                }
            }
        }
    }
}

#[component]
fn RuneforgingDetailPane(
    row: RuneforgingRow,
    game: Game,
    league: Option<String>,
    base_unit: String,
    divine_rate: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let title = if row.target_unique_name == row.unique_name {
        row.unique_name.clone()
    } else {
        format!("{} → {}", row.unique_name, row.target_unique_name)
    };
    let mut stats = vec![
        WindowStat {
            label: "Tier".to_owned(),
            value: row.tier.label().to_owned(),
        },
        WindowStat {
            label: "From".to_owned(),
            value: row.orig_base_name.clone(),
        },
        WindowStat {
            label: "To".to_owned(),
            value: row.new_base_name.clone(),
        },
    ];
    if let Some(variant) = row
        .variant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        stats.push(WindowStat {
            label: "Variant".to_owned(),
            value: variant.to_owned(),
        });
    }
    let is_muted = row.thin || row.profit <= 0.0;
    let (prof_val, prof_unit, prof_sec) = signed_dual_price(row.profit, &base_unit, divine_rate);
    let (base_val, base_unit_str, base_sec) = dual_price(row.base_cost, &base_unit, divine_rate);
    let (mats_val, mats_unit_str, mats_sec) =
        dual_price(row.materials_cost, &base_unit, divine_rate);
    let (out_val, out_unit_str, out_sec) = dual_price(row.output_value, &base_unit, divine_rate);
    let (tot_val, tot_unit_str, tot_sec) = dual_price(row.total_cost, &base_unit, divine_rate);
    let mat_count_label = if row.materials.len() == 1 {
        "1 material".to_owned()
    } else {
        format!("{} materials", row.materials.len())
    };
    let verify_legs = build_runeforging_verify_legs(&row);
    let verify_headline = build_runeforging_verify_headline(&row, &base_unit, divine_rate);
    let verify_scope = format!("runeforging:{}", row.craft_key);

    rsx! {
        DetailPane {
            title,
            swap_key: Some(row.craft_key.clone()),
            phase,
            stats,
            onclose,

            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "flex items-center gap-1.5",
                        span { class: "tag", "Verisium Anvil" }
                        if row.thin {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Thin"
                            }
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between gap-2",
                    span { class: "label-sc", "Net Profit" }
                    div { class: "text-right",
                        SignedFigure {
                            value: prof_val,
                            unit: prof_unit,
                            size: FigureSize::Glance,
                            muted: is_muted,
                        }
                        if let Some(sec) = prof_sec {
                            div { class: "nums text-xs text-faint", "{sec}" }
                        }
                    }
                }
                div { class: "flex items-baseline justify-between text-xs",
                    span { class: "label-sc", "Margin" }
                    SignedPercent { ratio: row.margin, muted: is_muted }
                }

                ol { class: "space-y-2",
                    // Step 1: Buy base unique
                    li { class: "step-buy flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span { class: "nums text-xs font-medium text-buy", "1" }
                                span { class: "label-sc text-buy", "Buy" }
                                span { class: "truncate text-sm text-value", "{row.unique_name}" }
                            }
                            div { class: "flex items-center gap-2 text-xs text-muted",
                                span { class: "truncate", "{row.orig_base_name}" }
                                if let Some(l) = row.base_listings {
                                    span { class: "nums shrink-0", "· {format_listing_count(l)} listed" }
                                }
                            }
                        }
                        div { class: "text-right shrink-0",
                            PriceFigure { value: base_val, unit: base_unit_str, size: FigureSize::Base }
                            if let Some(sec) = base_sec {
                                div { class: "nums text-xs text-faint", "{sec}" }
                            }
                        }
                    }

                    // Step 2: Verisium Anvil recipe materials subtotal
                    li { class: "step-neutral flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span { class: "nums text-xs font-medium text-muted", "2" }
                                span { class: "label-sc", "Forge" }
                                span { class: "truncate text-sm text-value", "Verisium Anvil ({mat_count_label})" }
                            }
                            if let Some(gold) = row.materials_gold {
                                div { class: "nums text-xs text-muted", "{format_int(gold)} gold CX fee" }
                            }
                        }
                        div { class: "text-right shrink-0",
                            PriceFigure { value: mats_val, unit: mats_unit_str, size: FigureSize::Base }
                            if let Some(sec) = mats_sec {
                                div { class: "nums text-xs text-faint", "{sec}" }
                            }
                        }
                    }

                    // Step 3: Sell upgraded unique
                    li { class: "step-sell flex items-center justify-between gap-2 px-3 py-2.5",
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span { class: "nums text-xs font-medium text-sell", "3" }
                                span { class: "label-sc text-sell", "Sell" }
                                span { class: "truncate text-sm text-value", "{row.target_unique_name}" }
                            }
                            div { class: "flex items-center gap-2 text-xs text-muted",
                                span { class: "truncate", "{row.new_base_name}" }
                                if let Some(l) = row.output_listings {
                                    span { class: "nums shrink-0", "· {format_listing_count(l)} listed" }
                                }
                            }
                        }
                        div { class: "text-right shrink-0",
                            PriceFigure { value: out_val, unit: out_unit_str, size: FigureSize::Base }
                            if let Some(sec) = out_sec {
                                div { class: "nums text-xs text-faint", "{sec}" }
                            }
                        }
                    }
                }
            }

            FloorVerifySection {
                row_scope_key: verify_scope,
                game,
                league,
                base_unit: base_unit.clone(),
                headline: verify_headline,
                legs: verify_legs,
            }

            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Recipe Materials" }
                    div { class: "rule-taper" }
                }
                ul { class: "space-y-2",
                    for mat in row.materials {
                        {
                            let (m_val, m_unit, m_sec) =
                                dual_price(mat.total_cost, &base_unit, divine_rate);
                            let market_id = mat.market_id;
                            rsx! {
                                li {
                                    key: "{mat.metadata_id}",
                                    class: "step-neutral flex items-center justify-between gap-2 px-3 py-2 text-sm",
                                    div { class: "min-w-0",
                                        div { class: "flex flex-wrap items-center gap-1.5",
                                            span { class: "tag-count",
                                                "{format_int(u64::from(mat.qty))}×"
                                            }
                                            span { class: "truncate text-value", title: "{mat.name}", "{mat.name}" }
                                            if mat.thin {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    title: "Thin market liquidity on this material.",
                                                    Glyph { kind: GlyphKind::Warn, size: 10 }
                                                    "Thin"
                                                }
                                            }
                                            if !mat.from_exchange {
                                                span { class: "tag shrink-0", "Ninja" }
                                            }
                                        }
                                        div { class: "flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted",
                                            if mat.qty > 1 {
                                                span { class: "nums", "{format_clean_amount(mat.unit_cost)} {base_unit} ea" }
                                            }
                                            if let Some(g) = mat.gold {
                                                span { class: "nums", "· {format_int(g)} g" }
                                            }
                                            if let Some(mid) = market_id {
                                                button {
                                                    r#type: "button",
                                                    class: "link",
                                                    onclick: move |_| {
                                                        on_navigate.call(MarketNavTarget {
                                                            tool: ToolId::Exchange,
                                                            market_id: Some(mid),
                                                        });
                                                    },
                                                    span { "Exchange" }
                                                    Glyph { kind: GlyphKind::ArrowRight, size: 11 }
                                                }
                                            }
                                        }
                                    }
                                    div { class: "text-right shrink-0",
                                        PriceFigure {
                                            value: m_val,
                                            unit: m_unit,
                                            size: FigureSize::Cell,
                                            muted: mat.thin,
                                        }
                                        if let Some(sec) = m_sec {
                                            div { class: "nums text-xs text-faint", "{sec}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "flex items-baseline justify-between border-t border-line pt-2 text-xs",
                    span { class: "label-sc", "Total Cost" }
                    div { class: "text-right",
                        PriceFigure { value: tot_val, unit: tot_unit_str, size: FigureSize::Cell }
                        if let Some(sec) = tot_sec {
                            div { class: "nums text-xs text-faint", "{sec}" }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::runeforging::RuneforgingMaterialPrice;

    use super::*;

    fn sample_rows() -> Vec<RuneforgingRow> {
        vec![
            RuneforgingRow {
                craft_key: "temp-rm".to_owned(),
                unique_name: "Temporalis".to_owned(),
                target_unique_name: "Temporalis".to_owned(),
                orig_base_name: "Silk Robe".to_owned(),
                new_base_name: "Runemastered Silk Robe".to_owned(),
                overview_type: "UniqueArmours".to_owned(),
                tier: RuneforgingTier::Runemastered,
                variant: None,
                icon_file: None,
                base_cost: 1_000.0,
                base_listings: Some(40),
                materials: vec![RuneforgingMaterialPrice {
                    metadata_id: "Metadata/Items/Currency/ExpeditionCrestUhtredChalice".to_owned(),
                    name: "Uhtred's Crest of the Chalice".to_owned(),
                    qty: 1,
                    unit_cost: 100.0,
                    total_cost: 100.0,
                    from_exchange: false,
                    thin: false,
                    market_id: None,
                    gold: None,
                }],
                materials_cost: 100.0,
                materials_gold: None,
                total_cost: 1_100.0,
                output_value: 1_500.0,
                output_listings: Some(20),
                profit: 400.0,
                margin: 400.0 / 1_100.0,
                thin: false,
            },
            RuneforgingRow {
                craft_key: "skin-rf".to_owned(),
                unique_name: "Skin of the Loyal".to_owned(),
                target_unique_name: "Skin of the Loyal".to_owned(),
                orig_base_name: "Garment".to_owned(),
                new_base_name: "Runeforged Garment".to_owned(),
                overview_type: "UniqueArmours".to_owned(),
                tier: RuneforgingTier::Runeforged,
                variant: None,
                icon_file: None,
                base_cost: 200.0,
                base_listings: Some(60),
                materials: vec![RuneforgingMaterialPrice {
                    metadata_id: "Metadata/Items/Currency/ExpeditionCrestOlrothSun".to_owned(),
                    name: "Olroth's Crest of the Sun".to_owned(),
                    qty: 1,
                    unit_cost: 50.0,
                    total_cost: 50.0,
                    from_exchange: true,
                    thin: false,
                    market_id: Some(9),
                    gold: Some(400),
                }],
                materials_cost: 50.0,
                materials_gold: Some(400),
                total_cost: 250.0,
                output_value: 500.0,
                output_listings: Some(30),
                profit: 250.0,
                margin: 1.0,
                thin: false,
            },
            RuneforgingRow {
                craft_key: "thin-rf".to_owned(),
                unique_name: "Agnar".to_owned(),
                target_unique_name: "Agnar".to_owned(),
                orig_base_name: "Cleaver".to_owned(),
                new_base_name: "Runeforged Cleaver".to_owned(),
                overview_type: "UniqueWeapons".to_owned(),
                tier: RuneforgingTier::Runeforged,
                variant: None,
                icon_file: None,
                base_cost: 100.0,
                base_listings: Some(2),
                materials: Vec::new(),
                materials_cost: 20.0,
                materials_gold: None,
                total_cost: 120.0,
                output_value: 900.0,
                output_listings: Some(2),
                profit: 780.0,
                margin: 6.5,
                thin: true,
            },
        ]
    }

    #[test]
    fn filters_by_tier_thin_and_search_and_sorts_liquid_first() {
        let rows = sample_rows();

        // Default Profit sort keeps liquid Temporalis (400) and Skin (250) ahead of thin Agnar (780).
        let all = filter_and_sort_rows(&rows, TierFilter::All, true, "", RuneforgingSort::Profit);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].craft_key, "temp-rm");
        assert_eq!(all[1].craft_key, "skin-rf");
        assert_eq!(all[2].craft_key, "thin-rf");

        // Margin sort puts liquid Skin (100%) ahead of liquid Temporalis (36.4%), still before thin Agnar.
        let by_margin =
            filter_and_sort_rows(&rows, TierFilter::All, true, "", RuneforgingSort::Margin);
        assert_eq!(by_margin[0].craft_key, "skin-rf");
        assert_eq!(by_margin[1].craft_key, "temp-rm");
        assert_eq!(by_margin[2].craft_key, "thin-rf");

        // Ascending Profit flips liquid rows (Skin 250 before Temporalis 400) while keeping thin last.
        let asc_profit = filter_and_sort_rows_dir(
            &rows,
            TierFilter::All,
            true,
            "",
            RuneforgingSort::Profit,
            SortDir::Asc,
        );
        assert_eq!(asc_profit[0].craft_key, "skin-rf");
        assert_eq!(asc_profit[1].craft_key, "temp-rm");
        assert_eq!(asc_profit[2].craft_key, "thin-rf");

        // Tier filter isolates Runemastered only.
        let rm = filter_and_sort_rows(
            &rows,
            TierFilter::Runemastered,
            true,
            "",
            RuneforgingSort::Profit,
        );
        assert_eq!(rm.len(), 1);
        assert_eq!(rm[0].craft_key, "temp-rm");

        // Hiding thin omits Agnar; material search matches Crest name.
        let crest = filter_and_sort_rows(
            &rows,
            TierFilter::All,
            false,
            "olroth",
            RuneforgingSort::Profit,
        );
        assert_eq!(crest.len(), 1);
        assert_eq!(crest[0].craft_key, "skin-rf");

        // Listings sort orders deepest upgraded listings first among liquid rows (distinct from Profit).
        let by_listings =
            filter_and_sort_rows(&rows, TierFilter::All, true, "", RuneforgingSort::Listings);
        assert_eq!(by_listings[0].craft_key, "skin-rf");
        assert_eq!(by_listings[1].craft_key, "temp-rm");
        assert_eq!(by_listings[2].craft_key, "thin-rf");

        // Ascending Listings sort puts shallower counts first and always keeps `None` listings last.
        let mut with_missing = rows;
        let mut missing_row = with_missing[2].clone();
        missing_row.craft_key = "thin-none".to_owned();
        missing_row.base_listings = None;
        missing_row.output_listings = None;
        with_missing.push(missing_row);

        let asc_listings = filter_and_sort_rows_dir(
            &with_missing,
            TierFilter::All,
            true,
            "",
            RuneforgingSort::Listings,
            SortDir::Asc,
        );
        assert_eq!(asc_listings[0].craft_key, "temp-rm");
        assert_eq!(asc_listings[1].craft_key, "skin-rf");
        assert_eq!(asc_listings[2].craft_key, "thin-rf");
        assert_eq!(asc_listings[3].craft_key, "thin-none");

        assert_eq!(format_listing_count(2_366), "2,366");
        assert_eq!(format_listings_pair(Some(2_366), Some(5)), "2,366 → 5");
        assert_eq!(format_listings_pair(None, Some(12)), "— → 12");
    }

    #[test]
    fn signed_dual_price_converts_negative_profits_at_or_above_divine_threshold() {
        let (neg_val, neg_unit, neg_sec) = signed_dual_price(-500.0, "ex", Some(100.0));
        assert_eq!(neg_unit, "div");
        assert!((neg_val - (-5.0)).abs() < 1e-9);
        assert_eq!(neg_sec.as_deref(), Some("−500 ex"));

        let (small_val, small_unit, small_sec) = signed_dual_price(-40.0, "ex", Some(100.0));
        assert_eq!(small_unit, "ex");
        assert!((small_val - (-40.0)).abs() < 1e-9);
        assert_eq!(small_sec, None);
    }

    fn mock_verified_quote(prices: &[f64]) -> crate::floor_verify::VerifiedFloorQuote {
        use std::time::Instant;

        use avarum_core::trade_query::{ListingEquipmentStats, TradeListing, analyze_listings};

        let listings: Vec<TradeListing> = prices
            .iter()
            .enumerate()
            .map(|(i, &p)| TradeListing {
                id: format!("rf-{i}"),
                price_amount: p,
                price_currency: "exalted".to_owned(),
                normalized_base: Some(p),
                seller_account: format!("Seller{i}"),
                seller_listing_count: 1,
                indexed_at: 1_700_000_000,
                age_label: "4m".to_owned(),
                item_level: Some(80),
                links: 0,
                corrupted: false,
                whisper: None,
                hideout_token: None,
                key_mods: Vec::new(),
                mod_details: Vec::new(),
                open_affix_hint: None,
                equipment: ListingEquipmentStats::default(),
                suspect_outlier: false,
            })
            .collect();
        crate::floor_verify::VerifiedFloorQuote {
            summary: analyze_listings(
                listings,
                prices.len() as u64,
                "q-rf".to_owned(),
                "https://www.pathofexile.com/trade2/search/poe2/Dawn/q-rf".to_owned(),
                Vec::new(),
                1_700_000_300,
            ),
            fetched_at: Instant::now(),
            fetched_at_unix: 1_700_000_300,
        }
    }

    #[test]
    fn verify_legs_build_distinct_poe2_trade_queries_and_reference_variants() {
        use avarum_core::trade_query::{TradeStatus, build_craft_trade_payload};

        use crate::floor_verify::evaluate_live_floor;

        let rows = sample_rows();
        let temp = &rows[0];
        let legs = build_runeforging_verify_legs(temp);
        assert_eq!(legs.len(), 2);
        assert_eq!(legs[0].id, "buy-base");
        assert_eq!(legs[0].role, FloorLegRole::Buy);
        assert_eq!(legs[0].estimate_base, Some(1_000.0));
        assert!(legs[0].primary);
        assert_eq!(legs[1].id, "sell-upgraded");
        assert_eq!(legs[1].role, FloorLegRole::Sell);
        assert_eq!(legs[1].estimate_base, Some(1_500.0));
        assert!(legs[1].primary);

        let buy_key = legs[0]
            .target
            .cache_key(Game::Poe2, "Dawn", TradeStatus::InstantBuyout);
        let sell_key = legs[1]
            .target
            .cache_key(Game::Poe2, "Dawn", TradeStatus::InstantBuyout);
        assert_ne!(buy_key, sell_key);

        let buy_payload = build_craft_trade_payload(
            &legs[0].target,
            Game::Poe2,
            TradeStatus::InstantBuyout,
            None,
        )
        .expect("buy payload");
        assert_eq!(buy_payload["query"]["name"], "Temporalis");
        assert_eq!(buy_payload["query"]["type"], "Silk Robe");
        assert_eq!(
            buy_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            "unique"
        );
        assert_eq!(
            buy_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
            "false"
        );
        let sell_payload = build_craft_trade_payload(
            &legs[1].target,
            Game::Poe2,
            TradeStatus::InstantBuyout,
            None,
        )
        .expect("sell payload");
        assert_eq!(sell_payload["query"]["name"], "Temporalis");
        assert_eq!(sell_payload["query"]["type"], "Runemastered Silk Robe");

        let mut varianted = temp.clone();
        varianted.variant = Some("Fire".to_owned());
        let var_legs = build_runeforging_verify_legs(&varianted);
        assert!(var_legs.iter().all(|l| l.role == FloorLegRole::Reference));
        assert!(var_legs.iter().all(|l| l.estimate_base.is_none()));
        assert!(var_legs.iter().all(|l| l.label.ends_with(" (any variant)")));

        let headline = build_runeforging_verify_headline(&varianted, "ex", Some(100.0));
        let mut quotes = HashMap::new();
        quotes.insert("buy-base".to_owned(), mock_verified_quote(&[1_100.0]));
        quotes.insert("sell-upgraded".to_owned(), mock_verified_quote(&[1_350.0]));
        assert!(evaluate_live_floor(&headline, &var_legs, &quotes).is_none());
    }

    #[test]
    fn verify_headline_evaluates_live_profit_in_div_and_ex() {
        use crate::floor_verify::{FloorEvaluation, evaluate_live_floor};

        let rows = sample_rows();
        let temp = &rows[0];
        let legs = build_runeforging_verify_legs(temp);
        let headline = build_runeforging_verify_headline(temp, "ex", Some(100.0));
        let mut quotes = HashMap::new();
        quotes.insert(
            "buy-base".to_owned(),
            mock_verified_quote(&[1_050.0, 1_100.0, 1_150.0]),
        );
        let partial = evaluate_live_floor(&headline, &legs, &quotes).expect("partial eval");
        assert_eq!(
            partial,
            FloorEvaluation::Profit {
                estimate: 4.0,
                verified: 3.0,
                delta: -1.0,
                unit: "div".to_owned(),
                all_primary_verified: false,
            }
        );

        quotes.insert(
            "sell-upgraded".to_owned(),
            mock_verified_quote(&[1_300.0, 1_350.0, 1_400.0]),
        );
        let full = evaluate_live_floor(&headline, &legs, &quotes).expect("full eval");
        assert_eq!(
            full,
            FloorEvaluation::Profit {
                estimate: 4.0,
                verified: 1.5,
                delta: -2.5,
                unit: "div".to_owned(),
                all_primary_verified: true,
            }
        );

        let mut small = rows[1].clone();
        small.base_cost = 60.0;
        small.materials_cost = 20.0;
        small.total_cost = 80.0;
        small.output_value = 120.0;
        small.profit = 40.0;
        let small_legs = build_runeforging_verify_legs(&small);
        let small_headline = build_runeforging_verify_headline(&small, "ex", Some(100.0));
        let mut small_quotes = HashMap::new();
        small_quotes.insert("buy-base".to_owned(), mock_verified_quote(&[70.0]));
        small_quotes.insert("sell-upgraded".to_owned(), mock_verified_quote(&[105.0]));
        let small_eval =
            evaluate_live_floor(&small_headline, &small_legs, &small_quotes).expect("ex eval");
        assert_eq!(
            small_eval,
            FloorEvaluation::Profit {
                estimate: 40.0,
                verified: 15.0,
                delta: -25.0,
                unit: "ex".to_owned(),
                all_primary_verified: true,
            }
        );
    }
}

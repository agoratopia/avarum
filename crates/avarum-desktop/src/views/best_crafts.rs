//! Unified `Best Crafts` board view with venue/provider/budget/depth/thin filters,
//! changed-figure tinting, and a docked `Do this` detail pane.

use std::collections::HashMap;
use std::sync::Arc;

use avarum_core::Game;
use avarum_core::Venue;
use avarum_core::api::BoardEventKind;
use avarum_core::best_crafts::{
    BestCraftsBoard, BestCraftsFilter, CraftAuxItem, CraftChainStep, CraftKind, CraftMarket,
    CraftRow, CraftVenue,
};
use avarum_core::pricing::PricingCurrency;
use avarum_core::trade_query::CraftTradeTarget;
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::flips::FlipDraft;
use crate::floor_verify::{
    FloorHeadlineMode, FloorLegRole, FloorLegSpec, FloorVerifyHandle, lookup_item_key_estimate,
};
use crate::format::{
    craft_providers_for_game, craft_venues_for_game, format_amount, format_clean_amount,
    format_divine_equiv, format_freshness, format_int, format_probability, format_signed,
    format_signed_percent, is_unnamed_path, item_key_label, provider_label, short_metadata_path,
    venue_label,
};
use crate::orders::OrderDraft;
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::floor_verify_panel::FloorVerifySection;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, figure_key, league_scope_prefix};
use crate::ui::price_check_parts::format_dual_price_parts;
use crate::ui::primitives::{
    AlternateLeagueButton, BoardErrorState, BoardRefreshErrorBanner, BoardRowAction,
    BoardSearchInput, BoardSpacerRow, BudgetErrorStrip, BudgetWell, DEFAULT_EXIT_MS, DetailPane,
    EmptyState, FigureSize, FreshnessNote, LeagueUnavailableState, PresencePhase, PriceFigure,
    SEARCH_DEBOUNCE_MS, SignedFigure, SignedPercent, SkeletonBoard, SortDir, SortableColHead,
    SwitchToggle, Tip, VelocityDetailSection, WindowStat, activate_modal_focus_guard,
    capture_focus_and_focus_container, cmp_f64, cmp_opt_f64, cmp_str_ci,
    deactivate_modal_focus_guard, market_jargon_tip, next_sort_state, position_fixed_popover,
    restore_focus_slot, use_budget_state, use_debounced_query, use_presence, use_presence_list,
    use_presence_value, use_virtual_board,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};
use crate::views::invest_orders::PinOrderAction;
use crate::views::ledger_pane::LogFlipAction;

/// Semantic groupings for `Best Crafts` mechanic filter pills per game.
fn craft_provider_groups(game: Game) -> &'static [(&'static str, &'static [&'static str])] {
    match game {
        Game::Poe1 => &[
            (
                "Currency & Assembly",
                &[
                    "poe1-oils",
                    "poe1-essences",
                    "poe1-splinters",
                    "poe1-shards",
                    "poe1-vendor-currency",
                ],
            ),
            (
                "Harvest",
                &[
                    "poe1-harvest-swaps",
                    "poe1-harvest-rerolls",
                    "poe1-harvest-influence",
                ],
            ),
            (
                "Gear, Gems & Cards",
                &[
                    "poe1-gems",
                    "poe1-links",
                    "poe1-cards",
                    "poe1-unique-recipes",
                ],
            ),
        ],
        Game::Poe2 => &[
            (
                "Delirium & Socketables",
                &[
                    "poe2-emotions",
                    "poe2-runes",
                    "poe2-masterwork-runes",
                    "poe2-soul-cores",
                ],
            ),
            (
                "Currency & Shards",
                &["poe2-splinters", "poe2-shards", "poe2-verisium"],
            ),
        ],
    }
}

/// Returns whether a mechanic filter option matches `needle` (case-insensitive).
fn craft_provider_matches_query(prov_id: &str, prov_label: &str, needle: &str) -> bool {
    let q = needle.trim().to_ascii_lowercase();
    q.is_empty()
        || prov_label.to_ascii_lowercase().contains(&q)
        || prov_id.to_ascii_lowercase().contains(&q)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CraftFilterChipKind {
    Venue(Venue),
    Provider(String),
    MaxDepth(usize),
    NoThin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CraftFilterChip {
    id: u64,
    label: String,
    aria_label: String,
    is_nums: bool,
    kind: CraftFilterChipKind,
}

/// Computes a deterministic 64-bit FNV-1a key for `use_presence_list` so each
/// filter chip keeps a stable slot identity across adds, removals, and exits.
fn chip_stable_id(tag: u8, payload: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(tag);
    for byte in payload.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn build_active_filter_chips(
    venues: &[Venue],
    providers: &[String],
    max_depth: Option<usize>,
    no_thin: bool,
) -> Vec<CraftFilterChip> {
    let mut chips =
        Vec::with_capacity(venues.len() + providers.len() + usize::from(max_depth.is_some()) + 1);
    for &venue in venues {
        let lbl = venue_label(venue);
        chips.push(CraftFilterChip {
            id: chip_stable_id(1, lbl),
            label: lbl.to_owned(),
            aria_label: format!("Remove {lbl} venue filter"),
            is_nums: false,
            kind: CraftFilterChipKind::Venue(venue),
        });
    }
    for prov in providers {
        let lbl = provider_label(prov);
        chips.push(CraftFilterChip {
            id: chip_stable_id(2, prov),
            label: lbl.to_owned(),
            aria_label: format!("Remove {lbl} mechanic filter"),
            is_nums: false,
            kind: CraftFilterChipKind::Provider(prov.clone()),
        });
    }
    if let Some(d) = max_depth {
        chips.push(CraftFilterChip {
            id: chip_stable_id(3, "max-depth"),
            label: format!("Depth ≤ {d}"),
            aria_label: format!("Remove max depth {d} filter"),
            is_nums: true,
            kind: CraftFilterChipKind::MaxDepth(d),
        });
    }
    if no_thin {
        chips.push(CraftFilterChip {
            id: chip_stable_id(4, "no-thin"),
            label: "No thin".to_owned(),
            aria_label: "Remove hide thin crafts filter".to_owned(),
            is_nums: false,
            kind: CraftFilterChipKind::NoThin,
        });
    }
    chips
}

/// Market execution mode filter for the `Best Crafts` board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BestCraftsExecutionMode {
    /// Crafts executable entirely on the Currency Exchange (default).
    #[default]
    InstantCx,
    /// Crafts with at least one trade-site / poe.ninja leg (`6-Links`, `Gems`, `Cards -> Uniques`).
    TradeSite,
    /// All crafts across both Instant CX and Trade Site.
    All,
}

impl BestCraftsExecutionMode {
    /// Ordered toggle options shown in the toolbar segmented control.
    pub const ALL: [Self; 3] = [Self::InstantCx, Self::TradeSite, Self::All];

    /// Concise display label for the toolbar toggle.
    pub const fn label(self) -> &'static str {
        match self {
            Self::InstantCx => "Instant CX",
            Self::TradeSite => "Trade Site",
            Self::All => "All",
        }
    }

    /// Returns `true` when `venue` is included by this mode filter.
    pub const fn matches(self, venue: CraftVenue) -> bool {
        match self {
            Self::InstantCx => matches!(venue, CraftVenue::InstantCx),
            Self::TradeSite => matches!(venue, CraftVenue::TradeSite),
            Self::All => true,
        }
    }

    /// Default sort column for this execution mode.
    pub const fn default_sort(self) -> BestCraftsSort {
        match self {
            Self::InstantCx => BestCraftsSort::PassProfit,
            Self::TradeSite | Self::All => BestCraftsSort::Profit,
        }
    }
}

/// Sort column for the `Best Crafts` board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BestCraftsSort {
    /// Expected/deterministic profit per craft (default for `Trade Site` and `All`).
    Profit,
    /// Relative margin (`profit / cost`).
    Margin,
    /// Total pass profit within liquidity/budget cap (default for `Instant CX`).
    PassProfit,
    /// Profit per 10,000 gold spent on Currency Exchange orders.
    ProfitPerGold,
    /// Estimated profit per hour based on Currency Exchange order-book velocity.
    ProfitPerHour,
    /// Craft display name (alphabetical).
    Name,
    /// Total craft input cost.
    Cost,
    /// Expected/deterministic output value.
    Value,
    /// Probability that an outcome beats total craft cost.
    PayChance,
}

impl BestCraftsSort {
    /// Display header label for this sort column.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Profit => "Profit",
            Self::Margin => "Margin",
            Self::PassProfit => "Pass Profit",
            Self::ProfitPerGold => "Profit / 10k Gold",
            Self::ProfitPerHour => "Est. Profit / hr",
            Self::Name => "Craft",
            Self::Cost => "Cost",
            Self::Value => "Value",
            Self::PayChance => "Pay %",
        }
    }

    /// Default sort direction when switching onto this column.
    pub const fn default_dir(self) -> SortDir {
        match self {
            Self::Name => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Computes the next sort column when switching execution modes.
///
/// Follows the destination mode's default sort unless the user explicitly picked
/// a sort column, and resets CX-only sorts (`Pass Profit`, `Profit / 10k Gold`,
/// `Est. Profit / hr`) to `Profit` when switching into `Trade Site`.
pub const fn resolve_sort_on_mode_change(
    current_sort: BestCraftsSort,
    user_picked_sort: bool,
    next_mode: BestCraftsExecutionMode,
) -> BestCraftsSort {
    if !user_picked_sort {
        return next_mode.default_sort();
    }
    match (next_mode, current_sort) {
        (
            BestCraftsExecutionMode::TradeSite,
            BestCraftsSort::PassProfit
            | BestCraftsSort::ProfitPerGold
            | BestCraftsSort::ProfitPerHour,
        ) => BestCraftsSort::Profit,
        _ => current_sort,
    }
}

/// Captures formatted display strings for all numeric columns on `Best Crafts`
/// so live SSE refreshes tint only figures that actually changed.
fn best_crafts_figure_snapshot(rows: &[CraftRow]) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(rows.len() * 8);
    for row in rows {
        map.insert(figure_key(&row.id, "cost"), format_amount(row.cost));
        map.insert(figure_key(&row.id, "value"), format_amount(row.value));
        map.insert(
            figure_key(&row.id, "margin"),
            format_signed_percent(row.margin),
        );
        map.insert(
            figure_key(&row.id, "pay"),
            format_probability(row.pay_chance),
        );
        map.insert(
            figure_key(&row.id, "pass"),
            row.pass_profit.map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&row.id, "p10k"),
            row.gold
                .profit_per_10k_gold
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&row.id, "pph"),
            row.est_profit_per_hour
                .map_or_else(String::new, format_signed),
        );
        map.insert(figure_key(&row.id, "profit"), format_signed(row.profit));
    }
    map
}

/// Convenience wrapper for descending sort tests.
#[cfg(test)]
fn filter_and_sort_rows<'a>(
    rows: &'a [CraftRow],
    execution_mode: BestCraftsExecutionMode,
    search: &str,
    sort: BestCraftsSort,
) -> Vec<&'a CraftRow> {
    filter_and_sort_rows_dir(rows, execution_mode, search, sort, SortDir::Desc)
}

/// Filters and sorts `Best Crafts` row indices for execution mode, local search, sort column, and direction.
fn filter_and_sort_row_indices(
    rows: &[CraftRow],
    execution_mode: BestCraftsExecutionMode,
    search: &str,
    sort: BestCraftsSort,
    sort_dir: SortDir,
) -> Vec<usize> {
    let needle = search.trim().to_ascii_lowercase();
    let mut filtered: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| execution_mode.matches(row.execution_venue))
        .filter(|(_, row)| {
            if needle.is_empty() {
                return true;
            }
            row.label.to_ascii_lowercase().contains(&needle)
                || venue_label(row.venue)
                    .to_ascii_lowercase()
                    .contains(&needle)
                || row
                    .providers
                    .iter()
                    .any(|p| provider_label(p).to_ascii_lowercase().contains(&needle))
                || craft_from_label(row).to_ascii_lowercase().contains(&needle)
                || craft_to_label_opt(row).is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                || row
                    .aux
                    .iter()
                    .any(|a| a.name.to_ascii_lowercase().contains(&needle))
                || row
                    .requirements
                    .iter()
                    .any(|req| req.to_ascii_lowercase().contains(&needle))
        })
        .map(|(idx, _)| idx)
        .collect();

    filtered.sort_by(|&ia, &ib| {
        let a = &rows[ia];
        let b = &rows[ib];
        let a_unprofitable = a.profit <= 0.0;
        let b_unprofitable = b.profit <= 0.0;
        let a_unexecutable = a.pass_runs == Some(0);
        let b_unexecutable = b.pass_runs == Some(0);
        let a_lottery = a.profit > 0.0 && a.lottery;
        let b_lottery = b.profit > 0.0 && b.lottery;

        let base = a
            .thin
            .cmp(&b.thin)
            .then_with(|| a_unprofitable.cmp(&b_unprofitable))
            .then_with(|| a_unexecutable.cmp(&b_unexecutable));

        let ordered = match sort {
            BestCraftsSort::Profit => base
                .then_with(|| a_lottery.cmp(&b_lottery))
                .then_with(|| cmp_f64(a.profit, b.profit, sort_dir)),
            BestCraftsSort::Margin => base.then_with(|| cmp_f64(a.margin, b.margin, sort_dir)),
            BestCraftsSort::PassProfit => base
                .then_with(|| a_lottery.cmp(&b_lottery))
                .then_with(|| cmp_opt_f64(a.pass_profit, b.pass_profit, sort_dir)),
            BestCraftsSort::ProfitPerGold => base.then_with(|| {
                cmp_opt_f64(
                    a.gold.profit_per_10k_gold,
                    b.gold.profit_per_10k_gold,
                    sort_dir,
                )
            }),
            BestCraftsSort::ProfitPerHour => base
                .then_with(|| a_lottery.cmp(&b_lottery))
                .then_with(|| cmp_opt_f64(a.est_profit_per_hour, b.est_profit_per_hour, sort_dir)),
            BestCraftsSort::Name => cmp_str_ci(
                &display_craft_label(&a.label),
                &display_craft_label(&b.label),
                sort_dir,
            ),
            BestCraftsSort::Cost => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.cost, b.cost, sort_dir)),
            BestCraftsSort::Value => a
                .thin
                .cmp(&b.thin)
                .then_with(|| cmp_f64(a.value, b.value, sort_dir)),
            BestCraftsSort::PayChance => {
                base.then_with(|| cmp_f64(a.pay_chance, b.pay_chance, sort_dir))
            }
        };

        ordered
            .then_with(|| b.margin.total_cmp(&a.margin))
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| a.id.cmp(&b.id))
    });
    filtered
}

/// Filters and sorts `Best Crafts` rows for execution mode, local search, sort column, and direction.
#[cfg(test)]
pub fn filter_and_sort_rows_dir<'a>(
    rows: &'a [CraftRow],
    execution_mode: BestCraftsExecutionMode,
    search: &str,
    sort: BestCraftsSort,
    sort_dir: SortDir,
) -> Vec<&'a CraftRow> {
    filter_and_sort_row_indices(rows, execution_mode, search, sort, sort_dir)
        .into_iter()
        .map(|idx| &rows[idx])
        .collect()
}

fn display_craft_label(raw: &str) -> String {
    if is_unnamed_path(raw) {
        short_metadata_path(raw)
    } else {
        raw.to_owned()
    }
}

/// Returns the resolved human-readable input item label for `row`, falling back
/// to [`item_key_label`] for older payloads without `from_name`.
pub fn craft_from_label(row: &CraftRow) -> String {
    if row.from_name.trim().is_empty() {
        item_key_label(&row.from)
    } else {
        display_craft_label(&row.from_name)
    }
}

/// Returns the resolved output item label when `row` has an explicit output item.
pub fn craft_to_label_opt(row: &CraftRow) -> Option<String> {
    if let Some(name) = row.to_name.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(display_craft_label(name))
    } else {
        row.to.as_ref().map(item_key_label)
    }
}

/// Returns the resolved human-readable output item label for `row`, falling back
/// to `"Expected outcome"` for stochastic rows without a single output item.
pub fn craft_to_label(row: &CraftRow) -> String {
    craft_to_label_opt(row).unwrap_or_else(|| "Expected outcome".to_owned())
}

/// Returns the primary input purchase cost in base currency (excluding `aux`),
/// falling back to `row.cost - sum(aux)` for older payloads without `input_cost`.
pub fn craft_input_cost(row: &CraftRow) -> f64 {
    if let Some(c) = row.input_cost {
        return c;
    }
    let aux_sum: f64 = row.aux.iter().map(|a| a.total_cost).sum();
    (row.cost - aux_sum).max(0.0)
}

/// Formats an auxiliary material quantity (`"350"`, `"2"`, or `"~0.62"` for expected quantities).
pub fn format_aux_qty(aux: &CraftAuxItem) -> String {
    let qty = format_clean_amount(aux.qty);
    if aux.expected { format!("~{qty}") } else { qty }
}

/// Short currency label used in compact market provenance pills (`"Chaos"`, `"Divine"`, `"Exalted"`, `"Unknown"`).
pub const fn short_currency_label(ccy: PricingCurrency) -> &'static str {
    match ccy {
        PricingCurrency::Chaos => "Chaos",
        PricingCurrency::Divine => "Divine",
        PricingCurrency::Exalted => "Exalted",
        PricingCurrency::Unknown => "Unknown",
    }
}

/// Direction of a trade leg for FX conversion arrow orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CraftLegSide {
    /// Buying input/material: converts `settlement -> market.currency` when FX-bridged.
    Buy,
    /// Selling outcome: converts `market.currency -> settlement` when FX-bridged.
    Sell,
}

/// Formats a [`CraftMarket`] into a terse provenance label (`"Chaos"`, `"div -> Chaos"`, `"Chaos -> div"`, `"Trade Site"`).
pub fn format_market_provenance(market: &CraftMarket, side: CraftLegSide) -> String {
    match market.venue {
        Venue::Exchange => match (market.currency, market.settlement) {
            (Some(ccy), Some(sett)) if ccy != sett => match side {
                CraftLegSide::Buy => format!("{} → {}", sett.unit(), short_currency_label(ccy)),
                CraftLegSide::Sell => format!("{} → {}", short_currency_label(ccy), sett.unit()),
            },
            (Some(ccy), _) => short_currency_label(ccy).to_owned(),
            (None, Some(sett)) => format!("Exchange ({})", sett.unit()),
            (None, None) => "Exchange".to_owned(),
        },
        Venue::TradeSite => "Trade Site".to_owned(),
        other => venue_label(other).to_owned(),
    }
}

/// Formats one intermediate [`CraftChainStep`] into a concise action line
/// (`"9x Clear Oil -> 3x Sepia Oil"`, or the step label for terminal stochastic steps).
pub fn format_chain_step_action(step: &CraftChainStep) -> String {
    if let Some(to_name) = step.to_name.as_deref().filter(|s| !s.trim().is_empty()) {
        let from_lbl = display_craft_label(&step.from_name);
        let to_lbl = display_craft_label(to_name);
        let lhs = if step.ratio > 1 {
            format!("{}× {from_lbl}", step.ratio)
        } else {
            from_lbl
        };
        let rhs = if step.out_qty > 1 {
            format!("{}× {to_lbl}", step.out_qty)
        } else {
            to_lbl
        };
        format!("{lhs} → {rhs}")
    } else {
        display_craft_label(&step.label)
    }
}

/// Summarizes per-step auxiliary consumables on one chain step (`"+ 30x Primal Crystallised Lifeforce"`).
pub fn format_chain_step_aux(aux: &[CraftAuxItem]) -> Option<String> {
    if aux.is_empty() {
        return None;
    }
    let parts: Vec<String> = aux
        .iter()
        .map(|a| format!("{}× {}", format_aux_qty(a), display_craft_label(&a.name)))
        .collect();
    Some(format!("+ {}", parts.join(", ")))
}

/// Formats a multi-variant unique `[floor, max]` range with clean base/div unit switching.
pub fn format_unique_floor_range(
    floor: f64,
    max: f64,
    base_unit: &str,
    divine_rate: Option<f64>,
) -> String {
    let (lo_num, lo_unit, _) = format_dual_price_parts(floor, base_unit, divine_rate);
    let (hi_num, hi_unit, _) = format_dual_price_parts(max, base_unit, divine_rate);
    if lo_unit == hi_unit {
        format!("{lo_num} – {hi_num} {hi_unit}")
    } else {
        format!("{lo_num} {lo_unit} – {hi_num} {hi_unit}")
    }
}

fn format_leg_unit_rate(
    market: Option<&CraftMarket>,
    qty: u32,
    total_base: f64,
    base_currency: PricingCurrency,
    base_unit: &str,
) -> Option<String> {
    if let Some(m) = market
        && let (Some(ccy), Some(np)) = (m.currency, m.native_price)
        && (ccy != base_currency || ccy == PricingCurrency::Unknown)
        && np.is_finite()
        && np > 0.0
    {
        return Some(format!("{} {}/ea", format_amount(np), ccy.unit()));
    }
    if qty > 1 && total_base.is_finite() && total_base > 0.0 {
        return Some(format!(
            "{} {base_unit}/ea",
            format_amount(total_base / f64::from(qty))
        ));
    }
    None
}

/// Maps `Best Crafts` provider identifiers on a row to deduplicated onward tools
/// available for `game`.
pub fn craft_provider_tools(providers: &[String], game: Game) -> Vec<ToolId> {
    let mut out = Vec::new();
    for prov in providers {
        let tool = match prov.as_str() {
            "poe1-gems" => Some(ToolId::Gems),
            "poe1-links" => Some(ToolId::Links),
            "poe1-oils"
            | "poe1-essences"
            | "poe1-splinters"
            | "poe1-shards"
            | "poe1-vendor-currency"
            | "poe1-harvest-swaps"
            | "poe1-harvest-rerolls"
            | "poe1-harvest-influence" => Some(ToolId::Conversions),
            "poe2-emotions"
            | "poe2-runes"
            | "poe2-masterwork-runes"
            | "poe2-splinters"
            | "poe2-shards"
            | "poe2-soul-cores"
            | "poe2-verisium" => Some(ToolId::Reforge),
            "poe1-cards" => Some(ToolId::Cards),
            "poe1-beasts" => Some(ToolId::Beasts),
            _ => None,
        };
        if let Some(t) = tool
            && t.available_for(game)
            && !out.contains(&t)
        {
            out.push(t);
        }
    }
    out
}

/// Main `Best Crafts` board view.
#[component]
pub fn BestCraftsView(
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
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::BestCrafts, game)));
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut budget = use_budget_state(game, initial_budget.as_deref(), on_budget_change);

    let mut selected_venues = use_signal(|| {
        craft_venues_for_game(game)
            .iter()
            .copied()
            .filter(|v| init_saved.tags_a.iter().any(|lbl| lbl == venue_label(*v)))
            .collect::<Vec<Venue>>()
    });
    let mut selected_providers = use_signal(|| init_saved.tags_b.clone());
    let mut max_depth = use_signal(|| init_saved.option_num);
    let mut include_thin = use_signal(|| init_saved.flag.unwrap_or(true));
    let mut filters_open = use_signal(|| false);
    let mut mechanic_filter_query = use_signal(String::new);
    let init_mode = match init_saved.mode {
        Some(1) => BestCraftsExecutionMode::TradeSite,
        Some(2) => BestCraftsExecutionMode::All,
        _ => BestCraftsExecutionMode::InstantCx,
    };
    let mut execution_mode = use_signal(|| init_mode);
    let mut user_picked_sort = use_signal(|| init_saved.sub_mode == Some(1));
    let mut sort = use_signal(|| match init_saved.sort {
        Some(0) => BestCraftsSort::Profit,
        Some(1) => BestCraftsSort::Margin,
        Some(2) => BestCraftsSort::PassProfit,
        Some(3) => BestCraftsSort::ProfitPerGold,
        Some(4) => BestCraftsSort::ProfitPerHour,
        Some(5) => BestCraftsSort::Name,
        Some(6) => BestCraftsSort::Cost,
        Some(7) => BestCraftsSort::Value,
        Some(8) => BestCraftsSort::PayChance,
        _ => init_mode.default_sort(),
    });
    let mut sort_dir = use_signal(|| sort.peek().default_dir());
    let vboard = use_virtual_board("best-crafts-board");
    let mut selected_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<BestCraftsBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut error_msg = use_signal(|| Option::<String>::None);

    let mut diff_tracker = use_signal(LiveDiffTracker::new);
    let mut mode_swapped = use_signal(|| false);
    let mut latest_view_key = use_signal(String::new);
    let mut last_scope_key = use_signal(|| init_saved.scope_key.clone().unwrap_or_default());
    let mut last_league_scope = use_signal(|| {
        init_saved
            .scope_key
            .as_deref()
            .map_or_default(league_scope_prefix)
    });
    let mut last_game_seen = use_signal(|| game);
    let mut last_close_seq = use_signal(|| close_detail_seq);
    let mut fetch_seq = use_signal(|| 0u64);
    let mut inflight_task = use_signal(|| Option::<Task>::None);

    let mut filters_was_open = use_signal(|| false);
    use_effect(move || {
        let open = filters_open();
        let prev = *filters_was_open.peek();
        if open != prev {
            filters_was_open.set(open);
            if open {
                capture_focus_and_focus_container("crafts-filters-panel", "crafts-filters-panel");
                activate_modal_focus_guard("crafts-filters-panel");
                position_fixed_popover("crafts-filters-btn", "crafts-filters-panel");
            } else {
                deactivate_modal_focus_guard("crafts-filters-panel");
                restore_focus_slot("crafts-filters-panel", "crafts-filters-panel");
            }
        }
    });

    use_drop(move || {
        if *filters_was_open.peek() {
            deactivate_modal_focus_guard("crafts-filters-panel");
            restore_focus_slot("crafts-filters-panel", "crafts-filters-panel");
        }
    });

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let mode_code = match execution_mode() {
            BestCraftsExecutionMode::InstantCx => 0,
            BestCraftsExecutionMode::TradeSite => 1,
            BestCraftsExecutionMode::All => 2,
        };
        let sort_code = match sort() {
            BestCraftsSort::Profit => 0,
            BestCraftsSort::Margin => 1,
            BestCraftsSort::PassProfit => 2,
            BestCraftsSort::ProfitPerGold => 3,
            BestCraftsSort::ProfitPerHour => 4,
            BestCraftsSort::Name => 5,
            BestCraftsSort::Cost => 6,
            BestCraftsSort::Value => 7,
            BestCraftsSort::PayChance => 8,
        };
        let saved_scope = last_scope_key();
        mem_save.set_board(
            ToolId::BestCrafts,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(mode_code),
                sub_mode: Some(u8::from(user_picked_sort())),
                sort: Some(sort_code),
                option_num: max_depth(),
                flag: Some(include_thin()),
                tags_a: selected_venues()
                    .into_iter()
                    .map(|v| venue_label(v).to_owned())
                    .collect(),
                tags_b: selected_providers(),
                selected: selected_id(),
            },
        );
    }));

    // Clear game-specific venue/provider filters when switching between PoE 1 and PoE 2.
    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game_seen.peek() != cur_game {
            last_game_seen.set(cur_game);
            selected_venues.set(Vec::new());
            selected_providers.set(Vec::new());
            mechanic_filter_query.set(String::new());
            selected_id.set(None);
            vboard.reset();
            if cur_game == Game::Poe2
                && *execution_mode.peek() == BestCraftsExecutionMode::TradeSite
            {
                let next_mode = BestCraftsExecutionMode::InstantCx;
                let prev_sort = *sort.peek();
                let next_sort =
                    resolve_sort_on_mode_change(prev_sort, *user_picked_sort.peek(), next_mode);
                execution_mode.set(next_mode);
                if next_sort != prev_sort {
                    sort.set(next_sort);
                    sort_dir.set(next_sort.default_dir());
                }
            }
        }
    }));

    // Close the Filters popover before the docked detail pane when global Escape increments `close_detail_seq`.
    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close_seq.peek() != seq {
            last_close_seq.set(seq);
            if *filters_open.peek() {
                filters_open.set(false);
                let _ = dioxus::document::eval(
                    "document.getElementById('crafts-filters-btn')?.focus();",
                );
            } else {
                selected_id.set(None);
            }
        }
    }));

    let game_venues = craft_venues_for_game(game);
    let game_providers = craft_providers_for_game(game);

    // Intersect active filters with the current game so switching games never dispatches
    // an intermediate request carrying the previous game's venues or providers.
    let filter = BestCraftsFilter {
        venues: selected_venues()
            .into_iter()
            .filter(|v| game_venues.contains(v))
            .collect(),
        providers: selected_providers()
            .into_iter()
            .filter(|p| game_providers.iter().any(|(id, _)| id == p))
            .collect(),
        budget: budget.applied(),
        max_depth: max_depth(),
        include_thin: include_thin(),
        execution_venue: None,
    };

    let fetch_scope_key = format!(
        "{game}:{}:{:?}:{:?}:{:?}:{:?}:{}",
        league.as_deref().unwrap_or(""),
        filter.venues,
        filter.providers,
        filter.budget,
        filter.max_depth,
        filter.include_thin
    );

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    // Fetch whenever server client, game, league, filters, or SSE revision changes.
    // All non-trigger internal signals use `.peek()` so mutating them never re-triggers
    // this effect in a loop.
    use_effect(use_reactive(
        &(
            client_for_effect,
            game,
            league.clone(),
            filter.clone(),
            board_rev,
            manual_reload(),
        ),
        move |(cur_client, cur_game, cur_league, cur_filter, _rev, manual)| {
            if let Some(prev_task) = inflight_task.write().take() {
                prev_task.cancel();
            }
            let seq = fetch_seq.peek().wrapping_add(1);
            fetch_seq.set(seq);

            let Some(api) = cur_client else {
                diff_tracker.write().reset();
                mode_swapped.set(false);
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };
            if manual != *last_manual.peek() {
                last_manual.set(manual);
                api.invalidate_board(BoardEventKind::BestCrafts);
            }
            let Some(league_name) = cur_league else {
                diff_tracker.write().reset();
                mode_swapped.set(false);
                board_state.set(None);
                error_msg.set(None);
                loading.set(false);
                return;
            };

            let scope_now = fetch_scope_key.clone();
            let league_scope_now = format!("{cur_game}:{league_name}");
            let prev_scope = last_scope_key.peek().clone();
            let same_scope = prev_scope == scope_now;
            let same_league = !last_league_scope.peek().is_empty()
                && *last_league_scope.peek() == league_scope_now;
            let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
            if *last_league_scope.peek() != league_scope_now {
                last_league_scope.set(league_scope_now);
            }
            if !same_scope {
                last_scope_key.set(scope_now.clone());
                diff_tracker.write().reset();
                mode_swapped.set(false);
                if same_league && board_state.peek().is_some() {
                    if scope_changed {
                        vboard.reset();
                    }
                    loading.set(true);
                } else {
                    board_state.set(None);
                    if scope_changed {
                        vboard.reset();
                    }
                    loading.set(true);
                }
            } else if board_state.peek().is_none() {
                loading.set(true);
            }
            error_msg.set(None);

            let task = spawn(async move {
                match api.best_crafts(cur_game, &league_name, &cur_filter).await {
                    Ok(next_board) => {
                        if *fetch_seq.peek() != seq {
                            return;
                        }
                        let vk = latest_view_key.peek().clone();
                        diff_tracker.write().apply_snapshot(
                            &scope_now,
                            &vk,
                            best_crafts_figure_snapshot(&next_board.rows),
                        );
                        board_state.set(Some(Arc::new(next_board)));
                        error_msg.set(None);
                        loading.set(false);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to load best crafts board");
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

    let board_snapshot = board_state();
    let base_unit = board_snapshot
        .as_ref()
        .map_or(if game == Game::Poe1 { "c" } else { "ex" }, |b| {
            b.base_currency.unit()
        })
        .to_owned();

    let freshness = board_snapshot
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));

    let active_venues = selected_venues();
    let active_providers = selected_providers();
    let active_depth = max_depth();
    let active_no_thin = !include_thin();
    let active_filter_count = active_venues.len()
        + active_providers.len()
        + usize::from(active_depth.is_some())
        + usize::from(active_no_thin);
    let has_secondary_filters = active_filter_count > 0;
    let has_budget = budget.applied().is_some();
    let has_active_filters = has_secondary_filters || has_budget;

    let mut clear_secondary_filters = move || {
        selected_venues.set(Vec::new());
        selected_providers.set(Vec::new());
        max_depth.set(None);
        include_thin.set(true);
    };

    let (budget_label, budget_title) = match base_unit.as_str() {
        "c" => ("Chaos budget", "Capital budget in Chaos Orbs"),
        "ex" => ("Exalt budget", "Capital budget in Exalted Orbs"),
        _ => ("Budget", "Capital budget in base currency"),
    };

    let filtered_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        let cur_mode = execution_mode();
        let cur_search = search.committed_value();
        let cur_sort = sort();
        let cur_sort_dir = sort_dir();
        Arc::from(filter_and_sort_row_indices(
            &b.rows,
            cur_mode,
            &cur_search,
            cur_sort,
            cur_sort_dir,
        ))
    });
    let has_search_matches_in_all_memo = use_memo(move || {
        let cur_mode = execution_mode();
        let cur_search = search.committed_value();
        if cur_mode == BestCraftsExecutionMode::All
            || cur_search.trim().is_empty()
            || !filtered_indices_memo().is_empty()
        {
            return false;
        }
        let Some(b) = board_state() else {
            return false;
        };
        !filter_and_sort_row_indices(
            &b.rows,
            BestCraftsExecutionMode::All,
            &cur_search,
            sort(),
            sort_dir(),
        )
        .is_empty()
    });

    let cur_mode = execution_mode();
    let cur_search = search.committed_value();
    let cur_sort = sort();
    let cur_sort_dir = sort_dir();
    let filtered_indices = filtered_indices_memo();
    let has_rows_in_other_modes = board_snapshot.as_ref().is_some_and(|b| !b.rows.is_empty());
    let has_search_matches_in_all = has_search_matches_in_all_memo();

    let vwin = vboard.window(filtered_indices.len());
    let first_thin_idx = board_snapshot.as_ref().and_then(|b| {
        filtered_indices[vwin.start..vwin.end]
            .iter()
            .position(|&idx| b.rows.get(idx).is_some_and(|r| r.thin))
            .map(|i| vwin.start + i)
    });
    let first_lottery_idx = board_snapshot.as_ref().and_then(|b| {
        filtered_indices[vwin.start..vwin.end]
            .iter()
            .position(|&idx| b.rows.get(idx).is_some_and(|r| !r.thin && r.lottery))
            .map(|i| vwin.start + i)
    });

    let open_row = selected_id().and_then(|id| {
        board_snapshot
            .as_ref()
            .and_then(|b| b.rows.iter().find(|r| r.id == id).cloned())
    });
    let present_craft = use_presence_value(open_row.zip(board_snapshot.clone()), DEFAULT_EXIT_MS);

    let filters_phase = use_presence(filters_open(), DEFAULT_EXIT_MS);
    let active_chips = build_active_filter_chips(
        &active_venues,
        &active_providers,
        active_depth,
        active_no_thin,
    );
    let present_chips = use_presence_list(active_chips, |c| c.id, DEFAULT_EXIT_MS);
    let clear_chips_phase = use_presence(active_filter_count > 1, DEFAULT_EXIT_MS);
    let view_key = format!(
        "{cur_mode:?}|{cur_sort:?}|{cur_sort_dir:?}|{cur_search}|{}..{}",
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
    let pane_open_cls = if present_craft.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let board_dim_cls = if loading() && board_snapshot.is_some() {
        "refetch-dim"
    } else {
        ""
    };

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_open_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header + primary toolbar
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Best Crafts"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "Snapshot".to_owned() }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            title: "Refresh board",
                            disabled: loading() || !has_client,
                            onclick: move |_| manual_reload.set(manual_reload().wrapping_add(1)),
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                // Grouped primary controls toolbar + anchored Filters popover
                div { class: "shrink-0 space-y-2",
                    div { class: "relative flex flex-wrap items-center justify-between gap-3",
                        div { class: "flex min-w-0 flex-1 flex-wrap items-center gap-3",
                            BoardSearchInput {
                                id: "crafts-search".to_owned(),
                                value: search.draft_value(),
                                placeholder: "Filter crafts, items, mechanics…".to_owned(),
                                aria_label: "Filter crafts".to_owned(),
                                oninput: move |v| {
                                    search.set(v);
                                    vboard.reset();
                                },
                                onclear: move |()| {
                                    search.clear();
                                    vboard.reset();
                                },
                            }

                            // Budget well (base currency, debounced with explicit unit cue)
                            BudgetWell {
                                id: "crafts-budget".to_owned(),
                                label: budget_label.to_owned(),
                                unit: base_unit.clone(),
                                title: budget_title.to_owned(),
                                state: budget,
                            }

                            // Market execution mode segmented tablist (Instant CX / Trade Site / All)
                            SegmentedTablist {
                                id_prefix: "crafts-exec-mode".to_owned(),
                                aria_label: "Execution mode".to_owned(),
                                tabs: BestCraftsExecutionMode::ALL
                                    .into_iter()
                                    .map(|m| {
                                        let key = match m {
                                            BestCraftsExecutionMode::InstantCx => "instant-cx",
                                            BestCraftsExecutionMode::TradeSite => "trade-site",
                                            BestCraftsExecutionMode::All => "all",
                                        };
                                        TabItem::new(key, m.label())
                                    })
                                    .collect(),
                                active_key: match cur_mode {
                                    BestCraftsExecutionMode::InstantCx => "instant-cx",
                                    BestCraftsExecutionMode::TradeSite => "trade-site",
                                    BestCraftsExecutionMode::All => "all",
                                }
                                .to_owned(),
                                on_select: move |key: String| {
                                    let mode_opt = match key.as_str() {
                                        "trade-site" => BestCraftsExecutionMode::TradeSite,
                                        "all" => BestCraftsExecutionMode::All,
                                        _ => BestCraftsExecutionMode::InstantCx,
                                    };
                                    if *execution_mode.peek() != mode_opt {
                                        let prev_sort = *sort.peek();
                                        let next_sort = resolve_sort_on_mode_change(
                                            prev_sort,
                                            *user_picked_sort.peek(),
                                            mode_opt,
                                        );
                                        if matches!(
                                            (mode_opt, prev_sort),
                                            (
                                                BestCraftsExecutionMode::TradeSite,
                                                BestCraftsSort::PassProfit
                                                    | BestCraftsSort::ProfitPerGold
                                                    | BestCraftsSort::ProfitPerHour
                                            )
                                        ) {
                                            user_picked_sort.set(false);
                                        }
                                        execution_mode.set(mode_opt);
                                        mode_swapped.set(true);
                                        if next_sort != prev_sort {
                                            sort.set(next_sort);
                                            sort_dir.set(next_sort.default_dir());
                                        }
                                        selected_id.set(None);
                                        vboard.reset();
                                    }
                                },
                            }
                        }

                        // Anchored Filters popover trigger
                        div {
                            class: if filters_open() {
                                "relative z-[var(--z-local-popover)] flex shrink-0 items-center gap-2"
                            } else {
                                "relative flex shrink-0 items-center gap-2"
                            },
                            "data-modal-exempt": "true",
                            button {
                                id: "crafts-filters-btn",
                                r#type: "button",
                                class: if filters_open() || has_secondary_filters {
                                    "btn-bronze btn-sm"
                                } else {
                                    "btn-ghost btn-sm"
                                },
                                aria_expanded: filters_open().to_string(),
                                aria_controls: "crafts-filters-panel",
                                onclick: move |_| filters_open.toggle(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape && *filters_open.peek() {
                                        ev.stop_propagation();
                                        filters_open.set(false);
                                    }
                                },
                                Glyph { kind: GlyphKind::Sliders, size: 13 }
                                span { "Filters" }
                            }
                        }

                        if filters_open() {
                            div {
                                class: "fixed inset-0 z-[var(--z-local-scrim)]",
                                "data-modal-scrim": "true",
                                aria_hidden: "true",
                                onclick: move |_| filters_open.set(false),
                            }
                        }

                        if filters_phase.is_mounted() {
                            div {
                                id: "crafts-filters-panel",
                                role: "dialog",
                                aria_modal: "true",
                                aria_label: "Filters",
                                tabindex: "-1",
                                class: "filters-popover filters-popover-fixed w-[min(560px,calc(100vw-24px))] overflow-y-auto px-4 py-3 space-y-3 focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-focus",
                                    "data-state": filters_phase.data_state(),
                                    aria_hidden: if filters_phase.is_exiting() { Some("true") } else { None },
                                    "inert": filters_phase.is_exiting().then_some(""),
                                    onkeydown: move |ev| {
                                        if ev.key() == Key::Escape && *filters_open.peek() {
                                            ev.stop_propagation();
                                            filters_open.set(false);
                                        }
                                    },
                                    div { class: "flex flex-wrap items-center justify-between gap-3",
                                        div { class: "flex flex-wrap items-center gap-4",
                                            // Max chain depth segmented control
                                            div { class: "flex items-center gap-2",
                                                span { class: "label-sc", "Depth" }
                                                div { class: "seg seg-wrap", role: "group", aria_label: "Max chain depth",
                                                    for opt in [None, Some(1usize), Some(2), Some(3), Some(4), Some(5)] {
                                                        {
                                                            let active = max_depth() == opt;
                                                            let label = opt.map_or_else(|| "Any".to_owned(), |d| d.to_string());
                                                            rsx! {
                                                                button {
                                                                    r#type: "button",
                                                                    class: "seg-btn nums",
                                                                    aria_pressed: active.to_string(),
                                                                    onclick: move |_| max_depth.set(opt),
                                                                    "{label}"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }

                                            SwitchToggle {
                                                label: "Thin".to_owned(),
                                                checked: include_thin(),
                                                onchange: move |v| include_thin.set(v),
                                            }
                                        }

                                        crate::ui::primitives::CloseButton {
                                            aria_label: "Close filters".to_owned(),
                                            onclick: move |_| filters_open.set(false),
                                        }
                                    }

                                    div { class: "rule-taper" }

                                    div { class: "space-y-2.5",
                                        div { class: "flex flex-wrap items-center gap-1.5",
                                            span { class: "label-sc w-20 shrink-0", "Venue" }
                                            for &venue in game_venues {
                                                {
                                                    let active = selected_venues().contains(&venue);
                                                    rsx! {
                                                        button {
                                                            r#type: "button",
                                                            class: "pill-toggle",
                                                            aria_pressed: active.to_string(),
                                                            onclick: move |_| {
                                                                let mut next = selected_venues();
                                                                if let Some(idx) = next.iter().position(|v| *v == venue) {
                                                                    next.remove(idx);
                                                                } else {
                                                                    next.push(venue);
                                                                }
                                                                selected_venues.set(next);
                                                            },
                                                            "{venue_label(venue)}"
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        div { class: "space-y-2.5 border-t border-line pt-2.5",
                                            div { class: "flex flex-wrap items-center justify-between gap-2",
                                                span { class: "label-sc shrink-0", "Mechanic" }
                                                BoardSearchInput {
                                                    id: "crafts-mechanic-filter".to_owned(),
                                                    value: mechanic_filter_query(),
                                                    placeholder: "Filter mechanics…".to_owned(),
                                                    aria_label: "Filter crafting mechanics".to_owned(),
                                                    compact: true,
                                                    board_search: false,
                                                    container_class: "w-44".to_owned(),
                                                    oninput: move |v| mechanic_filter_query.set(v),
                                                    onclear: move |()| mechanic_filter_query.set(String::new()),
                                                }
                                            }
                                            {
                                                let query = mechanic_filter_query();
                                                let groups = craft_provider_groups(game);
                                                let visible_groups: Vec<(&str, Vec<(&str, &str)>)> = groups
                                                    .iter()
                                                    .filter_map(|&(heading, ids)| {
                                                        let items: Vec<(&str, &str)> = ids
                                                            .iter()
                                                            .filter_map(|&pid| {
                                                                game_providers
                                                                    .iter()
                                                                    .copied()
                                                                    .find(|(id, _)| *id == pid)
                                                            })
                                                            .filter(|(id, lbl)| {
                                                                craft_provider_matches_query(id, lbl, &query)
                                                            })
                                                            .collect();
                                                        (!items.is_empty()).then_some((heading, items))
                                                    })
                                                    .collect();
                                                if visible_groups.is_empty() {
                                                    rsx! {
                                                        div { class: "flex items-center justify-between gap-2 py-1 text-xs text-muted",
                                                            span { "No mechanics match \"{query.trim()}\"." }
                                                            button {
                                                                r#type: "button",
                                                                class: "btn-ghost btn-sm",
                                                                onclick: move |_| mechanic_filter_query.set(String::new()),
                                                                "Clear"
                                                            }
                                                        }
                                                    }
                                                } else {
                                                    rsx! {
                                                        div { class: "space-y-2",
                                                            for (heading, items) in visible_groups {
                                                                div {
                                                                    key: "{heading}",
                                                                    class: "space-y-1",
                                                                    span { class: "label-sc block text-faint", "{heading}" }
                                                                    div {
                                                                        class: "flex flex-wrap items-center gap-1.5",
                                                                        role: "group",
                                                                        aria_label: "{heading} mechanics",
                                                                        for (prov_id, prov_label) in items {
                                                                            {
                                                                                let active = selected_providers().iter().any(|p| p == prov_id);
                                                                                rsx! {
                                                                                    button {
                                                                                        key: "{prov_id}",
                                                                                        r#type: "button",
                                                                                        class: "pill-toggle",
                                                                                        aria_pressed: active.to_string(),
                                                                                        onclick: move |_| {
                                                                                            let mut next = selected_providers();
                                                                                            if let Some(idx) = next.iter().position(|p| p == prov_id) {
                                                                                                next.remove(idx);
                                                                                            } else {
                                                                                                next.push(prov_id.to_owned());
                                                                                            }
                                                                                            selected_providers.set(next);
                                                                                        },
                                                                                        "{prov_label}"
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
                                            }
                                        }
                                    }
                                }
                            }
                    }

                    BudgetErrorStrip {
                        id: "crafts-budget".to_owned(),
                        state: budget,
                    }

                    // Removable active-filter chips with smooth enter/exit transitions
                    if !present_chips.is_empty() {
                        div {
                            class: "flex flex-wrap items-center gap-1.5",
                            role: "group",
                            aria_label: "Active filters",
                            for entry in present_chips {
                                span {
                                    key: "chip-slot-{entry.id}",
                                    class: "filter-chip-slot",
                                    "data-state": "{entry.phase.data_state()}",
                                    span { class: "filter-chip-slot-inner",
                                        button {
                                            r#type: "button",
                                            disabled: entry.phase.is_exiting(),
                                            class: if entry.item.is_nums {
                                                "filter-chip filter-chip-reveal nums"
                                            } else {
                                                "filter-chip filter-chip-reveal"
                                            },
                                            aria_label: "{entry.item.aria_label}",
                                            onclick: {
                                                let exiting = entry.phase.is_exiting();
                                                let kind = entry.item.kind.clone();
                                                move |_| {
                                                    if exiting {
                                                        return;
                                                    }
                                                    match &kind {
                                                        CraftFilterChipKind::Venue(venue) => {
                                                            let mut next = selected_venues();
                                                            next.retain(|v| v != venue);
                                                            selected_venues.set(next);
                                                        }
                                                        CraftFilterChipKind::Provider(
                                                            prov_remove,
                                                        ) => {
                                                            let mut next = selected_providers();
                                                            next.retain(|p| p != prov_remove);
                                                            selected_providers.set(next);
                                                        }
                                                        CraftFilterChipKind::MaxDepth(_) => {
                                                            max_depth.set(None);
                                                        }
                                                        CraftFilterChipKind::NoThin => {
                                                            include_thin.set(true);
                                                        }
                                                    }
                                                }
                                            },
                                            span { "{entry.item.label}" }
                                            Glyph { kind: GlyphKind::Close, size: 10 }
                                        }
                                    }
                                }
                            }
                            if clear_chips_phase.is_mounted() {
                                span {
                                    class: "filter-chip-slot",
                                    "data-state": clear_chips_phase.data_state(),
                                    span { class: "filter-chip-slot-inner",
                                        button {
                                            r#type: "button",
                                            disabled: clear_chips_phase.is_exiting(),
                                            class: "inline-action-btn filter-chip-reveal",
                                            onclick: move |_| {
                                                if !clear_chips_phase.is_exiting() {
                                                    clear_secondary_filters();
                                                }
                                            },
                                            "Clear filters"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Stale-safe inline refresh error banner when prior snapshot is loaded
                BoardRefreshErrorBanner {
                    error: if has_client && board_snapshot.is_some() {
                        error_msg()
                    } else {
                        None
                    },
                    on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                    on_dismiss: move |()| error_msg.set(None),
                    on_open_settings: Some(on_open_settings),
                }

                // Main board region
                if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Best Crafts.".to_owned()),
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
                } else if board_snapshot.is_none() && let Some(err) = error_msg() {
                    BoardErrorState {
                        title: "Could not load Best Crafts".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && board_snapshot.is_none() {
                    SkeletonBoard {}
                } else if filtered_indices.is_empty() {
                    if !cur_search.trim().is_empty() {
                        EmptyState {
                            title: if has_search_matches_in_all {
                                format!("No {} craft matches \"{}\"", cur_mode.label(), cur_search.trim())
                            } else {
                                format!("No craft matches \"{}\"", cur_search.trim())
                            },
                            note: None,
                            if has_search_matches_in_all {
                                button {
                                    r#type: "button",
                                    class: "btn-bronze",
                                    onclick: move |_| {
                                        let next_sort = resolve_sort_on_mode_change(
                                            *sort.peek(),
                                            *user_picked_sort.peek(),
                                            BestCraftsExecutionMode::All,
                                        );
                                        execution_mode.set(BestCraftsExecutionMode::All);
                                        mode_swapped.set(true);
                                        sort.set(next_sort);
                                        selected_id.set(None);
                                        vboard.reset();
                                    },
                                    "Show all"
                                }
                            }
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
                    } else if cur_mode != BestCraftsExecutionMode::All && has_rows_in_other_modes {
                        EmptyState {
                            title: if has_active_filters {
                                format!("No {} crafts match these filters", cur_mode.label())
                            } else {
                                format!("No {} crafts in this league", cur_mode.label())
                            },
                            note: None,
                            button {
                                r#type: "button",
                                class: "btn-bronze",
                                onclick: move |_| {
                                    let next_sort = resolve_sort_on_mode_change(
                                        *sort.peek(),
                                        *user_picked_sort.peek(),
                                        BestCraftsExecutionMode::All,
                                    );
                                    execution_mode.set(BestCraftsExecutionMode::All);
                                    mode_swapped.set(true);
                                    sort.set(next_sort);
                                    selected_id.set(None);
                                    vboard.reset();
                                },
                                "Show all"
                            }
                            if has_secondary_filters {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| clear_secondary_filters(),
                                    "Clear filters"
                                }
                            }
                            if has_budget {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| budget.clear(),
                                    "Clear budget"
                                }
                            }
                        }
                    } else if has_active_filters {
                        EmptyState {
                            title: "No crafts match these filters".to_owned(),
                            note: None,
                            if has_secondary_filters {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| clear_secondary_filters(),
                                    "Clear filters"
                                }
                            }
                            if has_budget {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost",
                                    onclick: move |_| budget.clear(),
                                    "Clear budget"
                                }
                            }
                        }
                    } else {
                        EmptyState {
                            title: "No craft opportunities yet".to_owned(),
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
                    for mode_key in [cur_mode] {
                        div {
                            key: "crafts-{mode_key:?}",
                            class: "board-card short-vp-board refetch-dim-wrap {board_dim_cls} {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            table {
                                class: "board",
                                aria_rowcount: (filtered_indices.len() + 1).to_string(),
                            thead {
                                tr {
                                    SortableColHead {
                                        label: BestCraftsSort::Name.label().to_owned(),
                                        active: cur_sort == BestCraftsSort::Name,
                                        sort_dir: cur_sort_dir,
                                        align_right: false,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                BestCraftsSort::Name,
                                                BestCraftsSort::Name.default_dir(),
                                            );
                                            user_picked_sort.set(true);
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: BestCraftsSort::Cost.label().to_owned(),
                                        active: cur_sort == BestCraftsSort::Cost,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                BestCraftsSort::Cost,
                                                BestCraftsSort::Cost.default_dir(),
                                            );
                                            user_picked_sort.set(true);
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: BestCraftsSort::Value.label().to_owned(),
                                        active: cur_sort == BestCraftsSort::Value,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                BestCraftsSort::Value,
                                                BestCraftsSort::Value.default_dir(),
                                            );
                                            user_picked_sort.set(true);
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: BestCraftsSort::Margin.label().to_owned(),
                                        active: cur_sort == BestCraftsSort::Margin,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                BestCraftsSort::Margin,
                                                BestCraftsSort::Margin.default_dir(),
                                            );
                                            user_picked_sort.set(true);
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    SortableColHead {
                                        label: BestCraftsSort::PayChance.label().to_owned(),
                                        active: cur_sort == BestCraftsSort::PayChance,
                                        sort_dir: cur_sort_dir,
                                        detail_col: cur_sort != BestCraftsSort::PayChance,
                                        tip: market_jargon_tip(BestCraftsSort::PayChance.label())
                                            .map(str::to_owned),
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                BestCraftsSort::PayChance,
                                                BestCraftsSort::PayChance.default_dir(),
                                            );
                                            user_picked_sort.set(true);
                                            sort.set(col);
                                            sort_dir.set(dir);
                                            vboard.reset();
                                        },
                                    }
                                    if cur_mode == BestCraftsExecutionMode::TradeSite {
                                        th { scope: "col", class: "board-detail text-right",
                                            Tip {
                                                label: BestCraftsSort::PassProfit.label().to_owned(),
                                                detail: market_jargon_tip(
                                                    BestCraftsSort::PassProfit.label(),
                                                )
                                                .unwrap_or_default()
                                                .to_owned(),
                                            }
                                        }
                                        th { scope: "col", class: "board-detail text-right",
                                            Tip {
                                                label: BestCraftsSort::ProfitPerGold.label().to_owned(),
                                                detail: market_jargon_tip(
                                                    BestCraftsSort::ProfitPerGold.label(),
                                                )
                                                .unwrap_or_default()
                                                .to_owned(),
                                            }
                                        }
                                        th { scope: "col", class: "board-detail text-right",
                                            Tip {
                                                label: BestCraftsSort::ProfitPerHour.label().to_owned(),
                                                detail: market_jargon_tip(
                                                    BestCraftsSort::ProfitPerHour.label(),
                                                )
                                                .unwrap_or_default()
                                                .to_owned(),
                                            }
                                        }
                                    } else {
                                        SortableColHead {
                                            label: BestCraftsSort::PassProfit.label().to_owned(),
                                            active: cur_sort == BestCraftsSort::PassProfit,
                                            sort_dir: cur_sort_dir,
                                            detail_col: cur_sort != BestCraftsSort::PassProfit,
                                            tip: market_jargon_tip(
                                                BestCraftsSort::PassProfit.label(),
                                            )
                                            .map(str::to_owned),
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort.peek(),
                                                    *sort_dir.peek(),
                                                    BestCraftsSort::PassProfit,
                                                    BestCraftsSort::PassProfit.default_dir(),
                                                );
                                                user_picked_sort.set(true);
                                                sort.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: BestCraftsSort::ProfitPerGold.label().to_owned(),
                                            active: cur_sort == BestCraftsSort::ProfitPerGold,
                                            sort_dir: cur_sort_dir,
                                            detail_col: cur_sort != BestCraftsSort::ProfitPerGold,
                                            tip: market_jargon_tip(
                                                BestCraftsSort::ProfitPerGold.label(),
                                            )
                                            .map(str::to_owned),
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort.peek(),
                                                    *sort_dir.peek(),
                                                    BestCraftsSort::ProfitPerGold,
                                                    BestCraftsSort::ProfitPerGold.default_dir(),
                                                );
                                                user_picked_sort.set(true);
                                                sort.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                        SortableColHead {
                                            label: BestCraftsSort::ProfitPerHour.label().to_owned(),
                                            active: cur_sort == BestCraftsSort::ProfitPerHour,
                                            sort_dir: cur_sort_dir,
                                            detail_col: cur_sort != BestCraftsSort::ProfitPerHour,
                                            tip: market_jargon_tip(
                                                BestCraftsSort::ProfitPerHour.label(),
                                            )
                                            .map(str::to_owned),
                                            onclick: move |()| {
                                                let (col, dir) = next_sort_state(
                                                    *sort.peek(),
                                                    *sort_dir.peek(),
                                                    BestCraftsSort::ProfitPerHour,
                                                    BestCraftsSort::ProfitPerHour.default_dir(),
                                                );
                                                user_picked_sort.set(true);
                                                sort.set(col);
                                                sort_dir.set(dir);
                                                vboard.reset();
                                            },
                                        }
                                    }
                                    SortableColHead {
                                        label: BestCraftsSort::Profit.label().to_owned(),
                                        active: cur_sort == BestCraftsSort::Profit,
                                        sort_dir: cur_sort_dir,
                                        onclick: move |()| {
                                            let (col, dir) = next_sort_state(
                                                *sort.peek(),
                                                *sort_dir.peek(),
                                                BestCraftsSort::Profit,
                                                BestCraftsSort::Profit.default_dir(),
                                            );
                                            user_picked_sort.set(true);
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
                                for (offset, row) in filtered_indices[vwin.start..vwin.end]
                                    .iter()
                                    .filter_map(|&idx| board_snapshot.as_ref().and_then(|b| b.rows.get(idx)))
                                    .enumerate()
                                {
                                    {
                                        let row_idx = vwin.start + offset;
                                        let total_len = filtered_indices.len();
                                        let row_id = row.id.clone();
                                        let row_id_key = row.id.clone();
                                        let is_open = selected_id().as_deref() == Some(row_id.as_str());
                                        let is_muted = row.thin || row.profit <= 0.0;
                                        let cost_gen = diff_snap.gen_for(&view_key, &figure_key(&row_id, "cost"));
                                        let value_gen = diff_snap.gen_for(&view_key, &figure_key(&row_id, "value"));
                                        let margin_gen = diff_snap.gen_for(&view_key, &figure_key(&row_id, "margin"));
                                        let pay_tint = diff_snap.tint_class(&view_key, &figure_key(&row_id, "pay"));
                                        let pass_gen = diff_snap.gen_for(&view_key, &figure_key(&row_id, "pass"));
                                        let p10k_gen = diff_snap.gen_for(&view_key, &figure_key(&row_id, "p10k"));
                                        let pph_gen = diff_snap.gen_for(&view_key, &figure_key(&row_id, "pph"));
                                        let profit_gen = diff_snap.gen_for(&view_key, &figure_key(&row_id, "profit"));
                                        let unit = base_unit.clone();
                                        let per_hour_unit = format!("{unit}/h");
                                        let pay_col_cls = if cur_sort == BestCraftsSort::PayChance {
                                            "nums text-right text-sm text-muted"
                                        } else {
                                            "board-detail nums text-right text-sm text-muted"
                                        };
                                        let pass_col_cls = if cur_sort == BestCraftsSort::PassProfit {
                                            "text-right"
                                        } else {
                                            "board-detail text-right"
                                        };
                                        let p10k_col_cls = if cur_sort == BestCraftsSort::ProfitPerGold {
                                            "text-right"
                                        } else {
                                            "board-detail text-right"
                                        };
                                        let pph_col_cls = if cur_sort == BestCraftsSort::ProfitPerHour {
                                            "text-right"
                                        } else {
                                            "board-detail text-right"
                                        };
                                        let p10k_val = row.gold.profit_per_10k_gold;
                                        let display_label = display_craft_label(&row.label);

                                        rsx! {
                                            tr {
                                                id: "crafts-row-{row_idx}",
                                                key: "{row_id}",
                                                tabindex: "0",
                                                aria_rowindex: (row_idx + 2).to_string(),
                                                aria_current: is_open.then_some("true"),
                                                "data-lit": is_open.to_string(),
                                                "data-muted": is_muted.to_string(),
                                                onclick: move |_| {
                                                    if selected_id().as_deref() == Some(row_id.as_str()) {
                                                        selected_id.set(None);
                                                    } else {
                                                        selected_id.set(Some(row_id.clone()));
                                                    }
                                                },
                                                onkeydown: move |ev| match vboard.handle_row_keydown(
                                                    &ev,
                                                    row_idx,
                                                    total_len,
                                                    "crafts-row",
                                                ) {
                                                    Some(BoardRowAction::Activate) => {
                                                        if selected_id().as_deref() == Some(row_id_key.as_str()) {
                                                            selected_id.set(None);
                                                        } else {
                                                            selected_id.set(Some(row_id_key.clone()));
                                                        }
                                                    }
                                                    Some(BoardRowAction::Close) => selected_id.set(None),
                                                    None => {}
                                                },
                                                td { class: "max-w-[360px]",
                                                    div { class: "flex items-center gap-2 min-w-0",
                                                        span { class: "row-primary truncate",
                                                            title: "{row.label}",
                                                            "{display_label}"
                                                        }
                                                        span { class: "tag shrink-0", "{venue_label(row.venue)}" }
                                                        if row.depth > 1 {
                                                            span { class: "tag nums shrink-0", title: "Composed multi-step chain",
                                                                Glyph { kind: GlyphKind::Chain, size: 11 }
                                                                "{row.depth}"
                                                            }
                                                        }
                                                        if row.kind == CraftKind::Stochastic {
                                                            span { class: "tag shrink-0", title: "Stochastic EV craft",
                                                                Glyph { kind: GlyphKind::Stochastic, size: 11 }
                                                                "EV"
                                                            }
                                                        }
                                                        if row.thin {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Thin".to_owned(),
                                                                    detail: "Low recent market volume or shallow trade listings; fills may move the price.".to_owned(),
                                                                    focusable: first_thin_idx == Some(row_idx),
                                                                }
                                                            }
                                                        } else if row.lottery {
                                                            span { class: "tag tag-warn shrink-0",
                                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                Tip {
                                                                    label: "Lottery".to_owned(),
                                                                    detail: "Over 50% of expected value comes from one rare outcome.".to_owned(),
                                                                    focusable: first_lottery_idx == Some(row_idx),
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure {
                                                        value: row.cost,
                                                        unit: unit.clone(),
                                                        change_gen: cost_gen,
                                                        muted: is_muted,
                                                    }
                                                }
                                                td { class: "text-right",
                                                    PriceFigure {
                                                        value: row.value,
                                                        unit: unit.clone(),
                                                        change_gen: value_gen,
                                                        muted: is_muted,
                                                    }
                                                }
                                                td { class: "text-right",
                                                    SignedPercent {
                                                        ratio: row.margin,
                                                        change_gen: margin_gen,
                                                        muted: is_muted,
                                                    }
                                                }
                                                td { class: "{pay_col_cls}",
                                                    span { class: "{pay_tint}", "{format_probability(row.pay_chance)}" }
                                                }
                                                td { class: "{pass_col_cls}",
                                                    if let Some(pass) = row.pass_profit {
                                                        SignedFigure {
                                                            value: pass,
                                                            unit: unit.clone(),
                                                            change_gen: pass_gen,
                                                            muted: is_muted,
                                                        }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "{p10k_col_cls}",
                                                    if let Some(p10k) = p10k_val {
                                                        SignedFigure {
                                                            value: p10k,
                                                            unit: unit.clone(),
                                                            change_gen: p10k_gen,
                                                            muted: is_muted,
                                                        }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "{pph_col_cls}",
                                                    if let Some(pph) = row.est_profit_per_hour {
                                                        SignedFigure {
                                                            value: pph,
                                                            unit: per_hour_unit,
                                                            change_gen: pph_gen,
                                                            muted: is_muted,
                                                        }
                                                    } else {
                                                        span { class: "nums text-sm text-faint", "—" }
                                                    }
                                                }
                                                td { class: "text-right",
                                                    SignedFigure {
                                                        value: row.profit,
                                                        unit: unit.clone(),
                                                        change_gen: profit_gen,
                                                        muted: is_muted,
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

            // Docked detail pane for the selected craft row
            if let Some(((row, board), pane_phase)) = present_craft {
                CraftDetailPane {
                    row,
                    board,
                    game,
                    league: league.clone(),
                    phase: Some(pane_phase),
                    on_navigate,
                    onclose: move |()| selected_id.set(None),
                }
            }
        }
    }
}

#[component]
fn MarketProvenanceChip(
    market: CraftMarket,
    side: CraftLegSide,
    on_navigate: EventHandler<MarketNavTarget>,
) -> Element {
    let label = format_market_provenance(&market, side);
    if let Some(mid) = market.market_id {
        rsx! {
            button {
                r#type: "button",
                class: "inline-action-btn shrink-0",
                title: "Open in Exchange",
                onclick: move |_| on_navigate.call(MarketNavTarget {
                    tool: ToolId::Exchange,
                    market_id: Some(mid),
                }),
                span { "{label}" }
                Glyph { kind: GlyphKind::ArrowRight, size: 11 }
            }
        }
    } else {
        rsx! {
            span { class: "text-xs text-muted", "{label}" }
        }
    }
}

#[component]
fn CraftDetailPane(
    row: CraftRow,
    board: Arc<BestCraftsBoard>,
    game: Game,
    league: Option<String>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let onward_tools = craft_provider_tools(&row.providers, game);
    let unit = board.base_currency.unit().to_owned();
    let divine_rate = board
        .divine_worth
        .filter(|dw| dw.currency != PricingCurrency::Unknown && dw.currency == board.base_currency)
        .map(|dw| dw.rate);
    let div_equiv = format_divine_equiv(row.profit, board.base_currency, board.divine_worth);
    let kind_label = match row.kind {
        CraftKind::Deterministic => "Deterministic",
        CraftKind::Stochastic => "Stochastic EV",
        CraftKind::Unknown => "Other",
    };

    let mut stats = vec![
        WindowStat {
            label: "Venue".to_owned(),
            value: venue_label(row.venue).to_owned(),
        },
        WindowStat {
            label: "Steps".to_owned(),
            value: row.depth.to_string(),
        },
        WindowStat {
            label: "Kind".to_owned(),
            value: kind_label.to_owned(),
        },
    ];
    if let Some((floor, max)) = row.unique_range
        && max > floor * (1.0 + 1.0e-9)
    {
        stats.push(WindowStat {
            label: "Floor – Max".to_owned(),
            value: format_unique_floor_range(floor, max, &unit, divine_rate),
        });
    }

    let input_label = craft_from_label(&row);
    let output_label = craft_to_label(&row);
    let input_cost = craft_input_cost(&row);
    let buy_unit_rate = format_leg_unit_rate(
        row.buy_market.as_ref(),
        row.ratio,
        input_cost,
        board.base_currency,
        &unit,
    );
    let sell_unit_rate = format_leg_unit_rate(
        row.sell_market.as_ref(),
        row.out_qty,
        row.value,
        board.base_currency,
        &unit,
    );
    let provider_names = row
        .providers
        .iter()
        .map(|p| provider_label(p))
        .collect::<Vec<_>>()
        .join(" · ");

    let aux_start_num = 2usize;
    let craft_start_num = aux_start_num + row.aux.len();
    let craft_step_count = if row.steps.len() > 1 {
        row.steps.len()
    } else {
        1
    };
    let sell_step_num = craft_start_num + craft_step_count;
    let has_tags = !row.requirements.is_empty() || row.thin || row.lottery;

    let cached_index = try_use_context::<FloorVerifyHandle>().and_then(|fv| {
        let _rev = fv.cache_revision();
        league
            .as_deref()
            .and_then(|lg| fv.cached_price_index(game, lg))
    });
    let verify_legs = build_craft_verify_legs(&row, cached_index.as_deref());
    let verify_headline = FloorHeadlineMode::Profit {
        estimate: row.profit,
        unit: unit.clone(),
        delta_scale: 1.0,
    };
    let verify_scope = format!("craft:{}", row.id);

    rsx! {
        DetailPane {
            title: display_craft_label(&row.label),
            swap_key: Some(row.id.clone()),
            phase,
            stats,
            onclose,

            // Do this section
            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Do this" }
                    div { class: "rule-taper" }
                }

                // Glance figure (open editorial ledger band)
                div { class: "glance-band flex items-baseline justify-between gap-3",
                    div { class: "space-y-0.5",
                        span { class: "label-sc block", "Profit / Craft" }
                        if let Some(div_str) = div_equiv {
                            span { class: "nums text-xs text-muted", "{div_str}" }
                        }
                    }
                    SignedFigure {
                        value: row.profit,
                        unit: unit.clone(),
                        size: FigureSize::Glance,
                        muted: row.thin,
                    }
                }

                // Terse prerequisite and risk tags
                if has_tags {
                    div { class: "flex flex-wrap gap-1.5",
                        for req in row.requirements.iter() {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "{req}"
                            }
                        }
                        if row.thin {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Thin liquidity"
                            }
                        }
                        if row.lottery {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                "Lottery EV"
                            }
                        }
                    }
                }

                // Numbered step list
                ol { class: "space-y-2",
                    // Primary input Buy step
                    li { class: "step-buy px-3 py-2.5 space-y-1.5",
                        div { class: "flex items-center justify-between gap-3",
                            div { class: "flex items-center gap-2 min-w-0",
                                span { class: "nums text-xs font-medium text-buy shrink-0", "1" }
                                span { class: "label-sc text-buy shrink-0", "Buy" }
                                span {
                                    class: "truncate text-sm text-value",
                                    title: "{row.ratio}× {input_label}",
                                    "{row.ratio}× {input_label}"
                                }
                            }
                            PriceFigure {
                                value: input_cost,
                                unit: unit.clone(),
                                size: FigureSize::Base,
                            }
                        }
                        if row.buy_market.is_some() || buy_unit_rate.is_some() {
                            div { class: "flex flex-wrap items-center justify-between gap-2 pl-5",
                                if let Some(market) = row.buy_market.clone() {
                                    MarketProvenanceChip {
                                        market,
                                        side: CraftLegSide::Buy,
                                        on_navigate,
                                    }
                                } else {
                                    span {}
                                }
                                if let Some(rate) = buy_unit_rate {
                                    span { class: "nums text-xs text-muted", "{rate}" }
                                }
                            }
                        }
                    }

                    // Itemized auxiliary material Buy steps
                    for (idx, aux) in row.aux.iter().enumerate() {
                        {
                            let step_n = aux_start_num + idx;
                            let qty_str = format_aux_qty(aux);
                            let aux_name = display_craft_label(&aux.name);
                            let show_unit = (aux.qty - 1.0).abs() > 1.0e-9;
                            let aux_market = if let Some(mid) = aux.market_id {
                                CraftMarket {
                                    venue: Venue::Exchange,
                                    currency: aux.pricing_currency,
                                    market_id: Some(mid),
                                    settlement: None,
                                    native_price: None,
                                }
                            } else if let Some(ccy) = aux.pricing_currency {
                                CraftMarket {
                                    venue: Venue::Exchange,
                                    currency: Some(ccy),
                                    market_id: None,
                                    settlement: None,
                                    native_price: None,
                                }
                            } else {
                                CraftMarket {
                                    venue: Venue::TradeSite,
                                    currency: None,
                                    market_id: None,
                                    settlement: None,
                                    native_price: None,
                                }
                            };

                            rsx! {
                                li { class: "step-buy px-3 py-2.5 space-y-1.5",
                                    div { class: "flex items-center justify-between gap-3",
                                        div { class: "flex items-center gap-2 min-w-0",
                                            span { class: "nums text-xs font-medium text-buy shrink-0", "{step_n}" }
                                            span { class: "label-sc text-buy shrink-0", "Buy" }
                                            span {
                                                class: "truncate text-sm text-value",
                                                title: "{qty_str}× {aux_name}",
                                                "{qty_str}× {aux_name}"
                                            }
                                        }
                                        PriceFigure {
                                            value: aux.total_cost,
                                            unit: unit.clone(),
                                            size: FigureSize::Base,
                                        }
                                    }
                                    div { class: "flex flex-wrap items-center justify-between gap-2 pl-5",
                                        MarketProvenanceChip {
                                            market: aux_market,
                                            side: CraftLegSide::Buy,
                                            on_navigate,
                                        }
                                        if show_unit {
                                            span { class: "nums text-xs text-muted",
                                                "{format_amount(aux.unit_cost)} {unit}/ea"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Ordered chain steps (depth > 1) or single craft step (depth == 1)
                    if row.steps.len() > 1 {
                        for (idx, chain_step) in row.steps.iter().enumerate() {
                            {
                                let step_n = craft_start_num + idx;
                                let action = format_chain_step_action(chain_step);
                                let step_aux = format_chain_step_aux(&chain_step.aux);
                                rsx! {
                                    li { class: "step-neutral px-3 py-2.5 space-y-1",
                                        div { class: "flex items-center justify-between gap-2",
                                            div { class: "flex items-center gap-2 min-w-0",
                                                span { class: "nums text-xs font-medium text-label shrink-0", "{step_n}" }
                                                span { class: "label-sc shrink-0", "{venue_label(chain_step.venue)}" }
                                                span {
                                                    class: "truncate text-sm text-body",
                                                    title: "{action}",
                                                    "{action}"
                                                }
                                            }
                                            span { class: "tag shrink-0", "{provider_label(&chain_step.provider)}" }
                                        }
                                        if let Some(aux_txt) = step_aux {
                                            div {
                                                class: "nums truncate pl-5 text-xs text-muted",
                                                title: "{aux_txt}",
                                                "{aux_txt}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        li { class: "step-neutral flex items-center justify-between gap-3 px-3 py-2.5",
                            div { class: "flex items-center gap-2 min-w-0",
                                span { class: "nums text-xs font-medium text-label shrink-0", "{craft_start_num}" }
                                span { class: "label-sc shrink-0", "Craft" }
                                span {
                                    class: "truncate text-sm text-body",
                                    title: "{provider_names}",
                                    "{provider_names}"
                                }
                            }
                            span { class: "tag shrink-0", "{venue_label(row.venue)}" }
                        }
                    }

                    // Sell step
                    li { class: "step-sell px-3 py-2.5 space-y-1.5",
                        div { class: "flex items-center justify-between gap-3",
                            div { class: "flex items-center gap-2 min-w-0",
                                span { class: "nums text-xs font-medium text-sell shrink-0", "{sell_step_num}" }
                                span { class: "label-sc text-sell shrink-0", "Sell" }
                                span {
                                    class: "truncate text-sm text-value",
                                    title: if row.out_qty > 1 {
                                        format!("{}× {output_label}", row.out_qty)
                                    } else {
                                        output_label.clone()
                                    },
                                    if row.out_qty > 1 {
                                        "{row.out_qty}× {output_label}"
                                    } else {
                                        "{output_label}"
                                    }
                                }
                            }
                            PriceFigure {
                                value: row.value,
                                unit: unit.clone(),
                                size: FigureSize::Base,
                            }
                        }
                        if row.sell_market.is_some() || sell_unit_rate.is_some() {
                            div { class: "flex flex-wrap items-center justify-between gap-2 pl-5",
                                if let Some(market) = row.sell_market.clone() {
                                    MarketProvenanceChip {
                                        market,
                                        side: CraftLegSide::Sell,
                                        on_navigate,
                                    }
                                } else {
                                    span {}
                                }
                                if let Some(rate) = sell_unit_rate {
                                    span { class: "nums text-xs text-muted", "{rate}" }
                                }
                            }
                        }
                    }
                }

                if !onward_tools.is_empty() || league.is_some() {
                    div { class: "flex flex-wrap gap-2 pt-1",
                        if let Some(lg) = league.as_deref() {
                            crate::ui::primitives::WatchActionButton {
                                draft: crate::views::watchlist::draft_best_craft(
                                    game,
                                    lg,
                                    &row,
                                    &unit,
                                ),
                            }
                        }
                        for (idx, tool) in onward_tools.into_iter().enumerate() {
                            button {
                                r#type: "button",
                                class: if idx == 0 { "btn-bronze btn-sm" } else { "btn-ghost btn-sm" },
                                onclick: move |_| on_navigate.call(MarketNavTarget {
                                    tool,
                                    market_id: None,
                                }),
                                span { "Open in {tool.label()}" }
                                Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                            }
                        }
                    }
                }
                if let Some(order_draft) = league
                    .as_deref()
                    .and_then(|lg| OrderDraft::from_best_craft(game, lg, &row, &unit))
                {
                    PinOrderAction {
                        draft: order_draft,
                    }
                }
                if let Some(ref lg) = league {
                    LogFlipAction {
                        game,
                        league: lg.clone(),
                        draft: FlipDraft::from_craft(&row, divine_rate, &unit),
                    }
                }
            }

            if !verify_legs.is_empty() {
                FloorVerifySection {
                    row_scope_key: verify_scope,
                    game,
                    league,
                    base_unit: unit.clone(),
                    headline: verify_headline,
                    legs: verify_legs,
                }
            }

            // Figures section
            section { class: "space-y-3",
                div { class: "space-y-1",
                    h3 { class: "label-sc", "Figures" }
                    div { class: "rule-taper" }
                }
                dl { class: "grid grid-cols-2 gap-x-4 gap-y-3",
                    if !row.aux.is_empty() {
                        div {
                            dt { class: "label-sc", "Total Cost" }
                            dd {
                                PriceFigure {
                                    value: row.cost,
                                    unit: unit.clone(),
                                    size: FigureSize::Base,
                                }
                            }
                        }
                    }
                    div {
                        dt { class: "label-sc", "Margin" }
                        dd { class: "nums text-sm text-value", "{format_signed_percent(row.margin)}" }
                    }
                    div {
                        dt { class: "label-sc",
                            Tip {
                                label: "Pay Chance".to_owned(),
                                detail: market_jargon_tip("Pay Chance")
                                    .unwrap_or_default()
                                    .to_owned(),
                            }
                        }
                        dd { class: "nums text-sm text-value", "{format_probability(row.pay_chance)}" }
                    }
                    if let Some(runs) = row.pass_runs {
                        div {
                            dt { class: "label-sc", "Pass Runs" }
                            dd { class: "nums text-sm text-value", "{format_int(runs)}" }
                        }
                    }
                    if let Some(pass_profit) = row.pass_profit {
                        div {
                            dt { class: "label-sc",
                                Tip {
                                    label: "Pass Profit".to_owned(),
                                    detail: market_jargon_tip("Pass Profit")
                                        .unwrap_or_default()
                                        .to_owned(),
                                }
                            }
                            dd {
                                SignedFigure {
                                    value: pass_profit,
                                    unit: unit.clone(),
                                    size: FigureSize::Base,
                                    muted: row.thin,
                                }
                            }
                        }
                    }
                    if let Some(gold_spent) = row.gold.gold {
                        div {
                            dt { class: "label-sc", "Gold" }
                            dd { class: "nums text-sm text-value", "{format_int(gold_spent)} g" }
                        }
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
                                if let Some(p10k) = row.gold.profit_per_10k_gold {
                                    SignedFigure {
                                        value: p10k,
                                        unit: unit.clone(),
                                        size: FigureSize::Base,
                                        muted: row.thin,
                                    }
                                } else {
                                    span { class: "nums text-sm text-faint", "—" }
                                }
                            }
                        }
                    }
                    if let Some(dw) = board
                        .divine_worth
                        .filter(|dw| dw.currency != PricingCurrency::Unknown)
                    {
                        div {
                            dt { class: "label-sc", "Divine Rate" }
                            dd {
                                PriceFigure {
                                    value: dw.rate,
                                    unit: dw.currency.unit().to_owned(),
                                    size: FigureSize::Base,
                                }
                            }
                        }
                    }
                }
            }

            if let Some(velocity) = row.velocity {
                VelocityDetailSection {
                    velocity,
                    est_profit_per_hour: row.est_profit_per_hour,
                    unit: unit.clone(),
                    muted: row.thin,
                }
            }
        }
    }
}

/// Builds the live Trade floor-verification legs for a [`CraftRow`], including
/// its primary buy leg, every non-expected trade-site auxiliary input (such as
/// extra component uniques in vendor recipes or linking beasts), and the
/// deterministic sell leg.
fn build_craft_verify_legs(
    row: &CraftRow,
    cached_index: Option<&avarum_core::price_check::PriceIndexLookup>,
) -> Vec<FloorLegSpec> {
    let is_links_craft = row.providers.first().is_some_and(|p| p == "poe1-links");
    let mut verify_legs = Vec::new();
    if let Some(target) = CraftTradeTarget::from_item_key(&row.from, true, is_links_craft) {
        let has_variant = matches!(
            &target,
            CraftTradeTarget::Unique { variant: Some(v), .. } if !v.trim().is_empty()
        );
        let est = (!has_variant)
            .then(|| cached_index.and_then(|idx| lookup_item_key_estimate(idx, &row.from)))
            .flatten();
        let label = if has_variant {
            format!("{} (any variant)", target.display_label())
        } else {
            target.display_label()
        };
        verify_legs.push(FloorLegSpec {
            id: "buy-from".to_owned(),
            role: if est.is_some() {
                FloorLegRole::Buy
            } else {
                FloorLegRole::Reference
            },
            label,
            target,
            estimate_base: est,
            qty: f64::from(row.ratio.max(1)),
            primary: true,
        });
    }
    for (idx, aux) in row.aux.iter().enumerate() {
        if aux.expected {
            continue;
        }
        let Some(target) = CraftTradeTarget::from_item_key(&aux.item, true, false) else {
            continue;
        };
        let has_variant = matches!(
            &target,
            CraftTradeTarget::Unique { variant: Some(v), .. } if !v.trim().is_empty()
        );
        let label = if has_variant {
            format!("{} (any variant)", target.display_label())
        } else {
            target.display_label()
        };
        verify_legs.push(FloorLegSpec {
            id: format!("buy-aux-{idx}"),
            role: if has_variant {
                FloorLegRole::Reference
            } else {
                FloorLegRole::Buy
            },
            label,
            target,
            estimate_base: (!has_variant).then_some(aux.unit_cost),
            qty: aux.qty,
            primary: matches!(aux.item, avarum_core::ItemKey::Unique { .. }),
        });
    }
    if row.kind == CraftKind::Deterministic
        && let Some(ref to_key) = row.to
        && let Some(target) = CraftTradeTarget::from_item_key(to_key, false, false)
    {
        let has_variant = matches!(
            &target,
            CraftTradeTarget::Unique { variant: Some(v), .. } if !v.trim().is_empty()
        );
        let out_qty = f64::from(row.out_qty.max(1));
        let label = if has_variant {
            format!("{} (any variant)", target.display_label())
        } else {
            target.display_label()
        };
        verify_legs.push(FloorLegSpec {
            id: "sell-to".to_owned(),
            role: if has_variant {
                FloorLegRole::Reference
            } else {
                FloorLegRole::Sell
            },
            label,
            target,
            estimate_base: (!has_variant).then_some(row.value / out_qty),
            qty: out_qty,
            primary: true,
        });
    }
    verify_legs
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use avarum_core::ItemKey;
    use avarum_core::quotes::GoldCost;

    use super::*;

    fn craft(id: &str, label: &str, profit: f64, margin: f64, thin: bool) -> CraftRow {
        CraftRow {
            id: id.to_owned(),
            label: label.to_owned(),
            providers: vec!["poe1-oils".to_owned()],
            venues: vec![Venue::Hideout],
            venue: Venue::Hideout,
            execution_venue: CraftVenue::InstantCx,
            kind: CraftKind::Deterministic,
            depth: 1,
            from: ItemKey::Metadata {
                path: Arc::from("Metadata/Items/Currency/Mushrune1"),
            },
            from_name: "Clear Oil".to_owned(),
            ratio: 3,
            to: Some(ItemKey::Metadata {
                path: Arc::from("Metadata/Items/Currency/Mushrune2"),
            }),
            to_name: Some("Sepia Oil".to_owned()),
            out_qty: 1,
            input_cost: Some(10.0),
            cost: 10.0,
            value: 10.0 + profit,
            profit,
            margin,
            pass_runs: Some(5),
            pass_profit: Some(profit * 5.0),
            pay_chance: 1.0,
            lottery: false,
            gold: GoldCost {
                gold: Some(2_500),
                profit_per_10k_gold: Some(profit * 20.0),
            },
            velocity: None,
            est_profit_per_hour: None,
            thin,
            aux: Vec::new(),
            steps: Vec::new(),
            buy_market: None,
            sell_market: None,
            requirements: Vec::new(),
            unique_range: None,
        }
    }

    #[test]
    fn default_execution_mode_and_sort_transitions() {
        let default_mode = BestCraftsExecutionMode::default();
        assert_eq!(default_mode, BestCraftsExecutionMode::InstantCx);
        assert_eq!(default_mode.default_sort(), BestCraftsSort::PassProfit);
        assert_eq!(
            BestCraftsExecutionMode::TradeSite.default_sort(),
            BestCraftsSort::Profit
        );

        // Automatic sort follows destination mode until the user picks a column.
        assert_eq!(
            resolve_sort_on_mode_change(
                BestCraftsSort::PassProfit,
                false,
                BestCraftsExecutionMode::TradeSite,
            ),
            BestCraftsSort::Profit
        );
        assert_eq!(
            resolve_sort_on_mode_change(
                BestCraftsSort::Profit,
                false,
                BestCraftsExecutionMode::InstantCx,
            ),
            BestCraftsSort::PassProfit
        );

        // Explicit Margin sort is preserved across mode switches, whereas CX-only sorts
        // fall back cleanly to Profit when entering Trade Site.
        assert_eq!(
            resolve_sort_on_mode_change(
                BestCraftsSort::Margin,
                true,
                BestCraftsExecutionMode::TradeSite,
            ),
            BestCraftsSort::Margin
        );
        assert_eq!(
            resolve_sort_on_mode_change(
                BestCraftsSort::PassProfit,
                true,
                BestCraftsExecutionMode::TradeSite,
            ),
            BestCraftsSort::Profit
        );
        assert_eq!(
            resolve_sort_on_mode_change(
                BestCraftsSort::ProfitPerGold,
                true,
                BestCraftsExecutionMode::TradeSite,
            ),
            BestCraftsSort::Profit
        );
        assert_eq!(
            resolve_sort_on_mode_change(
                BestCraftsSort::ProfitPerHour,
                true,
                BestCraftsExecutionMode::TradeSite,
            ),
            BestCraftsSort::Profit
        );
        assert_eq!(
            resolve_sort_on_mode_change(
                BestCraftsSort::ProfitPerHour,
                true,
                BestCraftsExecutionMode::InstantCx,
            ),
            BestCraftsSort::ProfitPerHour
        );
    }

    #[test]
    fn filter_and_sort_separates_instant_cx_from_trade_site() {
        let cx_det = craft("cx-det", "3× Clear Oil → Sepia Oil", 20.0, 0.4, false);
        let mut cx_stoch = craft("cx-stoch", "Harvest Deafening", 15.0, 0.3, false);
        cx_stoch.kind = CraftKind::Stochastic;
        cx_stoch.pass_runs = Some(20);
        cx_stoch.pass_profit = Some(300.0);

        let mut trade_link = craft("trade-6l", "Bench 6L Bramblejack", 1_300.0, 4.0, false);
        trade_link.execution_venue = CraftVenue::TradeSite;
        trade_link.pass_runs = None;
        trade_link.pass_profit = None;
        trade_link.gold = GoldCost::default();

        let rows = [trade_link, cx_det, cx_stoch];

        let cx_only = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::InstantCx,
            "",
            BestCraftsExecutionMode::InstantCx.default_sort(),
        );
        assert_eq!(cx_only.len(), 2);
        assert_eq!(cx_only[0].id, "cx-stoch");
        assert_eq!(cx_only[1].id, "cx-det");

        let trade_only = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::TradeSite,
            "",
            BestCraftsExecutionMode::TradeSite.default_sort(),
        );
        assert_eq!(trade_only.len(), 1);
        assert_eq!(trade_only[0].id, "trade-6l");

        let all = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsExecutionMode::All.default_sort(),
        );
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, "trade-6l");
    }

    #[test]
    fn filter_and_sort_keeps_solid_before_thin_and_matches_search() {
        let rows = vec![
            craft("thin-huge", "3x Clear Oil -> Sepia Oil", 500.0, 5.0, true),
            craft("solid-low", "3x Amber Oil -> Verdant Oil", 15.0, 0.4, false),
            craft(
                "solid-high",
                "3x Golden Oil -> Silver Oil",
                80.0,
                0.2,
                false,
            ),
        ];

        let by_profit = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::Profit,
        );
        assert_eq!(by_profit[0].id, "solid-high");
        assert_eq!(by_profit[1].id, "solid-low");
        assert_eq!(by_profit[2].id, "thin-huge");

        let by_margin = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::Margin,
        );
        assert_eq!(by_margin[0].id, "solid-low");
        assert_eq!(by_margin[1].id, "solid-high");

        let searched = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::All,
            "golden",
            BestCraftsSort::Profit,
        );
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].id, "solid-high");
    }

    #[test]
    fn filter_and_sort_preserves_lottery_and_none_pass_profit_ordering() {
        let mut lottery_capped = craft("lottery-cx", "Lottery CX Reroll", 200.0, 2.0, false);
        lottery_capped.kind = CraftKind::Stochastic;
        lottery_capped.lottery = true;
        lottery_capped.pass_runs = Some(10);
        lottery_capped.pass_profit = Some(2_000.0);

        let mut steady = craft("steady", "Steady Craft", 50.0, 0.4, false);
        steady.pass_profit = Some(100.0);

        let mut lottery_uncapped = craft("lottery", "Lottery Craft", 200.0, 2.0, false);
        lottery_uncapped.lottery = true;
        lottery_uncapped.pass_profit = None;

        let rows = [lottery_uncapped, lottery_capped, steady];
        let by_profit = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::Profit,
        );
        assert_eq!(by_profit[0].id, "steady");

        let by_pass = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::PassProfit,
        );
        assert_eq!(by_pass[0].id, "steady");
        assert_eq!(by_pass[1].id, "lottery-cx");
        assert_eq!(by_pass[2].id, "lottery");

        let mut high_eff = craft("high-eff", "High Gold Eff", 40.0, 0.4, false);
        high_eff.gold = GoldCost {
            gold: Some(1_000),
            profit_per_10k_gold: Some(400.0),
        };
        let mut low_eff = craft("low-eff", "Low Gold Eff", 80.0, 0.4, false);
        low_eff.gold = GoldCost {
            gold: Some(40_000),
            profit_per_10k_gold: Some(20.0),
        };
        let mut no_gold = craft("no-gold", "Trade Site Craft", 200.0, 1.0, false);
        no_gold.gold = GoldCost::default();

        let gold_rows = [no_gold, low_eff, high_eff];
        let by_gold = filter_and_sort_rows(
            &gold_rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::ProfitPerGold,
        );
        assert_eq!(by_gold[0].id, "high-eff");
        assert_eq!(by_gold[1].id, "low-eff");
        assert_eq!(by_gold[2].id, "no-gold");
    }

    #[test]
    fn filter_and_sort_profit_per_hour_ranks_fastest_solid_crafts_first() {
        let mut fast = craft("fast", "Fast Oil", 20.0, 0.3, false);
        fast.est_profit_per_hour = Some(400.0);

        let mut slow = craft("slow", "Slow Oil", 80.0, 0.8, false);
        slow.est_profit_per_hour = Some(50.0);

        let mut no_vel = craft("no-vel", "Trade Craft", 200.0, 1.5, false);
        no_vel.est_profit_per_hour = None;

        let mut thin_fast = craft("thin-fast", "Thin Fast", 100.0, 1.0, true);
        thin_fast.est_profit_per_hour = Some(1_000.0);

        let rows = [thin_fast, no_vel, slow, fast];
        let ordered = filter_and_sort_rows(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::ProfitPerHour,
        );
        let ids: Vec<&str> = ordered.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["fast", "slow", "no-vel", "thin-fast"]);

        // Ascending order flips numeric direction while keeping None and thin rows last.
        let asc = filter_and_sort_rows_dir(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::ProfitPerHour,
            SortDir::Asc,
        );
        let asc_ids: Vec<&str> = asc.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(asc_ids, vec!["slow", "fast", "no-vel", "thin-fast"]);

        // Alphabetical Craft column sorting works in both directions.
        let by_name_asc = filter_and_sort_rows_dir(
            &rows,
            BestCraftsExecutionMode::All,
            "",
            BestCraftsSort::Name,
            SortDir::Asc,
        );
        let name_asc_ids: Vec<&str> = by_name_asc.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(name_asc_ids, vec!["fast", "slow", "thin-fast", "no-vel"]);
    }

    #[test]
    fn diff_changed_rows_flags_only_modified_figures() {
        let r1 = craft("a", "A", 10.0, 0.2, false);
        let mut r2 = craft("b", "B", 20.0, 0.3, false);
        r2.pay_chance = 0.6;
        r2.pass_profit = Some(40.0);
        r2.gold.profit_per_10k_gold = Some(12.0);

        let scope = "poe1:Mirage";
        let view = "InstantCx|PassProfit||50";
        let mut tracker = LiveDiffTracker::new();
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                best_crafts_figure_snapshot(&[r1.clone(), r2.clone()])
            ),
            0
        );

        let mut r2_updated = craft("b", "B", 25.0, 0.35, false);
        r2_updated.pay_chance = 0.72;
        r2_updated.pass_profit = Some(55.0);
        r2_updated.gold.profit_per_10k_gold = Some(18.0);
        assert!(
            tracker.apply_snapshot(
                scope,
                view,
                best_crafts_figure_snapshot(&[r1.clone(), r2_updated.clone()])
            ) > 0
        );

        assert_eq!(tracker.gen_for(view, &figure_key("a", "profit")), 0);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "cost")), 0);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "value")), 1);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "margin")), 1);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "pay")), 1);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "pass")), 1);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "p10k")), 1);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "profit")), 1);

        // Consecutive SSE update bumps generation to 2 for clean CSS re-trigger
        r2_updated.profit = 30.0;
        tracker.apply_snapshot(scope, view, best_crafts_figure_snapshot(&[r1, r2_updated]));
        assert_eq!(tracker.gen_for(view, &figure_key("b", "profit")), 2);
        assert_eq!(tracker.gen_for(view, &figure_key("b", "pay")), 0);
    }

    #[test]
    fn craft_provider_tools_maps_and_deduplicates_per_game() {
        let poe1 = craft_provider_tools(
            &[
                "poe1-oils".to_owned(),
                "poe1-harvest-swaps".to_owned(),
                "poe1-harvest-influence".to_owned(),
                "poe1-gems".to_owned(),
            ],
            Game::Poe1,
        );
        assert_eq!(poe1, vec![ToolId::Conversions, ToolId::Gems]);
        assert_eq!(
            craft_provider_tools(&["poe1-harvest-influence".to_owned()], Game::Poe1),
            vec![ToolId::Conversions]
        );

        let poe2 = craft_provider_tools(&["poe2-emotions".to_owned()], Game::Poe2);
        assert_eq!(poe2, vec![ToolId::Reforge]);
        assert_eq!(
            craft_provider_tools(&["poe1-gems".to_owned()], Game::Poe2),
            Vec::<ToolId>::new()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn detail_pane_helpers_format_names_aux_markets_steps_and_ranges() {
        let mut row = craft(
            "oil-chain",
            "9× Clear Oil → Sepia Oil → Amber Oil",
            25.0,
            0.5,
            false,
        );
        assert_eq!(craft_from_label(&row), "Clear Oil");
        assert_eq!(craft_to_label(&row), "Sepia Oil");
        assert!((craft_input_cost(&row) - 10.0).abs() < 1e-9);

        // Fallback for legacy rows missing from_name / to_name / input_cost
        row.from_name.clear();
        row.to_name = None;
        row.input_cost = None;
        row.cost = 40.0;
        row.aux = vec![
            CraftAuxItem {
                item: ItemKey::Metadata {
                    path: Arc::from("Metadata/Items/Currency/HarvestSeedBlue"),
                },
                name: "Primal Crystallised Lifeforce".to_owned(),
                qty: 30.0,
                expected: false,
                unit_cost: 0.5,
                total_cost: 15.0,
                pricing_currency: Some(PricingCurrency::Chaos),
                market_id: Some(7),
            },
            CraftAuxItem {
                item: ItemKey::Metadata {
                    path: Arc::from("NinjaItem/IncursionTemple/Doryani's Institute (Tier 3)"),
                },
                name: "Doryani's Institute (Tier 3)".to_owned(),
                qty: 0.625,
                expected: true,
                unit_cost: 40.0,
                total_cost: 25.0,
                pricing_currency: None,
                market_id: None,
            },
        ];
        assert_eq!(craft_from_label(&row), "…/Currency/Mushrune1");
        assert_eq!(craft_to_label(&row), "…/Currency/Mushrune2");
        assert!((craft_input_cost(&row) - 0.0).abs() < 1e-9);
        assert_eq!(format_aux_qty(&row.aux[0]), "30");
        assert_eq!(format_aux_qty(&row.aux[1]), "~0.62");

        // Market provenance labels (CX native, CX cross-currency FX buy/sell direction, Trade Site)
        let cx_chaos = CraftMarket {
            venue: Venue::Exchange,
            currency: Some(PricingCurrency::Chaos),
            market_id: Some(12),
            settlement: None,
            native_price: Some(4.0),
        };
        assert_eq!(
            format_market_provenance(&cx_chaos, CraftLegSide::Buy),
            "Chaos"
        );
        assert_eq!(
            format_market_provenance(&cx_chaos, CraftLegSide::Sell),
            "Chaos"
        );
        let cx_fx = CraftMarket {
            venue: Venue::Exchange,
            currency: Some(PricingCurrency::Chaos),
            market_id: Some(12),
            settlement: Some(PricingCurrency::Divine),
            native_price: Some(4.0),
        };
        assert_eq!(
            format_market_provenance(&cx_fx, CraftLegSide::Buy),
            "div → Chaos"
        );
        assert_eq!(
            format_market_provenance(&cx_fx, CraftLegSide::Sell),
            "Chaos → div"
        );
        let trade_site = CraftMarket {
            venue: Venue::TradeSite,
            currency: None,
            market_id: None,
            settlement: None,
            native_price: None,
        };
        assert_eq!(
            format_market_provenance(&trade_site, CraftLegSide::Sell),
            "Trade Site"
        );

        // Per-leg unit rate: native currency rate vs multi-unit base rate
        let cx_div = CraftMarket {
            venue: Venue::Exchange,
            currency: Some(PricingCurrency::Divine),
            market_id: Some(14),
            settlement: None,
            native_price: Some(1.5),
        };
        assert_eq!(
            format_leg_unit_rate(Some(&cx_div), 1, 300.0, PricingCurrency::Chaos, "c").as_deref(),
            Some("1.50 div/ea")
        );
        assert_eq!(
            format_leg_unit_rate(Some(&cx_chaos), 3, 12.0, PricingCurrency::Chaos, "c").as_deref(),
            Some("4.00 c/ea")
        );
        assert_eq!(
            format_leg_unit_rate(Some(&cx_chaos), 1, 4.0, PricingCurrency::Chaos, "c"),
            None
        );

        // Chain step formatting (deterministic & stochastic) and per-step aux summary
        let det_step = CraftChainStep {
            label: "3× Clear Oil → Sepia Oil".to_owned(),
            provider: "poe1-oils".to_owned(),
            venue: Venue::Hideout,
            from: ItemKey::Metadata {
                path: Arc::from("Metadata/Items/Currency/Mushrune1"),
            },
            from_name: "Clear Oil".to_owned(),
            ratio: 9,
            to: Some(ItemKey::Metadata {
                path: Arc::from("Metadata/Items/Currency/Mushrune2"),
            }),
            to_name: Some("Sepia Oil".to_owned()),
            out_qty: 3,
            aux: Vec::new(),
        };
        assert_eq!(
            format_chain_step_action(&det_step),
            "9× Clear Oil → 3× Sepia Oil"
        );
        let stoch_step = CraftChainStep {
            label: "Vaal Orb Arc (20/20)".to_owned(),
            provider: "poe1-gems".to_owned(),
            venue: Venue::Hideout,
            from: ItemKey::Gem {
                name: Arc::from("Arc"),
                level: 20,
                quality: 20,
                corrupted: false,
            },
            from_name: "Arc 20/20".to_owned(),
            ratio: 1,
            to: None,
            to_name: None,
            out_qty: 1,
            aux: Vec::new(),
        };
        assert_eq!(
            format_chain_step_action(&stoch_step),
            "Vaal Orb Arc (20/20)"
        );
        assert_eq!(format_chain_step_aux(&det_step.aux), None);
        assert_eq!(
            format_chain_step_aux(&row.aux[..1]).as_deref(),
            Some("+ 30× Primal Crystallised Lifeforce")
        );

        // Multi-variant unique Floor - Max formatting
        assert_eq!(
            format_unique_floor_range(11_600.0, 61_480.0, "c", Some(200.0)),
            "58 – 307 div"
        );
        assert_eq!(
            format_unique_floor_range(1.0, 200_000.0, "c", Some(200.0)),
            "1 c – 1,000 div"
        );

        // Search matches aux names and prerequisite tags, and does not falsely match
        // stochastic rows against the "Expected outcome" placeholder.
        let mut stoch_row = craft("gem-vaal", "Vaal Orb Spark (20/20)", 25.0, 0.5, false);
        stoch_row.kind = CraftKind::Stochastic;
        stoch_row.from_name = "Spark 20/20".to_owned();
        stoch_row.to = None;
        stoch_row.to_name = None;
        assert_eq!(craft_to_label_opt(&stoch_row), None);
        assert_eq!(craft_to_label(&stoch_row), "Expected outcome");
        assert_eq!(
            filter_and_sort_rows(
                &[stoch_row.clone()],
                BestCraftsExecutionMode::All,
                "ex",
                BestCraftsSort::Profit
            )
            .len(),
            0
        );
        assert_eq!(
            filter_and_sort_rows(
                &[stoch_row],
                BestCraftsExecutionMode::All,
                "outcome",
                BestCraftsSort::Profit
            )
            .len(),
            0
        );

        row.from_name = "Essence of Delirium".to_owned();
        row.requirements = vec!["2-socket item".to_owned()];
        let rows = [row];
        assert_eq!(
            filter_and_sort_rows(
                &rows,
                BestCraftsExecutionMode::All,
                "lifeforce",
                BestCraftsSort::Profit
            )
            .len(),
            1
        );
        assert_eq!(
            filter_and_sort_rows(
                &rows,
                BestCraftsExecutionMode::All,
                "2-socket",
                BestCraftsSort::Profit
            )
            .len(),
            1
        );

        // Unique Recipes live in Best Crafts only (not Conversions).
        assert_eq!(
            crate::format::provider_label("poe1-unique-recipes"),
            "Unique Recipes"
        );
        assert_eq!(
            craft_provider_tools(&["poe1-unique-recipes".to_owned()], Game::Poe1),
            Vec::<ToolId>::new()
        );
        assert_eq!(
            craft_provider_tools(
                &["poe1-unique-recipes".to_owned(), "poe1-links".to_owned()],
                Game::Poe1
            ),
            vec![ToolId::Links]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn craft_verify_legs_include_aux_uniques_and_gate_unlinked_filter_to_links_start() {
        use avarum_core::ItemKey;
        use avarum_core::quotes::GoldCost;
        use std::sync::Arc;

        let mk_unique = |name: &str, base: &str, links: u8| ItemKey::Unique {
            name: Arc::from(name),
            base: Some(Arc::from(base)),
            variant: None,
            links,
            corrupted: false,
        };

        let mk_row =
            |id: &str, providers: Vec<&str>, from: ItemKey, to: ItemKey, aux: Vec<CraftAuxItem>| {
                CraftRow {
                    id: id.to_owned(),
                    label: id.to_owned(),
                    kind: CraftKind::Deterministic,
                    venue: Venue::Hideout,
                    venues: vec![Venue::Hideout],
                    execution_venue: CraftVenue::TradeSite,
                    providers: providers.into_iter().map(str::to_owned).collect(),
                    depth: 1,
                    from,
                    from_name: String::new(),
                    ratio: 1,
                    to: Some(to),
                    to_name: None,
                    out_qty: 1,
                    aux,
                    steps: Vec::new(),
                    input_cost: Some(90.0),
                    buy_market: None,
                    sell_market: None,
                    requirements: Vec::new(),
                    unique_range: None,
                    cost: 100.0,
                    value: 200.0,
                    profit: 100.0,
                    margin: 1.0,
                    pass_runs: None,
                    pass_profit: None,
                    pay_chance: 1.0,
                    lottery: false,
                    gold: GoldCost::default(),
                    velocity: None,
                    est_profit_per_hour: None,
                    thin: false,
                }
            };

        // Standalone 6-link row applies max_links: Some(5) on buy-from.
        let link_row = mk_row(
            "link-bench-Kingmaker",
            vec!["poe1-links"],
            mk_unique("Kingmaker", "Despot Axe", 0),
            mk_unique("Kingmaker", "Despot Axe", 6),
            Vec::new(),
        );
        let link_legs = build_craft_verify_legs(&link_row, None);
        assert_eq!(link_legs.len(), 2);
        assert!(matches!(
            link_legs[0].target,
            CraftTradeTarget::Unique {
                max_links: Some(5),
                ..
            }
        ));

        // Standalone unique vendor recipe omits max_links on buy-from and includes aux unique as primary Buy.
        let recipe_row = mk_row(
            "unique-recipe-kingmaker",
            vec!["poe1-unique-recipes"],
            mk_unique("Soul Taker", "Siege Axe", 0),
            mk_unique("Kingmaker", "Despot Axe", 0),
            vec![
                CraftAuxItem {
                    item: mk_unique("Heartbreaker", "Royal Skean", 0),
                    name: "Heartbreaker".to_owned(),
                    qty: 1.0,
                    unit_cost: 10.0,
                    total_cost: 10.0,
                    expected: false,
                    market_id: None,
                    pricing_currency: None,
                },
                CraftAuxItem {
                    item: ItemKey::Metadata {
                        path: Arc::from("Metadata/Items/Currency/CurrencyRerollSocketLinks"),
                    },
                    name: "Orb of Fusing".to_owned(),
                    qty: 1.0,
                    unit_cost: 0.5,
                    total_cost: 0.5,
                    expected: false,
                    market_id: None,
                    pricing_currency: None,
                },
            ],
        );
        let recipe_legs = build_craft_verify_legs(&recipe_row, None);
        assert_eq!(recipe_legs.len(), 3);
        assert_eq!(recipe_legs[0].id, "buy-from");
        assert!(matches!(
            recipe_legs[0].target,
            CraftTradeTarget::Unique {
                max_links: None,
                ..
            }
        ));
        assert_eq!(recipe_legs[1].id, "buy-aux-0");
        assert_eq!(recipe_legs[1].role, FloorLegRole::Buy);
        assert!(recipe_legs[1].primary);
        assert_eq!(recipe_legs[1].estimate_base, Some(10.0));
        assert_eq!(recipe_legs[2].id, "sell-to");

        // Chained Vendor Recipe -> 6L keeps max_links: None on 1H Soul Taker and min_links: Some(6) on Kingmaker.
        let chained_row = mk_row(
            "unique-recipe-kingmaker+link-beasts-Kingmaker",
            vec!["poe1-unique-recipes", "poe1-links"],
            mk_unique("Soul Taker", "Siege Axe", 0),
            mk_unique("Kingmaker", "Despot Axe", 6),
            vec![
                CraftAuxItem {
                    item: mk_unique("Heartbreaker", "Royal Skean", 0),
                    name: "Heartbreaker".to_owned(),
                    qty: 1.0,
                    unit_cost: 10.0,
                    total_cost: 10.0,
                    expected: false,
                    market_id: None,
                    pricing_currency: None,
                },
                CraftAuxItem {
                    item: ItemKey::Beast {
                        name: Arc::from("Black Mórrigan"),
                    },
                    name: "Black Mórrigan".to_owned(),
                    qty: 1.0,
                    unit_cost: 150.0,
                    total_cost: 150.0,
                    expected: false,
                    market_id: None,
                    pricing_currency: None,
                },
            ],
        );
        let chained_legs = build_craft_verify_legs(&chained_row, None);
        assert_eq!(chained_legs.len(), 4);
        assert!(matches!(
            chained_legs[0].target,
            CraftTradeTarget::Unique {
                max_links: None,
                ..
            }
        ));
        assert!(chained_legs[1].primary);
        assert!(!chained_legs[2].primary);
        assert!(matches!(
            chained_legs[3].target,
            CraftTradeTarget::Unique {
                min_links: Some(6),
                ..
            }
        ));
    }

    #[test]
    fn unknown_pricing_currency_formats_cleanly() {
        assert_eq!(short_currency_label(PricingCurrency::Unknown), "Unknown");

        let market = CraftMarket {
            venue: Venue::Exchange,
            market_id: Some(7),
            currency: Some(PricingCurrency::Unknown),
            native_price: Some(12.5),
            settlement: Some(PricingCurrency::Divine),
        };
        assert_eq!(
            format_market_provenance(&market, CraftLegSide::Buy),
            "div → Unknown"
        );
        assert_eq!(
            format_market_provenance(&market, CraftLegSide::Sell),
            "Unknown → div"
        );
        assert_eq!(
            format_leg_unit_rate(Some(&market), 1, 100.0, PricingCurrency::Chaos, "c").as_deref(),
            Some("12.5 ?/ea")
        );
        assert_eq!(
            format_leg_unit_rate(Some(&market), 1, 100.0, PricingCurrency::Unknown, "?").as_deref(),
            Some("12.5 ?/ea")
        );
    }

    #[test]
    fn craft_provider_groups_cover_every_game_provider_exactly_once() {
        for game in [Game::Poe1, Game::Poe2] {
            let catalog = craft_providers_for_game(game);
            let groups = craft_provider_groups(game);
            let mut seen = Vec::new();
            for &(heading, ids) in groups {
                assert_ne!(heading, "");
                assert_ne!(ids, &[] as &[&str]);
                for &id in ids {
                    assert!(
                        !seen.contains(&id),
                        "duplicate provider {id} in {game:?} craft_provider_groups"
                    );
                    assert!(
                        catalog.iter().any(|(cid, _)| *cid == id),
                        "unknown provider {id} in {game:?} craft_provider_groups"
                    );
                    seen.push(id);
                }
            }
            assert_eq!(seen.len(), catalog.len());
            for &(cid, _) in catalog {
                assert!(
                    seen.contains(&cid),
                    "missing provider {cid} from {game:?} craft_provider_groups"
                );
            }
        }
    }

    #[test]
    fn craft_provider_query_matches_label_and_id_case_insensitively() {
        assert!(craft_provider_matches_query(
            "poe1-harvest-swaps",
            "Harvest Swaps",
            ""
        ));
        assert!(craft_provider_matches_query(
            "poe1-harvest-swaps",
            "Harvest Swaps",
            "HARVEST"
        ));
        assert!(craft_provider_matches_query(
            "poe2-soul-cores",
            "Soul Cores",
            "cores"
        ));
        assert!(!craft_provider_matches_query(
            "poe1-oils",
            "Oils",
            "harvest"
        ));
    }
}

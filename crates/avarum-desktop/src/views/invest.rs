//! Unified `Invest` capital-deployment board (`Faustus`, `Buy Now`, `Instant`,
//! `Orders`, `Positions`) with shared Divine & Gold budgets, occupied-slot-aware
//! multi-slot Faustus allocation, active order monitoring, live SSE figure-change
//! tinting, held-position tracking, and a docked `Do this` detail pane.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use avarum_core::api::BoardEventKind;
use avarum_core::invest::{
    BuyNowDetail, BuyNowKind, BuyNowPlay, FaustusKind, FaustusPlay, FaustusSlotPlan, InstantDetail,
    InstantKind, InstantPlay, InvestBoard, MAX_FAUSTUS_SLOTS,
};
use avarum_core::orders::{ActiveOrder, OrderHistoryEntry, summarize_orders};
use avarum_core::positions::{HeldPosition, summarize_positions};
use avarum_core::pricing::{DivineWorth, PricingCurrency, currencies as game_pricing_currencies};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    format_amount, format_clean_amount, format_freshness, format_int, format_local_hour,
    format_signed, format_signed_percent, parse_decimal_input, sell_wraps_next_day, weekday_short,
};
use crate::orders::{OrderDraft, OrderFocusTarget, OrdersHandle};
use crate::positions::{PositionDraft, PositionsHandle};
use crate::routes::{
    MarketNavTarget, SavedViewState, ToolId, ViewMemoryHandle, should_reset_on_scope_change,
};
use crate::ui::faustus_ratio::{
    FaustusLegSide, FaustusRatioSection, invest_faustus_ratios, use_faustus_sizer,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::{LiveDiffTracker, LiveEventTracker, figure_key, league_scope_prefix};
#[cfg(test)]
use crate::ui::primitives::parse_gold_input;
use crate::ui::primitives::{
    BoardErrorState, BoardRefreshErrorBanner, BoardRowAction, BoardSearchInput, BoardSpacerRow,
    BudgetErrorStrip, BudgetWell, CloseButton, DEFAULT_EXIT_MS, DetailPane, EmptyState,
    FieldErrorBanner, FigureSize, FreshnessNote, GoldBudgetErrorStrip, GoldBudgetWell, ItemLabel,
    LeagueUnavailableState, MarketCrossLinks, PresencePhase, PriceFigure, SEARCH_DEBOUNCE_MS,
    SignedFigure, SignedPercent, SkeletonBoard, SortDir, SortableColHead, SwitchToggle, Tip,
    VelocityDetailSection, WindowStat, activate_modal_focus_guard,
    capture_focus_and_focus_container, cmp_f64, cmp_opt_f64, cmp_str_ci,
    deactivate_modal_focus_guard, market_jargon_tip, next_sort_state, position_fixed_popover,
    restore_focus_slot, sell_trap_tooltip, use_budget_state, use_debounced_query,
    use_gold_budget_state, use_presence, use_presence_value, use_virtual_board,
};
use crate::ui::tablist::{SegmentedTablist, TabItem};
use crate::views::invest_orders::{
    DeletedOrderUndoBar, OrderDetailPane, OrderHistoryBoardTable, OrderHistoryDetailPane,
    OrdersBoardTable, OrdersFilter, OrdersLoadErrorBanner, OrdersSortCol, OrdersSummaryStrip,
    PinOrderAction, RemovedOrderUndo, filter_and_sort_orders, filter_order_history,
    schedule_order_undo_clear,
};
use crate::views::invest_positions::{
    DeletedPositionUndo, DeletedPositionUndoBar, PinPositionAction, PositionDetailPane,
    PositionsBoardTable, PositionsFilter, PositionsLoadErrorBanner, PositionsSortCol,
    PositionsSummaryStrip, filter_and_sort_positions, schedule_undo_clear,
};

#[derive(Clone)]
enum InvestOpenPane {
    Faustus(Box<FaustusPlay>),
    BuyNow(Box<BuyNowPlay>),
    Instant(Box<InstantPlay>),
    Order(
        Box<ActiveOrder>,
        Option<avarum_core::orders::OrderEvaluation>,
    ),
    History(Box<OrderHistoryEntry>),
    Position(
        Box<HeldPosition>,
        Option<avarum_core::positions::PositionMarkToMarket>,
    ),
}

const INPUT_DEBOUNCE_MS: u64 = 250;

const SUB_MODE_SHOW_RISKY: u8 = 1 << 0;
const SUB_MODE_HIDE_TRAPS: u8 = 1 << 1;
const SUB_MODE_CCY_CHAOS: u8 = 1 << 2;
const SUB_MODE_CCY_DIVINE: u8 = 1 << 3;
const SUB_MODE_CCY_EXALTED: u8 = 1 << 4;

/// Filters `currencies` to those valid for `game`, orders them canonically, and
/// collapses selecting every pricing currency for `game` to empty (`All`).
pub fn normalize_currencies_for_game(
    currencies: &[PricingCurrency],
    game: Game,
) -> Vec<PricingCurrency> {
    let available = game_pricing_currencies(game);
    let out: Vec<PricingCurrency> = available
        .iter()
        .copied()
        .filter(|c| currencies.contains(c))
        .collect();
    if out.len() == available.len() {
        Vec::new()
    } else {
        out
    }
}

/// Toggles `currency` in a multi-select currency filter for `game`.
pub fn toggle_currency_filter(
    current: &[PricingCurrency],
    currency: PricingCurrency,
    game: Game,
) -> Vec<PricingCurrency> {
    let available = game_pricing_currencies(game);
    let mut next: Vec<PricingCurrency> = current
        .iter()
        .copied()
        .filter(|c| available.contains(c))
        .collect();
    if let Some(pos) = next.iter().position(|&c| c == currency) {
        next.remove(pos);
    } else if available.contains(&currency) {
        next.push(currency);
    }
    normalize_currencies_for_game(&next, game)
}

fn encode_currency_bits(currencies: &[PricingCurrency]) -> u8 {
    let mut bits = 0u8;
    for &c in currencies {
        bits |= match c {
            PricingCurrency::Chaos => SUB_MODE_CCY_CHAOS,
            PricingCurrency::Divine => SUB_MODE_CCY_DIVINE,
            PricingCurrency::Exalted => SUB_MODE_CCY_EXALTED,
            PricingCurrency::Unknown => 0,
        };
    }
    bits
}

fn decode_currency_bits(sub_mode: Option<u8>, game: Game) -> Vec<PricingCurrency> {
    let bits = sub_mode.unwrap_or(0);
    let mut raw = Vec::with_capacity(3);
    if (bits & SUB_MODE_CCY_EXALTED) != 0 {
        raw.push(PricingCurrency::Exalted);
    }
    if (bits & SUB_MODE_CCY_CHAOS) != 0 {
        raw.push(PricingCurrency::Chaos);
    }
    if (bits & SUB_MODE_CCY_DIVINE) != 0 {
        raw.push(PricingCurrency::Divine);
    }
    normalize_currencies_for_game(&raw, game)
}

pub use crate::routes::InvestTab;

/// Sort column for the `Faustus` tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FaustusSortCol {
    /// Item display name.
    Item,
    /// Spread percentage.
    Spread,
    /// 24h reliability (`held / hours`).
    Held,
    /// Deployed capital in Divine Orbs.
    Capital,
    /// Pass profit in Divine Orbs.
    Pass,
    /// Profit per 10,000 gold spent.
    Gold,
    /// Estimated profit per hour per Faustus slot (default).
    #[default]
    ProfitPerHour,
}

impl FaustusSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Item => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Sort column for the `Buy Now` tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BuyNowSortCol {
    /// Item display name.
    Item,
    /// Signal category (`Swing`, `Dump`, `Dip`, `FxLag`, `Trend`).
    Signal,
    /// Live entry price.
    Entry,
    /// Concrete upside `%` (or 7d Divine move for `Trend`).
    Upside,
    /// Estimated profit in Divine Orbs on sized capital (default).
    #[default]
    EstProfit,
}

impl BuyNowSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Item | Self::Signal => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Sort column for the `Instant` tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InstantSortCol {
    /// Play label.
    Play,
    /// Capital deployed in Divine Orbs.
    Capital,
    /// Relative ROI `%`.
    Roi,
    /// Profit per 10,000 gold spent.
    Gold,
    /// Pass profit in Divine Orbs (default).
    #[default]
    PassProfit,
}

impl InstantSortCol {
    const fn default_dir(self) -> SortDir {
        match self {
            Self::Play => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

/// Parses an optional Faustus slot count input (`1..=10`).
pub fn parse_slots_input(raw: &str) -> Result<Option<usize>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val: usize = trimmed
        .parse()
        .map_err(|_| format!("Slots must be a whole number between 1 and {MAX_FAUSTUS_SLOTS}."))?;
    if !(1..=MAX_FAUSTUS_SLOTS).contains(&val) {
        return Err(format!(
            "Slots must be a whole number between 1 and {MAX_FAUSTUS_SLOTS}."
        ));
    }
    Ok(Some(val))
}

/// Parses an optional minimum profit per 10,000 gold floor (in Divine Orbs).
pub fn parse_min_p10k_input(raw: &str) -> Result<Option<f64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val = parse_decimal_input(trimmed)
        .map_err(|_| "Min profit / 10k gold must be a positive number.".to_owned())?;
    if !val.is_finite() || val <= 0.0 || val > 1_000_000.0 {
        return Err("Min profit / 10k gold must be a positive number.".to_owned());
    }
    Ok(Some(val))
}

fn invest_figure_snapshot(board: &InvestBoard) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(
        board.faustus.len() * 6 + board.buy_now.len() * 4 + board.instant.len() * 4,
    );
    for row in &board.faustus {
        map.insert(
            figure_key(&row.id, "spread"),
            format_signed_percent(row.spread),
        );
        map.insert(
            figure_key(&row.id, "held"),
            format!("{}/{}h", row.held, row.hours),
        );
        map.insert(
            figure_key(&row.id, "cap"),
            row.capital_div.map_or_else(String::new, format_amount),
        );
        map.insert(
            figure_key(&row.id, "pass"),
            row.pass_profit_div.map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&row.id, "p10k"),
            row.gold
                .profit_per_10k_gold
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&row.id, "pph"),
            row.est_profit_per_hour_div
                .map_or_else(String::new, format_signed),
        );
    }
    for row in &board.buy_now {
        map.insert(figure_key(&row.id, "entry"), format_amount(row.entry_price));
        map.insert(
            figure_key(&row.id, "target"),
            row.target_price.map_or_else(String::new, format_amount),
        );
        map.insert(
            figure_key(&row.id, "upside"),
            row.upside_pct.map_or_else(
                || format_signed_percent(row.move_pct),
                format_signed_percent,
            ),
        );
        map.insert(
            figure_key(&row.id, "profit"),
            row.est_profit_div.map_or_else(String::new, format_signed),
        );
    }
    for row in &board.instant {
        map.insert(figure_key(&row.id, "cap"), format_amount(row.capital_div));
        map.insert(
            figure_key(&row.id, "roi"),
            format_signed_percent(row.roi_pct),
        );
        map.insert(
            figure_key(&row.id, "p10k"),
            row.gold
                .profit_per_10k_gold
                .map_or_else(String::new, format_signed),
        );
        map.insert(
            figure_key(&row.id, "profit"),
            format_signed(row.pass_profit_div),
        );
    }
    map
}

const fn is_faustus_hidden_by_default(row: &FaustusPlay) -> bool {
    row.thin || row.far || row.unexecutable || row.gold_capped_out
}

/// Filters and sorts `Faustus` play indices for search, thin toggle, sort column, and direction.
#[must_use]
pub fn filter_and_sort_faustus_indices(
    rows: &[FaustusPlay],
    search: &str,
    show_thin: bool,
    sort: FaustusSortCol,
    dir: SortDir,
) -> Vec<usize> {
    let needle = search.trim().to_ascii_lowercase();
    let mut out: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| show_thin || !is_faustus_hidden_by_default(r))
        .filter(|(_, r)| {
            needle.is_empty()
                || r.item.to_ascii_lowercase().contains(&needle)
                || r.buy_currency.unit().to_ascii_lowercase().contains(&needle)
                || r.sell_currency
                    .unit()
                    .to_ascii_lowercase()
                    .contains(&needle)
        })
        .map(|(i, _)| i)
        .collect();

    out.sort_by(|&ia, &ib| {
        let a = &rows[ia];
        let b = &rows[ib];
        let a_alloc = a.slot_index.is_some();
        let b_alloc = b.slot_index.is_some();
        let a_hidden = is_faustus_hidden_by_default(a);
        let b_hidden = is_faustus_hidden_by_default(b);

        b_alloc
            .cmp(&a_alloc)
            .then_with(|| a.slot_index.cmp(&b.slot_index))
            .then_with(|| a_hidden.cmp(&b_hidden))
            .then_with(|| match sort {
                FaustusSortCol::Item => cmp_str_ci(&a.item, &b.item, dir),
                FaustusSortCol::Spread => cmp_f64(a.spread, b.spread, dir),
                FaustusSortCol::Held => {
                    let ra = if a.hours > 0 {
                        avarum_core::pricing::to_f64_usize(a.held)
                            / avarum_core::pricing::to_f64_usize(a.hours)
                    } else {
                        0.0
                    };
                    let rb = if b.hours > 0 {
                        avarum_core::pricing::to_f64_usize(b.held)
                            / avarum_core::pricing::to_f64_usize(b.hours)
                    } else {
                        0.0
                    };
                    cmp_f64(ra, rb, dir)
                }
                FaustusSortCol::Capital => cmp_opt_f64(a.capital_div, b.capital_div, dir),
                FaustusSortCol::Pass => cmp_opt_f64(a.pass_profit_div, b.pass_profit_div, dir),
                FaustusSortCol::Gold => {
                    cmp_opt_f64(a.gold.profit_per_10k_gold, b.gold.profit_per_10k_gold, dir)
                }
                FaustusSortCol::ProfitPerHour => {
                    cmp_opt_f64(a.est_profit_per_hour_div, b.est_profit_per_hour_div, dir)
                }
            })
            .then_with(|| cmp_opt_f64(a.pass_profit_div, b.pass_profit_div, SortDir::Desc))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Filters and sorts `Faustus` plays for search, thin toggle, sort column, and direction.
#[cfg(test)]
pub fn filter_and_sort_faustus<'a>(
    rows: &'a [FaustusPlay],
    search: &str,
    show_thin: bool,
    sort: FaustusSortCol,
    dir: SortDir,
) -> Vec<&'a FaustusPlay> {
    filter_and_sort_faustus_indices(rows, search, show_thin, sort, dir)
        .into_iter()
        .map(|i| &rows[i])
        .collect()
}

/// Filters and sorts `Buy Now` play indices for signal chip, search, risky toggle, sort column, and direction.
#[must_use]
pub fn filter_and_sort_buy_now_indices(
    rows: &[BuyNowPlay],
    kind_filter: Option<BuyNowKind>,
    search: &str,
    show_risky: bool,
    sort: BuyNowSortCol,
    dir: SortDir,
) -> Vec<usize> {
    let needle = search.trim().to_ascii_lowercase();
    let mut out: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| show_risky || !r.risky)
        .filter(|(_, r)| kind_filter.is_none_or(|k| r.kind == k))
        .filter(|(_, r)| {
            needle.is_empty()
                || r.market.item.to_ascii_lowercase().contains(&needle)
                || r.market.pricing.to_ascii_lowercase().contains(&needle)
                || r.kind.label().to_ascii_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect();

    out.sort_by(|&ia, &ib| {
        let a = &rows[ia];
        let b = &rows[ib];
        a.risky
            .cmp(&b.risky)
            .then_with(|| match sort {
                BuyNowSortCol::Item => cmp_str_ci(&a.market.item, &b.market.item, dir),
                BuyNowSortCol::Signal => cmp_str_ci(a.kind.label(), b.kind.label(), dir),
                BuyNowSortCol::Entry => cmp_f64(a.entry_price, b.entry_price, dir),
                BuyNowSortCol::Upside => cmp_f64(
                    a.upside_pct.unwrap_or(a.move_pct),
                    b.upside_pct.unwrap_or(b.move_pct),
                    dir,
                ),
                BuyNowSortCol::EstProfit => cmp_opt_f64(a.est_profit_div, b.est_profit_div, dir),
            })
            .then_with(|| {
                cmp_f64(
                    a.upside_pct.unwrap_or(a.move_pct),
                    b.upside_pct.unwrap_or(b.move_pct),
                    SortDir::Desc,
                )
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Filters and sorts `Buy Now` plays for signal chip, search, risky toggle, sort column, and direction.
#[cfg(test)]
pub fn filter_and_sort_buy_now<'a>(
    rows: &'a [BuyNowPlay],
    kind_filter: Option<BuyNowKind>,
    search: &str,
    show_risky: bool,
    sort: BuyNowSortCol,
    dir: SortDir,
) -> Vec<&'a BuyNowPlay> {
    filter_and_sort_buy_now_indices(rows, kind_filter, search, show_risky, sort, dir)
        .into_iter()
        .map(|i| &rows[i])
        .collect()
}

/// Filters and sorts `Instant` play indices for kind chip, search, thin toggle, sort column, and direction.
#[must_use]
pub fn filter_and_sort_instant_indices(
    rows: &[InstantPlay],
    kind_filter: Option<InstantKind>,
    search: &str,
    show_thin: bool,
    sort: InstantSortCol,
    dir: SortDir,
) -> Vec<usize> {
    let needle = search.trim().to_ascii_lowercase();
    let mut out: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| show_thin || !r.thin)
        .filter(|(_, r)| kind_filter.is_none_or(|k| r.kind == k))
        .filter(|(_, r)| {
            needle.is_empty()
                || r.label.to_ascii_lowercase().contains(&needle)
                || r.kind.label().to_ascii_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect();

    out.sort_by(|&ia, &ib| {
        let a = &rows[ia];
        let b = &rows[ib];
        a.thin
            .cmp(&b.thin)
            .then_with(|| match sort {
                InstantSortCol::Play => cmp_str_ci(&a.label, &b.label, dir),
                InstantSortCol::Capital => cmp_f64(a.capital_div, b.capital_div, dir),
                InstantSortCol::Roi => cmp_f64(a.roi_pct, b.roi_pct, dir),
                InstantSortCol::Gold => {
                    cmp_opt_f64(a.gold.profit_per_10k_gold, b.gold.profit_per_10k_gold, dir)
                }
                InstantSortCol::PassProfit => cmp_f64(a.pass_profit_div, b.pass_profit_div, dir),
            })
            .then_with(|| cmp_f64(a.roi_pct, b.roi_pct, SortDir::Desc))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Filters and sorts `Instant` plays for kind chip, search, thin toggle, sort column, and direction.
#[cfg(test)]
pub fn filter_and_sort_instant<'a>(
    rows: &'a [InstantPlay],
    kind_filter: Option<InstantKind>,
    search: &str,
    show_thin: bool,
    sort: InstantSortCol,
    dir: SortDir,
) -> Vec<&'a InstantPlay> {
    filter_and_sort_instant_indices(rows, kind_filter, search, show_thin, sort, dir)
        .into_iter()
        .map(|i| &rows[i])
        .collect()
}

const fn buy_now_kind_glyph(kind: BuyNowKind) -> GlyphKind {
    match kind {
        BuyNowKind::Swing => GlyphKind::Swing,
        BuyNowKind::Dump => GlyphKind::Shock,
        BuyNowKind::Dip => GlyphKind::ArrowDown,
        BuyNowKind::FxLag => GlyphKind::Convert,
        BuyNowKind::Trend => GlyphKind::ArrowUp,
        BuyNowKind::Unknown => GlyphKind::Chart,
    }
}

const fn buy_now_kind_tone(kind: BuyNowKind, risky: bool) -> &'static str {
    if risky {
        return "text-warn";
    }
    match kind {
        BuyNowKind::Swing => "text-buy",
        BuyNowKind::Dump => "text-warn",
        BuyNowKind::Dip | BuyNowKind::FxLag => "text-new",
        BuyNowKind::Trend => "text-profit",
        BuyNowKind::Unknown => "text-label",
    }
}

fn stat_plain(label: &str, value: String) -> WindowStat {
    WindowStat {
        label: label.to_owned(),
        value,
    }
}

fn stat_signed(label: &str, val: f64, unit: &str) -> WindowStat {
    WindowStat {
        label: label.to_owned(),
        value: format!("{} {unit}", format_signed(val)),
    }
}

#[derive(Clone, PartialEq)]
struct InvestFetchArgs {
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    budget_div: Option<f64>,
    gold_budget: Option<u64>,
    slots: Option<usize>,
    min_p10k: Option<f64>,
    exclude_markets: Vec<i64>,
    hide_traps: bool,
    currencies: Vec<PricingCurrency>,
    board_rev: u64,
    manual_reload: u64,
    hour_tick: u64,
}

#[component]
fn CurrencyFilterGroup(
    available: &'static [PricingCurrency],
    selected: Vec<PricingCurrency>,
    on_toggle: EventHandler<PricingCurrency>,
) -> Element {
    rsx! {
        div {
            class: "flex flex-wrap items-center gap-1.5",
            role: "group",
            aria_label: "Currency filter",
            span { class: "label-sc mr-0.5", "Currency" }
            for &ccy in available {
                button {
                    key: "{ccy.unit()}",
                    r#type: "button",
                    class: "pill-toggle",
                    aria_pressed: selected.contains(&ccy).to_string(),
                    title: "Filter to {ccy.name()} plays (multi-select; none = all)",
                    onclick: move |_| on_toggle.call(ccy),
                    "{ccy.unit()}"
                }
            }
        }
    }
}

/// Main unified `Invest` capital-deployment view.
#[allow(clippy::too_many_lines)]
#[component]
pub fn InvestView(
    client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    board_rev: u64,
    initial_budget: Option<String>,
    initial_gold: Option<String>,
    close_detail_seq: u64,
    #[props(default = None)] focus_tab: Option<InvestTab>,
    #[props(default = 0)] focus_tab_seq: u64,
    focus_position_id: Option<u64>,
    focus_position_seq: u64,
    focus_order_target: Option<OrderFocusTarget>,
    focus_order_seq: u64,
    #[props(default = None)] on_tab_change: Option<EventHandler<InvestTab>>,
    on_budget_change: EventHandler<(Game, Option<String>)>,
    on_gold_change: EventHandler<(Game, Option<String>)>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_retry_leagues: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let positions_handle = use_context::<PositionsHandle>();
    let orders_handle = use_context::<OrdersHandle>();
    let init_saved = use_hook(|| std::rc::Rc::new(view_mem.get_board(ToolId::Invest, game)));

    let mut tab = use_signal(|| {
        if focus_order_target.is_some() {
            InvestTab::Orders
        } else if focus_position_id.is_some() {
            InvestTab::Positions
        } else {
            focus_tab.unwrap_or_else(|| InvestTab::from_code(init_saved.mode))
        }
    });
    let mut last_focus_tab_seq = use_signal(|| focus_tab_seq);
    let mut search = use_debounced_query(|| init_saved.search.clone(), SEARCH_DEBOUNCE_MS);
    let mut show_thin = use_signal(|| init_saved.flag.unwrap_or(false));
    let mut show_risky = use_signal(|| {
        init_saved
            .sub_mode
            .is_some_and(|m| (m & SUB_MODE_SHOW_RISKY) != 0)
    });
    let mut hide_traps = use_signal(|| {
        init_saved
            .sub_mode
            .is_some_and(|m| (m & SUB_MODE_HIDE_TRAPS) != 0)
    });
    let mut currency_filter = use_signal(|| decode_currency_bits(init_saved.sub_mode, game));
    let mut buy_now_filter = use_signal(|| match init_saved.tags_a.first().map(String::as_str) {
        Some("swing") => Some(BuyNowKind::Swing),
        Some("dump") => Some(BuyNowKind::Dump),
        Some("dip") => Some(BuyNowKind::Dip),
        Some("fx_lag") => Some(BuyNowKind::FxLag),
        Some("trend") => Some(BuyNowKind::Trend),
        _ => None,
    });
    let mut instant_filter = use_signal(|| match init_saved.tags_b.first().map(String::as_str) {
        Some("loop") => Some(InstantKind::Loop),
        Some("craft") => Some(InstantKind::Craft),
        _ => None,
    });
    let mut positions_filter = use_signal(PositionsFilter::default);
    let mut positions_sort = use_signal(PositionsSortCol::default);
    let mut positions_dir = use_signal(|| SortDir::Desc);
    let mut selected_pos_id = use_signal(|| Option::<u64>::None);
    let mut deleted_undo = use_signal(|| Option::<DeletedPositionUndo>::None);
    let mut undo_timer = use_signal(|| Option::<Task>::None);
    let mut last_focus_pos_seq = use_signal(|| 0u64);

    let mut orders_filter = use_signal(OrdersFilter::default);
    let mut orders_sort = use_signal(OrdersSortCol::default);
    let mut orders_dir = use_signal(|| SortDir::Asc);
    let mut selected_order_id = use_signal(|| Option::<u64>::None);
    let mut selected_history_id = use_signal(|| Option::<u64>::None);
    let mut deleted_order_undo = use_signal(|| Option::<RemovedOrderUndo>::None);
    let mut order_undo_timer = use_signal(|| Option::<Task>::None);
    let mut last_focus_order_seq = use_signal(|| 0u64);
    let mut faustus_filters_open = use_signal(|| false);

    let mut faustus_sort = use_signal(FaustusSortCol::default);
    let mut faustus_dir = use_signal(|| SortDir::Desc);
    let mut buy_now_sort = use_signal(BuyNowSortCol::default);
    let mut buy_now_dir = use_signal(|| SortDir::Desc);
    let mut instant_sort = use_signal(InstantSortCol::default);
    let mut instant_dir = use_signal(|| SortDir::Desc);

    let budget = use_budget_state(game, initial_budget.as_deref(), on_budget_change);
    let gold = use_gold_budget_state(game, initial_gold.as_deref(), on_gold_change);

    // Roll over active Swing buy windows automatically after UTC top-of-hour with fleet jitter.
    let mut hour_tick = use_signal(|| 0u64);
    let _hour_watcher = use_future(move || async move {
        loop {
            let wait = crate::api::utc_hour_rollover_delay(Utc::now(), Duration::from_secs(1));
            tokio::time::sleep(wait).await;
            let next = hour_tick.peek().wrapping_add(1);
            hour_tick.set(next);
        }
    });

    // Opt-in Faustus slot count (1..=10, blank = rank individually).
    let init_slots_text = init_saved.option_num.map_or_default(|n| n.to_string());
    let mut slots_raw = use_signal(|| init_slots_text);
    let mut slots_applied = use_signal(|| init_saved.option_num);
    let mut slots_err = use_signal(|| Option::<String>::None);
    let mut slots_timer = use_signal(|| Option::<Task>::None);

    // Optional gold-efficiency floor (`div / 10k gold`) for Faustus plays & slot allocator.
    let mut min_p10k_raw = use_signal(String::new);
    let mut min_p10k_applied = use_signal(|| Option::<f64>::None);
    let mut min_p10k_err = use_signal(|| Option::<String>::None);
    let mut min_p10k_timer = use_signal(|| Option::<Task>::None);

    let mut faustus_filters_was_open = use_signal(|| false);
    use_effect(move || {
        let open = tab() == InvestTab::Faustus && faustus_filters_open();
        let prev = *faustus_filters_was_open.peek();
        if open != prev {
            faustus_filters_was_open.set(open);
            if open {
                capture_focus_and_focus_container(
                    "invest-faustus-filters-panel",
                    "invest-faustus-filters-panel",
                );
                activate_modal_focus_guard("invest-faustus-filters-panel");
                position_fixed_popover(
                    "invest-faustus-filters-btn",
                    "invest-faustus-filters-panel",
                );
            } else {
                deactivate_modal_focus_guard("invest-faustus-filters-panel");
                restore_focus_slot(
                    "invest-faustus-filters-panel",
                    "invest-faustus-filters-panel",
                );
            }
        }
    });

    use_drop(move || {
        if *faustus_filters_was_open.peek() {
            deactivate_modal_focus_guard("invest-faustus-filters-panel");
            restore_focus_slot(
                "invest-faustus-filters-panel",
                "invest-faustus-filters-panel",
            );
        }
        if let Ok(mut guard) = slots_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
        if let Ok(mut guard) = min_p10k_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
        if let Ok(mut guard) = undo_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
        if let Ok(mut guard) = order_undo_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
    });

    let vboard = use_virtual_board("invest-board");
    let mut selected_id = use_signal(|| init_saved.selected.clone());
    let mut manual_reload = use_signal(|| 0u64);
    let mut last_manual = use_signal(|| 0u64);

    let mut board_state = use_signal(|| Option::<Arc<InvestBoard>>::None);
    let mut loading = use_signal(|| false);
    let mut refetching_in_place = use_signal(|| false);
    let mut refresh_stale = use_signal(|| false);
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
    let mut tab_swapped = use_signal(|| false);
    let mut last_close = use_signal(|| close_detail_seq);
    let mut last_game = use_signal(|| game);

    let mem_save = view_mem.clone();
    use_effect(use_reactive(&game, move |cur_game| {
        let saved_scope = last_scope();
        let tags_a = match buy_now_filter() {
            Some(BuyNowKind::Swing) => vec!["swing".to_owned()],
            Some(BuyNowKind::Dump) => vec!["dump".to_owned()],
            Some(BuyNowKind::Dip) => vec!["dip".to_owned()],
            Some(BuyNowKind::FxLag) => vec!["fx_lag".to_owned()],
            Some(BuyNowKind::Trend) => vec!["trend".to_owned()],
            Some(BuyNowKind::Unknown) | None => Vec::new(),
        };
        let tags_b = match instant_filter() {
            Some(InstantKind::Loop) => vec!["loop".to_owned()],
            Some(InstantKind::Craft) => vec!["craft".to_owned()],
            Some(InstantKind::Unknown) | None => Vec::new(),
        };
        let saved_ccy = normalize_currencies_for_game(&currency_filter(), cur_game);
        let sub_mode_bits = (if show_risky() { SUB_MODE_SHOW_RISKY } else { 0 })
            | (if hide_traps() { SUB_MODE_HIDE_TRAPS } else { 0 })
            | encode_currency_bits(&saved_ccy);
        mem_save.set_board(
            ToolId::Invest,
            cur_game,
            SavedViewState {
                scope_key: (!saved_scope.is_empty()).then_some(saved_scope),
                search: search.committed_value(),
                mode: Some(tab().code()),
                sub_mode: Some(sub_mode_bits),
                sort: None,
                option_num: slots_applied(),
                flag: Some(show_thin()),
                tags_a,
                tags_b,
                selected: selected_id(),
            },
        );
    }));

    use_effect(use_reactive(&game, move |cur_game| {
        if *last_game.peek() != cur_game {
            last_game.set(cur_game);
            let sanitized_ccy = normalize_currencies_for_game(&currency_filter.peek(), cur_game);
            if *currency_filter.peek() != sanitized_ccy {
                currency_filter.set(sanitized_ccy);
            }
            faustus_filters_open.set(false);
            selected_id.set(None);
            selected_pos_id.set(None);
            selected_order_id.set(None);
            selected_history_id.set(None);
            if let Some(prev) = undo_timer.write().take() {
                prev.cancel();
            }
            if let Some(prev) = order_undo_timer.write().take() {
                prev.cancel();
            }
            deleted_undo.set(None);
            deleted_order_undo.set(None);
            vboard.reset();
        }
    }));

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            if *faustus_filters_open.peek() {
                faustus_filters_open.set(false);
                let _ = dioxus::document::eval(
                    "document.getElementById('invest-faustus-filters-btn')?.focus();",
                );
            } else {
                selected_id.set(None);
                selected_pos_id.set(None);
                selected_order_id.set(None);
                selected_history_id.set(None);
            }
        }
    }));

    let has_client = client.is_some();
    let client_for_effect = client.clone();
    let league_scope = format!("{game}:{}", league.as_deref().unwrap_or(""));
    let cur_budget = budget.applied();
    let cur_gold = gold.applied();
    let cur_slots = slots_applied();
    let cur_min_p10k = min_p10k_applied();
    let cur_hide_traps = hide_traps();
    let cur_currencies = normalize_currencies_for_game(&currency_filter(), game);
    let occupied_markets: Vec<i64> = if cur_slots.is_some() {
        league.as_deref().map_or_default(|lg| {
            orders_handle
                .store
                .read()
                .occupied_market_ids(game, Realm::Pc, lg)
        })
    } else {
        Vec::new()
    };
    let scope_key = format!(
        "{league_scope}:{cur_budget:?}:{cur_gold:?}:{cur_slots:?}:{cur_min_p10k:?}:{occupied_markets:?}:{cur_hide_traps}:{cur_currencies:?}"
    );

    let fetch_args = InvestFetchArgs {
        client: client_for_effect,
        game,
        league: league.clone(),
        budget_div: cur_budget,
        gold_budget: cur_gold,
        slots: cur_slots,
        min_p10k: cur_min_p10k,
        exclude_markets: occupied_markets,
        hide_traps: cur_hide_traps,
        currencies: cur_currencies.clone(),
        board_rev,
        manual_reload: manual_reload(),
        hour_tick: hour_tick(),
    };

    use_effect(use_reactive(&fetch_args, move |args| {
        let InvestFetchArgs {
            client: cur_client,
            game: cur_game,
            league: cur_league,
            budget_div: b_div,
            gold_budget: g_cap,
            slots: s_cap,
            min_p10k: mp10k,
            exclude_markets: excl_mkts,
            hide_traps: ht,
            currencies: ccys,
            board_rev: _rev,
            manual_reload: manual,
            hour_tick: _hr,
        } = args;
        if let Some(prev) = inflight.write().take() {
            prev.cancel();
        }
        let seq = fetch_seq.peek().wrapping_add(1);
        fetch_seq.set(seq);

        let (Some(api), Some(league_name)) = (cur_client, cur_league) else {
            diff_tracker.write().reset();
            refetching_in_place.set(false);
            refresh_stale.set(false);
            board_state.set(None);
            error_msg.set(None);
            loading.set(false);
            return;
        };
        if manual != *last_manual.peek() {
            last_manual.set(manual);
            api.invalidate_board(BoardEventKind::Invest);
        }

        let scope_now = scope_key.clone();
        let prev_scope = last_scope.peek().clone();
        let same_scope = prev_scope == scope_now;
        let scope_changed = should_reset_on_scope_change(&prev_scope, &scope_now);
        let same_league =
            !last_league_scope.peek().is_empty() && *last_league_scope.peek() == league_scope;

        if !same_scope {
            last_scope.set(scope_now.clone());
            last_league_scope.set(league_scope.clone());
            diff_tracker.write().reset();
            tab_swapped.set(false);
            if same_league && board_state.peek().is_some() {
                refetching_in_place.set(true);
                loading.set(false);
            } else {
                board_state.set(None);
                refetching_in_place.set(false);
                refresh_stale.set(false);
                if scope_changed {
                    selected_id.set(None);
                    if !same_league {
                        selected_pos_id.set(None);
                        selected_order_id.set(None);
                        if let Some(prev) = undo_timer.write().take() {
                            prev.cancel();
                        }
                        if let Some(prev) = order_undo_timer.write().take() {
                            prev.cancel();
                        }
                        deleted_undo.set(None);
                        deleted_order_undo.set(None);
                    }
                    vboard.reset();
                }
                loading.set(true);
            }
        } else if board_state.peek().is_none() {
            refetching_in_place.set(false);
            refresh_stale.set(false);
            loading.set(true);
        }
        error_msg.set(None);

        let task = spawn(async move {
            match api
                .invest(
                    cur_game,
                    &league_name,
                    b_div,
                    g_cap,
                    s_cap,
                    mp10k,
                    &excl_mkts,
                    ht,
                    &ccys,
                )
                .await
            {
                Ok(next_board) => {
                    if *fetch_seq.peek() != seq {
                        return;
                    }
                    let vk = latest_view_key.peek().clone();
                    diff_tracker.write().apply_snapshot(
                        &scope_now,
                        &vk,
                        invest_figure_snapshot(&next_board),
                    );
                    board_state.set(Some(Arc::new(next_board)));
                    error_msg.set(None);
                    refetching_in_place.set(false);
                    refresh_stale.set(false);
                    loading.set(false);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load invest board");
                    if *fetch_seq.peek() != seq {
                        return;
                    }
                    if *refetching_in_place.peek() || board_state.peek().is_some() {
                        refresh_stale.set(true);
                    } else {
                        board_state.set(None);
                    }
                    error_msg.set(Some(err.user_message()));
                    refetching_in_place.set(false);
                    loading.set(false);
                }
            }
        });
        inflight.set(Some(task));
    }));

    use_effect(use_reactive(
        &(focus_tab, focus_tab_seq),
        move |(target_tab, seq)| {
            if *last_focus_tab_seq.peek() == seq {
                return;
            }
            last_focus_tab_seq.set(seq);
            if let Some(next_tab) = target_tab {
                if *tab.peek() != next_tab {
                    tab.set(next_tab);
                    tab_swapped.set(true);
                }
                faustus_filters_open.set(false);
                selected_id.set(None);
                selected_pos_id.set(None);
                selected_order_id.set(None);
                selected_history_id.set(None);
                vboard.reset();
            }
        },
    ));

    // Runs after the board-fetch effect so incoming Orders notification deep-links
    // always win in the same render pass even when crossing leagues or games.
    let pos_for_focus = positions_handle.clone();
    use_effect(use_reactive(
        &(focus_position_id, focus_position_seq),
        move |(target_id, seq)| {
            if *last_focus_pos_seq.peek() == seq {
                return;
            }
            last_focus_pos_seq.set(seq);
            if let Some(id) = target_id {
                let is_open = pos_for_focus
                    .store
                    .peek()
                    .positions
                    .iter()
                    .find(|p| p.id == id)
                    .is_none_or(HeldPosition::is_open);
                tab.set(InvestTab::Positions);
                faustus_filters_open.set(false);
                positions_filter.set(if is_open {
                    PositionsFilter::Open
                } else {
                    PositionsFilter::Closed
                });
                search.clear();
                selected_id.set(None);
                selected_order_id.set(None);
                selected_history_id.set(None);
                selected_pos_id.set(Some(id));
                vboard.reset();
            }
        },
    ));

    use_effect(use_reactive(
        &(focus_order_target, focus_order_seq),
        move |(target_focus, seq)| {
            if *last_focus_order_seq.peek() == seq {
                return;
            }
            last_focus_order_seq.set(seq);
            if let Some(target) = target_focus {
                tab.set(InvestTab::Orders);
                faustus_filters_open.set(false);
                orders_filter.set(OrdersFilter::All);
                search.clear();
                selected_id.set(None);
                selected_pos_id.set(None);
                selected_history_id.set(None);
                selected_order_id.set(match target {
                    OrderFocusTarget::Tab => None,
                    OrderFocusTarget::Order(id) => Some(id),
                });
                vboard.reset();
            }
        },
    ));

    let faustus_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if tab() != InvestTab::Faustus {
            return Arc::from([]);
        }
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        Arc::from(filter_and_sort_faustus_indices(
            &b.faustus,
            &search.committed_value(),
            show_thin(),
            faustus_sort(),
            faustus_dir(),
        ))
    });
    let buy_now_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if tab() != InvestTab::BuyNow {
            return Arc::from([]);
        }
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        Arc::from(filter_and_sort_buy_now_indices(
            &b.buy_now,
            buy_now_filter(),
            &search.committed_value(),
            show_risky(),
            buy_now_sort(),
            buy_now_dir(),
        ))
    });
    let instant_indices_memo: Memo<Arc<[usize]>> = use_memo(move || {
        if tab() != InvestTab::Instant {
            return Arc::from([]);
        }
        let Some(b) = board_state() else {
            return Arc::from([]);
        };
        Arc::from(filter_and_sort_instant_indices(
            &b.instant,
            instant_filter(),
            &search.committed_value(),
            show_thin(),
            instant_sort(),
            instant_dir(),
        ))
    });

    let snap = board_state();
    let freshness = snap
        .as_ref()
        .map(|b| format_freshness(b.newest_hour, Utc::now().timestamp()));
    let divine_worth = snap.as_ref().and_then(|b| b.divine_worth);
    let divine_rate = snap.as_ref().and_then(|b| {
        b.divine_worth
            .filter(|dw| {
                dw.currency != PricingCurrency::Unknown
                    && dw.currency == b.base_currency
                    && dw.rate.is_finite()
                    && dw.rate > 0.0
            })
            .map(|dw| dw.rate)
    });
    let base_unit = snap
        .as_ref()
        .map_or(if game == Game::Poe1 { "c" } else { "ex" }, |b| {
            b.base_currency.unit()
        })
        .to_owned();

    let cur_tab = tab();
    let cur_search = search.committed_value();
    let cur_search_draft = search.draft_value();
    let cur_show_thin = show_thin();
    let cur_show_risky = show_risky();
    let cur_bn_filter = buy_now_filter();
    let cur_inst_filter = instant_filter();
    let cur_f_sort = faustus_sort();
    let cur_f_dir = faustus_dir();
    let cur_bn_sort = buy_now_sort();
    let cur_bn_dir = buy_now_dir();
    let cur_in_sort = instant_sort();
    let cur_in_dir = instant_dir();
    let cur_pos_filter = positions_filter();
    let cur_pos_sort = positions_sort();
    let cur_pos_dir = positions_dir();
    let cur_ord_filter = orders_filter();
    let cur_ord_sort = orders_sort();
    let cur_ord_dir = orders_dir();

    let orders_store = orders_handle.store.read();
    let orders_evals = orders_handle.evals.read().clone();
    let league_orders: Vec<&ActiveOrder> = league
        .as_deref()
        .map_or_default(|lg| orders_store.orders_for(game, Realm::Pc, lg));
    let orders_summary = summarize_orders(&league_orders, &orders_evals);
    let pinned_slot_by_market: HashMap<i64, u8> = league_orders
        .iter()
        .map(|o| (o.market_id, o.slot))
        .collect();
    let orders_rows: Vec<ActiveOrder> =
        if cur_tab == InvestTab::Orders && cur_ord_filter != OrdersFilter::History {
            filter_and_sort_orders(
                &league_orders,
                &orders_evals,
                cur_ord_filter,
                &cur_search,
                cur_ord_sort,
                cur_ord_dir,
            )
            .into_iter()
            .cloned()
            .collect()
        } else {
            Vec::new()
        };
    let open_order: Option<ActiveOrder> =
        if cur_tab == InvestTab::Orders && cur_ord_filter != OrdersFilter::History {
            selected_order_id().and_then(|id| {
                league_orders
                    .iter()
                    .find(|o| o.id == id)
                    .map(|o| (*o).clone())
            })
        } else {
            None
        };
    let league_history: Vec<&OrderHistoryEntry> = league
        .as_deref()
        .map_or_default(|lg| orders_store.history_for(game, Realm::Pc, lg));
    let history_total_count = league_history.len();
    let history_rows: Vec<OrderHistoryEntry> =
        if cur_tab == InvestTab::Orders && cur_ord_filter == OrdersFilter::History {
            filter_order_history(&league_history, &cur_search)
                .into_iter()
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
    let open_history: Option<OrderHistoryEntry> =
        if cur_tab == InvestTab::Orders && cur_ord_filter == OrdersFilter::History {
            selected_history_id().and_then(|id| {
                league_history
                    .iter()
                    .find(|h| h.id == id)
                    .map(|h| (*h).clone())
            })
        } else {
            None
        };
    drop(orders_store);

    let positions_store = positions_handle.store.read();
    let positions_mtms = positions_handle.mtms.read().clone();
    let positions_unit_rates = positions_handle.unit_div_rates.read().clone();
    let league_positions: Vec<&HeldPosition> = league
        .as_deref()
        .map_or_default(|lg| positions_store.positions_for(game, Realm::Pc, lg));
    let positions_summary = summarize_positions(&league_positions, &positions_mtms);
    let positions_rows: Vec<HeldPosition> = if cur_tab == InvestTab::Positions {
        filter_and_sort_positions(
            &league_positions,
            &positions_mtms,
            cur_pos_filter,
            &cur_search,
            cur_pos_sort,
            cur_pos_dir,
        )
        .into_iter()
        .cloned()
        .collect()
    } else {
        Vec::new()
    };
    let pos_hydrated = !league_positions.iter().any(|p| p.is_open()) || !positions_mtms.is_empty();
    let pos_events: Vec<(u64, u64, u8)> = league_positions
        .iter()
        .map(|pos| {
            let flags = positions_mtms
                .get(&pos.id)
                .filter(|_| pos.is_open())
                .map_or(0, |m| {
                    u8::from(m.target_hit) | (u8::from(m.sell_window_open) << 1)
                });
            (pos.id, 0, flags)
        })
        .collect();
    let open_position: Option<HeldPosition> = if cur_tab == InvestTab::Positions {
        selected_pos_id().and_then(|id| {
            league_positions
                .iter()
                .find(|p| p.id == id)
                .map(|p| (*p).clone())
        })
    } else {
        None
    };
    drop(positions_store);

    let faustus_indices = faustus_indices_memo();
    let buy_now_indices = buy_now_indices_memo();
    let instant_indices = instant_indices_memo();
    let faustus_rows: Vec<&FaustusPlay> = snap.as_ref().map_or_default(|b| {
        faustus_indices
            .iter()
            .filter_map(|&idx| b.faustus.get(idx))
            .collect()
    });
    let buy_now_rows: Vec<&BuyNowPlay> = snap.as_ref().map_or_default(|b| {
        buy_now_indices
            .iter()
            .filter_map(|&idx| b.buy_now.get(idx))
            .collect()
    });
    let instant_rows: Vec<&InstantPlay> = snap.as_ref().map_or_default(|b| {
        instant_indices
            .iter()
            .filter_map(|&idx| b.instant.get(idx))
            .collect()
    });

    let active_len = match cur_tab {
        InvestTab::Faustus => faustus_rows.len(),
        InvestTab::BuyNow => buy_now_rows.len(),
        InvestTab::Instant => instant_rows.len(),
        InvestTab::Orders => {
            if cur_ord_filter == OrdersFilter::History {
                history_rows.len()
            } else {
                orders_rows.len()
            }
        }
        InvestTab::Positions => positions_rows.len(),
    };
    let vwin = vboard.window(active_len);

    let pos_event_tracker = use_hook(|| Rc::new(RefCell::new(LiveEventTracker::new())));
    let pos_scope = format!(
        "pos:{game}:{}:{cur_pos_filter:?}:{pos_hydrated}",
        league.as_deref().unwrap_or("")
    );
    let pos_view_key = format!(
        "{cur_tab:?}|{cur_search}|{cur_pos_sort:?}|{cur_pos_dir:?}|{}..{}",
        vwin.start, vwin.end
    );
    pos_event_tracker
        .borrow_mut()
        .apply_events(&pos_scope, &pos_view_key, &pos_events);
    let pos_arrival_classes: HashMap<u64, &'static str> = {
        let tracker = pos_event_tracker.borrow();
        positions_rows
            .iter()
            .filter_map(|p| {
                let cls = tracker.class_for(&pos_view_key, p.id);
                (!cls.is_empty()).then_some((p.id, cls))
            })
            .collect()
    };

    let first_gold_idx = (cur_tab == InvestTab::Faustus)
        .then(|| {
            faustus_rows[vwin.start..vwin.end]
                .iter()
                .position(|r| r.gold_capped_out)
                .map(|i| vwin.start + i)
        })
        .flatten();
    let first_ratio_idx = (cur_tab == InvestTab::Faustus)
        .then(|| {
            faustus_rows[vwin.start..vwin.end]
                .iter()
                .position(|r| !r.gold_capped_out && r.unexecutable)
                .map(|i| vwin.start + i)
        })
        .flatten();

    let first_trap_idx = (cur_tab == InvestTab::Faustus)
        .then(|| {
            faustus_rows[vwin.start..vwin.end]
                .iter()
                .position(|r| r.sell_trap)
                .map(|i| vwin.start + i)
        })
        .flatten();

    let active_sort_key = match cur_tab {
        InvestTab::Faustus => format!("{cur_f_sort:?}:{cur_f_dir:?}"),
        InvestTab::BuyNow => format!("{cur_bn_sort:?}:{cur_bn_dir:?}"),
        InvestTab::Instant => format!("{cur_in_sort:?}:{cur_in_dir:?}"),
        InvestTab::Orders => format!("{cur_ord_filter:?}:{cur_ord_sort:?}:{cur_ord_dir:?}"),
        InvestTab::Positions => format!("{cur_pos_filter:?}:{cur_pos_sort:?}:{cur_pos_dir:?}"),
    };
    let view_key = format!(
        "{cur_tab:?}|{active_sort_key}|{cur_search}|{cur_show_thin}|{cur_show_risky}|{cur_bn_filter:?}|{cur_inst_filter:?}|{cur_currencies:?}|{}..{}",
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

    let open_faustus = if cur_tab == InvestTab::Faustus {
        selected_id().and_then(|id| {
            snap.as_ref()
                .and_then(|b| b.faustus.iter().find(|r| r.id == id).cloned())
        })
    } else {
        None
    };
    let open_buy_now = if cur_tab == InvestTab::BuyNow {
        selected_id().and_then(|id| {
            snap.as_ref()
                .and_then(|b| b.buy_now.iter().find(|r| r.id == id).cloned())
        })
    } else {
        None
    };
    let open_instant = if cur_tab == InvestTab::Instant {
        selected_id().and_then(|id| {
            snap.as_ref()
                .and_then(|b| b.instant.iter().find(|r| r.id == id).cloned())
        })
    } else {
        None
    };

    let open_pane = if let Some(play) = open_faustus {
        Some(InvestOpenPane::Faustus(Box::new(play)))
    } else if let Some(play) = open_buy_now {
        Some(InvestOpenPane::BuyNow(Box::new(play)))
    } else if let Some(play) = open_instant {
        Some(InvestOpenPane::Instant(Box::new(play)))
    } else if let Some(ord) = open_order {
        let eval = orders_evals.get(&ord.id).copied();
        Some(InvestOpenPane::Order(Box::new(ord), eval))
    } else if let Some(hist) = open_history {
        Some(InvestOpenPane::History(Box::new(hist)))
    } else {
        open_position.map(|pos| {
            let mtm = positions_mtms.get(&pos.id).cloned();
            InvestOpenPane::Position(Box::new(pos), mtm)
        })
    };
    let present_pane = use_presence_value(open_pane, DEFAULT_EXIT_MS);
    let pane_cls = if present_pane.is_some() {
        "board-has-pane"
    } else {
        ""
    };
    let board_enter_cls = if tab_swapped() {
        "board-tab-settle"
    } else {
        "board-enter"
    };
    let dim_cls = if refetching_in_place() || refresh_stale() {
        "refetch-dim"
    } else {
        ""
    };
    let diff_snap = diff_tracker.read();

    let mut commit_slots = move |raw: String| match parse_slots_input(&raw) {
        Ok(val) => {
            slots_err.set(None);
            if *slots_applied.peek() != val {
                slots_applied.set(val);
            }
        }
        Err(msg) => {
            slots_err.set(Some(msg));
        }
    };

    let mut handle_slots_input = move |next: String| {
        slots_raw.set(next.clone());
        if parse_slots_input(&next).is_ok() {
            slots_err.set(None);
        }
        if let Some(prev) = slots_timer.write().take() {
            prev.cancel();
        }
        let task = spawn(async move {
            tokio::time::sleep(Duration::from_millis(INPUT_DEBOUNCE_MS)).await;
            commit_slots(next);
        });
        slots_timer.set(Some(task));
    };

    let mut commit_min_p10k = move |raw: String| match parse_min_p10k_input(&raw) {
        Ok(val) => {
            min_p10k_err.set(None);
            if *min_p10k_applied.peek() != val {
                min_p10k_applied.set(val);
            }
        }
        Err(msg) => {
            min_p10k_err.set(Some(msg));
        }
    };

    let mut handle_min_p10k_input = move |next: String| {
        min_p10k_raw.set(next.clone());
        if parse_min_p10k_input(&next).is_ok() {
            min_p10k_err.set(None);
        }
        if let Some(prev) = min_p10k_timer.write().take() {
            prev.cancel();
        }
        let task = spawn(async move {
            tokio::time::sleep(Duration::from_millis(INPUT_DEBOUNCE_MS)).await;
            commit_min_p10k(next);
        });
        min_p10k_timer.set(Some(task));
    };

    let available_currencies = game_pricing_currencies(game);
    let has_budget_or_gold = cur_budget.is_some() || cur_gold.is_some();
    let faustus_filters_phase = use_presence(
        cur_tab == InvestTab::Faustus && faustus_filters_open(),
        DEFAULT_EXIT_MS,
    );
    let has_faustus_chips =
        cur_slots.is_some() || cur_min_p10k.is_some() || cur_hide_traps || cur_show_thin;
    let has_faustus_filters =
        has_faustus_chips || slots_err().is_some() || min_p10k_err().is_some();

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Invest"
                    }
                    div { class: "flex items-center gap-3",
                        if let Some(fresh) = freshness {
                            FreshnessNote { freshness: fresh, source: "Exchange".to_owned() }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: loading() || !has_client,
                            onclick: {
                                let client_ref = client.clone();
                                let pos_ref = positions_handle.clone();
                                let ord_ref = orders_handle.clone();
                                move |_| {
                                    manual_reload.set(manual_reload().wrapping_add(1));
                                    if let Some(c) = client_ref.as_ref() {
                                        c.invalidate_board(BoardEventKind::Exchange);
                                        c.invalidate_board(BoardEventKind::Shocks);
                                    }
                                    pos_ref.bump_eval();
                                    ord_ref.bump_eval();
                                }
                            },
                            Glyph { kind: GlyphKind::Refresh, size: 13 }
                            span { "Refresh" }
                        }
                    }
                }

                // Primary horizon tabs + shared Budget / Gold / Slots / Search toolbar
                div { class: "flex shrink-0 flex-wrap items-center gap-3",
                    SegmentedTablist {
                        id_prefix: "invest-horizon".to_owned(),
                        aria_label: "Investment horizon".to_owned(),
                        tabs: InvestTab::ALL
                            .into_iter()
                            .map(|t| TabItem::new(t.label().to_ascii_lowercase(), t.label()))
                            .collect(),
                        active_key: cur_tab.label().to_ascii_lowercase(),
                        on_select: move |key: String| {
                            if let Some(t) = InvestTab::ALL
                                .into_iter()
                                .find(|candidate| candidate.label().eq_ignore_ascii_case(&key))
                                && *tab.peek() != t
                            {
                                tab.set(t);
                                tab_swapped.set(true);
                                faustus_filters_open.set(false);
                                selected_id.set(None);
                                selected_pos_id.set(None);
                                selected_order_id.set(None);
                                selected_history_id.set(None);
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(t);
                                }
                            }
                        },
                    }

                    if !matches!(cur_tab, InvestTab::Positions | InvestTab::Orders) {
                        BudgetWell {
                            id: "invest-budget".to_owned(),
                            state: budget,
                        }

                        GoldBudgetWell {
                            id: "invest-gold".to_owned(),
                            state: gold,
                        }
                    }

                    BoardSearchInput {
                        id: "invest-search".to_owned(),
                        value: cur_search_draft.clone(),
                        placeholder: match cur_tab {
                            InvestTab::Positions => "Filter positions…".to_owned(),
                            InvestTab::Orders => "Filter active slots…".to_owned(),
                            _ => "Filter items…".to_owned(),
                        },
                        aria_label: match cur_tab {
                            InvestTab::Positions => "Filter held positions".to_owned(),
                            InvestTab::Orders => "Filter active Faustus orders".to_owned(),
                            _ => "Filter Invest items".to_owned(),
                        },
                        oninput: move |v| {
                            search.set(v);
                            vboard.reset();
                        },
                        onclear: move |()| {
                            search.clear();
                            vboard.reset();
                        },
                    }

                    if cur_tab == InvestTab::Faustus {
                        div {
                            class: if faustus_filters_open() {
                                "relative z-[var(--z-local-popover)] ml-auto flex shrink-0 items-center gap-2"
                            } else {
                                "relative ml-auto flex shrink-0 items-center gap-2"
                            },
                            "data-modal-exempt": "true",
                            button {
                                id: "invest-faustus-filters-btn",
                                r#type: "button",
                                class: if faustus_filters_open() || has_faustus_filters {
                                    "btn-bronze btn-sm"
                                } else {
                                    "btn-ghost btn-sm"
                                },
                                aria_expanded: faustus_filters_open().to_string(),
                                aria_controls: "invest-faustus-filters-panel",
                                onclick: move |_| faustus_filters_open.toggle(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape && *faustus_filters_open.peek() {
                                        ev.stop_propagation();
                                        faustus_filters_open.set(false);
                                    }
                                },
                                Glyph { kind: GlyphKind::Sliders, size: 13 }
                                span { "Filters" }
                            }
                        }

                        if faustus_filters_open() {
                            div {
                                class: "fixed inset-0 z-[var(--z-local-scrim)]",
                                "data-modal-scrim": "true",
                                aria_hidden: "true",
                                onclick: move |_| faustus_filters_open.set(false),
                            }
                        }

                        if faustus_filters_phase.is_mounted() {
                            div {
                                id: "invest-faustus-filters-panel",
                                role: "dialog",
                                aria_modal: "true",
                                aria_label: "Faustus filters",
                                tabindex: "-1",
                                class: "filters-popover filters-popover-fixed w-[min(420px,calc(100vw-24px))] overflow-y-auto px-4 py-3 space-y-3 focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-focus",
                                "data-state": faustus_filters_phase.data_state(),
                                aria_hidden: if faustus_filters_phase.is_exiting() { Some("true") } else { None },
                                "inert": faustus_filters_phase.is_exiting().then_some(""),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape && *faustus_filters_open.peek() {
                                        ev.stop_propagation();
                                        faustus_filters_open.set(false);
                                    }
                                },
                                div { class: "flex items-center justify-between gap-2",
                                    span { class: "label-sc", "Faustus filters" }
                                    CloseButton {
                                        aria_label: "Close Faustus filters".to_owned(),
                                        onclick: move |_| faustus_filters_open.set(false),
                                    }
                                }

                                div { class: "rule-taper" }

                                div { class: "space-y-3",
                                    div { class: "flex flex-wrap items-center justify-between gap-2",
                                        label {
                                            r#for: "invest-slots",
                                            class: "label-sc",
                                            title: "Free Faustus slots (1–10) for non-overlapping budget allocation (occupied slots are excluded automatically)",
                                            "Slots"
                                        }
                                        div { class: "flex items-center gap-2",
                                            input {
                                                id: "invest-slots",
                                                r#type: "text",
                                                inputmode: "numeric",
                                                class: if slots_err().is_some() {
                                                    "field field-error nums w-20 text-right"
                                                } else {
                                                    "field nums w-20 text-right"
                                                },
                                                aria_label: "Faustus slots to allocate (1 to 10)",
                                                aria_invalid: slots_err().is_some().to_string(),
                                                aria_describedby: if slots_err().is_some() { Some("invest-slots-err".to_owned()) } else { None },
                                                placeholder: if orders_summary.active_slots > 0 {
                                                    format!("{} free", orders_summary.free_slots)
                                                } else {
                                                    "All".to_owned()
                                                },
                                                value: "{slots_raw()}",
                                                oninput: move |ev| handle_slots_input(ev.value()),
                                                onblur: move |_| {
                                                    if let Some(prev) = slots_timer.write().take() {
                                                        prev.cancel();
                                                    }
                                                    commit_slots(slots_raw.peek().clone());
                                                },
                                                onkeydown: move |ev| {
                                                    if ev.key() == Key::Escape {
                                                        let reverted = (*slots_applied.peek())
                                                            .map_or_default(|n| n.to_string());
                                                        let dirty_or_err = *slots_raw.peek()
                                                            != reverted
                                                            || slots_err.peek().is_some();
                                                        if dirty_or_err {
                                                            ev.prevent_default();
                                                            ev.stop_propagation();
                                                            if let Some(prev) =
                                                                slots_timer.write().take()
                                                            {
                                                                prev.cancel();
                                                            }
                                                            slots_raw.set(reverted);
                                                            slots_err.set(None);
                                                        }
                                                    }
                                                },
                                            }
                                            if cur_slots.is_none()
                                                && orders_summary.active_slots > 0
                                                && orders_summary.free_slots > 0
                                            {
                                                {
                                                    let free = orders_summary.free_slots;
                                                    rsx! {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn-ghost btn-sm",
                                                            title: "Allocate your remaining free Faustus slots excluding active orders",
                                                            onclick: move |_| {
                                                                if let Some(prev) = slots_timer.write().take() {
                                                                    prev.cancel();
                                                                }
                                                                let s = free.to_string();
                                                                slots_raw.set(s.clone());
                                                                commit_slots(s);
                                                            },
                                                            "Fill {free} free"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "flex flex-wrap items-center justify-between gap-2",
                                        div { class: "inline-flex items-center gap-1",
                                            label {
                                                r#for: "invest-min-p10k",
                                                class: "label-sc",
                                                "Min / 10k g"
                                            }
                                            Tip {
                                                label: "About Min / 10k g".to_owned(),
                                                detail: market_jargon_tip("Min / 10k g")
                                                    .unwrap_or_default()
                                                    .to_owned(),
                                                icon: Some(GlyphKind::Info),
                                            }
                                        }
                                        input {
                                            id: "invest-min-p10k",
                                            r#type: "text",
                                            inputmode: "decimal",
                                            class: if min_p10k_err().is_some() {
                                                "field field-error nums w-24 text-right"
                                            } else {
                                                "field nums w-24 text-right"
                                            },
                                            aria_label: "Minimum profit per 10,000 gold in Divine Orbs",
                                            aria_invalid: min_p10k_err().is_some().to_string(),
                                            aria_describedby: if min_p10k_err().is_some() { Some("invest-min-p10k-err".to_owned()) } else { None },
                                            placeholder: "div",
                                            value: "{min_p10k_raw()}",
                                            oninput: move |ev| handle_min_p10k_input(ev.value()),
                                            onblur: move |_| {
                                                if let Some(prev) = min_p10k_timer.write().take() {
                                                    prev.cancel();
                                                }
                                                commit_min_p10k(min_p10k_raw.peek().clone());
                                            },
                                            onkeydown: move |ev| {
                                                if ev.key() == Key::Escape {
                                                    let reverted = (*min_p10k_applied.peek())
                                                        .map_or_default(|v| format!("{v}"));
                                                    let dirty_or_err = *min_p10k_raw.peek()
                                                        != reverted
                                                        || min_p10k_err.peek().is_some();
                                                    if dirty_or_err {
                                                        ev.prevent_default();
                                                        ev.stop_propagation();
                                                        if let Some(prev) =
                                                            min_p10k_timer.write().take()
                                                        {
                                                            prev.cancel();
                                                        }
                                                        min_p10k_raw.set(reverted);
                                                        min_p10k_err.set(None);
                                                    }
                                                }
                                            },
                                        }
                                    }

                                    FieldErrorBanner {
                                        id: Some("invest-slots-err".to_owned()),
                                        error: slots_err(),
                                    }
                                    FieldErrorBanner {
                                        id: Some("invest-min-p10k-err".to_owned()),
                                        error: min_p10k_err(),
                                    }

                                    div { class: "rule-taper" }

                                    div { class: "flex flex-wrap items-center justify-between gap-3",
                                        div { class: "inline-flex items-center gap-1",
                                            button {
                                                r#type: "button",
                                                class: "pill-toggle",
                                                aria_pressed: cur_hide_traps.to_string(),
                                                onclick: move |_| {
                                                    let next = !*hide_traps.peek();
                                                    hide_traps.set(next);
                                                    vboard.reset();
                                                },
                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                span { "Hide traps" }
                                            }
                                            Tip {
                                                label: "About Hide traps".to_owned(),
                                                detail: "Hide markets whose sell queue clears 3× slower than the buy queue.".to_owned(),
                                                icon: Some(GlyphKind::Info),
                                            }
                                        }
                                        div { class: "inline-flex items-center gap-1",
                                            SwitchToggle {
                                                label: "Show thin".to_owned(),
                                                checked: cur_show_thin,
                                                onchange: move |v| {
                                                    show_thin.set(v);
                                                    vboard.reset();
                                                },
                                            }
                                            Tip {
                                                label: "About Show thin".to_owned(),
                                                detail: "Include thin, far-off, or capped plays.".to_owned(),
                                                icon: Some(GlyphKind::Info),
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Secondary filter row (currency pills + active Faustus filter chips or tab signal chips)
                div { class: "flex shrink-0 flex-wrap items-center justify-between gap-3",
                    div { class: "flex flex-wrap items-center gap-1.5",
                        match cur_tab {
                            InvestTab::Faustus => rsx! {
                                CurrencyFilterGroup {
                                    available: available_currencies,
                                    selected: cur_currencies.clone(),
                                    on_toggle: move |ccy| {
                                        let next = toggle_currency_filter(&currency_filter.peek(), ccy, game);
                                        currency_filter.set(next);
                                        vboard.reset();
                                    },
                                }
                                if has_faustus_chips {
                                    div { class: "mx-1 hidden h-4 w-px bg-line sm:block", aria_hidden: "true" }
                                }
                                if let Some(s) = cur_slots {
                                    button {
                                        r#type: "button",
                                        class: "filter-chip nums",
                                        aria_label: "Clear Faustus slot filter",
                                        onclick: move |_| {
                                            if let Some(prev) = slots_timer.write().take() {
                                                prev.cancel();
                                            }
                                            slots_raw.set(String::new());
                                            slots_applied.set(None);
                                            slots_err.set(None);
                                        },
                                        span { "Slots: {s}" }
                                        Glyph { kind: GlyphKind::Close, size: 10 }
                                    }
                                }
                                if let Some(mp) = cur_min_p10k {
                                    button {
                                        r#type: "button",
                                        class: "filter-chip nums",
                                        aria_label: "Clear minimum profit per 10k gold filter",
                                        onclick: move |_| {
                                            if let Some(prev) = min_p10k_timer.write().take() {
                                                prev.cancel();
                                            }
                                            min_p10k_raw.set(String::new());
                                            min_p10k_applied.set(None);
                                            min_p10k_err.set(None);
                                        },
                                        span { "Min / 10k g: {format_clean_amount(mp)} div" }
                                        Glyph { kind: GlyphKind::Close, size: 10 }
                                    }
                                }
                                if cur_hide_traps {
                                    button {
                                        r#type: "button",
                                        class: "filter-chip",
                                        aria_label: "Disable Hide traps filter",
                                        onclick: move |_| {
                                            hide_traps.set(false);
                                            vboard.reset();
                                        },
                                        span { "Hide traps" }
                                        Glyph { kind: GlyphKind::Close, size: 10 }
                                    }
                                }
                                if cur_show_thin {
                                    button {
                                        r#type: "button",
                                        class: "filter-chip",
                                        aria_label: "Disable Show thin filter",
                                        onclick: move |_| {
                                            show_thin.set(false);
                                            vboard.reset();
                                        },
                                        span { "Show thin" }
                                        Glyph { kind: GlyphKind::Close, size: 10 }
                                    }
                                }
                            },
                            InvestTab::BuyNow => rsx! {
                                button {
                                    r#type: "button",
                                    class: "pill-toggle",
                                    aria_pressed: cur_bn_filter.is_none().to_string(),
                                    onclick: move |_| {
                                        buy_now_filter.set(None);
                                        vboard.reset();
                                    },
                                    "All"
                                }
                                for kind in [
                                    BuyNowKind::Swing,
                                    BuyNowKind::Dump,
                                    BuyNowKind::Dip,
                                    BuyNowKind::FxLag,
                                    BuyNowKind::Trend,
                                ] {
                                    div { class: "inline-flex items-center gap-0.5",
                                        button {
                                            r#type: "button",
                                            class: "pill-toggle",
                                            aria_pressed: (cur_bn_filter == Some(kind)).to_string(),
                                            onclick: move |_| {
                                                if *buy_now_filter.peek() == Some(kind) {
                                                    buy_now_filter.set(None);
                                                } else {
                                                    buy_now_filter.set(Some(kind));
                                                }
                                                vboard.reset();
                                            },
                                            Glyph { kind: buy_now_kind_glyph(kind), size: 11 }
                                            span { "{kind.label()}" }
                                        }
                                        if let Some(tip) = market_jargon_tip(kind.label()) {
                                            Tip {
                                                label: format!("About {}", kind.label()),
                                                detail: tip.to_owned(),
                                                icon: Some(GlyphKind::Info),
                                            }
                                        }
                                    }
                                }
                                div { class: "mx-1 hidden h-4 w-px bg-line sm:block", aria_hidden: "true" }
                                CurrencyFilterGroup {
                                    available: available_currencies,
                                    selected: cur_currencies.clone(),
                                    on_toggle: move |ccy| {
                                        let next = toggle_currency_filter(&currency_filter.peek(), ccy, game);
                                        currency_filter.set(next);
                                        vboard.reset();
                                    },
                                }
                            },
                            InvestTab::Instant => rsx! {
                                button {
                                    r#type: "button",
                                    class: "pill-toggle",
                                    aria_pressed: cur_inst_filter.is_none().to_string(),
                                    onclick: move |_| {
                                        instant_filter.set(None);
                                        vboard.reset();
                                    },
                                    "All"
                                }
                                for kind in [InstantKind::Loop, InstantKind::Craft] {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle",
                                        aria_pressed: (cur_inst_filter == Some(kind)).to_string(),
                                        onclick: move |_| {
                                            if *instant_filter.peek() == Some(kind) {
                                                instant_filter.set(None);
                                            } else {
                                                instant_filter.set(Some(kind));
                                            }
                                            vboard.reset();
                                        },
                                        "{kind.label()}"
                                    }
                                }
                                div { class: "mx-1 hidden h-4 w-px bg-line sm:block", aria_hidden: "true" }
                                CurrencyFilterGroup {
                                    available: available_currencies,
                                    selected: cur_currencies.clone(),
                                    on_toggle: move |ccy| {
                                        let next = toggle_currency_filter(&currency_filter.peek(), ccy, game);
                                        currency_filter.set(next);
                                        vboard.reset();
                                    },
                                }
                            },
                            InvestTab::Orders => rsx! {
                                for flt in OrdersFilter::ALL {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle",
                                        aria_pressed: (cur_ord_filter == flt).to_string(),
                                        onclick: move |_| {
                                            if *orders_filter.peek() != flt {
                                                orders_filter.set(flt);
                                                selected_order_id.set(None);
                                                selected_history_id.set(None);
                                                vboard.reset();
                                            }
                                        },
                                        "{flt.label()}"
                                    }
                                }
                            },
                            InvestTab::Positions => rsx! {
                                for flt in PositionsFilter::ALL {
                                    button {
                                        r#type: "button",
                                        class: "pill-toggle",
                                        aria_pressed: (cur_pos_filter == flt).to_string(),
                                        onclick: move |_| {
                                            if *positions_filter.peek() != flt {
                                                positions_filter.set(flt);
                                                if flt == PositionsFilter::Open
                                                    && *positions_sort.peek()
                                                        == PositionsSortCol::Age
                                                {
                                                    positions_sort.set(PositionsSortCol::default());
                                                    positions_dir.set(SortDir::Desc);
                                                }
                                                selected_pos_id.set(None);
                                                vboard.reset();
                                            }
                                        },
                                        "{flt.label()}"
                                    }
                                }
                            },
                        }
                    }

                    if matches!(cur_tab, InvestTab::BuyNow | InvestTab::Instant) {
                        SwitchToggle {
                            label: if cur_tab == InvestTab::BuyNow {
                                "Show risky".to_owned()
                            } else {
                                "Show thin".to_owned()
                            },
                            checked: if cur_tab == InvestTab::BuyNow {
                                cur_show_risky
                            } else {
                                cur_show_thin
                            },
                            title: Some(if cur_tab == InvestTab::BuyNow {
                                "Include secular downtrends alongside abrupt pullbacks".to_owned()
                            } else {
                                "Include thin, far-off, or capped plays".to_owned()
                            }),
                            onchange: move |v| {
                                if *tab.peek() == InvestTab::BuyNow {
                                    show_risky.set(v);
                                } else {
                                    show_thin.set(v);
                                }
                                vboard.reset();
                            },
                        }
                    }
                }

                BudgetErrorStrip {
                    id: "invest-budget".to_owned(),
                    state: budget,
                }
                GoldBudgetErrorStrip {
                    id: "invest-gold".to_owned(),
                    state: gold,
                }
                if cur_tab == InvestTab::Faustus && !faustus_filters_phase.is_mounted() {
                    FieldErrorBanner {
                        id: Some("invest-slots-err".to_owned()),
                        error: slots_err(),
                    }
                    FieldErrorBanner {
                        id: Some("invest-min-p10k-err".to_owned()),
                        error: min_p10k_err(),
                    }
                }

                // Active Faustus Slot Plan summary strip (flat anodized well)
                if cur_tab == InvestTab::Faustus
                    && let Some(plan) = snap.as_ref().and_then(|b| b.slot_plan.as_ref())
                {
                    {
                        let plan_drafts: Vec<OrderDraft> = league
                            .as_deref()
                            .zip(snap.as_ref())
                            .map_or_default(|(lg, board)| {
                                plan.play_ids
                                    .iter()
                                    .filter_map(|pid| board.faustus.iter().find(|p| p.id == *pid))
                                    .map(|play| {
                                        let ratios = invest_faustus_ratios(play, has_budget_or_gold, None);
                                        let bp = ratios
                                            .as_ref()
                                            .and_then(|d| {
                                                d.legs.iter().find(|l| l.side == FaustusLegSide::Buy)
                                            })
                                            .map(|l| l.scaled.unwrap_or(l.smallest))
                                            .map(|p| (p.want, p.have));
                                        let sp = ratios
                                            .as_ref()
                                            .and_then(|d| {
                                                d.legs.iter().find(|l| l.side == FaustusLegSide::Sell)
                                            })
                                            .map(|l| l.scaled.unwrap_or(l.smallest))
                                            .map(|p| (p.want, p.have));
                                        OrderDraft::from_faustus(game, lg, play, bp, sp)
                                    })
                                    .collect()
                            });
                        let plan_stale = refetching_in_place() || refresh_stale();
                        let can_pin_plan =
                            !plan_stale && !plan_drafts.is_empty() && orders_summary.free_slots > 0;
                        let oh = orders_handle.clone();
                        rsx! {
                            SlotPlanStrip {
                                plan: plan.clone(),
                                can_pin_plan,
                                dimmed: plan_stale,
                                on_pin_plan: move |()| {
                                    let (pinned, skipped) = oh.pin_slot_plan(&plan_drafts);
                                    if pinned > 0 {
                                        oh.emit_plan_pinned_toast(pinned, skipped);
                                        tab.set(InvestTab::Orders);
                                        tab_swapped.set(true);
                                        orders_filter.set(OrdersFilter::All);
                                        selected_id.set(None);
                                        selected_pos_id.set(None);
                                        selected_history_id.set(None);
                                        if let Some(cb) = on_tab_change {
                                            cb.call(InvestTab::Orders);
                                        }
                                    }
                                },
                                on_clear: move |()| {
                                    if let Some(prev) = slots_timer.write().take() {
                                        prev.cancel();
                                    }
                                    slots_raw.set(String::new());
                                    slots_applied.set(None);
                                    slots_err.set(None);
                                },
                            }
                        }
                    }
                }

                // Active Orders summary strip, load recovery banner, & delete undo strip
                if cur_tab == InvestTab::Orders {
                    if let Some(load_err) = (orders_handle.load_error)() {
                        OrdersLoadErrorBanner {
                            error: load_err,
                            on_retry: {
                                let oh = orders_handle.clone();
                                move |()| {
                                    let _ = oh.retry_load();
                                }
                            },
                            on_start_fresh: {
                                let oh = orders_handle.clone();
                                move |()| oh.reset_corrupt_store()
                            },
                        }
                    }
                    DeletedOrderUndoBar {
                        removed: deleted_order_undo().filter(|removed| {
                            removed.order.game == game
                                && league.as_deref() == Some(removed.order.league.as_str())
                        }),
                        on_undo: {
                            let oh = orders_handle.clone();
                            move |removed: RemovedOrderUndo| {
                                if let Some(prev) = order_undo_timer.write().take() {
                                    prev.cancel();
                                }
                                deleted_order_undo.set(None);
                                let id = removed.order.id;
                                if oh.restore_order(removed.order) {
                                    selected_history_id.set(None);
                                    if *orders_filter.peek() == OrdersFilter::History {
                                        orders_filter.set(OrdersFilter::All);
                                        vboard.reset();
                                    }
                                    selected_order_id.set(Some(id));
                                }
                            }
                        },
                        on_dismiss: move |()| {
                            if let Some(prev) = order_undo_timer.write().take() {
                                prev.cancel();
                            }
                            deleted_order_undo.set(None);
                        },
                    }
                    if league.is_some()
                        && (orders_summary.active_slots > 0 || history_total_count > 0)
                    {
                        OrdersSummaryStrip {
                            summary: orders_summary,
                            history_count: history_total_count,
                            filter: cur_ord_filter,
                            on_clear_history: Some(EventHandler::new({
                                let oh = orders_handle.clone();
                                let lg = league.clone();
                                move |()| {
                                    if let Some(name) = lg.as_deref() {
                                        let removed = oh.clear_history(game, name);
                                        selected_history_id.set(None);
                                        if removed > 0 {
                                            oh.emit_info_toast(format!(
                                                "Cleared {removed} order history entries"
                                            ));
                                        }
                                    }
                                }
                            })),
                        }
                    }
                }

                // Active Positions summary strip, load recovery banner, & delete undo strip
                if cur_tab == InvestTab::Positions {
                    if let Some(load_err) = (positions_handle.load_error)() {
                        PositionsLoadErrorBanner {
                            error: load_err,
                            on_retry: {
                                let ph = positions_handle.clone();
                                move |()| {
                                    let _ = ph.retry_load();
                                }
                            },
                            on_start_fresh: {
                                let ph = positions_handle.clone();
                                move |()| ph.reset_corrupt_store()
                            },
                        }
                    }
                    DeletedPositionUndoBar {
                        label: deleted_undo()
                            .filter(|removed| removed.matches_scope(game, league.as_deref()))
                            .map(|removed| removed.label()),
                        on_undo: {
                            let ph = positions_handle.clone();
                            move |()| {
                                if let Some(prev) = undo_timer.write().take() {
                                    prev.cancel();
                                }
                                if let Some(restore) = deleted_undo.write().take() {
                                    match restore {
                                        DeletedPositionUndo::Single(pos) => {
                                            let id = pos.id;
                                            if ph.restore_position(*pos) {
                                                selected_pos_id.set(Some(id));
                                            }
                                        }
                                        DeletedPositionUndo::ClearedClosed { positions, .. } => {
                                            let _ = ph.restore_positions(positions);
                                        }
                                    }
                                }
                            }
                        },
                        on_dismiss: move |()| {
                            if let Some(prev) = undo_timer.write().take() {
                                prev.cancel();
                            }
                            deleted_undo.set(None);
                        },
                    }
                    if league.is_some()
                        && (positions_summary.open_count > 0 || positions_summary.closed_count > 0)
                    {
                        PositionsSummaryStrip {
                            filter: cur_pos_filter,
                            summary: positions_summary.clone(),
                            on_clear_closed: {
                                let ph = positions_handle.clone();
                                let lg = league.clone();
                                move |()| {
                                    if let Some(name) = lg.as_deref() {
                                        let removed = ph.clear_closed(game, name);
                                        selected_pos_id.set(None);
                                        if !removed.is_empty() {
                                            schedule_undo_clear(
                                                deleted_undo,
                                                undo_timer,
                                                DeletedPositionUndo::ClearedClosed {
                                                    game,
                                                    league: name.to_owned(),
                                                    positions: removed,
                                                },
                                            );
                                        }
                                    }
                                }
                            },
                        }
                    }
                }

                // Inline refresh failure notice when a stale board is still visible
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

                // Board content
                if cur_tab == InvestTab::Orders {
                    if league.is_none() {
                        LeagueUnavailableState {
                            game,
                            on_retry: on_retry_leagues,
                            on_open_settings,
                        }
                    } else if cur_ord_filter == OrdersFilter::History {
                        if history_rows.is_empty() && !cur_search.is_empty() {
                            EmptyState {
                                title: "No matching history entries".to_owned(),
                                note: Some("Try a different search term or clear the search filter.".to_owned()),
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        search.clear();
                                        vboard.reset();
                                    },
                                    "Clear search"
                                }
                            }
                        } else if history_rows.is_empty() {
                            OrderHistoryBoardTable {
                                entries: history_rows,
                                selected_history_id: selected_history_id(),
                                client: client.clone(),
                                vboard,
                                on_select: move |id| selected_history_id.set(id),
                                on_browse_faustus: move |()| {
                                    tab.set(InvestTab::Faustus);
                                    tab_swapped.set(true);
                                    selected_history_id.set(None);
                                    vboard.reset();
                                    if let Some(cb) = on_tab_change {
                                        cb.call(InvestTab::Faustus);
                                    }
                                },
                            }
                        } else {
                            div {
                                key: "orders-{cur_ord_filter:?}",
                                class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                                "data-vboard": vboard.id(),
                                onmounted: move |_| vboard.measure(),
                                OrderHistoryBoardTable {
                                    entries: history_rows,
                                    selected_history_id: selected_history_id(),
                                    client: client.clone(),
                                    vboard,
                                    on_select: move |id| selected_history_id.set(id),
                                    on_browse_faustus: move |()| {
                                        tab.set(InvestTab::Faustus);
                                        tab_swapped.set(true);
                                        selected_history_id.set(None);
                                        vboard.reset();
                                        if let Some(cb) = on_tab_change {
                                            cb.call(InvestTab::Faustus);
                                        }
                                    },
                                }
                            }
                        }
                    } else if orders_rows.is_empty() && !cur_search.is_empty() {
                        EmptyState {
                            title: "No matching active orders".to_owned(),
                            note: Some("Try a different search term or clear the status filter.".to_owned()),
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    search.clear();
                                    orders_filter.set(OrdersFilter::All);
                                    vboard.reset();
                                },
                                "Clear filters"
                            }
                        }
                    } else if orders_rows.is_empty() {
                        OrdersBoardTable {
                            rows: orders_rows,
                            evals: orders_evals.clone(),
                            summary: orders_summary,
                            filter: cur_ord_filter,
                            sort: cur_ord_sort,
                            dir: cur_ord_dir,
                            selected_order_id: selected_order_id(),
                            client: client.clone(),
                            vboard,
                            on_sort: move |(c, d)| {
                                orders_sort.set(c);
                                orders_dir.set(d);
                                vboard.reset();
                            },
                            on_select: move |id| selected_order_id.set(id),
                            on_browse_faustus: move |()| {
                                tab.set(InvestTab::Faustus);
                                tab_swapped.set(true);
                                selected_order_id.set(None);
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(InvestTab::Faustus);
                                }
                            },
                        }
                    } else {
                        div {
                            key: "orders-{cur_ord_filter:?}",
                            class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            OrdersBoardTable {
                                rows: orders_rows,
                                evals: orders_evals.clone(),
                                summary: orders_summary,
                                filter: cur_ord_filter,
                                sort: cur_ord_sort,
                                dir: cur_ord_dir,
                                selected_order_id: selected_order_id(),
                                client: client.clone(),
                                vboard,
                                on_sort: move |(c, d)| {
                                    orders_sort.set(c);
                                    orders_dir.set(d);
                                    vboard.reset();
                                },
                                on_select: move |id| selected_order_id.set(id),
                                on_browse_faustus: move |()| {
                                    tab.set(InvestTab::Faustus);
                                    tab_swapped.set(true);
                                    selected_order_id.set(None);
                                    vboard.reset();
                                    if let Some(cb) = on_tab_change {
                                        cb.call(InvestTab::Faustus);
                                    }
                                },
                            }
                        }
                    }
                } else if cur_tab == InvestTab::Positions {
                    if league.is_none() {
                        LeagueUnavailableState {
                            game,
                            on_retry: on_retry_leagues,
                            on_open_settings,
                        }
                    } else if positions_rows.is_empty() && !cur_search.is_empty() {
                        EmptyState {
                            title: "No matching positions".to_owned(),
                            note: Some("Try a different search term or switch between Open and Closed.".to_owned()),
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    search.clear();
                                    vboard.reset();
                                },
                                "Clear search"
                            }
                        }
                    } else if positions_rows.is_empty() {
                        PositionsBoardTable {
                            rows: positions_rows,
                            mtms: positions_mtms.clone(),
                            filter: cur_pos_filter,
                            sort: cur_pos_sort,
                            dir: cur_pos_dir,
                            selected_pos_id: selected_pos_id(),
                            client: client.clone(),
                            vboard,
                            on_sort: move |(c, d)| {
                                positions_sort.set(c);
                                positions_dir.set(d);
                            },
                            on_select: move |id| selected_pos_id.set(id),
                            on_browse_invest: move |()| {
                                tab.set(InvestTab::BuyNow);
                                tab_swapped.set(true);
                                selected_pos_id.set(None);
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(InvestTab::BuyNow);
                                }
                            },
                        }
                    } else {
                        div {
                            key: "positions-{cur_pos_filter:?}",
                            class: "board-card short-vp-board {board_enter_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            PositionsBoardTable {
                                rows: positions_rows,
                                mtms: positions_mtms.clone(),
                                filter: cur_pos_filter,
                                sort: cur_pos_sort,
                                dir: cur_pos_dir,
                                selected_pos_id: selected_pos_id(),
                                client: client.clone(),
                                vboard,
                                arrival_classes: pos_arrival_classes,
                                on_sort: move |(c, d)| {
                                    positions_sort.set(c);
                                    positions_dir.set(d);
                                },
                                on_select: move |id| selected_pos_id.set(id),
                                on_browse_invest: move |()| {
                                    tab.set(InvestTab::BuyNow);
                                    tab_swapped.set(true);
                                    selected_pos_id.set(None);
                                    vboard.reset();
                                    if let Some(cb) = on_tab_change {
                                        cb.call(InvestTab::BuyNow);
                                    }
                                },
                            }
                        }
                    }
                } else if !has_client {
                    EmptyState {
                        title: "Server not connected".to_owned(),
                        note: Some("Could not connect to api.avarum.io to load Invest.".to_owned()),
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
                } else if let Some(err) = error_msg()
                    && snap.is_none()
                {
                    BoardErrorState {
                        title: "Could not load Invest".to_owned(),
                        error: err,
                        on_retry: move |()| manual_reload.set(manual_reload().wrapping_add(1)),
                        on_open_settings,
                    }
                } else if loading() && snap.is_none() {
                    SkeletonBoard {}
                } else if snap.is_some() {
                    if active_len == 0 {
                        EmptyState {
                            title: match cur_tab {
                                InvestTab::Faustus => "No matching Faustus orders".to_owned(),
                                InvestTab::BuyNow => "No open Buy Now entries".to_owned(),
                                InvestTab::Instant => "No executable Instant plays".to_owned(),
                                InvestTab::Orders => "No active Faustus orders".to_owned(),
                                InvestTab::Positions => "No open positions".to_owned(),
                            },
                            note: Some(match cur_tab {
                                InvestTab::Faustus => "Widen budget, gold, or enable Show thin.".to_owned(),
                                InvestTab::BuyNow => "No Swing window, Dump, Dip, FX Lag, or Trend qualifies right now.".to_owned(),
                                InvestTab::Instant => "No Loops or deterministic CX crafts clear your constraints.".to_owned(),
                                InvestTab::Orders | InvestTab::Positions => String::new(),
                            }),
                            if match cur_tab {
                                InvestTab::Faustus => {
                                    !cur_search.is_empty()
                                        || cur_slots.is_some()
                                        || cur_min_p10k.is_some()
                                        || cur_hide_traps
                                        || !cur_currencies.is_empty()
                                }
                                InvestTab::BuyNow => {
                                    !cur_search.is_empty()
                                        || cur_bn_filter.is_some()
                                        || !cur_currencies.is_empty()
                                }
                                InvestTab::Instant => {
                                    !cur_search.is_empty()
                                        || cur_inst_filter.is_some()
                                        || !cur_currencies.is_empty()
                                }
                                InvestTab::Orders | InvestTab::Positions => !cur_search.is_empty(),
                            } {
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        search.clear();
                                        match *tab.peek() {
                                            InvestTab::Faustus => {
                                                if let Some(prev) = slots_timer.write().take() {
                                                    prev.cancel();
                                                }
                                                slots_raw.set(String::new());
                                                slots_applied.set(None);
                                                slots_err.set(None);
                                                if let Some(prev) = min_p10k_timer.write().take() {
                                                    prev.cancel();
                                                }
                                                min_p10k_raw.set(String::new());
                                                min_p10k_applied.set(None);
                                                min_p10k_err.set(None);
                                                hide_traps.set(false);
                                                currency_filter.set(Vec::new());
                                            }
                                            InvestTab::BuyNow => {
                                                buy_now_filter.set(None);
                                                currency_filter.set(Vec::new());
                                            }
                                            InvestTab::Instant => {
                                                instant_filter.set(None);
                                                currency_filter.set(Vec::new());
                                            }
                                            InvestTab::Orders | InvestTab::Positions => {}
                                        }
                                        vboard.reset();
                                    },
                                    "Clear filters"
                                }
                            }
                        }
                    } else {
                        div {
                            key: "{cur_tab:?}",
                            class: "board-card short-vp-board {board_enter_cls} refetch-dim-wrap {dim_cls} min-h-[200px] min-[1120px]:min-h-0 flex-1",
                            aria_busy: refetching_in_place().to_string(),
                            "data-vboard": vboard.id(),
                            onmounted: move |_| vboard.measure(),
                            match cur_tab {
                                InvestTab::Faustus => rsx! {
                                    table {
                                        class: "board",
                                        aria_rowcount: (faustus_rows.len() + 1).to_string(),
                                        thead {
                                            tr {
                                                SortableColHead {
                                                    label: "Item".to_owned(),
                                                    active: cur_f_sort == FaustusSortCol::Item,
                                                    sort_dir: cur_f_dir,
                                                    align_right: false,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *faustus_sort.peek(),
                                                            *faustus_dir.peek(),
                                                            FaustusSortCol::Item,
                                                            FaustusSortCol::Item.default_dir(),
                                                        );
                                                        faustus_sort.set(c);
                                                        faustus_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Spread".to_owned(),
                                                    active: cur_f_sort == FaustusSortCol::Spread,
                                                    sort_dir: cur_f_dir,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *faustus_sort.peek(),
                                                            *faustus_dir.peek(),
                                                            FaustusSortCol::Spread,
                                                            FaustusSortCol::Spread.default_dir(),
                                                        );
                                                        faustus_sort.set(c);
                                                        faustus_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Held".to_owned(),
                                                    active: cur_f_sort == FaustusSortCol::Held,
                                                    sort_dir: cur_f_dir,
                                                    detail_col: cur_f_sort != FaustusSortCol::Held,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *faustus_sort.peek(),
                                                            *faustus_dir.peek(),
                                                            FaustusSortCol::Held,
                                                            FaustusSortCol::Held.default_dir(),
                                                        );
                                                        faustus_sort.set(c);
                                                        faustus_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Capital".to_owned(),
                                                    active: cur_f_sort == FaustusSortCol::Capital,
                                                    sort_dir: cur_f_dir,
                                                    detail_col: cur_f_sort != FaustusSortCol::Capital,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *faustus_sort.peek(),
                                                            *faustus_dir.peek(),
                                                            FaustusSortCol::Capital,
                                                            FaustusSortCol::Capital.default_dir(),
                                                        );
                                                        faustus_sort.set(c);
                                                        faustus_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Pass".to_owned(),
                                                    active: cur_f_sort == FaustusSortCol::Pass,
                                                    sort_dir: cur_f_dir,
                                                    detail_col: cur_f_sort != FaustusSortCol::Pass,
                                                    tip: market_jargon_tip("Pass").map(str::to_owned),
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *faustus_sort.peek(),
                                                            *faustus_dir.peek(),
                                                            FaustusSortCol::Pass,
                                                            FaustusSortCol::Pass.default_dir(),
                                                        );
                                                        faustus_sort.set(c);
                                                        faustus_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Profit / 10k Gold".to_owned(),
                                                    active: cur_f_sort == FaustusSortCol::Gold,
                                                    sort_dir: cur_f_dir,
                                                    detail_col: cur_f_sort != FaustusSortCol::Gold,
                                                    tip: market_jargon_tip("Profit / 10k Gold").map(str::to_owned),
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *faustus_sort.peek(),
                                                            *faustus_dir.peek(),
                                                            FaustusSortCol::Gold,
                                                            FaustusSortCol::Gold.default_dir(),
                                                        );
                                                        faustus_sort.set(c);
                                                        faustus_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Est. / hr".to_owned(),
                                                    active: cur_f_sort == FaustusSortCol::ProfitPerHour,
                                                    sort_dir: cur_f_dir,
                                                    tip: market_jargon_tip("Est. / hr").map(str::to_owned),
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *faustus_sort.peek(),
                                                            *faustus_dir.peek(),
                                                            FaustusSortCol::ProfitPerHour,
                                                            FaustusSortCol::ProfitPerHour.default_dir(),
                                                        );
                                                        faustus_sort.set(c);
                                                        faustus_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                            }
                                        }
                                        tbody {
                                            if vwin.top_spacer_px > 0 {
                                                BoardSpacerRow { height_px: vwin.top_spacer_px }
                                            }
                                            for (offset, row) in faustus_rows[vwin.start..vwin.end].iter().copied().enumerate() {
                                                {
                                                    let row_idx = vwin.start + offset;
                                                    let total_len = faustus_rows.len();
                                                    let row_id = row.id.clone();
                                                    let row_id_key = row.id.clone();
                                                    let is_open = selected_id().as_deref() == Some(row.id.as_str());
                                                    let is_muted = is_faustus_hidden_by_default(row);
                                                    let pair_cue = if row.kind == FaustusKind::Cross {
                                                        format!("{} → {}", row.buy_currency.unit(), row.sell_currency.unit())
                                                    } else {
                                                        row.buy_currency.unit().to_owned()
                                                    };
                                                    let sp_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "spread"));
                                                    let held_tint = diff_snap.tint_class(&view_key, &figure_key(&row.id, "held"));
                                                    let cap_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "cap"));
                                                    let pass_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "pass"));
                                                    let p10k_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "p10k"));
                                                    let pph_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "pph"));
                                                    let held_cls = if cur_f_sort == FaustusSortCol::Held {
                                                        "nums text-right text-sm text-muted"
                                                    } else {
                                                        "board-detail nums text-right text-sm text-muted"
                                                    };
                                                    let cap_cls = if cur_f_sort == FaustusSortCol::Capital {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    };
                                                    let pass_cls = if cur_f_sort == FaustusSortCol::Pass {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    };
                                                    let p10k_cls = if cur_f_sort == FaustusSortCol::Gold {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    };
                                                    rsx! {
                                                        tr {
                                                            id: "invest-faustus-row-{row_idx}",
                                                            key: "{row.id}",
                                                            tabindex: "0",
                                                            aria_rowindex: (row_idx + 2).to_string(),
                                                            aria_current: is_open.then_some("true"),
                                                            "data-lit": is_open.to_string(),
                                                            "data-muted": is_muted.to_string(),
                                                            onclick: move |_| {
                                                                if selected_id.peek().as_deref() == Some(row_id.as_str()) {
                                                                    selected_id.set(None);
                                                                } else {
                                                                    selected_id.set(Some(row_id.clone()));
                                                                }
                                                            },
                                                            onkeydown: move |ev| match vboard.handle_row_keydown(
                                                                &ev,
                                                                row_idx,
                                                                total_len,
                                                                "invest-faustus-row",
                                                            ) {
                                                                Some(BoardRowAction::Activate) => {
                                                                    if selected_id.peek().as_deref() == Some(row_id_key.as_str()) {
                                                                        selected_id.set(None);
                                                                    } else {
                                                                        selected_id.set(Some(row_id_key.clone()));
                                                                    }
                                                                }
                                                                Some(BoardRowAction::Close) => selected_id.set(None),
                                                                None => {}
                                                            },
                                                            td { class: "max-w-[320px]",
                                                                div { class: "flex items-center gap-2 min-w-0",
                                                                    if let Some(slot_num) = row.slot_index {
                                                                        span {
                                                                            class: "tag-count tag-count-accent nums shrink-0",
                                                                            title: "Allocated Faustus slot {slot_num}",
                                                                            "#{slot_num}"
                                                                        }
                                                                    } else if let Some(&pinned_slot) = pinned_slot_by_market
                                                                        .get(&row.buy_market_id)
                                                                        .or_else(|| pinned_slot_by_market.get(&row.sell_market_id))
                                                                    {
                                                                        span {
                                                                            class: "tag-count nums shrink-0",
                                                                            title: "Active order pinned in Faustus Slot #{pinned_slot}",
                                                                            "S{pinned_slot}"
                                                                        }
                                                                    }
                                                                    ItemLabel {
                                                                        name: row.item.clone(),
                                                                        icon: row.item_icon.clone(),
                                                                        client: client.clone(),
                                                                    }
                                                                    span { class: "shrink-0 text-xs text-muted",
                                                                        "{pair_cue}"
                                                                    }
                                                                    if row.sell_trap {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            Tip {
                                                                                label: "Sell trap".to_owned(),
                                                                                detail: sell_trap_tooltip(row.velocity),
                                                                                focusable: first_trap_idx == Some(row_idx),
                                                                            }
                                                                        }
                                                                    }
                                                                    if row.gold_capped_out {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            Tip {
                                                                                label: "Gold".to_owned(),
                                                                                detail: "Exceeds active gold budget.".to_owned(),
                                                                                focusable: first_gold_idx == Some(row_idx),
                                                                            }
                                                                        }
                                                                    } else if row.unexecutable {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            Tip {
                                                                                label: "Ratio".to_owned(),
                                                                                detail: "No integer Faustus ratio keeps positive spread.".to_owned(),
                                                                                focusable: first_ratio_idx == Some(row_idx),
                                                                            }
                                                                        }
                                                                    } else if row.thin {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            "Thin"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td { class: "text-right",
                                                                SignedPercent { ratio: row.spread, change_gen: sp_gen, muted: is_muted }
                                                            }
                                                            td { class: "{held_cls}",
                                                                span { class: "{held_tint}", "{row.held}/{row.hours}h" }
                                                            }
                                                            td { class: "{cap_cls}",
                                                                if let Some(cap) = row.capital_div {
                                                                    PriceFigure { value: cap, unit: "div".to_owned(), change_gen: cap_gen, muted: is_muted }
                                                                } else {
                                                                    span { class: "nums text-sm text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "{pass_cls}",
                                                                if let Some(m) = row.pass_profit_div {
                                                                    SignedFigure { value: m, unit: "div".to_owned(), change_gen: pass_gen, muted: is_muted }
                                                                } else {
                                                                    span { class: "nums text-sm text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "{p10k_cls}",
                                                                if let Some(p10k) = row.gold.profit_per_10k_gold {
                                                                    SignedFigure { value: p10k, unit: "div".to_owned(), change_gen: p10k_gen, muted: is_muted }
                                                                } else {
                                                                    span { class: "nums text-sm text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "text-right",
                                                                if let Some(pph) = row.est_profit_per_hour_div {
                                                                    SignedFigure { value: pph, unit: "div/h".to_owned(), change_gen: pph_gen, muted: is_muted }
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
                                },
                                InvestTab::BuyNow => rsx! {
                                    table {
                                        class: "board",
                                        aria_rowcount: (buy_now_rows.len() + 1).to_string(),
                                        thead {
                                            tr {
                                                SortableColHead {
                                                    label: "Item".to_owned(),
                                                    active: cur_bn_sort == BuyNowSortCol::Item,
                                                    sort_dir: cur_bn_dir,
                                                    align_right: false,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *buy_now_sort.peek(),
                                                            *buy_now_dir.peek(),
                                                            BuyNowSortCol::Item,
                                                            BuyNowSortCol::Item.default_dir(),
                                                        );
                                                        buy_now_sort.set(c);
                                                        buy_now_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Signal".to_owned(),
                                                    active: cur_bn_sort == BuyNowSortCol::Signal,
                                                    sort_dir: cur_bn_dir,
                                                    align_right: false,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *buy_now_sort.peek(),
                                                            *buy_now_dir.peek(),
                                                            BuyNowSortCol::Signal,
                                                            BuyNowSortCol::Signal.default_dir(),
                                                        );
                                                        buy_now_sort.set(c);
                                                        buy_now_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Entry".to_owned(),
                                                    active: cur_bn_sort == BuyNowSortCol::Entry,
                                                    sort_dir: cur_bn_dir,
                                                    detail_col: cur_bn_sort != BuyNowSortCol::Entry,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *buy_now_sort.peek(),
                                                            *buy_now_dir.peek(),
                                                            BuyNowSortCol::Entry,
                                                            BuyNowSortCol::Entry.default_dir(),
                                                        );
                                                        buy_now_sort.set(c);
                                                        buy_now_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                th { scope: "col", class: "board-detail text-right", "Target" }
                                                th { scope: "col", class: "board-detail text-right", "Horizon" }
                                                SortableColHead {
                                                    label: "Upside".to_owned(),
                                                    active: cur_bn_sort == BuyNowSortCol::Upside,
                                                    sort_dir: cur_bn_dir,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *buy_now_sort.peek(),
                                                            *buy_now_dir.peek(),
                                                            BuyNowSortCol::Upside,
                                                            BuyNowSortCol::Upside.default_dir(),
                                                        );
                                                        buy_now_sort.set(c);
                                                        buy_now_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Est. Profit".to_owned(),
                                                    active: cur_bn_sort == BuyNowSortCol::EstProfit,
                                                    sort_dir: cur_bn_dir,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *buy_now_sort.peek(),
                                                            *buy_now_dir.peek(),
                                                            BuyNowSortCol::EstProfit,
                                                            BuyNowSortCol::EstProfit.default_dir(),
                                                        );
                                                        buy_now_sort.set(c);
                                                        buy_now_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                            }
                                        }
                                        tbody {
                                            if vwin.top_spacer_px > 0 {
                                                BoardSpacerRow { height_px: vwin.top_spacer_px }
                                            }
                                            for (offset, row) in buy_now_rows[vwin.start..vwin.end].iter().copied().enumerate() {
                                                {
                                                    let row_idx = vwin.start + offset;
                                                    let total_len = buy_now_rows.len();
                                                    let row_id = row.id.clone();
                                                    let row_id_key = row.id.clone();
                                                    let is_open = selected_id().as_deref() == Some(row.id.as_str());
                                                    let tone = buy_now_kind_tone(row.kind, row.risky);
                                                    let entry_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "entry"));
                                                    let up_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "upside"));
                                                    let prof_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "profit"));
                                                    let entry_cls = if cur_bn_sort == BuyNowSortCol::Entry {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    };
                                                    rsx! {
                                                        tr {
                                                            id: "invest-buynow-row-{row_idx}",
                                                            key: "{row.id}",
                                                            tabindex: "0",
                                                            aria_rowindex: (row_idx + 2).to_string(),
                                                            aria_current: is_open.then_some("true"),
                                                            "data-lit": is_open.to_string(),
                                                            "data-muted": row.risky.to_string(),
                                                            onclick: move |_| {
                                                                if selected_id.peek().as_deref() == Some(row_id.as_str()) {
                                                                    selected_id.set(None);
                                                                } else {
                                                                    selected_id.set(Some(row_id.clone()));
                                                                }
                                                            },
                                                            onkeydown: move |ev| match vboard.handle_row_keydown(
                                                                &ev,
                                                                row_idx,
                                                                total_len,
                                                                "invest-buynow-row",
                                                            ) {
                                                                Some(BoardRowAction::Activate) => {
                                                                    if selected_id.peek().as_deref() == Some(row_id_key.as_str()) {
                                                                        selected_id.set(None);
                                                                    } else {
                                                                        selected_id.set(Some(row_id_key.clone()));
                                                                    }
                                                                }
                                                                Some(BoardRowAction::Close) => selected_id.set(None),
                                                                None => {}
                                                            },
                                                            td { class: "max-w-[300px]",
                                                                div { class: "flex items-center gap-2 min-w-0",
                                                                    ItemLabel {
                                                                        name: row.market.item.clone(),
                                                                        icon: row.market.item_icon.clone(),
                                                                        client: client.clone(),
                                                                    }
                                                                    span { class: "shrink-0 text-xs text-muted",
                                                                        "{row.price_unit}"
                                                                    }
                                                                }
                                                            }
                                                            td {
                                                                div { class: "flex items-center gap-2",
                                                                    span { class: "inline-flex items-center gap-1 text-xs font-medium {tone}",
                                                                        Glyph { kind: buy_now_kind_glyph(row.kind), size: 12 }
                                                                        "{row.kind.label()}"
                                                                    }
                                                                    if row.risky {
                                                                        span { class: "tag tag-warn",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            "Downtrend"
                                                                        }
                                                                    } else {
                                                                        span { class: "nums text-xs text-muted",
                                                                            "{row.signal_note}"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td { class: "{entry_cls}",
                                                                PriceFigure {
                                                                    value: row.entry_price,
                                                                    unit: row.price_unit.clone(),
                                                                    change_gen: entry_gen,
                                                                    muted: row.risky,
                                                                }
                                                            }
                                                            td { class: "board-detail text-right",
                                                                if let Some(target) = row.target_price {
                                                                    PriceFigure {
                                                                        value: target,
                                                                        unit: row.price_unit.clone(),
                                                                        muted: row.risky,
                                                                    }
                                                                } else {
                                                                    span { class: "nums text-sm text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "board-detail nums text-right text-sm text-muted",
                                                                "{row.horizon}"
                                                            }
                                                            td { class: "text-right",
                                                                if let Some(up) = row.upside_pct {
                                                                    SignedPercent { ratio: up, change_gen: up_gen, muted: row.risky }
                                                                } else {
                                                                    span { class: "inline-flex items-center justify-end gap-1",
                                                                        SignedPercent { ratio: row.move_pct, change_gen: up_gen, muted: row.risky }
                                                                        span { class: "text-xs text-muted", "7d" }
                                                                    }
                                                                }
                                                            }
                                                            td { class: "text-right",
                                                                if let Some(prof) = row.est_profit_div {
                                                                    SignedFigure {
                                                                        value: prof,
                                                                        unit: "div".to_owned(),
                                                                        change_gen: prof_gen,
                                                                        muted: row.risky,
                                                                    }
                                                                } else {
                                                                    span { class: "nums text-xs text-muted",
                                                                        "{format_amount(row.liquidity_div)} div/24h"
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
                                },
                                InvestTab::Instant => rsx! {
                                    table {
                                        class: "board",
                                        aria_rowcount: (instant_rows.len() + 1).to_string(),
                                        thead {
                                            tr {
                                                SortableColHead {
                                                    label: "Play".to_owned(),
                                                    active: cur_in_sort == InstantSortCol::Play,
                                                    sort_dir: cur_in_dir,
                                                    align_right: false,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *instant_sort.peek(),
                                                            *instant_dir.peek(),
                                                            InstantSortCol::Play,
                                                            InstantSortCol::Play.default_dir(),
                                                        );
                                                        instant_sort.set(c);
                                                        instant_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Capital".to_owned(),
                                                    active: cur_in_sort == InstantSortCol::Capital,
                                                    sort_dir: cur_in_dir,
                                                    detail_col: cur_in_sort != InstantSortCol::Capital,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *instant_sort.peek(),
                                                            *instant_dir.peek(),
                                                            InstantSortCol::Capital,
                                                            InstantSortCol::Capital.default_dir(),
                                                        );
                                                        instant_sort.set(c);
                                                        instant_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "ROI".to_owned(),
                                                    active: cur_in_sort == InstantSortCol::Roi,
                                                    sort_dir: cur_in_dir,
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *instant_sort.peek(),
                                                            *instant_dir.peek(),
                                                            InstantSortCol::Roi,
                                                            InstantSortCol::Roi.default_dir(),
                                                        );
                                                        instant_sort.set(c);
                                                        instant_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Profit / 10k Gold".to_owned(),
                                                    active: cur_in_sort == InstantSortCol::Gold,
                                                    sort_dir: cur_in_dir,
                                                    detail_col: cur_in_sort != InstantSortCol::Gold,
                                                    tip: market_jargon_tip("Profit / 10k Gold").map(str::to_owned),
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *instant_sort.peek(),
                                                            *instant_dir.peek(),
                                                            InstantSortCol::Gold,
                                                            InstantSortCol::Gold.default_dir(),
                                                        );
                                                        instant_sort.set(c);
                                                        instant_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                                SortableColHead {
                                                    label: "Pass Profit".to_owned(),
                                                    active: cur_in_sort == InstantSortCol::PassProfit,
                                                    sort_dir: cur_in_dir,
                                                    tip: market_jargon_tip("Pass Profit").map(str::to_owned),
                                                    onclick: move |()| {
                                                        let (c, d) = next_sort_state(
                                                            *instant_sort.peek(),
                                                            *instant_dir.peek(),
                                                            InstantSortCol::PassProfit,
                                                            InstantSortCol::PassProfit.default_dir(),
                                                        );
                                                        instant_sort.set(c);
                                                        instant_dir.set(d);
                                                        vboard.reset();
                                                    },
                                                }
                                            }
                                        }
                                        tbody {
                                            if vwin.top_spacer_px > 0 {
                                                BoardSpacerRow { height_px: vwin.top_spacer_px }
                                            }
                                            for (offset, row) in instant_rows[vwin.start..vwin.end].iter().copied().enumerate() {
                                                {
                                                    let row_idx = vwin.start + offset;
                                                    let total_len = instant_rows.len();
                                                    let row_id = row.id.clone();
                                                    let row_id_key = row.id.clone();
                                                    let is_open = selected_id().as_deref() == Some(row.id.as_str());
                                                    let kind_glyph = match row.kind {
                                                        InstantKind::Loop => GlyphKind::Loop,
                                                        InstantKind::Craft => GlyphKind::Anvil,
                                                        InstantKind::Unknown => GlyphKind::Chain,
                                                    };
                                                    let kind_tone = match row.kind {
                                                        InstantKind::Loop => "text-buy",
                                                        InstantKind::Craft => "text-sell",
                                                        InstantKind::Unknown => "text-label",
                                                    };
                                                    let cap_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "cap"));
                                                    let roi_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "roi"));
                                                    let p10k_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "p10k"));
                                                    let prof_gen = diff_snap.gen_for(&view_key, &figure_key(&row.id, "profit"));
                                                    let cap_cls = if cur_in_sort == InstantSortCol::Capital {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    };
                                                    let p10k_cls = if cur_in_sort == InstantSortCol::Gold {
                                                        "text-right"
                                                    } else {
                                                        "board-detail text-right"
                                                    };
                                                    rsx! {
                                                        tr {
                                                            id: "invest-instant-row-{row_idx}",
                                                            key: "{row.id}",
                                                            tabindex: "0",
                                                            aria_rowindex: (row_idx + 2).to_string(),
                                                            aria_current: is_open.then_some("true"),
                                                            "data-lit": is_open.to_string(),
                                                            "data-muted": row.thin.to_string(),
                                                            onclick: move |_| {
                                                                if selected_id.peek().as_deref() == Some(row_id.as_str()) {
                                                                    selected_id.set(None);
                                                                } else {
                                                                    selected_id.set(Some(row_id.clone()));
                                                                }
                                                            },
                                                            onkeydown: move |ev| match vboard.handle_row_keydown(
                                                                &ev,
                                                                row_idx,
                                                                total_len,
                                                                "invest-instant-row",
                                                            ) {
                                                                Some(BoardRowAction::Activate) => {
                                                                    if selected_id.peek().as_deref() == Some(row_id_key.as_str()) {
                                                                        selected_id.set(None);
                                                                    } else {
                                                                        selected_id.set(Some(row_id_key.clone()));
                                                                    }
                                                                }
                                                                Some(BoardRowAction::Close) => selected_id.set(None),
                                                                None => {}
                                                            },
                                                            td { class: "max-w-[380px]",
                                                                div { class: "flex items-center gap-2 min-w-0",
                                                                    span { class: "inline-flex shrink-0 items-center gap-1 text-xs font-medium {kind_tone}",
                                                                        Glyph { kind: kind_glyph, size: 12 }
                                                                        "{row.kind.label()}"
                                                                    }
                                                                    span { class: "truncate text-sm text-body", "{row.label}" }
                                                                    if row.thin {
                                                                        span { class: "tag tag-warn shrink-0",
                                                                            Glyph { kind: GlyphKind::Warn, size: 11 }
                                                                            "Thin"
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            td { class: "{cap_cls}",
                                                                PriceFigure {
                                                                    value: row.capital_div,
                                                                    unit: "div".to_owned(),
                                                                    change_gen: cap_gen,
                                                                    muted: row.thin,
                                                                }
                                                            }
                                                            td { class: "text-right",
                                                                SignedPercent {
                                                                    ratio: row.roi_pct,
                                                                    change_gen: roi_gen,
                                                                    muted: row.thin,
                                                                }
                                                            }
                                                            td { class: "{p10k_cls}",
                                                                if let Some(p10k) = row.gold.profit_per_10k_gold {
                                                                    SignedFigure {
                                                                        value: p10k,
                                                                        unit: "div".to_owned(),
                                                                        change_gen: p10k_gen,
                                                                        muted: row.thin,
                                                                    }
                                                                } else {
                                                                    span { class: "nums text-sm text-faint", "—" }
                                                                }
                                                            }
                                                            td { class: "text-right",
                                                                SignedFigure {
                                                                    value: row.pass_profit_div,
                                                                    unit: "div".to_owned(),
                                                                    change_gen: prof_gen,
                                                                    muted: row.thin,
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
                                },
                                InvestTab::Orders | InvestTab::Positions => rsx! {},
                            }
                        }
                    }
                }
            }

            // Docked `Do this` detail pane (retained across parent-initiated closures)
            if let Some((pane, pane_phase)) = present_pane {
                match pane {
                    InvestOpenPane::Faustus(play) => rsx! {
                        FaustusDetailPane {
                            play: *play,
                            game,
                            league: league.clone(),
                            has_budget: has_budget_or_gold,
                            phase: Some(pane_phase),
                            on_open_order: move |ord_id| {
                                tab.set(InvestTab::Orders);
                                tab_swapped.set(true);
                                orders_filter.set(OrdersFilter::All);
                                search.clear();
                                selected_id.set(None);
                                selected_pos_id.set(None);
                                selected_history_id.set(None);
                                selected_order_id.set(Some(ord_id));
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(InvestTab::Orders);
                                }
                            },
                            on_open_orders_tab: move |()| {
                                tab.set(InvestTab::Orders);
                                tab_swapped.set(true);
                                orders_filter.set(OrdersFilter::All);
                                selected_id.set(None);
                                selected_pos_id.set(None);
                                selected_history_id.set(None);
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(InvestTab::Orders);
                                }
                            },
                            on_navigate,
                            on_close: move |()| selected_id.set(None),
                        }
                    },
                    InvestOpenPane::BuyNow(play) => rsx! {
                        BuyNowDetailPane {
                            play: *play,
                            game,
                            league: league.clone(),
                            divine_worth,
                            unit_rates: positions_unit_rates.clone(),
                            phase: Some(pane_phase),
                            on_open_position: move |pos_id| {
                                tab.set(InvestTab::Positions);
                                tab_swapped.set(true);
                                positions_filter.set(PositionsFilter::Open);
                                search.clear();
                                selected_id.set(None);
                                selected_pos_id.set(Some(pos_id));
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(InvestTab::Positions);
                                }
                            },
                            on_navigate,
                            on_close: move |()| selected_id.set(None),
                        }
                    },
                    InvestOpenPane::Instant(play) => rsx! {
                        InstantDetailPane {
                            play: *play,
                            base_unit: base_unit.clone(),
                            divine_rate,
                            phase: Some(pane_phase),
                            on_navigate,
                            on_close: move |()| selected_id.set(None),
                        }
                    },
                    InvestOpenPane::Order(ord, eval) => rsx! {
                        OrderDetailPane {
                            eval,
                            order: *ord,
                            divine_worth,
                            phase: Some(pane_phase),
                            on_navigate,
                            on_moved_to_position: move |pos_id| {
                                selected_order_id.set(None);
                                tab.set(InvestTab::Positions);
                                tab_swapped.set(true);
                                positions_filter.set(PositionsFilter::Open);
                                search.clear();
                                selected_pos_id.set(Some(pos_id));
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(InvestTab::Positions);
                                }
                            },
                            on_removed: move |removed| {
                                selected_order_id.set(None);
                                schedule_order_undo_clear(deleted_order_undo, order_undo_timer, removed);
                            },
                            on_close_pane: move |()| selected_order_id.set(None),
                        }
                    },
                    InvestOpenPane::History(hist) => rsx! {
                        OrderHistoryDetailPane {
                            entry: *hist,
                            divine_worth,
                            phase: Some(pane_phase),
                            on_navigate,
                            on_pinned_order: move |new_id| {
                                selected_history_id.set(None);
                                search.clear();
                                orders_filter.set(OrdersFilter::All);
                                selected_order_id.set(Some(new_id));
                                vboard.reset();
                            },
                            on_removed: move |()| selected_history_id.set(None),
                            on_close_pane: move |()| selected_history_id.set(None),
                        }
                    },
                    InvestOpenPane::Position(pos, mtm) => rsx! {
                        PositionDetailPane {
                            mtm,
                            position: *pos,
                            divine_worth,
                            phase: Some(pane_phase),
                            on_navigate,
                            on_listed_order: move |ord_id| {
                                selected_pos_id.set(None);
                                tab.set(InvestTab::Orders);
                                tab_swapped.set(true);
                                orders_filter.set(OrdersFilter::All);
                                search.set(String::new());
                                selected_history_id.set(None);
                                selected_order_id.set(Some(ord_id));
                                vboard.reset();
                                if let Some(cb) = on_tab_change {
                                    cb.call(InvestTab::Orders);
                                }
                            },
                            on_removed: move |removed| {
                                selected_pos_id.set(None);
                                schedule_undo_clear(
                                    deleted_undo,
                                    undo_timer,
                                    DeletedPositionUndo::Single(Box::new(removed)),
                                );
                            },
                            on_close_pane: move |()| selected_pos_id.set(None),
                        }
                    },
                }
            }
        }
    }
}

#[component]
fn SlotPlanStrip(
    plan: FaustusSlotPlan,
    can_pin_plan: bool,
    dimmed: bool,
    on_pin_plan: EventHandler<()>,
    on_clear: EventHandler<()>,
) -> Element {
    let dim_cls = if dimmed { "refetch-dim" } else { "" };
    rsx! {
        div { class: "refetch-dim-wrap overflow-hidden flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-well border border-bronze/50 bg-sunken px-4 py-2.5 {dim_cls}",
            div { class: "flex flex-wrap items-center gap-6",
                div { class: "flex flex-col",
                    span { class: "label-sc", "Slot Plan" }
                    span { class: "nums text-sm font-medium text-value",
                        "{plan.slots_filled} / {plan.slots_requested} slots"
                    }
                }
                div { class: "flex flex-col",
                    span { class: "label-sc", "Deployed" }
                    PriceFigure {
                        value: plan.total_capital_div,
                        unit: "div".to_owned(),
                        size: FigureSize::Cell,
                    }
                }
                div { class: "flex flex-col",
                    span { class: "label-sc", "Est. / hr" }
                    SignedFigure {
                        value: plan.total_est_profit_per_hour_div,
                        unit: "div/h".to_owned(),
                        size: FigureSize::Cell,
                    }
                }
                div { class: "flex flex-col",
                    span { class: "label-sc", "Pass" }
                    SignedFigure {
                        value: plan.total_pass_profit_div,
                        unit: "div".to_owned(),
                        size: FigureSize::Cell,
                    }
                }
                if let Some(g) = plan.total_gold {
                    div { class: "flex flex-col",
                        span { class: "label-sc", "Gold" }
                        span { class: "nums text-sm text-body", "{format_int(g)} g" }
                    }
                }
            }
            div { class: "flex items-center gap-2",
                if can_pin_plan {
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm",
                        title: "Pin all allocated Buy legs into open Faustus slots",
                        onclick: move |_| on_pin_plan.call(()),
                        Glyph { kind: GlyphKind::Spread, size: 12 }
                        span { "Pin plan" }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn-ghost btn-sm",
                    onclick: move |_| on_clear.call(()),
                    "Clear plan"
                }
            }
        }
    }
}

#[component]
fn FaustusDetailPane(
    play: FaustusPlay,
    game: Game,
    league: Option<String>,
    has_budget: bool,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_open_order: EventHandler<u64>,
    on_open_orders_tab: EventHandler<()>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_close: EventHandler<()>,
) -> Element {
    let mut stats = Vec::new();
    if let Some(pph) = play.est_profit_per_hour_div {
        stats.push(stat_signed("Est. Profit / hr", pph, "div/h"));
    } else if let Some(pass) = play.pass_profit_div {
        stats.push(stat_signed("Pass Profit", pass, "div"));
    }
    if let Some(cap) = play.capital_div {
        stats.push(stat_plain("Capital", format!("{} div", format_amount(cap))));
    }
    if let Some(pass) = play.pass_profit_div
        && play.est_profit_per_hour_div.is_some()
    {
        stats.push(stat_signed("Pass", pass, "div"));
    }
    if let Some(g) = play.gold.gold {
        stats.push(stat_plain("Gold", format!("{} g", format_int(g))));
    }
    stats.push(stat_plain(
        "Held 24h",
        format!("{}/{}h", play.held, play.hours),
    ));

    let size_state = use_faustus_sizer(&play.id);
    let (custom_size, _) = size_state.parsed();
    let ratio_section = invest_faustus_ratios(&play, has_budget, custom_size);
    let solved_buy_pair = ratio_section
        .as_ref()
        .and_then(|d| d.leg_pair(FaustusLegSide::Buy));
    let solved_sell_pair = ratio_section
        .as_ref()
        .and_then(|d| d.leg_pair(FaustusLegSide::Sell));
    let pin_draft = league
        .as_deref()
        .map(|lg| OrderDraft::from_faustus(game, lg, &play, solved_buy_pair, solved_sell_pair));
    let title = if let Some(slot_num) = play.slot_index {
        format!("#{slot_num} · {}", play.item)
    } else {
        play.item.clone()
    };

    rsx! {
        DetailPane {
            title,
            swap_key: Some(play.id.clone()),
            phase,
            stats,
            onclose: on_close,
            if let Some(data) = ratio_section {
                {
                    let sizer = size_state.sizer_for(
                        "invest-faustus",
                        &data,
                        play.buy_currency.unit(),
                    );
                    let ratio_muted = play.thin || play.far || data.unexecutable;
                    rsx! {
                        FaustusRatioSection {
                            data,
                            muted: ratio_muted,
                            sizer: Some(sizer),
                            pin_draft: pin_draft.clone(),
                            on_open_order: Some(on_open_order),
                            on_open_orders_tab: Some(on_open_orders_tab),
                        }
                    }
                }
            } else if let Some(draft) = pin_draft {
                PinOrderAction {
                    draft,
                    on_open_order: Some(on_open_order),
                    on_open_orders_tab: Some(on_open_orders_tab),
                }
            }
            if let Some(vel) = play.velocity {
                VelocityDetailSection {
                    velocity: vel,
                    est_profit_per_hour: play.est_profit_per_hour_div,
                    unit: "div".to_owned(),
                    muted: play.thin,
                    bid_ask_wall_ratio: play.bid_ask_wall_ratio,
                }
            }
            div { class: "space-y-1.5 border-t border-line pt-3",
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Entry minimum" }
                    span { class: "nums text-body", "{format_amount(play.entry_div)} div" }
                }
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Liquidity cap" }
                    span { class: "nums text-body", "{format_amount(play.liquidity_cap_div)} div" }
                }
                if let Some(daily) = play.daily_div {
                    div { class: "flex items-center justify-between text-xs",
                        span { class: "text-muted", "Est. daily" }
                        SignedFigure { value: daily, unit: "div".to_owned(), size: FigureSize::Cell }
                    }
                }
            }
            MarketCrossLinks {
                market_id: play.buy_market_id,
                game,
                current_tool: ToolId::Invest,
                on_navigate,
            }
            if play.sell_market_id != play.buy_market_id {
                div { class: "flex flex-wrap gap-2",
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: move |_| on_navigate.call(MarketNavTarget {
                            tool: ToolId::Exchange,
                            market_id: Some(play.sell_market_id),
                        }),
                        span { "Sell market chart" }
                        Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                    }
                }
            }
        }
    }
}

#[component]
fn BuyNowDetailPane(
    play: BuyNowPlay,
    game: Game,
    league: Option<String>,
    divine_worth: Option<DivineWorth>,
    unit_rates: HashMap<String, f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_open_position: EventHandler<u64>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_close: EventHandler<()>,
) -> Element {
    let mut stats = Vec::new();
    if let Some(prof) = play.est_profit_div {
        stats.push(stat_signed("Est. Profit", prof, "div"));
    } else {
        stats.push(stat_plain("7d Move", format_signed_percent(play.move_pct)));
    }
    stats.push(stat_plain(
        "Entry",
        format!("{} {}", format_amount(play.entry_price), play.price_unit),
    ));
    if let Some(target) = play.target_price {
        stats.push(stat_plain(
            "Target",
            format!("{} {}", format_amount(target), play.price_unit),
        ));
    }
    stats.push(stat_plain("Horizon", play.horizon.clone()));
    stats.push(stat_plain(
        "Sized",
        format!("{} div", format_amount(play.sized_capital_div)),
    ));

    rsx! {
        DetailPane {
            title: play.market.item.clone(),
            swap_key: Some(play.id.clone()),
            phase,
            stats,
            onclose: on_close,
            div { class: "space-y-2 rounded-well border border-line bg-sunken p-3",
                div { class: "flex items-center justify-between text-xs",
                    span { class: "label-sc", "Signal" }
                    span { class: "inline-flex items-center gap-1 font-medium {buy_now_kind_tone(play.kind, play.risky)}",
                        Glyph { kind: buy_now_kind_glyph(play.kind), size: 12 }
                        if let Some(tip) = market_jargon_tip(play.kind.label()) {
                            Tip {
                                label: play.kind.label().to_owned(),
                                detail: tip.to_owned(),
                            }
                        } else {
                            "{play.kind.label()}"
                        }
                    }
                }
                match &play.detail {
                    BuyNowDetail::DailySwing {
                        buy_hour,
                        sell_hour,
                        wait_hours,
                        hist_buy_price,
                        hist_sell_price,
                        won,
                        days,
                    } => {
                        let next_day = if sell_wraps_next_day(*buy_hour, *wait_hours) {
                            " (+1d)"
                        } else {
                            ""
                        };
                        rsx! {
                            div { class: "flex items-center justify-between text-xs",
                                span { class: "text-muted", "Buy window" }
                                span { class: "nums text-buy", "{format_local_hour(*buy_hour)}" }
                            }
                            div { class: "flex items-center justify-between text-xs",
                                span { class: "text-muted", "Sell window" }
                                span { class: "nums text-sell", "{format_local_hour(*sell_hour)}{next_day}" }
                            }
                            div { class: "flex items-center justify-between text-xs",
                                span { class: "text-muted", "Backtest" }
                                span { class: "nums text-body", "{won}/{days} days won" }
                            }
                            div { class: "flex items-center justify-between text-xs",
                                span { class: "text-muted", "Hist. buy → sell" }
                                span { class: "nums text-body",
                                    "{format_amount(*hist_buy_price)} → {format_amount(*hist_sell_price)} {play.price_unit}"
                                }
                            }
                        }
                    }
                    BuyNowDetail::WeeklySwing {
                        buy_day,
                        sell_day,
                        hist_buy_price,
                        hist_sell_price,
                        won,
                        weeks,
                        ..
                    } => rsx! {
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Buy → Sell" }
                            span { class: "nums text-body",
                                "{weekday_short(*buy_day)} → {weekday_short(*sell_day)}"
                            }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Backtest" }
                            span { class: "nums text-body", "{won}/{weeks} weeks won" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Hist. buy → sell" }
                            span { class: "nums text-body",
                                "{format_amount(*hist_buy_price)} → {format_amount(*hist_sell_price)} {play.price_unit}"
                            }
                        }
                    },
                    BuyNowDetail::Dump {
                        vol_ratio,
                        stock_ratio,
                        recent_4h_divines,
                        baseline_trend,
                    } => rsx! {
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Discount vs 7d" }
                            SignedPercent { ratio: play.move_pct }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "4h volume" }
                            span { class: "nums text-body", "{format_amount(*recent_4h_divines)} div ({vol_ratio:.1}×)" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Seller stock" }
                            span { class: "nums text-body", "{stock_ratio:.1}× baseline" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "7d trend" }
                            SignedPercent { ratio: *baseline_trend }
                        }
                    },
                    BuyNowDetail::Dip {
                        vol_ratio,
                        stock_ratio,
                        recent_24h_divines,
                        baseline_trend,
                    } => rsx! {
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Discount vs 6d" }
                            SignedPercent { ratio: play.move_pct }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "24h volume" }
                            span { class: "nums text-body", "{format_amount(*recent_24h_divines)} div ({vol_ratio:.1}×)" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Seller stock" }
                            span { class: "nums text-body", "{stock_ratio:.2}× baseline" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Prior 6d trend" }
                            SignedPercent { ratio: *baseline_trend }
                        }
                    },
                    BuyNowDetail::FxLag {
                        fx_move_pct,
                        fx_window_hours,
                        baseline_div_price,
                        div_iqr,
                        recent_24h_divines,
                        baseline_div_trend,
                    } => rsx! {
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Discount vs 6d peg" }
                            SignedPercent { ratio: play.move_pct }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Divine / {play.price_unit} ({fx_window_hours}h)" }
                            SignedPercent { ratio: *fx_move_pct }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "6d Divine peg" }
                            span { class: "nums text-body", "{format_amount(*baseline_div_price)} div" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Peg stability (IQR)" }
                            span { class: "nums text-body", "{div_iqr * 100.0:.1}%" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "24h volume" }
                            span { class: "nums text-body", "{format_amount(*recent_24h_divines)} div" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Prior 6d trend" }
                            SignedPercent { ratio: *baseline_div_trend }
                        }
                    },
                    BuyNowDetail::Trend {
                        vol_ratio,
                        stock_ratio,
                        recent_24h_divines,
                        move_7d_div_pct,
                    } => rsx! {
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "7d Divine move" }
                            SignedPercent { ratio: *move_7d_div_pct }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "24h volume" }
                            span { class: "nums text-body", "{format_amount(*recent_24h_divines)} div ({vol_ratio:.1}×)" }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Seller stock" }
                            span { class: "nums inline-flex items-center gap-1 text-profit",
                                Glyph { kind: GlyphKind::ArrowDown, size: 11 }
                                "{stock_ratio:.2}× early"
                            }
                        }
                    },
                }
                div { class: "flex items-center justify-between border-t border-line pt-2 text-xs",
                    span { class: "text-muted", "Liquidity cap" }
                    span { class: "nums text-body", "{format_amount(play.liquidity_div)} div" }
                }
            }
            if let Some(lg) = league.as_deref() {
                PinPositionAction {
                    draft: PositionDraft::from_buy_now(game, lg, &play, divine_worth, &unit_rates),
                    on_open_position,
                }
            }
            MarketCrossLinks {
                market_id: play.market.id,
                game,
                current_tool: ToolId::Invest,
                on_navigate,
            }
        }
    }
}

#[component]
fn InstantDetailPane(
    play: InstantPlay,
    base_unit: String,
    divine_rate: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_close: EventHandler<()>,
) -> Element {
    let mut stats = vec![
        stat_signed("Pass Profit", play.pass_profit_div, "div"),
        stat_plain(
            "Capital",
            format!("{} div", format_amount(play.capital_div)),
        ),
        stat_plain("ROI", format_signed_percent(play.roi_pct)),
    ];
    if let Some(g) = play.gold.gold {
        stats.push(stat_plain("Gold", format!("{} g", format_int(g))));
    }
    if let Some(rate) = divine_rate {
        stats.push(stat_plain(
            "Base equiv",
            format!(
                "+{} {base_unit}",
                format_amount(play.pass_profit_div * rate)
            ),
        ));
    }

    rsx! {
        DetailPane {
            title: play.label.clone(),
            swap_key: Some(play.id.clone()),
            phase,
            stats,
            onclose: on_close,
            match &play.detail {
                InstantDetail::Loop {
                    legs,
                    amounts,
                    held,
                    hours,
                    is_new,
                } => rsx! {
                    div { class: "space-y-2 rounded-well border border-line bg-sunken p-3",
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "label-sc", "Steps" }
                            span { class: "nums text-muted",
                                if *is_new {
                                    "New · {held}/{hours}h"
                                } else {
                                    "{held}/{hours}h held"
                                }
                            }
                        }
                        for (idx, leg) in legs.iter().enumerate() {
                            {
                                let give_amt = amounts.get(idx).copied().unwrap_or(0);
                                let recv_amt = amounts.get(idx + 1).copied().unwrap_or(0);
                                rsx! {
                                    div {
                                        key: "{idx}",
                                        class: "flex items-center justify-between gap-2 text-xs",
                                        span { class: "nums text-body",
                                            "{format_int(give_amt)} {leg.from_name}"
                                        }
                                        Glyph { kind: GlyphKind::ArrowRight, size: 11, class: "text-muted".to_owned() }
                                        span { class: "nums font-medium text-value",
                                            "{format_int(recv_amt)} {leg.to_name}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "flex flex-wrap gap-2 pt-1",
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_navigate.call(MarketNavTarget {
                                tool: ToolId::Loops,
                                market_id: None,
                            }),
                            span { "Open Loops" }
                            Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                        }
                    }
                },
                InstantDetail::Craft {
                    from_name,
                    ratio,
                    to_name,
                    out_qty,
                    runs,
                    unit_cost_base,
                    unit_profit_base,
                    aux,
                    steps,
                    buy_market,
                    sell_market,
                    requirements,
                    ..
                } => rsx! {
                    div { class: "space-y-2 rounded-well border border-line bg-sunken p-3",
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "label-sc", "Pass ({format_int(*runs)} runs)" }
                            span { class: "nums text-profit",
                                "+{format_amount(*unit_profit_base)} {base_unit}/run"
                            }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-buy font-medium", "Buy" }
                            span { class: "nums text-value",
                                "{format_int(u64::from(*ratio).saturating_mul(*runs))}× {from_name}"
                            }
                        }
                        for (idx, a) in aux.iter().enumerate() {
                            div {
                                key: "aux-{idx}",
                                class: "flex items-center justify-between text-xs",
                                span { class: "text-muted", "+ Material" }
                                span { class: "nums text-body",
                                    "{format_clean_amount(a.qty * avarum_core::pricing::to_f64_u64(*runs))}× {a.name}"
                                }
                            }
                        }
                        if !steps.is_empty() {
                            div { class: "space-y-1 border-t border-line pt-2",
                                for (idx, st) in steps.iter().enumerate() {
                                    div {
                                        key: "step-{idx}",
                                        class: "text-xs text-muted",
                                        "{idx + 1}. {st.label}"
                                    }
                                }
                            }
                        }
                        div { class: "flex items-center justify-between border-t border-line pt-2 text-xs",
                            span { class: "text-sell font-medium", "Sell" }
                            span { class: "nums text-value",
                                "{format_int(u64::from(*out_qty).saturating_mul(*runs))}× {to_name}"
                            }
                        }
                        div { class: "flex items-center justify-between text-xs",
                            span { class: "text-muted", "Unit cost" }
                            span { class: "nums text-body",
                                "{format_amount(*unit_cost_base)} {base_unit}"
                            }
                        }
                        if !requirements.is_empty() {
                            div { class: "flex flex-wrap gap-1 pt-1",
                                for req in requirements {
                                    span { class: "tag", "{req}" }
                                }
                            }
                        }
                    }
                    if let Some(vel) = play.velocity {
                        VelocityDetailSection {
                            velocity: vel,
                            est_profit_per_hour: None,
                            unit: "div".to_owned(),
                            muted: play.thin,
                        }
                    }
                    div { class: "flex flex-wrap gap-2 pt-1",
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_navigate.call(MarketNavTarget {
                                tool: ToolId::BestCrafts,
                                market_id: None,
                            }),
                            span { "Open Best Crafts" }
                            Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                        }
                        if let Some(mid) = buy_market.as_ref().and_then(|m| m.market_id) {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| on_navigate.call(MarketNavTarget {
                                    tool: ToolId::Exchange,
                                    market_id: Some(mid),
                                }),
                                span { "Buy chart" }
                                Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                            }
                        }
                        if let Some(mid) = sell_market.as_ref().and_then(|m| m.market_id) {
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| on_navigate.call(MarketNavTarget {
                                    tool: ToolId::Exchange,
                                    market_id: Some(mid),
                                }),
                                span { "Sell chart" }
                                Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                            }
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::exchange::ResolvedMarket;
    use avarum_core::invest::FaustusBacking;
    use avarum_core::pricing::{Orientation, PricingCurrency, Side};
    use avarum_core::quotes::GoldCost;

    use super::*;

    fn sample_faustus(
        id: &str,
        item: &str,
        pph: f64,
        thin: bool,
        slot: Option<usize>,
    ) -> FaustusPlay {
        FaustusPlay {
            id: id.to_owned(),
            kind: FaustusKind::Direct,
            item_path: format!("Metadata/Items/{item}"),
            item: item.to_owned(),
            item_icon: None,
            buy_market_id: 1,
            sell_market_id: 1,
            buy_currency: PricingCurrency::Chaos,
            sell_currency: PricingCurrency::Chaos,
            buy_rate: 10.0,
            sell_rate: 12.0,
            spread: 0.20,
            entry_div: 0.1,
            liquidity_cap_div: 20.0,
            effective_cap_div: Some(20.0),
            capital_div: Some(10.0),
            items: Some(100),
            pass_profit_div: Some(2.0),
            daily_div: Some(2.0),
            est_profit_per_hour_div: Some(pph),
            gold: GoldCost::default(),
            velocity: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            held: 18,
            hours: 20,
            far: false,
            thin,
            unexecutable: false,
            gold_capped_out: false,
            slot_index: slot,
            at: 0,
            backing: FaustusBacking::Direct {
                worst: 10.0,
                best: 12.0,
                each: Some(0.01),
                turnover: Some(20.0),
                listed: Some(20.0),
                pricing_name: "Chaos Orb".to_owned(),
            },
        }
    }

    fn sample_buy_now(
        id: &str,
        item: &str,
        kind: BuyNowKind,
        profit: Option<f64>,
        risky: bool,
    ) -> BuyNowPlay {
        BuyNowPlay {
            id: id.to_owned(),
            kind,
            market: ResolvedMarket {
                id: 1,
                ggg_id: "c|item".to_owned(),
                orientation: Orientation {
                    pricing: PricingCurrency::Chaos.path().to_owned(),
                    item: format!("Metadata/Items/{item}"),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Base,
                },
                item: item.to_owned(),
                item_icon: None,
                pricing: "Chaos Orb".to_owned(),
                pricing_icon: None,
            },
            entry_price: 50.0,
            target_price: profit.map(|_| 60.0),
            price_unit: "c".to_owned(),
            upside_pct: profit.map(|_| 0.20),
            move_pct: 0.15,
            liquidity_div: 25.0,
            sized_capital_div: 10.0,
            est_profit_div: profit,
            horizon: "6h".to_owned(),
            signal_note: "6/7 wins".to_owned(),
            risky,
            hour: 0,
            detail: BuyNowDetail::Trend {
                vol_ratio: 1.5,
                stock_ratio: 0.8,
                recent_24h_divines: 25.0,
                move_7d_div_pct: 0.15,
            },
        }
    }

    fn sample_instant(
        id: &str,
        label: &str,
        kind: InstantKind,
        profit: f64,
        thin: bool,
    ) -> InstantPlay {
        InstantPlay {
            id: id.to_owned(),
            kind,
            label: label.to_owned(),
            steps_count: 2,
            entry_div: 0.1,
            capital_div: 5.0,
            pass_profit_div: profit,
            roi_pct: profit / 5.0,
            gold: GoldCost::default(),
            velocity: None,
            thin,
            detail: InstantDetail::Loop {
                legs: Vec::new(),
                amounts: Vec::new(),
                held: 10,
                hours: 10,
                is_new: false,
            },
        }
    }

    #[test]
    fn parse_gold_input_handles_shorthand_and_rejects_invalid() {
        assert_eq!(parse_gold_input("").unwrap(), None);
        assert_eq!(parse_gold_input("   ").unwrap(), None);
        assert_eq!(parse_gold_input("150,000").unwrap(), Some(150_000));
        assert_eq!(parse_gold_input("1,500").unwrap(), Some(1_500));
        assert_eq!(parse_gold_input("150k").unwrap(), Some(150_000));
        assert_eq!(parse_gold_input("1.15k").unwrap(), Some(1_150));
        assert_eq!(parse_gold_input("2.3k").unwrap(), Some(2_300));
        assert_eq!(parse_gold_input("0.29k").unwrap(), Some(290));
        assert_eq!(parse_gold_input("1.5m").unwrap(), Some(1_500_000));
        assert_eq!(parse_gold_input("2.3m").unwrap(), Some(2_300_000));
        assert_eq!(parse_gold_input("25000g").unwrap(), Some(25_000));
        assert!(parse_gold_input("1,5k").is_err());
        assert!(parse_gold_input("1,5m").is_err());
        assert!(parse_gold_input("1,23").is_err());
        assert!(parse_gold_input("1.1234k").is_err());
        assert!(parse_gold_input("1.9").is_err());
        assert!(parse_gold_input("1.5g").is_err());
        assert!(parse_gold_input("1e5").is_err());
        assert!(parse_gold_input("1e2k").is_err());
        assert!(parse_gold_input("0").is_err());
        assert!(parse_gold_input("-50").is_err());
        assert!(parse_gold_input("abc").is_err());
    }

    #[test]
    fn parse_slots_input_validates_bounds() {
        assert_eq!(parse_slots_input("").unwrap(), None);
        assert_eq!(parse_slots_input("1").unwrap(), Some(1));
        assert_eq!(parse_slots_input("10").unwrap(), Some(10));
        assert!(parse_slots_input("0").is_err());
        assert!(parse_slots_input("11").is_err());
        assert!(parse_slots_input("four").is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn filter_and_sort_helpers_respect_toggles_chips_search_and_slot_pinning() {
        let f_rows = vec![
            sample_faustus("d:1", "Beta", 1.0, false, Some(2)),
            sample_faustus("d:2", "Alpha", 5.0, false, None),
            sample_faustus("d:3", "Gamma", 0.5, false, Some(1)),
            sample_faustus("d:4", "ThinItem", 9.0, true, None),
        ];
        let f_default = filter_and_sort_faustus(
            &f_rows,
            "",
            false,
            FaustusSortCol::ProfitPerHour,
            SortDir::Desc,
        );
        assert_eq!(
            f_default.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["d:3", "d:1", "d:2"]
        );
        let f_with_thin = filter_and_sort_faustus(
            &f_rows,
            "",
            true,
            FaustusSortCol::ProfitPerHour,
            SortDir::Desc,
        );
        assert_eq!(f_with_thin.last().unwrap().id, "d:4");

        let bn_rows = vec![
            sample_buy_now("sw:1", "Scarab", BuyNowKind::Swing, Some(1.5), false),
            sample_buy_now("dump:2", "Fossil", BuyNowKind::Dump, Some(4.0), true),
            sample_buy_now("fxlag:4", "Essence", BuyNowKind::FxLag, Some(2.5), false),
            sample_buy_now("trend:3", "Oil", BuyNowKind::Trend, None, false),
        ];
        let bn_clean = filter_and_sort_buy_now(
            &bn_rows,
            None,
            "",
            false,
            BuyNowSortCol::EstProfit,
            SortDir::Desc,
        );
        assert_eq!(
            bn_clean.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["fxlag:4", "sw:1", "trend:3"]
        );
        let bn_fx = filter_and_sort_buy_now(
            &bn_rows,
            Some(BuyNowKind::FxLag),
            "",
            false,
            BuyNowSortCol::EstProfit,
            SortDir::Desc,
        );
        assert_eq!(bn_fx.len(), 1);
        assert_eq!(bn_fx[0].id, "fxlag:4");
        let bn_risky = filter_and_sort_buy_now(
            &bn_rows,
            Some(BuyNowKind::Dump),
            "fos",
            true,
            BuyNowSortCol::EstProfit,
            SortDir::Desc,
        );
        assert_eq!(bn_risky.len(), 1);
        assert_eq!(bn_risky[0].id, "dump:2");

        let in_rows = vec![
            sample_instant(
                "loop:1",
                "Chaos -> Divine -> Chaos",
                InstantKind::Loop,
                1.0,
                false,
            ),
            sample_instant("craft:2", "Clear -> Sepia", InstantKind::Craft, 3.0, false),
            sample_instant("craft:3", "Thin Craft", InstantKind::Craft, 9.0, true),
        ];
        let in_default = filter_and_sort_instant(
            &in_rows,
            None,
            "",
            false,
            InstantSortCol::PassProfit,
            SortDir::Desc,
        );
        assert_eq!(
            in_default.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["craft:2", "loop:1"]
        );
        let in_craft = filter_and_sort_instant(
            &in_rows,
            Some(InstantKind::Craft),
            "",
            true,
            InstantSortCol::PassProfit,
            SortDir::Desc,
        );
        assert_eq!(
            in_craft.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["craft:2", "craft:3"]
        );

        assert_eq!(parse_min_p10k_input("").unwrap(), None);
        assert_eq!(parse_min_p10k_input("0.25").unwrap(), Some(0.25));
        assert!(parse_min_p10k_input("0").is_err());
        assert!(parse_min_p10k_input("-2").is_err());
        assert!(parse_min_p10k_input("abc").is_err());
    }

    #[test]
    fn currency_filter_toggle_normalization_and_persistence() {
        // PoE 2: Exalted, Chaos, Divine.
        let s1 = toggle_currency_filter(&[], PricingCurrency::Exalted, Game::Poe2);
        assert_eq!(s1, vec![PricingCurrency::Exalted]);
        let s2 = toggle_currency_filter(&s1, PricingCurrency::Divine, Game::Poe2);
        assert_eq!(s2, vec![PricingCurrency::Exalted, PricingCurrency::Divine]);
        // Selecting the final remaining currency collapses back to empty (All).
        let s3 = toggle_currency_filter(&s2, PricingCurrency::Chaos, Game::Poe2);
        assert_eq!(s3, Vec::new());
        // Toggling off an active currency removes it.
        let s4 = toggle_currency_filter(&s2, PricingCurrency::Exalted, Game::Poe2);
        assert_eq!(s4, vec![PricingCurrency::Divine]);

        // PoE 1 drops Exalted and collapses [Chaos, Divine] to empty.
        assert_eq!(
            normalize_currencies_for_game(
                &[PricingCurrency::Exalted, PricingCurrency::Divine],
                Game::Poe1
            ),
            vec![PricingCurrency::Divine]
        );
        assert_eq!(
            normalize_currencies_for_game(&[PricingCurrency::Exalted], Game::Poe1),
            Vec::new()
        );
        assert_eq!(
            normalize_currencies_for_game(
                &[PricingCurrency::Chaos, PricingCurrency::Divine],
                Game::Poe1
            ),
            Vec::new()
        );

        // Sub-mode bit packing preserves show_risky / hide_traps and currencies independently.
        let packed = SUB_MODE_SHOW_RISKY
            | SUB_MODE_HIDE_TRAPS
            | encode_currency_bits(&[PricingCurrency::Exalted, PricingCurrency::Divine]);
        assert_eq!(
            decode_currency_bits(Some(packed), Game::Poe2),
            vec![PricingCurrency::Exalted, PricingCurrency::Divine]
        );
        assert_eq!(
            decode_currency_bits(Some(packed), Game::Poe1),
            vec![PricingCurrency::Divine]
        );
        assert_eq!(decode_currency_bits(None, Game::Poe2), Vec::new());

        // Unknown currencies are ignored by bit encoding and game normalization.
        assert_eq!(encode_currency_bits(&[PricingCurrency::Unknown]), 0);
        assert_eq!(
            normalize_currencies_for_game(
                &[PricingCurrency::Unknown, PricingCurrency::Chaos],
                Game::Poe1
            ),
            vec![PricingCurrency::Chaos]
        );
    }
}

//! Compact reusable Faustus Currency Exchange integer-ratio & trade-sizing
//! ticket for detail panes (`Invest`, `Spreads`, `Conversions`, and `Reforge`).
//!
//! Pairs a single `By Units` / `By Spend` driver input with an aligned 2-row
//! Buy + Sell execution table (`Leg | I Want | I Have | Copy`), exact estimated
//! profit strip, and a single 1-click `Track Trade` button.

use std::time::Duration;

use avarum_core::Realm;
use avarum_core::conversions::{ConversionRow, RerollRow};
use avarum_core::faustus_ratio::{self, RatioPair, RatioSolution};
use avarum_core::invest::{FaustusBacking, FaustusPlay};
use avarum_core::quotes::QuoteInfo;
use avarum_core::spreads::{CrossSpreadRow, SpreadRow};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::format::{format_clean_amount, format_int, format_signed, format_signed_percent};
use crate::notifications::NotificationBus;
use crate::notifications::system::{clipboard_error_alert, ephemeral_info};
use crate::orders::{OrderDraft, OrdersHandle};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::copy_to_clipboard;
use crate::ui::primitives::{
    CopyStateGlyph, FieldErrorBanner, FigureSize, SignedFigure, SignedPercent, Tip,
};

const COPY_FEEDBACK_MS: u64 = 1200;
const MAX_HAVE_AMOUNT: u64 = 1_000_000_000_000;

fn checked_snap_units(base: u64, delta: u64) -> Option<u64> {
    base.checked_add(delta)
        .filter(|&v| v > 0 && v <= MAX_HAVE_AMOUNT)
}

fn checked_snap_pair(
    want_base: u64,
    want_delta: u64,
    have_base: u64,
    have_delta: u64,
) -> Option<(u64, u64)> {
    let want = checked_snap_units(want_base, want_delta)?;
    let have = have_base.checked_add(have_delta).filter(|&v| v > 0)?;
    Some((want, have))
}

fn is_thousands_grouped(s: &str) -> bool {
    let mut parts = s.split(',');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty()
        || first.len() > 3
        || first.starts_with('0')
        || !first.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let mut groups = 0usize;
    for part in parts {
        if part.len() != 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        groups += 1;
    }
    groups >= 1
}

/// Parses an optional whole-number currency-on-hand amount for Faustus ratio sizing.
///
/// Accepts plain integers (`250`) and grouped whole numbers (`1,500`, `1_500`, `1 500`).
/// Empty or whitespace-only input returns `Ok(None)` (revert to default sizing).
pub fn parse_have_amount(raw: &str) -> Result<Option<u64>, String> {
    const ERR: &str = "Amount must be a positive whole number.";
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let compact = trimmed.replace(['_', ' '], "");
    let digits = if compact.contains(',') {
        if !is_thousands_grouped(&compact) {
            return Err(ERR.to_owned());
        }
        compact.replace(',', "")
    } else {
        compact
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ERR.to_owned());
    }
    let val: u64 = digits.parse().map_err(|_| ERR.to_owned())?;
    if val == 0 || val > MAX_HAVE_AMOUNT {
        return Err(ERR.to_owned());
    }
    Ok(Some(val))
}

/// Side orientation of a Faustus Currency Exchange order leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaustusLegSide {
    /// Buying an item with pricing currency (`I Want: item`, `I Have: pricing`).
    Buy,
    /// Selling an item for pricing currency (`I Want: pricing`, `I Have: item`).
    Sell,
}

impl FaustusLegSide {
    const fn label(self) -> &'static str {
        match self {
            Self::Buy => "Buy",
            Self::Sell => "Sell",
        }
    }

    const fn color_cls(self) -> &'static str {
        match self {
            Self::Buy => "text-buy",
            Self::Sell => "text-sell",
        }
    }
}

/// Active driver mode for the unified Faustus trade sizer (`By Units` vs `By Spend`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FaustusSizeMode {
    /// User sizes the trade by how many item units to buy (`I Want` on Buy).
    #[default]
    Units,
    /// User sizes the trade by how much buy currency to spend (`I Have` on Buy).
    Spend,
}

/// Explicit user sizing override passed into Faustus spread ratio builders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaustusCustomSize {
    /// Buy an explicit whole number of item units (`By Units`).
    Units(u64),
    /// Spend up to an explicit whole number of buy currency (`By Spend`).
    Spend(u64),
}

/// Display data for one Faustus order leg (`Want : Have`).
#[derive(Debug, Clone, PartialEq)]
pub struct FaustusLegDisplay {
    /// Buy or Sell side styling (carries both word and semantic colour per Never Alone).
    pub side: FaustusLegSide,
    /// Label for the Faustus "I Want" box.
    pub want_label: String,
    /// Label for the Faustus "I Have" box.
    pub have_label: String,
    /// Unit symbol for the effective unit-price sub-line (`c`, `div`, `ex`, etc.).
    pub price_unit: String,
    /// Smallest clean reduced integer pair (`gcd == 1`, always shown as fallback).
    pub smallest: RatioPair,
    /// Realized unit price (pricing currency per 1 item) of `smallest`.
    pub smallest_unit_price: f64,
    /// Budget- or unit-scaled full order pair, or `None` when over budget / unexecutable.
    pub scaled: Option<RatioPair>,
    /// Realized unit price (pricing currency per 1 item) of `scaled`.
    pub scaled_unit_price: Option<f64>,
    /// Short label rendered inside an unavailable row (`"Over budget"`, `"Too small"`, etc.).
    pub unavailable_label: &'static str,
    /// Optional tooltip detail explaining why this leg's ratio is unavailable.
    pub unavailable_detail: Option<String>,
    /// Leftover `have` units when an exact-stack sell fell back to clean multiples (`bought - scaled.have > 0`).
    pub leftover_have: Option<u64>,
    /// Optional tooltip detail when this leg exceeds market liquidity.
    pub over_liquidity_detail: Option<String>,
}

/// Resolved Faustus ratio section payload ready for [`FaustusRatioSection`].
#[derive(Debug, Clone, PartialEq)]
pub struct FaustusSectionData {
    /// Ordered buy/sell legs to render.
    pub legs: Vec<FaustusLegDisplay>,
    /// Residual net spread or conversion margin after integer rounding.
    pub residual_ratio: Option<f64>,
    /// Estimated round-trip profit in shared native pricing currency (same-currency spreads).
    pub est_profit_native: Option<(f64, String)>,
    /// Estimated round-trip profit normalized to Divine Orbs.
    pub est_profit_div: Option<f64>,
    /// Unused currency when `By Spend` budget exceeded the integer Buy order spend.
    pub unspent_buy_have: Option<u64>,
    /// Optional next-higher clean Buy `(want, have)` pair when `By Units` snapped down on bulk markets.
    pub snap_buy_up: Option<(u64, u64)>,
    /// Optional item unit count that eliminates Sell leftovers or clears a `Too small` minimum.
    pub snap_sell_full_units: Option<u64>,
    /// `true` when no executable integer ratio is available for the active play.
    pub unexecutable: bool,
    /// Context-accurate tooltip detail shown on the `Unexecutable` tag.
    pub unexecutable_detail: String,
    /// Short fallback label when a leg has no executable `Scaled` pair.
    pub unavailable_label: &'static str,
    /// Combined liquidity excess detail (mirrors the first leg with an active liquidity warning).
    pub over_liquidity_detail: Option<String>,
}

impl FaustusSectionData {
    /// Returns the buy leg's currency unit (`c`, `ex`, `div`, etc.), if present.
    pub fn buy_unit(&self) -> Option<&str> {
        self.legs
            .iter()
            .find(|l| l.side == FaustusLegSide::Buy)
            .map(|l| l.have_label.as_str())
    }

    /// Returns the buy leg's scaled `have` quantity, if executable.
    pub fn buy_scaled_have(&self) -> Option<u64> {
        self.legs
            .iter()
            .find(|l| l.side == FaustusLegSide::Buy)
            .and_then(|l| l.scaled)
            .map(|p| p.have)
    }

    /// Returns the buy leg's scaled `want` quantity (items bought), if executable.
    pub fn buy_scaled_want(&self) -> Option<u64> {
        self.legs
            .iter()
            .find(|l| l.side == FaustusLegSide::Buy)
            .and_then(|l| l.scaled)
            .map(|p| p.want)
    }

    /// Returns the active `(want, have)` pair for `side` (scaled when available, else smallest).
    pub fn leg_pair(&self, side: FaustusLegSide) -> Option<(u64, u64)> {
        self.legs
            .iter()
            .find(|l| l.side == side)
            .map(|l| l.scaled.unwrap_or(l.smallest))
            .map(|p| (p.want, p.have))
    }
}

/// Interactive single-driver `By Units` / `By Spend` control mounted at the top of
/// [`FaustusRatioSection`] on `Invest -> Faustus` and `Spreads`.
#[derive(Clone, PartialEq)]
pub struct FaustusTradeSizer {
    /// Stable DOM `id` for the driver input.
    pub input_id: String,
    /// Active sizing mode (`By Units` or `By Spend`).
    pub mode: FaustusSizeMode,
    /// Buy currency symbol (`c`, `ex`, `div`).
    pub buy_unit: String,
    /// Faint placeholder showing the default scaled units or spend.
    pub placeholder: String,
    /// Computed counterpart readout shown beside the input (`"1,500 c"` or `"40 items"`).
    pub counterpart: Option<String>,
    /// Current raw input string.
    pub value: String,
    /// Plain-sentence validation error, if any.
    pub error: Option<String>,
    /// `true` when the user has entered a non-empty override (shows quiet `Reset` action).
    pub is_custom: bool,
    /// Switches between `By Units` and `By Spend` (preserving the active order size when custom).
    pub on_mode_change: EventHandler<FaustusSizeMode>,
    /// Fires on input change with the updated raw string.
    pub on_input: EventHandler<String>,
    /// Fires when resetting back to default sizing.
    pub on_reset: EventHandler<()>,
    /// Applies a 1-click unit count (from a snap chip) in `By Units` mode.
    pub on_set_units: EventHandler<u64>,
    /// Applies a 1-click spend amount (from a spare-currency snap chip) in `By Spend` mode.
    pub on_set_spend: EventHandler<u64>,
}

/// Local per-row state handle returned by [`use_faustus_sizer`] tracking the active
/// `By Units` / `By Spend` sizing mode and raw user input.
#[derive(Clone, Copy)]
pub struct FaustusSizeState {
    mode: Signal<FaustusSizeMode>,
    raw: Signal<String>,
    on_input: EventHandler<String>,
    on_reset: EventHandler<()>,
    on_set_units: EventHandler<u64>,
    on_set_spend: EventHandler<u64>,
}

fn carried_raw_on_mode_switch(
    current_raw: &str,
    next_mode: FaustusSizeMode,
    cur_units: Option<u64>,
    cur_spend: Option<u64>,
) -> Option<String> {
    parse_have_amount(current_raw).ok().flatten()?;
    let carried = match next_mode {
        FaustusSizeMode::Units => cur_units,
        FaustusSizeMode::Spend => cur_spend,
    }
    .filter(|&v| v > 0 && v <= MAX_HAVE_AMOUNT);
    Some(carried.map_or_else(String::new, |v| v.to_string()))
}

impl FaustusSizeState {
    /// Parses the active driver input into `(custom_size, optional_error)`.
    pub fn parsed(&self) -> (Option<FaustusCustomSize>, Option<String>) {
        let mode = (self.mode)();
        match parse_have_amount(&self.raw.read()) {
            Ok(Some(v)) => {
                let sz = match mode {
                    FaustusSizeMode::Units => FaustusCustomSize::Units(v),
                    FaustusSizeMode::Spend => FaustusCustomSize::Spend(v),
                };
                (Some(sz), None)
            }
            Ok(None) => (None, None),
            Err(e) => (None, Some(e)),
        }
    }

    /// Builds a [`FaustusTradeSizer`] bound to `data` for [`FaustusRatioSection`].
    pub fn sizer_for(
        &self,
        id_prefix: &str,
        data: &FaustusSectionData,
        fallback_buy_unit: &str,
    ) -> FaustusTradeSizer {
        let mode = (self.mode)();
        let value = (self.raw)();
        let (_, error) = self.parsed();
        let buy_unit = data.buy_unit().unwrap_or(fallback_buy_unit).to_owned();
        let cur_units = data.buy_scaled_want();
        let cur_spend = data.buy_scaled_have();
        let placeholder = match mode {
            FaustusSizeMode::Units => {
                cur_units.map_or_else(|| "Units".to_owned(), |q| q.to_string())
            }
            FaustusSizeMode::Spend => {
                cur_spend.map_or_else(|| "Budget".to_owned(), |q| q.to_string())
            }
        };
        let counterpart = match mode {
            FaustusSizeMode::Units => cur_spend.map(|h| format!("{} {buy_unit}", format_int(h))),
            FaustusSizeMode::Spend => cur_units.map(|w| format!("{} items", format_int(w))),
        };
        let mut mode_sig = self.mode;
        let mut raw_sig = self.raw;
        let on_mode_change = EventHandler::new(move |next_mode: FaustusSizeMode| {
            if *mode_sig.peek() == next_mode {
                return;
            }
            let next_raw =
                carried_raw_on_mode_switch(&raw_sig.peek(), next_mode, cur_units, cur_spend);
            mode_sig.set(next_mode);
            if let Some(updated) = next_raw {
                raw_sig.set(updated);
            }
        });

        FaustusTradeSizer {
            input_id: format!("{id_prefix}-size-input"),
            mode,
            buy_unit,
            placeholder,
            counterpart,
            value: value.clone(),
            error,
            is_custom: !value.trim().is_empty(),
            on_mode_change,
            on_input: self.on_input,
            on_reset: self.on_reset,
            on_set_units: self.on_set_units,
            on_set_spend: self.on_set_spend,
        }
    }
}

/// Maintains per-row local `By Units` / `By Spend` sizing state for [`FaustusRatioSection`],
/// automatically clearing custom input whenever `row_key` switches to a different market/play.
pub fn use_faustus_sizer(row_key: &str) -> FaustusSizeState {
    let mut mode = use_signal(FaustusSizeMode::default);
    let mut raw = use_signal(String::new);
    let mut last_row_key = use_signal(|| row_key.to_owned());
    let on_input = use_callback(move |next: String| raw.set(next));
    let on_reset = use_callback(move |()| raw.set(String::new()));
    let on_set_units = use_callback(move |units: u64| {
        mode.set(FaustusSizeMode::Units);
        raw.set(units.to_string());
    });
    let on_set_spend = use_callback(move |spend: u64| {
        mode.set(FaustusSizeMode::Spend);
        raw.set(spend.to_string());
    });

    if *last_row_key.peek() != row_key {
        last_row_key.set(row_key.to_owned());
        if !raw.peek().is_empty() {
            raw.set(String::new());
        }
    }

    FaustusSizeState {
        mode,
        raw,
        on_input,
        on_reset,
        on_set_units,
        on_set_spend,
    }
}

fn resolve_spread_executability(
    executable: bool,
    row_unexecutable: bool,
    has_budget: bool,
    custom_size: Option<FaustusCustomSize>,
    unit: &str,
) -> (bool, String, &'static str) {
    match custom_size {
        Some(FaustusCustomSize::Spend(h)) => (
            !executable,
            format!(
                "No profitable integer Faustus ratio fits within {} {unit}.",
                format_int(h)
            ),
            "Too small",
        ),
        Some(FaustusCustomSize::Units(u)) => (
            !executable,
            format!(
                "No profitable integer Faustus ratio fits {} items.",
                format_int(u)
            ),
            "Too small",
        ),
        None => (
            row_unexecutable || !executable,
            if has_budget {
                "No integer Faustus ratio fits the active budget with positive spread.".to_owned()
            } else {
                "No integer Faustus ratio fits current market liquidity with positive spread."
                    .to_owned()
            },
            if has_budget {
                "Over budget"
            } else {
                "Cap too tight"
            },
        ),
    }
}

/// Solves the Buy leg of a direct single-market spread for a user-supplied `buy_items` count,
/// trying `[worst, midpoint(buy, sell)]` first and widening up to strictly below `sell` when needed.
fn solve_direct_buy_for_items(
    buy: f64,
    worst: f64,
    sell: f64,
    buy_items: u64,
) -> Option<RatioSolution> {
    let buy_low = worst.min(buy);
    let mid = if buy < sell {
        f64::midpoint(buy, sell)
    } else {
        buy
    };
    let centered_high = mid.max(buy_low);
    let centered =
        faustus_ratio::solve_buy_ratio_for_exact_want(buy, buy_low, centered_high, buy_items)?;
    if centered.executable {
        return Some(centered);
    }
    if sell > centered_high {
        let wide_high = (sell * (1.0 - 1.0e-12)).max(buy_low);
        if wide_high >= buy_low
            && let Some(wider) =
                faustus_ratio::solve_buy_ratio_for_exact_want(buy, buy_low, wide_high, buy_items)
            && wider.executable
        {
            return Some(wider);
        }
    }
    Some(centered)
}

/// Solves only the Sell leg of a direct single-market spread for a user-supplied
/// `sell_items` stack, trying the centered `[midpoint(buy, sell), best]` band first
/// and widening down to strictly above `buy` when no centered integer ratio fits.
fn solve_direct_sell_for_items(
    buy: f64,
    sell: f64,
    best: f64,
    sell_items: u64,
) -> Option<RatioSolution> {
    let sell_high = best.max(sell);
    let mid = if buy < sell {
        f64::midpoint(buy, sell)
    } else {
        sell
    };
    let centered_low = mid.min(sell_high);
    let centered =
        faustus_ratio::solve_ratio_for_exact_have(sell, centered_low, sell_high, sell_items)?;
    if centered.executable {
        return Some(centered);
    }
    if buy < centered_low {
        let wide_low = (buy * (1.0 + 1.0e-12)).min(sell_high);
        if wide_low <= sell_high
            && let Some(wider) =
                faustus_ratio::solve_ratio_for_exact_have(sell, wide_low, sell_high, sell_items)
            && wider.executable
        {
            return Some(wider);
        }
    }
    Some(centered)
}

/// Exact integer positivity check: `sell_effective (sell.want / sell.have) > buy_effective (buy.have / buy.want)`.
const fn pairs_strictly_profitable(buy: RatioPair, sell: RatioPair) -> bool {
    (sell.want as u128) * (buy.want as u128) > (sell.have as u128) * (buy.have as u128)
}

/// Applies an independently solved item-count `sell_sol` onto `sell_leg`,
/// recording any leftover items, minimum-size tooltip, and sell liquidity excess.
fn apply_linked_sell_solution(
    sell_leg: &mut FaustusLegDisplay,
    sell_sol: RatioSolution,
    sell_qty: u64,
    sell_liq_items: Option<u64>,
) -> Option<u64> {
    let smallest = sell_sol.smallest.unwrap_or(sell_sol.unbounded_smallest);
    sell_leg.smallest = smallest;
    sell_leg.smallest_unit_price = smallest.effective_rate();
    sell_leg.scaled = sell_sol.scaled;
    sell_leg.scaled_unit_price = sell_sol.scaled.map(RatioPair::effective_rate);
    sell_leg.leftover_have = sell_sol
        .scaled
        .and_then(|p| sell_qty.checked_sub(p.have))
        .filter(|&r| r > 0);
    let snap_full = if sell_sol.executable {
        sell_leg.unavailable_label = "Too small";
        sell_leg.unavailable_detail = None;
        sell_leg.leftover_have.and_then(|_| {
            sell_sol
                .scaled
                .and_then(|p| checked_snap_units(p.have, smallest.have))
        })
    } else {
        sell_leg.unavailable_label = "Too small";
        sell_leg.unavailable_detail = Some(format!(
            "No in-band sell ratio fits within {} items (need at least {}).",
            format_int(sell_qty),
            format_int(sell_sol.unbounded_smallest.have)
        ));
        checked_snap_units(sell_sol.unbounded_smallest.have, 0)
    };
    sell_leg.over_liquidity_detail = sell_liq_items.and_then(|cap| {
        (sell_qty > cap).then(|| {
            format!(
                "Order size ({} items) exceeds sell liquidity cap (~{} items).",
                format_int(sell_qty),
                format_int(cap)
            )
        })
    });
    snap_full
}

#[allow(clippy::cast_precision_loss)]
fn compute_direct_profit(
    buy: RatioPair,
    sell: RatioPair,
    unit: &str,
    each_div: Option<f64>,
) -> (Option<(f64, String)>, Option<f64>, Option<f64>) {
    if buy.want == 0 || buy.have == 0 || sell.have == 0 {
        return (None, None, None);
    }
    let matched = (buy.want as f64).min(sell.have as f64);
    let cost_native = (buy.have as f64) * (matched / (buy.want as f64));
    let rev_native = (sell.want as f64) * (matched / (sell.have as f64));
    if !cost_native.is_finite() || cost_native <= 0.0 || !rev_native.is_finite() {
        return (None, None, None);
    }
    let profit_native = rev_native - cost_native;
    let roi = profit_native / cost_native;
    let profit_div = each_div
        .filter(|e| e.is_finite() && *e > 0.0)
        .map(|e| profit_native * e);
    (
        Some((profit_native, unit.to_owned())),
        profit_div,
        roi.is_finite().then_some(roi),
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn build_direct_spread_ratios(
    item: &str,
    have_label: &str,
    buy: f64,
    worst: f64,
    sell: f64,
    best: f64,
    each_div: Option<f64>,
    max_have_pricing: Option<u64>,
    row_unexecutable: bool,
    has_budget: bool,
    custom_size: Option<FaustusCustomSize>,
    liquidity_have_cap: Option<u64>,
    sell_liquidity_items_cap: Option<u64>,
) -> Option<FaustusSectionData> {
    if let Some(FaustusCustomSize::Units(req_units)) = custom_size {
        let buy_sol = solve_direct_buy_for_items(buy, worst, sell, req_units)?;
        let buy_smallest = buy_sol.smallest.unwrap_or(buy_sol.unbounded_smallest);
        let buy_over_liq = buy_sol.scaled.and_then(|bp| {
            liquidity_have_cap.and_then(|cap| {
                (bp.have > cap).then(|| {
                    format!(
                        "Order spend ({} {have_label}) exceeds market liquidity cap (~{} {have_label}).",
                        format_int(bp.have),
                        format_int(cap)
                    )
                })
            })
        });
        let snap_buy_up = match buy_sol.scaled {
            Some(bp) if bp.want < req_units => {
                checked_snap_pair(bp.want, buy_smallest.want, bp.have, buy_smallest.have)
            }
            None => checked_snap_pair(
                buy_sol.unbounded_smallest.want,
                0,
                buy_sol.unbounded_smallest.have,
                0,
            ),
            _ => None,
        };
        let buy_unavail_detail = buy_sol.scaled.is_none().then(|| {
            format!(
                "No in-band buy ratio fits within {} items (need at least {}).",
                format_int(req_units),
                format_int(buy_sol.unbounded_smallest.want)
            )
        });
        let buy_leg = FaustusLegDisplay {
            side: FaustusLegSide::Buy,
            want_label: item.to_owned(),
            have_label: have_label.to_owned(),
            price_unit: have_label.to_owned(),
            smallest: buy_smallest,
            smallest_unit_price: buy_smallest.inverse_rate(),
            scaled: buy_sol.scaled,
            scaled_unit_price: buy_sol.scaled.map(RatioPair::inverse_rate),
            unavailable_label: "Too small",
            unavailable_detail: buy_unavail_detail.clone(),
            leftover_have: None,
            over_liquidity_detail: buy_over_liq,
        };

        let sell_qty = buy_sol.scaled.map_or(req_units, |bp| bp.want);
        let buy_eff = buy_leg
            .scaled_unit_price
            .unwrap_or(buy_leg.smallest_unit_price);
        let sell_sol = solve_direct_sell_for_items(buy_eff, sell, best, sell_qty)?;
        let sell_smallest = sell_sol.smallest.unwrap_or(sell_sol.unbounded_smallest);
        let mut sell_leg = FaustusLegDisplay {
            side: FaustusLegSide::Sell,
            want_label: have_label.to_owned(),
            have_label: item.to_owned(),
            price_unit: have_label.to_owned(),
            smallest: sell_smallest,
            smallest_unit_price: sell_smallest.effective_rate(),
            scaled: sell_sol.scaled,
            scaled_unit_price: sell_sol.scaled.map(RatioPair::effective_rate),
            unavailable_label: "Too small",
            unavailable_detail: None,
            leftover_have: None,
            over_liquidity_detail: None,
        };
        let snap_sell_full_units =
            apply_linked_sell_solution(&mut sell_leg, sell_sol, sell_qty, sell_liquidity_items_cap)
                .filter(|_| buy_leg.scaled.is_some());

        let (est_profit_native, est_profit_div, residual_ratio) =
            match (buy_leg.scaled, sell_leg.scaled) {
                (Some(bp), Some(sp)) => compute_direct_profit(bp, sp, have_label, each_div),
                _ => (None, None, None),
            };
        let executable = match (buy_leg.scaled, sell_leg.scaled) {
            (Some(bp), Some(sp)) => pairs_strictly_profitable(bp, sp),
            _ => false,
        };
        let (unexecutable, unexecutable_detail, unavailable_label) =
            resolve_spread_executability(executable, false, has_budget, custom_size, have_label);
        let over_liquidity_detail = buy_leg
            .over_liquidity_detail
            .clone()
            .or_else(|| sell_leg.over_liquidity_detail.clone());

        return Some(FaustusSectionData {
            legs: vec![buy_leg, sell_leg],
            residual_ratio,
            est_profit_native,
            est_profit_div,
            unspent_buy_have: None,
            snap_buy_up,
            snap_sell_full_units,
            unexecutable,
            unexecutable_detail,
            unavailable_label,
            over_liquidity_detail,
        });
    }

    let custom_spend = match custom_size {
        Some(FaustusCustomSize::Spend(h)) => Some(h),
        _ => None,
    };
    let sol = faustus_ratio::solve_spread_ratios(
        buy,
        worst.min(buy),
        sell,
        sell,
        buy,
        best.max(sell),
        max_have_pricing,
    )?;

    let (base_unexecutable, base_unexecutable_detail, base_unavailable_label) =
        resolve_spread_executability(
            sol.executable,
            row_unexecutable,
            has_budget,
            custom_size,
            have_label,
        );

    let buy_over_liq = custom_spend.zip(liquidity_have_cap).and_then(|(h, cap)| {
        (h > cap).then(|| {
            format!(
                "Entered {} {have_label} exceeds market liquidity cap (~{} {have_label}).",
                format_int(h),
                format_int(cap)
            )
        })
    });

    let buy_smallest = sol.buy.smallest.unwrap_or(sol.buy.unbounded_smallest);
    let buy_leg = FaustusLegDisplay {
        side: FaustusLegSide::Buy,
        want_label: item.to_owned(),
        have_label: have_label.to_owned(),
        price_unit: have_label.to_owned(),
        smallest: buy_smallest,
        smallest_unit_price: buy_smallest.inverse_rate(),
        scaled: sol.buy.scaled,
        scaled_unit_price: sol.buy.scaled.map(RatioPair::inverse_rate),
        unavailable_label: base_unavailable_label,
        unavailable_detail: sol
            .buy
            .scaled
            .is_none()
            .then(|| base_unexecutable_detail.clone()),
        leftover_have: None,
        over_liquidity_detail: buy_over_liq,
    };
    let sell_smallest = sol.sell.smallest.unwrap_or(sol.sell.unbounded_smallest);
    let mut sell_leg = FaustusLegDisplay {
        side: FaustusLegSide::Sell,
        want_label: have_label.to_owned(),
        have_label: item.to_owned(),
        price_unit: have_label.to_owned(),
        smallest: sell_smallest,
        smallest_unit_price: sell_smallest.effective_rate(),
        scaled: sol.sell.scaled,
        scaled_unit_price: sol.sell.scaled.map(RatioPair::effective_rate),
        unavailable_label: base_unavailable_label,
        unavailable_detail: sol
            .sell
            .scaled
            .is_none()
            .then(|| base_unexecutable_detail.clone()),
        leftover_have: None,
        over_liquidity_detail: None,
    };

    let unspent_buy_have = custom_spend
        .zip(buy_leg.scaled)
        .and_then(|(budget, bp)| budget.checked_sub(bp.have))
        .filter(|&rem| rem > 0);
    let mut snap_sell_full_units = None;

    // When Buy succeeded, align Sell to the exact bought item stack when an in-band
    // strictly profitable integer sell ratio exists (eliminating leftover items).
    let cur_sell_have = sell_leg.scaled.map_or(0, |s| s.have);
    if let Some(bp) = buy_leg.scaled
        && let Some(exact_sell) =
            solve_direct_sell_for_items(bp.inverse_rate(), sell, best, bp.want)
        && let Some(sp) = exact_sell.scaled
        && pairs_strictly_profitable(bp, sp)
        && (sp.have >= cur_sell_have || cur_sell_have > bp.want)
    {
        snap_sell_full_units = apply_linked_sell_solution(
            &mut sell_leg,
            exact_sell,
            bp.want,
            custom_spend.and(sell_liquidity_items_cap),
        );
    } else if let (Some(bp), Some(sp)) = (buy_leg.scaled, sell_leg.scaled) {
        if bp.want > sp.have {
            sell_leg.leftover_have = Some(bp.want - sp.have);
            snap_sell_full_units = checked_snap_units(sp.have, sell_leg.smallest.have);
        }
        if let Some(cap) = custom_spend.and(sell_liquidity_items_cap)
            && bp.want > cap
        {
            sell_leg.over_liquidity_detail = Some(format!(
                "Order size ({} items) exceeds sell liquidity cap (~{} items).",
                format_int(bp.want),
                format_int(cap)
            ));
        }
    }

    let (est_profit_native, est_profit_div, computed_residual) =
        match (buy_leg.scaled, sell_leg.scaled) {
            (Some(bp), Some(sp)) if sol.executable => {
                compute_direct_profit(bp, sp, have_label, each_div)
            }
            _ => (None, None, None),
        };
    let residual_ratio =
        computed_residual.or_else(|| sol.executable.then_some(sol.residual_spread));
    let over_liquidity_detail = buy_leg
        .over_liquidity_detail
        .clone()
        .or_else(|| sell_leg.over_liquidity_detail.clone());

    Some(FaustusSectionData {
        legs: vec![buy_leg, sell_leg],
        residual_ratio,
        est_profit_native,
        est_profit_div,
        unspent_buy_have,
        snap_buy_up: None,
        snap_sell_full_units,
        unexecutable: base_unexecutable,
        unexecutable_detail: base_unexecutable_detail,
        unavailable_label: base_unavailable_label,
        over_liquidity_detail,
    })
}

/// Computes Faustus buy/sell integer ratios for a direct single-market [`SpreadRow`],
/// optionally sized by `custom_size` (`By Units` or `By Spend`), keeping Buy and Sell linked.
pub fn direct_spread_ratios(
    row: &SpreadRow,
    budget: Option<f64>,
    custom_size: Option<FaustusCustomSize>,
) -> Option<FaustusSectionData> {
    let unit = row.market.pricing_unit().to_owned();

    let zero_cap = custom_size.is_none()
        && (row.gold_capped_out
            || row
                .effective_cap_div
                .is_some_and(|c| !c.is_finite() || c <= 0.0));
    let has_budget = budget.is_some_and(|b| b.is_finite() && b > 0.0)
        || row.effective_cap_div.is_some()
        || row.gold_capped_out;
    let liq_div = row.turnover.zip(row.listed).map(|(t, l)| t.min(l));
    let liquidity_have_cap = liq_div
        .zip(row.each)
        .filter(|&(liq, each)| liq.is_finite() && liq >= 0.0 && each.is_finite() && each > 0.0)
        .map(|(liq, each)| avarum_core::pricing::whole_u64(liq / each));
    let sell_liquidity_items_cap = liq_div
        .zip(row.each)
        .filter(|&(liq, each)| {
            liq.is_finite()
                && liq >= 0.0
                && each.is_finite()
                && each > 0.0
                && row.sell.is_finite()
                && row.sell > 0.0
        })
        .map(|(liq, each)| avarum_core::pricing::whole_u64((liq / each) / row.sell));

    let max_have_pricing = match custom_size {
        Some(FaustusCustomSize::Spend(h)) => Some(h),
        Some(FaustusCustomSize::Units(_)) => None,
        None if zero_cap => Some(0),
        None => {
            let cap_div = match (row.effective_cap_div, budget, liq_div) {
                (Some(eff), _, Some(liq)) if eff.is_finite() && eff > 0.0 => Some(eff.min(liq)),
                (Some(eff), _, None) if eff.is_finite() && eff > 0.0 => Some(eff),
                (_, Some(b), Some(liq)) if b.is_finite() && b > 0.0 => Some(b.min(liq)),
                (_, None, Some(liq)) => Some(liq),
                _ => None,
            };
            cap_div
                .zip(row.each)
                .filter(|&(_, each)| each.is_finite() && each > 0.0)
                .map(|(cap, each)| avarum_core::pricing::whole_u64(cap / each))
        }
    };

    let mut data = build_direct_spread_ratios(
        &row.market.item,
        &unit,
        row.buy,
        row.worst,
        row.sell,
        row.best,
        row.each,
        max_have_pricing,
        row.unexecutable || zero_cap,
        has_budget,
        custom_size,
        liquidity_have_cap,
        sell_liquidity_items_cap,
    )?;
    if zero_cap {
        apply_zero_cap(&mut data, row.gold_capped_out);
    }
    Some(data)
}

/// Clears scaled ratios when the play's active gold or Divine budget cap is zero.
fn apply_zero_cap(data: &mut FaustusSectionData, gold_capped_out: bool) {
    let (label, detail) = if gold_capped_out {
        (
            "Over gold",
            "Even the minimum entry exceeds your active gold budget.",
        )
    } else {
        (data.unavailable_label, data.unexecutable_detail.as_str())
    };
    let detail_owned = detail.to_owned();
    for leg in &mut data.legs {
        leg.scaled = None;
        leg.scaled_unit_price = None;
        leg.leftover_have = None;
        leg.unavailable_label = label;
        leg.unavailable_detail = Some(detail_owned.clone());
    }
    data.residual_ratio = None;
    data.est_profit_native = None;
    data.est_profit_div = None;
    data.unspent_buy_have = None;
    data.snap_buy_up = None;
    data.snap_sell_full_units = None;
    data.unexecutable = true;
    if gold_capped_out {
        data.unexecutable_detail = detail_owned;
        data.unavailable_label = label;
    }
}

fn cross_buy_over_liquidity_detail(
    row: &CrossSpreadRow,
    buy_unit: &str,
    buy_have: Option<u64>,
) -> Option<String> {
    let h = buy_have?;
    let buy_liq_cap = (row.buy_cap.is_finite()
        && row.buy_cap >= 0.0
        && row.buy_each.is_finite()
        && row.buy_each > 0.0)
        .then(|| avarum_core::pricing::whole_u64(row.buy_cap / row.buy_each));
    if let Some(cap) = buy_liq_cap
        && h > cap
    {
        return Some(format!(
            "Entered {} {buy_unit} exceeds buy liquidity cap (~{} {buy_unit}).",
            format_int(h),
            format_int(cap)
        ));
    }
    None
}

fn cross_sell_over_liquidity_detail(
    row: &CrossSpreadRow,
    is_custom: bool,
    buy_scaled: Option<RatioPair>,
    executable: bool,
) -> Option<String> {
    if !is_custom {
        return None;
    }
    let sell_liq_items = avarum_core::spreads::cross_spread_sell_cap_items(row)?;
    let bp = buy_scaled?;
    (executable && bp.want > sell_liq_items).then(|| {
        format!(
            "Order size ({} items) exceeds sell liquidity cap (~{} items).",
            format_int(bp.want),
            format_int(sell_liq_items)
        )
    })
}

#[allow(clippy::cast_precision_loss)]
fn compute_cross_profit(
    row: &CrossSpreadRow,
    buy: RatioPair,
    sell: RatioPair,
) -> (Option<f64>, Option<f64>) {
    if buy.want == 0
        || buy.have == 0
        || sell.have == 0
        || !row.buy_each.is_finite()
        || row.buy_each <= 0.0
        || !row.sell_each.is_finite()
        || row.sell_each <= 0.0
    {
        return (None, None);
    }
    let matched = (buy.want as f64).min(sell.have as f64);
    let cost_div = (buy.have as f64) * (matched / (buy.want as f64)) * row.buy_each;
    let rev_div = (sell.want as f64) * (matched / (sell.have as f64)) * row.sell_each;
    if !cost_div.is_finite() || cost_div <= 0.0 || !rev_div.is_finite() {
        return (None, None);
    }
    let profit_div = rev_div - cost_div;
    let roi = profit_div / cost_div;
    (Some(profit_div), roi.is_finite().then_some(roi))
}

#[allow(clippy::too_many_lines)]
fn cross_spread_ratios_with_budget_flag(
    row: &CrossSpreadRow,
    budget: Option<f64>,
    has_budget: bool,
    custom_size: Option<FaustusCustomSize>,
) -> Option<FaustusSectionData> {
    let buy_unit = row.buy_currency.unit().to_owned();
    let sell_unit = row.sell_currency.unit().to_owned();

    if let Some(FaustusCustomSize::Units(req_units)) = custom_size {
        let buy_sol = avarum_core::spreads::solve_cross_buy_ratio_for_items(row, req_units)?;
        let buy_smallest = buy_sol.smallest.unwrap_or(buy_sol.unbounded_smallest);
        let buy_over_liq =
            cross_buy_over_liquidity_detail(row, &buy_unit, buy_sol.scaled.map(|p| p.have));
        let snap_buy_up = match buy_sol.scaled {
            Some(bp) if bp.want < req_units => {
                checked_snap_pair(bp.want, buy_smallest.want, bp.have, buy_smallest.have)
            }
            None => checked_snap_pair(
                buy_sol.unbounded_smallest.want,
                0,
                buy_sol.unbounded_smallest.have,
                0,
            ),
            _ => None,
        };
        let buy_unavail_detail = buy_sol.scaled.is_none().then(|| {
            format!(
                "No in-band buy ratio fits within {} items (need at least {}).",
                format_int(req_units),
                format_int(buy_sol.unbounded_smallest.want)
            )
        });
        let buy_leg = FaustusLegDisplay {
            side: FaustusLegSide::Buy,
            want_label: row.item.clone(),
            have_label: buy_unit.clone(),
            price_unit: buy_unit.clone(),
            smallest: buy_smallest,
            smallest_unit_price: buy_smallest.inverse_rate(),
            scaled: buy_sol.scaled,
            scaled_unit_price: buy_sol.scaled.map(RatioPair::inverse_rate),
            unavailable_label: "Too small",
            unavailable_detail: buy_unavail_detail,
            leftover_have: None,
            over_liquidity_detail: buy_over_liq,
        };

        let sell_qty = buy_sol.scaled.map_or(req_units, |bp| bp.want);
        let min_sell_rate = (row.buy_each.is_finite()
            && row.buy_each > 0.0
            && row.sell_each.is_finite()
            && row.sell_each > 0.0)
            .then(|| {
                let buy_eff = buy_leg
                    .scaled_unit_price
                    .unwrap_or(buy_leg.smallest_unit_price);
                buy_eff * row.buy_each / row.sell_each
            });
        let sell_sol = avarum_core::spreads::solve_cross_sell_ratio_for_items_above(
            row,
            sell_qty,
            min_sell_rate,
        )?;
        let sell_smallest = sell_sol.smallest.unwrap_or(sell_sol.unbounded_smallest);
        let mut sell_leg = FaustusLegDisplay {
            side: FaustusLegSide::Sell,
            want_label: sell_unit.clone(),
            have_label: row.item.clone(),
            price_unit: sell_unit,
            smallest: sell_smallest,
            smallest_unit_price: sell_smallest.effective_rate(),
            scaled: sell_sol.scaled,
            scaled_unit_price: sell_sol.scaled.map(RatioPair::effective_rate),
            unavailable_label: "Too small",
            unavailable_detail: None,
            leftover_have: None,
            over_liquidity_detail: None,
        };
        let sell_liq_items = avarum_core::spreads::cross_spread_sell_cap_items(row);
        let snap_sell_full_units =
            apply_linked_sell_solution(&mut sell_leg, sell_sol, sell_qty, sell_liq_items)
                .filter(|_| buy_leg.scaled.is_some());

        let (est_profit_div, residual_ratio) = match (buy_leg.scaled, sell_leg.scaled) {
            (Some(bp), Some(sp)) => compute_cross_profit(row, bp, sp),
            _ => (None, None),
        };
        let executable = buy_leg.scaled.is_some()
            && sell_leg.scaled.is_some()
            && est_profit_div.is_some_and(|p| p > 0.0);
        let (unexecutable, unexecutable_detail, unavailable_label) =
            resolve_spread_executability(executable, false, has_budget, custom_size, &buy_unit);
        let over_liquidity_detail = buy_leg
            .over_liquidity_detail
            .clone()
            .or_else(|| sell_leg.over_liquidity_detail.clone());

        return Some(FaustusSectionData {
            legs: vec![buy_leg, sell_leg],
            residual_ratio,
            est_profit_native: None,
            est_profit_div,
            unspent_buy_have: None,
            snap_buy_up,
            snap_sell_full_units,
            unexecutable,
            unexecutable_detail,
            unavailable_label,
            over_liquidity_detail,
        });
    }

    let custom_spend = match custom_size {
        Some(FaustusCustomSize::Spend(h)) => Some(h),
        _ => None,
    };
    let sol = if let Some(h) = custom_spend {
        avarum_core::spreads::solve_cross_spread_ratios_for_have(row, h)?
    } else {
        let buy_cap_div = match budget {
            Some(b) if b.is_finite() && b > 0.0 => row.buy_cap.min(b),
            _ => row.buy_cap,
        };
        avarum_core::spreads::solve_cross_spread_ratios(row, buy_cap_div)?
    };
    let executable = sol.executable;

    let (base_unexecutable, base_unexecutable_detail, base_unavailable_label) =
        resolve_spread_executability(
            executable,
            row.unexecutable,
            has_budget,
            custom_size,
            &buy_unit,
        );

    let buy_over_liq = cross_buy_over_liquidity_detail(row, &buy_unit, custom_spend);
    let buy_smallest = sol.buy.smallest.unwrap_or(sol.buy.unbounded_smallest);
    let buy_scaled = executable.then_some(sol.buy.scaled).flatten();
    let buy_leg = FaustusLegDisplay {
        side: FaustusLegSide::Buy,
        want_label: row.item.clone(),
        have_label: buy_unit.clone(),
        price_unit: buy_unit,
        smallest: buy_smallest,
        smallest_unit_price: buy_smallest.inverse_rate(),
        scaled: buy_scaled,
        scaled_unit_price: buy_scaled.map(RatioPair::inverse_rate),
        unavailable_label: base_unavailable_label,
        unavailable_detail: buy_scaled
            .is_none()
            .then(|| base_unexecutable_detail.clone()),
        leftover_have: None,
        over_liquidity_detail: buy_over_liq,
    };

    let sell_over_liq =
        cross_sell_over_liquidity_detail(row, custom_spend.is_some(), sol.buy.scaled, executable);
    let sell_smallest = sol.sell.smallest.unwrap_or(sol.sell.unbounded_smallest);
    let sell_scaled = executable.then_some(sol.sell.scaled).flatten();
    let mut sell_leg = FaustusLegDisplay {
        side: FaustusLegSide::Sell,
        want_label: sell_unit.clone(),
        have_label: row.item.clone(),
        price_unit: sell_unit,
        smallest: sell_smallest,
        smallest_unit_price: sell_smallest.effective_rate(),
        scaled: sell_scaled,
        scaled_unit_price: sell_scaled.map(RatioPair::effective_rate),
        unavailable_label: base_unavailable_label,
        unavailable_detail: sell_scaled
            .is_none()
            .then(|| base_unexecutable_detail.clone()),
        leftover_have: None,
        over_liquidity_detail: sell_over_liq,
    };

    let unspent_buy_have = custom_spend
        .zip(buy_leg.scaled)
        .and_then(|(budget_amt, bp)| budget_amt.checked_sub(bp.have))
        .filter(|&rem| rem > 0);
    let mut snap_sell_full_units = None;

    let cur_sell_have = sell_leg.scaled.map_or(0, |s| s.have);
    if let Some(bp) = buy_leg.scaled
        && let Some(exact_sell) =
            avarum_core::spreads::solve_cross_sell_ratio_for_items(row, bp.want)
        && let Some(sp) = exact_sell.scaled
        && compute_cross_profit(row, bp, sp).0.is_some_and(|p| p > 0.0)
        && (sp.have >= cur_sell_have || cur_sell_have > bp.want)
    {
        let sell_liq_items =
            custom_spend.and_then(|_| avarum_core::spreads::cross_spread_sell_cap_items(row));
        snap_sell_full_units =
            apply_linked_sell_solution(&mut sell_leg, exact_sell, bp.want, sell_liq_items);
    } else if let (Some(bp), Some(sp)) = (buy_leg.scaled, sell_leg.scaled)
        && bp.want > sp.have
    {
        sell_leg.leftover_have = Some(bp.want - sp.have);
        snap_sell_full_units = checked_snap_units(sp.have, sell_leg.smallest.have);
    }

    let (est_profit_div, computed_residual) = match (buy_leg.scaled, sell_leg.scaled) {
        (Some(bp), Some(sp)) if executable => compute_cross_profit(row, bp, sp),
        _ => (None, None),
    };
    let residual_ratio = computed_residual.or(sol.residual_spread);
    let over_liquidity_detail = buy_leg
        .over_liquidity_detail
        .clone()
        .or_else(|| sell_leg.over_liquidity_detail.clone());

    Some(FaustusSectionData {
        legs: vec![buy_leg, sell_leg],
        residual_ratio,
        est_profit_native: None,
        est_profit_div,
        unspent_buy_have,
        snap_buy_up: None,
        snap_sell_full_units,
        unexecutable: base_unexecutable,
        unexecutable_detail: base_unexecutable_detail,
        unavailable_label: base_unavailable_label,
        over_liquidity_detail,
    })
}

/// Computes Faustus buy/sell integer ratios for a cross-quote [`CrossSpreadRow`],
/// optionally sized by `custom_size` (`By Units` or `By Spend`), keeping Buy and Sell linked.
pub fn cross_spread_ratios(
    row: &CrossSpreadRow,
    budget: Option<f64>,
    custom_size: Option<FaustusCustomSize>,
) -> Option<FaustusSectionData> {
    let zero_cap = custom_size.is_none()
        && (row.gold_capped_out
            || row
                .effective_cap_div
                .is_some_and(|c| !c.is_finite() || c <= 0.0));
    let has_budget = budget.is_some_and(|b| b.is_finite() && b > 0.0)
        || row.effective_cap_div.is_some()
        || row.gold_capped_out;
    let effective_budget = if zero_cap {
        None
    } else {
        row.effective_cap_div.or(budget)
    };
    let mut data =
        cross_spread_ratios_with_budget_flag(row, effective_budget, has_budget, custom_size)?;
    if zero_cap {
        apply_zero_cap(&mut data, row.gold_capped_out);
    }
    Some(data)
}

/// Computes Faustus buy/sell integer ratios for a unified [`FaustusPlay`] on `Invest`,
/// optionally sized by `custom_size` (`By Units` or `By Spend`), keeping Buy and Sell linked.
pub fn invest_faustus_ratios(
    play: &FaustusPlay,
    has_budget: bool,
    custom_size: Option<FaustusCustomSize>,
) -> Option<FaustusSectionData> {
    let zero_cap = custom_size.is_none()
        && (play.gold_capped_out
            || play
                .effective_cap_div
                .is_some_and(|c| !c.is_finite() || c <= 0.0));

    let mut data = match &play.backing {
        FaustusBacking::Direct {
            worst,
            best,
            each,
            turnover,
            listed,
            pricing_name,
        } => {
            let unit = play.buy_currency.unit().to_owned();
            let have_lbl = if unit.is_empty() {
                pricing_name.clone()
            } else {
                unit
            };
            let liq_div = if play.liquidity_cap_div.is_finite() && play.liquidity_cap_div >= 0.0 {
                Some(play.liquidity_cap_div)
            } else {
                turnover.zip(*listed).map(|(t, l)| t.min(l))
            };
            let liquidity_have_cap = liq_div
                .zip(*each)
                .filter(|&(liq, e)| liq.is_finite() && liq >= 0.0 && e.is_finite() && e > 0.0)
                .map(|(liq, e)| avarum_core::pricing::whole_u64(liq / e));
            let sell_liquidity_items_cap = liq_div
                .zip(*each)
                .filter(|&(liq, e)| {
                    liq.is_finite()
                        && liq >= 0.0
                        && e.is_finite()
                        && e > 0.0
                        && play.sell_rate.is_finite()
                        && play.sell_rate > 0.0
                })
                .map(|(liq, e)| avarum_core::pricing::whole_u64((liq / e) / play.sell_rate));

            let max_have_pricing = match custom_size {
                Some(FaustusCustomSize::Spend(h)) => Some(h),
                Some(FaustusCustomSize::Units(_)) => None,
                None => {
                    let cap_div = if zero_cap {
                        Some(0.0)
                    } else {
                        play.effective_cap_div
                            .or_else(|| turnover.zip(*listed).map(|(t, l)| t.min(l)))
                    };
                    cap_div
                        .zip(*each)
                        .filter(|&(cap, e)| {
                            cap.is_finite() && cap >= 0.0 && e.is_finite() && e > 0.0
                        })
                        .map(|(cap, e)| avarum_core::pricing::whole_u64(cap / e))
                }
            };
            build_direct_spread_ratios(
                &play.item,
                &have_lbl,
                play.buy_rate,
                *worst,
                play.sell_rate,
                *best,
                *each,
                max_have_pricing,
                play.unexecutable || zero_cap,
                has_budget,
                custom_size,
                liquidity_have_cap,
                sell_liquidity_items_cap,
            )?
        }
        FaustusBacking::Cross { row } => {
            let cap = if zero_cap || custom_size.is_some() {
                None
            } else {
                play.effective_cap_div
            };
            cross_spread_ratios_with_budget_flag(row, cap, has_budget, custom_size)?
        }
    };

    if zero_cap {
        apply_zero_cap(&mut data, play.gold_capped_out);
    }

    Some(data)
}

/// Solves a single market buy leg for a [`QuoteInfo`] (buying `item_name` paying `quote.currency`).
fn solve_quote_buy_leg(
    quote: &QuoteInfo,
    item_name: &str,
    target_items: Option<u64>,
    max_have_cap: Option<u64>,
    max_slip: f64,
) -> Option<(FaustusLegDisplay, f64)> {
    if quote.item_path == quote.pricing_path || !quote.ask_rate.is_finite() || quote.ask_rate <= 0.0
    {
        return None;
    }
    let slip = max_slip.clamp(0.005, 0.05);
    let price_low =
        if quote.bid_rate.is_finite() && quote.bid_rate > 0.0 && quote.bid_rate < quote.ask_rate {
            quote.bid_rate.max(quote.ask_rate * (1.0 - slip))
        } else {
            quote.ask_rate * (1.0 - slip)
        };
    let price_high = quote.ask_rate * (1.0 + slip);
    let base = faustus_ratio::simplest_rational_in_band(
        1.0 / price_high,
        1.0 / price_low,
        1.0 / quote.ask_rate,
    )?;
    let desired_have = target_items.map(|qty| qty.div_ceil(base.want).saturating_mul(base.have));
    let max_have = match (desired_have, max_have_cap) {
        (Some(d), Some(c)) => Some(d.min(c)),
        (Some(d), None) => Some(d),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };
    let sol = faustus_ratio::solve_ratio(
        1.0 / quote.ask_rate,
        1.0 / price_high,
        1.0 / price_low,
        max_have,
    )?;

    let smallest = sol.smallest.unwrap_or(sol.unbounded_smallest);
    let active = sol.scaled.unwrap_or(smallest);
    let active_price = active.inverse_rate();
    let unit = quote.currency.unit().to_owned();
    let leg = FaustusLegDisplay {
        side: FaustusLegSide::Buy,
        want_label: item_name.to_owned(),
        have_label: unit.clone(),
        price_unit: unit,
        smallest,
        smallest_unit_price: smallest.inverse_rate(),
        scaled: sol.scaled,
        scaled_unit_price: sol.scaled.map(RatioPair::inverse_rate),
        unavailable_label: "Cap too tight",
        unavailable_detail: None,
        leftover_have: None,
        over_liquidity_detail: None,
    };
    Some((leg, active_price))
}

/// Solves a single market sell leg for a [`QuoteInfo`] (selling `item_name` receiving `quote.currency`).
fn solve_quote_sell_leg(
    quote: &QuoteInfo,
    item_name: &str,
    target_items: Option<u64>,
    max_slip: f64,
) -> Option<(FaustusLegDisplay, f64)> {
    if quote.item_path == quote.pricing_path || !quote.bid_rate.is_finite() || quote.bid_rate <= 0.0
    {
        return None;
    }
    let slip = max_slip.clamp(0.005, 0.05);
    let price_low = quote.bid_rate * (1.0 - slip);
    let price_high = if quote.ask_rate.is_finite() && quote.ask_rate > quote.bid_rate {
        quote.ask_rate.min(quote.bid_rate * (1.0 + slip))
    } else {
        quote.bid_rate * (1.0 + slip)
    };
    let sol = faustus_ratio::solve_ratio(quote.bid_rate, price_low, price_high, target_items)?;

    let smallest = sol.smallest.unwrap_or(sol.unbounded_smallest);
    let active = sol.scaled.unwrap_or(smallest);
    let active_price = active.effective_rate();
    let unit = quote.currency.unit().to_owned();
    let leg = FaustusLegDisplay {
        side: FaustusLegSide::Sell,
        want_label: unit.clone(),
        have_label: item_name.to_owned(),
        price_unit: unit,
        smallest,
        smallest_unit_price: smallest.effective_rate(),
        scaled: sol.scaled,
        scaled_unit_price: sol.scaled.map(RatioPair::effective_rate),
        unavailable_label: "Cap too tight",
        unavailable_detail: None,
        leftover_have: None,
        over_liquidity_detail: None,
    };
    Some((leg, active_price))
}

/// Computes Faustus buy/sell integer ratios for a deterministic [`ConversionRow`]
/// (PoE 1 `Conversions` and PoE 2 `Reforge`).
pub fn conversion_ratios(row: &ConversionRow) -> Option<FaustusSectionData> {
    let slip = if row.margin.is_finite() && row.margin > 0.0 {
        (row.margin * 0.25).clamp(0.005, 0.025)
    } else {
        0.02
    };
    let total_inputs = Some(row.outputs.saturating_mul(u64::from(row.ratio)));
    let total_outputs = Some(row.outputs.saturating_mul(u64::from(row.out_qty)));

    let buy_res = solve_quote_buy_leg(&row.buy, &row.from_name, total_inputs, None, slip);
    let sell_res = solve_quote_sell_leg(&row.sell, &row.to_name, total_outputs, slip);

    let mut legs = Vec::with_capacity(2);
    let mut adj_input_cost = row.input_cost;
    let mut adj_value = row.value;

    if let Some((leg, eff_price)) = buy_res {
        if row.buy.ask_rate > 0.0 {
            adj_input_cost = row.input_cost * (eff_price / row.buy.ask_rate);
        }
        legs.push(leg);
    }
    if let Some((leg, eff_price)) = sell_res {
        if row.sell.bid_rate > 0.0 {
            adj_value = row.value * (eff_price / row.sell.bid_rate);
        }
        legs.push(leg);
    }

    if legs.is_empty() {
        return None;
    }

    let adj_cost = adj_input_cost + row.aux_cost;
    let residual_ratio = if adj_cost.is_finite() && adj_cost > 0.0 && adj_value.is_finite() {
        Some((adj_value - adj_cost) / adj_cost)
    } else {
        None
    };
    let unexecutable = row.outputs == 0 || legs.iter().any(|l| l.scaled.is_none());

    Some(FaustusSectionData {
        legs,
        residual_ratio,
        est_profit_native: None,
        est_profit_div: None,
        unspent_buy_have: None,
        snap_buy_up: None,
        snap_sell_full_units: None,
        unexecutable,
        unexecutable_detail:
            "No integer Faustus ratio fits this conversion's executable pass size.".to_owned(),
        unavailable_label: "Cap too tight",
        over_liquidity_detail: None,
    })
}

/// Computes Faustus buy integer ratios for a stochastic [`RerollRow`]
/// (PoE 1 `Harvest` and PoE 2 `Soul Cores`).
pub fn reroll_ratios(row: &RerollRow, budget: Option<f64>) -> Option<FaustusSectionData> {
    let slip = if row.margin.is_finite() && row.margin > 0.0 {
        (row.margin * 0.25).clamp(0.005, 0.025)
    } else {
        0.02
    };
    let has_budget = budget.is_some_and(|b| b.is_finite() && b > 0.0);
    let (target_items, max_have_cap) = match budget {
        Some(b) if b.is_finite() && b > 0.0 && row.cost.is_finite() && row.cost > 0.0 => {
            let runs = avarum_core::pricing::whole_u64(b / row.cost);
            let items = runs.saturating_mul(u64::from(row.ratio));
            let rem_div = (b - avarum_core::pricing::to_f64_u64(runs) * row.aux_cost).max(0.0);
            let buy_each = if row.buy.ask_rate.is_finite() && row.buy.ask_rate > 0.0 {
                row.buy.ask / row.buy.ask_rate
            } else {
                0.0
            };
            let cap_orbs = if buy_each.is_finite() && buy_each > 0.0 {
                Some(avarum_core::pricing::whole_u64(rem_div / buy_each))
            } else {
                None
            };
            (Some(items), cap_orbs)
        }
        _ => (None, None),
    };

    let (mut leg, eff_price) =
        solve_quote_buy_leg(&row.buy, &row.from_name, target_items, max_have_cap, slip)?;
    let adj_cost = if row.buy.ask_rate > 0.0 {
        row.input_cost * (eff_price / row.buy.ask_rate) + row.aux_cost
    } else {
        row.cost
    };
    let residual_ratio = if adj_cost.is_finite() && adj_cost > 0.0 && row.value.is_finite() {
        Some((row.value - adj_cost) / adj_cost)
    } else {
        None
    };
    let unexecutable = leg.scaled.is_none();
    let unavailable_label = if has_budget {
        "Over budget"
    } else {
        "Unavailable"
    };
    leg.unavailable_label = unavailable_label;

    Some(FaustusSectionData {
        legs: vec![leg],
        residual_ratio,
        est_profit_native: None,
        est_profit_div: None,
        unspent_buy_have: None,
        snap_buy_up: None,
        snap_sell_full_units: None,
        unexecutable,
        unexecutable_detail: if has_budget {
            "No integer Faustus buy ratio fits this budget after auxiliary costs.".to_owned()
        } else {
            "No integer Faustus buy ratio fits this reroll.".to_owned()
        },
        unavailable_label,
        over_liquidity_detail: None,
    })
}

/// Single primary `Track Trade` button mounted at the bottom of the Faustus trade ticket.
#[component]
fn TradeTrackBar(
    draft: OrderDraft,
    disabled_reason: Option<String>,
    on_open_order: Option<EventHandler<u64>>,
    on_open_orders_tab: Option<EventHandler<()>>,
) -> Element {
    let Some(orders) = try_use_context::<OrdersHandle>() else {
        return rsx! {};
    };
    let draft_key = (
        draft.buy_market_id,
        draft.sell_market_id,
        draft.default_side,
        draft.buy_pair,
        draft.sell_pair,
    );
    let mut last_draft_key = use_signal(|| draft_key);
    let mut pin_error = use_signal(|| Option::<String>::None);
    if *last_draft_key.peek() != draft_key {
        last_draft_key.set(draft_key);
        if pin_error.peek().is_some() {
            pin_error.set(None);
        }
    }

    let (existing_slot, next_free): (Option<(u64, u8)>, Option<u8>) = {
        let guard = orders.store.read();
        let league_orders = guard.orders_for(draft.game, Realm::Pc, &draft.league);
        let existing = league_orders
            .iter()
            .find(|o| o.market_id == draft.buy_market_id || o.market_id == draft.sell_market_id)
            .map(|o| (o.id, o.slot));
        let free = guard.next_free_slot(draft.game, Realm::Pc, &draft.league);
        (existing, free)
    };

    let orders_track = orders.clone();
    let orders_open = orders.clone();
    let orders_full = orders.clone();
    let draft_track = draft.clone();
    let is_disabled = next_free.is_none() || disabled_reason.is_some();
    let btn_title = if next_free.is_none() {
        "All 10 Faustus slots are occupied — open Orders to free a slot".to_owned()
    } else if let Some(reason) = disabled_reason {
        reason
    } else if let Some(free) = next_free {
        format!("Track this trade in Slot #{free}")
    } else {
        "Track trade".to_owned()
    };

    rsx! {
        div { class: "space-y-1.5 pt-0.5",
            div { class: "flex flex-wrap items-center gap-2",
                if let Some(free) = next_free {
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm flex-1",
                        disabled: is_disabled,
                        title: "{btn_title}",
                        aria_label: "Track trade in Slot #{free}",
                        onclick: move |_| {
                            if is_disabled {
                                return;
                            }
                            match orders_track.pin_one_click(&draft_track, draft_track.default_side) {
                                Ok(_) => pin_error.set(None),
                                Err(msg) => pin_error.set(Some(msg)),
                            }
                        },
                        Glyph { kind: GlyphKind::Spread, size: 12 }
                        span { class: "nums", "Track Trade · Slot #{free}" }
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm flex-1",
                        disabled: true,
                        title: "{btn_title}",
                        Glyph { kind: GlyphKind::Spread, size: 12 }
                        span { class: "nums", "Slots Full (10/10)" }
                    }
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: move |_| {
                            if let Some(cb) = on_open_orders_tab {
                                cb.call(());
                            } else {
                                orders_full.open_orders(None);
                            }
                        },
                        "Open Orders"
                    }
                }

                if let Some((oid, slot)) = existing_slot {
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm shrink-0",
                        title: "Open active Slot #{slot} in Orders",
                        aria_label: "Open active Slot #{slot}",
                        onclick: move |_| {
                            if let Some(cb) = on_open_order {
                                cb.call(oid);
                            } else {
                                orders_open.open_orders(Some(oid));
                            }
                        },
                        span { class: "nums", "Slot #{slot}" }
                        Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                    }
                }
            }
            FieldErrorBanner { error: pin_error() }
        }
    }
}

/// Renders the aligned 2-row Faustus trade ticket inside detail panes:
/// optional `By Units` / `By Spend` driver box, aligned `Leg | I Want | I Have | Copy`
/// execution table, estimated profit bar, and a single `Track Trade` action.
#[component]
#[allow(clippy::too_many_lines)]
pub fn FaustusRatioSection(
    data: FaustusSectionData,
    #[props(default = false)] muted: bool,
    #[props(default = None)] sizer: Option<FaustusTradeSizer>,
    #[props(default = None)] pin_draft: Option<OrderDraft>,
    #[props(default = None)] on_open_order: Option<EventHandler<u64>>,
    #[props(default = None)] on_open_orders_tab: Option<EventHandler<()>>,
) -> Element {
    let notif_bus = try_use_context::<NotificationBus>();
    let mut copied_key = use_signal(|| Option::<String>::None);
    let mut copy_timer = use_signal(|| Option::<Task>::None);

    use_drop(move || {
        if let Ok(mut guard) = copy_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
    });

    if data.legs.is_empty() {
        return rsx! {};
    }

    let heading = if pin_draft.is_some() {
        "Faustus Trade"
    } else {
        "Faustus Ratios"
    };
    let buy_scaled = data
        .legs
        .iter()
        .find(|l| l.side == FaustusLegSide::Buy)
        .and_then(|l| l.scaled);
    let buy_unavail = data
        .legs
        .iter()
        .find(|l| l.side == FaustusLegSide::Buy)
        .and_then(|l| l.unavailable_detail.clone());
    let sell_unavail = data
        .legs
        .iter()
        .find(|l| l.side == FaustusLegSide::Sell)
        .and_then(|l| l.unavailable_detail.clone());
    let sizer_err = sizer.as_ref().and_then(|sz| sz.error.clone());
    let track_disabled_reason = if let Some(err) = sizer_err {
        Some(err)
    } else if data.unexecutable || buy_scaled.is_none() {
        Some(
            buy_unavail
                .or(sell_unavail)
                .unwrap_or_else(|| data.unexecutable_detail.clone()),
        )
    } else {
        None
    };

    let profit_summary: Option<(f64, String, Option<String>)> = match (
        data.est_profit_native.as_ref(),
        data.est_profit_div,
        data.residual_ratio,
    ) {
        (Some((native, unit)), div_opt, roi_opt) => {
            let mut parts = Vec::new();
            if !unit.eq_ignore_ascii_case("div")
                && let Some(d) = div_opt
            {
                parts.push(format!("{} div", format_signed(d)));
            }
            if let Some(r) = roi_opt {
                parts.push(format_signed_percent(r));
            }
            let secondary = (!parts.is_empty()).then(|| parts.join(" · "));
            Some((*native, unit.clone(), secondary))
        }
        (None, Some(div), roi_opt) => {
            let secondary = roi_opt.map(format_signed_percent);
            Some((div, "div".to_owned(), secondary))
        }
        _ => None,
    };

    let buy_unit_for_unspent = data.buy_unit().unwrap_or("c").to_owned();
    let on_set_units_snap = sizer.as_ref().map(|s| s.on_set_units);
    let on_set_spend_snap = sizer.as_ref().map(|s| s.on_set_spend);

    rsx! {
        section { class: "space-y-2.5",
            div { class: "space-y-1",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "{heading}" }
                    div { class: "flex items-center gap-1.5",
                        if let Some(detail) = data.over_liquidity_detail.clone() {
                            span { class: "tag tag-warn shrink-0",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                Tip {
                                    label: "Over liquidity".to_owned(),
                                    detail,
                                }
                            }
                        }
                        if data.unexecutable {
                            span { class: "tag tag-warn shrink-0",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                Tip {
                                    label: "Unexecutable".to_owned(),
                                    detail: data.unexecutable_detail.clone(),
                                }
                            }
                        } else if profit_summary.is_none()
                            && let Some(res) = data.residual_ratio
                        {
                            div { class: "flex items-center gap-1.5",
                                span { class: "label-sc", "Residual" }
                                SignedPercent {
                                    ratio: res,
                                    size: FigureSize::Cell,
                                    muted,
                                }
                            }
                        }
                    }
                }
                div { class: "rule-taper" }
            }

            // Single-driver By Units / By Spend sizer
            if let Some(sz) = sizer {
                {
                    let err_id_input = format!("{}-err", sz.input_id);
                    let err_id_banner = err_id_input.clone();
                    let has_err = sz.error.is_some();
                    let driver_box_cls = if has_err {
                        "field field-error h-auto px-3 py-2 flex items-center justify-between gap-3"
                    } else {
                        "field h-auto px-3 py-2 flex items-center justify-between gap-3"
                    };
                    let driver_label = match sz.mode {
                        FaustusSizeMode::Units => "Buy Quantity".to_owned(),
                        FaustusSizeMode::Spend => format!("Spend Budget ({})", sz.buy_unit),
                    };
                    let unit_caption = match sz.mode {
                        FaustusSizeMode::Units => "items".to_owned(),
                        FaustusSizeMode::Spend => sz.buy_unit.clone(),
                    };
                    let val_for_esc = sz.value.clone();
                    let reset_focus_id = sz.input_id.clone();
                    let on_reset_key = sz.on_reset;
                    let on_reset_btn = sz.on_reset;
                    let on_mode_units = sz.on_mode_change;
                    let on_mode_spend = sz.on_mode_change;
                    rsx! {
                        div { class: "space-y-2",
                            div { class: "flex flex-wrap items-center justify-between gap-2",
                                div { class: "seg", role: "group", aria_label: "Order sizing mode",
                                    button {
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: (sz.mode == FaustusSizeMode::Units).to_string(),
                                        onclick: move |_| on_mode_units.call(FaustusSizeMode::Units),
                                        "By Units"
                                    }
                                    button {
                                        r#type: "button",
                                        class: "seg-btn",
                                        aria_pressed: (sz.mode == FaustusSizeMode::Spend).to_string(),
                                        onclick: move |_| on_mode_spend.call(FaustusSizeMode::Spend),
                                        "By Spend ({sz.buy_unit})"
                                    }
                                }
                                if sz.is_custom {
                                    button {
                                        r#type: "button",
                                        class: "inline-action-btn h-[26px] px-2 text-xs",
                                        title: "Reset to default sized order",
                                        onclick: move |_| {
                                            on_reset_btn.call(());
                                            let id_json = serde_json::to_string(&reset_focus_id)
                                                .unwrap_or_else(|_| "\"\"".to_owned());
                                            let _ = dioxus::document::eval(&format!(
                                                "document.getElementById({id_json})?.focus();"
                                            ));
                                        },
                                        "Reset"
                                    }
                                }
                            }

                            div { class: "{driver_box_cls}",
                                div { class: "min-w-0 flex-1",
                                    label {
                                        r#for: "{sz.input_id}",
                                        class: "label-sc block",
                                        "{driver_label}"
                                    }
                                    input {
                                        id: "{sz.input_id}",
                                        r#type: "text",
                                        inputmode: "numeric",
                                        class: "nums mt-0.5 w-full bg-transparent text-lg font-medium text-value placeholder:text-faint focus:outline-none",
                                        aria_label: "{driver_label}",
                                        aria_invalid: has_err.to_string(),
                                        aria_describedby: if has_err { Some(err_id_input) } else { None },
                                        placeholder: "{sz.placeholder}",
                                        value: "{sz.value}",
                                        oninput: move |ev| sz.on_input.call(ev.value()),
                                        onkeydown: move |ev| {
                                            if ev.key() == Key::Escape && !val_for_esc.is_empty() {
                                                ev.prevent_default();
                                                ev.stop_propagation();
                                                on_reset_key.call(());
                                            }
                                        },
                                    }
                                }
                                div { class: "shrink-0 text-right",
                                    div { class: "text-xs font-medium text-body", "{unit_caption}" }
                                    if let Some(cp) = sz.counterpart {
                                        div { class: "nums text-xs text-muted mt-0.5", "{cp}" }
                                    }
                                }
                            }

                            // Quiet snap / spare currency bar when integer rounding occurred
                            if data.unspent_buy_have.is_some() || data.snap_buy_up.is_some() {
                                div { class: "flex flex-wrap items-center justify-between gap-2 text-xs",
                                    if let Some(unspent) = data.unspent_buy_have {
                                        span { class: "nums text-muted",
                                            "{format_int(unspent)} {buy_unit_for_unspent} spare"
                                        }
                                        if let (Some(used), Some(cb)) = (buy_scaled.map(|p| p.have), on_set_spend_snap) {
                                            button {
                                                r#type: "button",
                                                class: "inline-action-btn h-[26px] px-2 text-xs nums",
                                                onclick: move |_| cb.call(used),
                                                "Use {format_int(used)} {buy_unit_for_unspent}"
                                            }
                                        }
                                    } else if let Some((snap_w, snap_h)) = data.snap_buy_up {
                                        span { class: "nums text-muted",
                                            if buy_scaled.is_some() {
                                                "Snapped to clean integer ratio"
                                            } else {
                                                "Min {format_int(snap_w)} items"
                                            }
                                        }
                                        if let Some(cb) = on_set_units_snap {
                                            button {
                                                r#type: "button",
                                                class: "inline-action-btn h-[26px] px-2 text-xs nums",
                                                onclick: move |_| cb.call(snap_w),
                                                "{format_int(snap_w)} : {format_int(snap_h)}"
                                            }
                                        }
                                    }
                                }
                            }

                            FieldErrorBanner {
                                id: Some(err_id_banner),
                                error: sz.error,
                            }
                        }
                    }
                }
            }

            // Aligned 2-Row Execution Table (Leg | I Want | I Have | Copy)
            div { class: "well overflow-hidden",
                div { class: "grid grid-cols-[44px_1fr_1fr_auto] items-center gap-2 border-b border-line bg-raised px-3 py-1.5",
                    span { class: "label-sc", "Leg" }
                    span { class: "label-sc", "I Want" }
                    span { class: "label-sc", "I Have" }
                    span { class: "label-sc text-right", "Copy" }
                }

                for (idx, leg) in data.legs.into_iter().enumerate() {
                    {
                        let side = leg.side;
                        let side_label = side.label();
                        let side_cls = side.color_cls();
                        let row_border = if idx > 0 { "border-t border-hairline-row" } else { "" };
                        let pair_opt = leg.scaled;
                        let unit_price_str = leg
                            .scaled_unit_price
                            .map(|p| format!("{} {}", format_clean_amount(p), leg.price_unit));
                        let min_ratio_txt = leg.smallest.format_ratio();
                        let snap_sell_units = (side == FaustusLegSide::Sell)
                            .then_some(data.snap_sell_full_units)
                            .flatten();

                        rsx! {
                            div { class: "{row_border}",
                                if let Some(pair) = pair_opt {
                                    {
                                        let ratio_txt = pair.format_ratio();
                                        let row_key = format!("leg-{idx}-{ratio_txt}");
                                        let is_copied = copied_key().as_deref() == Some(row_key.as_str());
                                        let copy_text = ratio_txt.clone();
                                        let clear_key = row_key.clone();
                                        let bus = notif_bus;
                                        let (want_main, want_sub, have_main, have_sub) = match side {
                                            FaustusLegSide::Buy => (
                                                format_int(pair.want),
                                                leg.want_label.clone(),
                                                format!("{} {}", format_int(pair.have), leg.have_label),
                                                unit_price_str.unwrap_or_default(),
                                            ),
                                            FaustusLegSide::Sell => (
                                                format!("{} {}", format_int(pair.want), leg.want_label),
                                                unit_price_str.unwrap_or_default(),
                                                format_int(pair.have),
                                                leg.have_label.clone(),
                                            ),
                                        };

                                        rsx! {
                                            div { class: "grid grid-cols-[44px_1fr_1fr_auto] items-center gap-2 px-3 py-2.5",
                                                span { class: "text-xs font-medium uppercase tracking-wider {side_cls}",
                                                    "{side_label}"
                                                }
                                                div { class: "min-w-0",
                                                    div { class: "nums text-sm font-medium text-value truncate", "{want_main}" }
                                                    div { class: "nums text-xs text-muted truncate", title: "{want_sub}", "{want_sub}" }
                                                }
                                                div { class: "min-w-0",
                                                    div { class: "nums text-sm font-medium text-value truncate", "{have_main}" }
                                                    div { class: "nums text-xs text-muted truncate", title: "{have_sub}", "{have_sub}" }
                                                }
                                                button {
                                                    r#type: "button",
                                                    class: "inline-action-btn copy-confirm-btn h-7 px-2",
                                                    "data-copied": is_copied.to_string(),
                                                    title: "Copy {side_label} Want : Have ratio ({ratio_txt})",
                                                    aria_label: "Copy {side_label} ratio {ratio_txt}",
                                                    onclick: move |_| {
                                                        if copy_to_clipboard(&copy_text) {
                                                            if let Some(prev) = copy_timer.write().take() {
                                                                prev.cancel();
                                                            }
                                                            copied_key.set(Some(clear_key.clone()));
                                                            let ck = clear_key.clone();
                                                            let task = spawn(async move {
                                                                tokio::time::sleep(Duration::from_millis(COPY_FEEDBACK_MS)).await;
                                                                if copied_key.peek().as_deref() == Some(ck.as_str()) {
                                                                    copied_key.set(None);
                                                                }
                                                                copy_timer.set(None);
                                                            });
                                                            copy_timer.set(Some(task));
                                                            if let Some(b) = &bus {
                                                                b.emit(ephemeral_info(format!("Copied {copy_text}")));
                                                            }
                                                        } else if let Some(b) = &bus {
                                                            b.emit(clipboard_error_alert());
                                                        }
                                                    },
                                                    CopyStateGlyph {
                                                        copied: is_copied,
                                                        size: 12,
                                                        copy_class: "text-muted".to_owned(),
                                                        check_class: "text-profit".to_owned(),
                                                    }
                                                }
                                            }
                                            if let Some(left) = leg.leftover_have {
                                                div { class: "flex items-center justify-between gap-2 px-3 pb-2 text-xs",
                                                    span { class: "nums text-warn",
                                                        "{format_int(left)} left over"
                                                    }
                                                    if let (Some(next_u), Some(cb)) = (snap_sell_units, on_set_units_snap) {
                                                        button {
                                                            r#type: "button",
                                                            class: "inline-action-btn h-[26px] px-2 text-xs nums",
                                                            onclick: move |_| cb.call(next_u),
                                                            "Snap {format_int(next_u)}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    div { class: "grid grid-cols-[44px_1fr_auto] items-center gap-2 px-3 py-2.5",
                                        span { class: "text-xs font-medium uppercase tracking-wider {side_cls}",
                                            "{side_label}"
                                        }
                                        div { class: "flex flex-wrap items-center gap-2 min-w-0 text-xs",
                                            span { class: "inline-flex items-center gap-1 text-warn",
                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                if let Some(detail) = leg.unavailable_detail {
                                                    Tip {
                                                        label: leg.unavailable_label.to_owned(),
                                                        detail,
                                                    }
                                                } else {
                                                    span { "{leg.unavailable_label}" }
                                                }
                                            }
                                            span { class: "nums text-faint", "Min {min_ratio_txt}" }
                                        }
                                        if let (Some(next_u), Some(cb)) = (snap_sell_units, on_set_units_snap) {
                                            button {
                                                r#type: "button",
                                                class: "inline-action-btn h-[26px] px-2 text-xs nums",
                                                onclick: move |_| cb.call(next_u),
                                                "Set {format_int(next_u)}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Est. Profit strip
            if let Some((profit_val, profit_unit, secondary)) = profit_summary {
                {
                    let is_pos = profit_val >= 0.0;
                    let bar_cls = if muted {
                        "rounded-[5px] border border-line bg-sunken px-3 py-2 flex items-baseline justify-between gap-2"
                    } else if is_pos {
                        "rounded-[5px] border border-profit-edge bg-profit-tint px-3 py-2 flex items-baseline justify-between gap-2"
                    } else {
                        "rounded-[5px] border border-danger-edge bg-loss-tint px-3 py-2 flex items-baseline justify-between gap-2"
                    };
                    rsx! {
                        div { class: "{bar_cls}",
                            span { class: "label-sc", "Est. Profit" }
                            div { class: "flex items-baseline justify-end gap-1.5 text-right",
                                SignedFigure {
                                    value: profit_val,
                                    unit: profit_unit,
                                    size: FigureSize::Base,
                                    muted,
                                }
                                if let Some(sec) = secondary {
                                    span { class: "nums text-xs text-muted", "{sec}" }
                                }
                            }
                        }
                    }
                }
            }

            // Single unified Track Trade button
            if let Some(draft) = pin_draft {
                TradeTrackBar {
                    draft,
                    disabled_reason: track_disabled_reason,
                    on_open_order,
                    on_open_orders_tab,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::Venue;
    use avarum_core::conversions::ConversionKind;
    use avarum_core::exchange::ResolvedMarket;
    use avarum_core::pricing::{Orientation, PricingCurrency, Side};
    use avarum_core::quotes::{GoldCost, RateKind};
    use avarum_core::spreads::{CrossFarFlags, FarFlags};

    use super::*;

    fn sample_quote(item: &str, ask_rate: f64, bid_rate: f64) -> QuoteInfo {
        QuoteInfo {
            market_id: 1,
            item_path: format!("Metadata/Items/Currency/{item}"),
            item_name: item.to_owned(),
            pricing_path: "Metadata/Items/Currency/CurrencyRerollRare".to_owned(),
            currency: PricingCurrency::Chaos,
            ask_rate,
            bid_rate,
            ask: ask_rate / 100.0,
            bid: bid_rate / 100.0,
            turnover: 50.0,
            buy_listed: 50.0,
            sell_listed: 50.0,
            hours: 12,
            hour: 0,
            rate_kind: RateKind::Live,
            thin: false,
            coarse: true,
            far: false,
            buy_gold_fee: None,
            sell_gold_fee: None,
            velocity: None,
        }
    }

    #[test]
    fn direct_spread_ratios_builds_buy_and_sell_legs_and_flags_tight_budget() {
        let row = SpreadRow {
            market: ResolvedMarket {
                id: 7,
                ggg_id: "c|item".to_owned(),
                orientation: Orientation {
                    pricing: "Metadata/Items/Currency/CurrencyRerollRare".to_owned(),
                    item: "Metadata/Items/Currency/ScarabTest".to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Base,
                },
                item: "Test Scarab".to_owned(),
                item_icon: None,
                pricing: "Chaos Orb".to_owned(),
                pricing_icon: None,
            },
            at: 0,
            hour: 0,
            best: 1.40,
            worst: 1.34,
            buy: 1.35,
            sell: 1.39,
            spread: 1.40 / 1.34 - 1.0,
            middle: (0.03, 0.05),
            now: None,
            hours: 10,
            held: 10,
            far: FarFlags::default(),
            each: Some(0.01),
            turnover: Some(100.0),
            listed: Some(100.0),
            entry: Some(0.0135),
            items: Some(50),
            margin: Some(0.02),
            daily: Some(0.01),
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            effective_cap_div: None,
            day: Vec::new(),
        };

        let ok = direct_spread_ratios(&row, Some(1.0), None).expect("executable 100c");
        assert!(!ok.unexecutable);
        assert_eq!(ok.legs.len(), 2);
        assert_eq!(ok.legs[0].side, FaustusLegSide::Buy);
        assert_eq!(ok.legs[1].side, FaustusLegSide::Sell);
        assert!(ok.legs[0].scaled.is_some());
        assert!(ok.legs[1].scaled.is_some());
        assert!(ok.residual_ratio.unwrap() > 0.0);
        assert!(
            ok.est_profit_native
                .as_ref()
                .is_some_and(|(p, u)| *p > 0.0 && u == "c")
        );
        assert!(ok.est_profit_div.is_some_and(|d| d > 0.0));

        // 0.10 div = 10c -> cannot execute inside [1.34, 1.39].
        let tight = direct_spread_ratios(&row, Some(0.10), None).expect("unexecutable 10c");
        assert!(tight.unexecutable);
        assert_eq!(tight.legs[0].scaled, None);
        assert_eq!(tight.legs[1].scaled, None);
    }

    #[test]
    fn cross_spread_and_conversion_ratios_produce_both_smallest_and_scaled() {
        let cross = CrossSpreadRow {
            id: "1->2".to_owned(),
            item_path: "Metadata/Items/Currency/Omen".to_owned(),
            item: "Omen".to_owned(),
            item_icon: None,
            buy_market_id: 1,
            buy_currency: PricingCurrency::Chaos,
            buy_rate: 40.0,
            buy_div: 0.40,
            buy_each: 0.01,
            buy_cap: 10.0,
            sell_market_id: 2,
            sell_currency: PricingCurrency::Divine,
            sell_rate: 0.50,
            sell_div: 0.50,
            sell_each: 1.0,
            sell_cap: 10.0,
            min_bundle: 2,
            entry: 0.80,
            spread: 0.25,
            items: Some(10),
            margin: Some(1.0),
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            sell_trap: false,
            far: CrossFarFlags::default(),
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            effective_cap_div: None,
            hours: 8,
            held: 8,
            at: 0,
        };
        let cross_data = cross_spread_ratios(&cross, Some(4.0), None).expect("cross ratios");
        assert!(!cross_data.unexecutable);
        assert_eq!(cross_data.legs.len(), 2);
        assert!(cross_data.residual_ratio.unwrap() > 0.0);
        assert!(cross_data.est_profit_div.is_some_and(|d| d > 0.0));

        let conv = ConversionRow {
            id: "oil-1-to-2".to_owned(),
            kind: ConversionKind::Oil,
            venue: Venue::Hideout,
            from_tier: 1,
            to_tier: 2,
            steps: 1,
            ratio: 3,
            out_qty: 1,
            from_path: "Metadata/Items/Currency/OilA".to_owned(),
            from_name: "Clear Oil".to_owned(),
            from_icon: None,
            to_path: "Metadata/Items/Currency/OilB".to_owned(),
            to_name: "Sepia Oil".to_owned(),
            to_icon: None,
            buy: sample_quote("OilA", 1.37, 1.30),
            sell: sample_quote("OilB", 4.60, 4.50),
            aux: Vec::new(),
            input_cost: 0.0411,
            aux_cost: 0.0,
            cost: 0.0411,
            value: 0.045,
            profit: 0.0039,
            margin: 0.0039 / 0.0411,
            buy_cap: 10.0,
            sell_cap: 10.0,
            outputs: 20,
            pass_cost: 0.822,
            pass_profit: Some(0.078),
            gold: GoldCost::default(),
            thin: false,
        };
        let conv_data = conversion_ratios(&conv).expect("conversion ratios");
        assert!(!conv_data.unexecutable);
        assert_eq!(conv_data.legs.len(), 2);
        assert!(conv_data.legs[0].scaled.is_some());
        assert!(conv_data.legs[1].scaled.is_some());

        // outputs == 0 must cap both legs to Some(0) so scaled is None (never unbounded).
        let mut zero_conv = conv.clone();
        zero_conv.outputs = 0;
        let zero_data = conversion_ratios(&zero_conv).expect("zero outputs conversion");
        assert!(zero_data.unexecutable);
        assert!(zero_data.legs.iter().all(|l| l.scaled.is_none()));
    }

    #[test]
    fn direct_spread_matches_engine_at_ieee754_boundary_and_reroll_respects_aux_budget() {
        // IEEE-754 boundary: 0.29 / 0.01 == 28.999999999999996 -> pricing::whole_u64 == 29.
        let row = SpreadRow {
            market: ResolvedMarket {
                id: 9,
                ggg_id: "c|item".to_owned(),
                orientation: Orientation {
                    pricing: "Metadata/Items/Currency/CurrencyRerollRare".to_owned(),
                    item: "Metadata/Items/Currency/BoundaryTest".to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Base,
                },
                item: "Boundary Test".to_owned(),
                item_icon: None,
                pricing: "Chaos Orb".to_owned(),
                pricing_icon: None,
            },
            at: 0,
            hour: 0,
            best: 29.0,
            worst: 28.5,
            buy: 28.5,
            sell: 29.0,
            spread: 29.0 / 28.5 - 1.0,
            middle: (0.01, 0.02),
            now: None,
            hours: 10,
            held: 10,
            far: FarFlags::default(),
            each: Some(0.01),
            turnover: Some(100.0),
            listed: Some(100.0),
            entry: Some(0.285),
            items: Some(100),
            margin: Some(0.5),
            daily: Some(0.2),
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            effective_cap_div: None,
            day: Vec::new(),
        };
        let eng = avarum_core::spreads::budgeted(&row, 0.29);
        let ui = direct_spread_ratios(&eng, Some(0.29), None).expect("boundary ratios");
        assert_eq!(eng.unexecutable, ui.unexecutable);

        // Reroll ratios: unbounded when budget is None, clamps remaining budget after aux_cost when Some.
        let reroll = avarum_core::conversions::RerollRow {
            id: "harvest-test".to_owned(),
            pool_id: "essence".to_owned(),
            pool_label: "Essence".to_owned(),
            venue: Venue::Harvest,
            chained: false,
            chain_label: None,
            ratio: 1,
            from_path: "Metadata/Items/Currency/EssenceA".to_owned(),
            from_name: "Essence A".to_owned(),
            from_icon: None,
            target_path: "Metadata/Items/Currency/EssenceB".to_owned(),
            target_name: "Essence B".to_owned(),
            target_icon: None,
            buy: sample_quote("EssenceA", 1.37, 1.30),
            aux: Vec::new(),
            input_cost: 0.0137,
            aux_cost: 0.08,
            cost: 0.0937,
            value: 0.12,
            profit: 0.0263,
            margin: 0.0263 / 0.0937,
            pays: 0.6,
            lottery: false,
            unpriced: 0,
            pool_size: 4,
            gold: GoldCost::default(),
            thin: false,
        };
        let unbudgeted = reroll_ratios(&reroll, None).expect("unbudgeted reroll");
        assert!(!unbudgeted.unexecutable);
        assert!(unbudgeted.legs[0].scaled.is_some());

        // Budget 0.095 div -> 1 run, remaining after 0.08 div aux_cost is 0.015 div = 1.5c -> max 1c.
        // 1c cannot fit a 1.37 ratio -> unexecutable (never recommends spending > remaining budget).
        let tight_budget = reroll_ratios(&reroll, Some(0.095)).expect("tight reroll");
        assert!(tight_budget.unexecutable);
        assert_eq!(tight_budget.legs[0].scaled, None);

        // Budget 1.0 div -> 10 runs, remaining after 0.80 div aux_cost = 0.20 div = 20c -> executable!
        let ample_budget = reroll_ratios(&reroll, Some(1.0)).expect("ample reroll");
        assert!(!ample_budget.unexecutable);
        let scaled = ample_budget.legs[0].scaled.expect("scaled reroll buy");
        assert!(scaled.have <= 20);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn invest_faustus_ratios_handles_direct_cross_and_gold_capped_out_zero_cap() {
        let direct_play = FaustusPlay {
            id: "d:7".to_owned(),
            kind: avarum_core::invest::FaustusKind::Direct,
            item_path: "Metadata/Items/Currency/ScarabTest".to_owned(),
            item: "Test Scarab".to_owned(),
            item_icon: None,
            buy_market_id: 7,
            sell_market_id: 7,
            buy_currency: PricingCurrency::Chaos,
            sell_currency: PricingCurrency::Chaos,
            buy_rate: 1.35,
            sell_rate: 1.39,
            spread: 1.39 / 1.35 - 1.0,
            entry_div: 0.0135,
            liquidity_cap_div: 100.0,
            effective_cap_div: Some(1.0),
            capital_div: Some(1.0),
            items: Some(50),
            pass_profit_div: Some(0.02),
            daily_div: Some(0.01),
            est_profit_per_hour_div: Some(0.02),
            gold: GoldCost::default(),
            velocity: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            held: 10,
            hours: 10,
            far: false,
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            slot_index: None,
            at: 0,
            backing: FaustusBacking::Direct {
                worst: 1.34,
                best: 1.40,
                each: Some(0.01),
                turnover: Some(100.0),
                listed: Some(100.0),
                pricing_name: "Chaos Orb".to_owned(),
            },
        };
        let ok = invest_faustus_ratios(&direct_play, true, None).expect("direct invest ratios");
        assert!(!ok.unexecutable);
        assert!(ok.legs.iter().all(|l| l.scaled.is_some()));

        // gold_capped_out with effective_cap_div = Some(0.0) must never fall back to unbounded.
        let mut gold_capped = direct_play.clone();
        gold_capped.effective_cap_div = Some(0.0);
        gold_capped.gold_capped_out = true;
        let capped = invest_faustus_ratios(&gold_capped, true, None).expect("gold-capped ratios");
        assert!(capped.unexecutable);
        assert_eq!(capped.unavailable_label, "Over gold");
        assert!(capped.residual_ratio.is_none());
        assert!(capped.legs.iter().all(|l| l.scaled.is_none()));

        // Cross-quote backing forwards has_budget=false cleanly and respects gold_capped_out.
        let cross = CrossSpreadRow {
            id: "1->2".to_owned(),
            item_path: "Metadata/Items/Currency/Omen".to_owned(),
            item: "Omen".to_owned(),
            item_icon: None,
            buy_market_id: 1,
            buy_currency: PricingCurrency::Chaos,
            buy_rate: 40.0,
            buy_div: 0.40,
            buy_each: 0.01,
            buy_cap: 10.0,
            sell_market_id: 2,
            sell_currency: PricingCurrency::Divine,
            sell_rate: 0.50,
            sell_div: 0.50,
            sell_each: 1.0,
            sell_cap: 10.0,
            min_bundle: 2,
            entry: 0.80,
            spread: 0.25,
            items: Some(10),
            margin: Some(1.0),
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            sell_trap: false,
            far: CrossFarFlags::default(),
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            effective_cap_div: None,
            hours: 8,
            held: 8,
            at: 0,
        };
        let cross_play = FaustusPlay {
            id: "c:1->2".to_owned(),
            kind: avarum_core::invest::FaustusKind::Cross,
            item_path: cross.item_path.clone(),
            item: cross.item.clone(),
            item_icon: None,
            buy_market_id: 1,
            sell_market_id: 2,
            buy_currency: PricingCurrency::Chaos,
            sell_currency: PricingCurrency::Divine,
            buy_rate: 40.0,
            sell_rate: 0.50,
            spread: 0.25,
            entry_div: 0.80,
            liquidity_cap_div: 10.0,
            effective_cap_div: Some(4.0),
            capital_div: Some(4.0),
            items: Some(10),
            pass_profit_div: Some(1.0),
            daily_div: Some(0.33),
            est_profit_per_hour_div: None,
            gold: GoldCost::default(),
            velocity: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            held: 8,
            hours: 8,
            far: false,
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            slot_index: None,
            at: 0,
            backing: FaustusBacking::Cross {
                row: Box::new(cross),
            },
        };
        let cross_ok =
            invest_faustus_ratios(&cross_play, false, None).expect("cross invest ratios");
        assert!(!cross_ok.unexecutable);
        assert_eq!(cross_ok.unavailable_label, "Cap too tight");
        assert!(cross_ok.legs.iter().all(|l| l.scaled.is_some()));

        let mut cross_capped = cross_play;
        cross_capped.effective_cap_div = Some(0.0);
        cross_capped.gold_capped_out = true;
        let cc = invest_faustus_ratios(&cross_capped, true, None).expect("cross gold-capped");
        assert!(cc.unexecutable);
        assert_eq!(cc.unavailable_label, "Over gold");
        assert!(cc.legs.iter().all(|l| l.scaled.is_none()));
    }

    #[test]
    fn invest_preserves_whole_number_ratios() {
        // Rune of Renown bought at ~25.08 ex (band low 24.0, sell 57.0) with a
        // 301 ex cap must pick `1 : 25` and scale to `12 : 300`, never `1 : 24` / `12 : 301`.
        let play = FaustusPlay {
            id: "d:42".to_owned(),
            kind: avarum_core::invest::FaustusKind::Direct,
            item_path: "Metadata/Items/SoulCores/RuneRenown".to_owned(),
            item: "Rune of Renown".to_owned(),
            item_icon: None,
            buy_market_id: 42,
            sell_market_id: 42,
            buy_currency: PricingCurrency::Exalted,
            sell_currency: PricingCurrency::Exalted,
            buy_rate: 25.08,
            sell_rate: 57.0,
            spread: 57.0 / 25.08 - 1.0,
            entry_div: 0.2508,
            liquidity_cap_div: 3.01,
            effective_cap_div: Some(3.01),
            capital_div: Some(3.01),
            items: Some(12),
            pass_profit_div: Some(3.83),
            daily_div: Some(1.5),
            est_profit_per_hour_div: Some(1.0),
            gold: GoldCost::default(),
            velocity: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            held: 12,
            hours: 12,
            far: false,
            thin: false,
            unexecutable: false,
            gold_capped_out: false,
            slot_index: None,
            at: 0,
            backing: FaustusBacking::Direct {
                worst: 24.0,
                best: 57.0,
                each: Some(0.01),
                turnover: Some(50.0),
                listed: Some(50.0),
                pricing_name: "Exalted Orb".to_owned(),
            },
        };
        let inv = invest_faustus_ratios(&play, true, None).expect("invest ratios");
        assert!(!inv.unexecutable);
        assert_eq!(inv.legs[0].smallest, RatioPair { want: 1, have: 25 });
        assert_eq!(
            inv.legs[0].scaled,
            Some(RatioPair {
                want: 12,
                have: 300
            })
        );
        assert!((inv.legs[0].smallest_unit_price - 25.0).abs() < 1e-12);
        assert_eq!(inv.legs[0].scaled_unit_price, Some(25.0));
        assert_eq!(inv.legs[1].smallest, RatioPair { want: 57, have: 1 });
        assert_eq!(
            inv.legs[1].scaled,
            Some(RatioPair {
                want: 684,
                have: 12
            })
        );
    }

    #[test]
    fn conversions_preserve_whole_number_and_sub_unit_ratios() {
        // Conversion / Reforge: 4 outputs * ratio 3 = 12 inputs at 25.08 ex -> exact 12 : 300.
        let mut buy_q = sample_quote("RuneRenown", 25.08, 22.0);
        buy_q.currency = PricingCurrency::Exalted;
        let mut sell_q = sample_quote("RuneGreater", 85.08, 84.1);
        sell_q.currency = PricingCurrency::Exalted;
        let conv = ConversionRow {
            id: "reforge-rune".to_owned(),
            kind: ConversionKind::Rune,
            venue: Venue::ReforgingBench,
            from_tier: 1,
            to_tier: 2,
            steps: 1,
            ratio: 3,
            out_qty: 1,
            from_path: buy_q.item_path.clone(),
            from_name: "Rune of Renown".to_owned(),
            from_icon: None,
            to_path: sell_q.item_path.clone(),
            to_name: "Greater Rune".to_owned(),
            to_icon: None,
            buy: buy_q,
            sell: sell_q,
            aux: Vec::new(),
            input_cost: 0.7524,
            aux_cost: 0.0,
            cost: 0.7524,
            value: 0.841,
            profit: 0.0886,
            margin: 0.0886 / 0.7524,
            buy_cap: 50.0,
            sell_cap: 50.0,
            outputs: 4,
            pass_cost: 3.0096,
            pass_profit: Some(0.3544),
            gold: GoldCost::default(),
            thin: false,
        };
        let conv_data = conversion_ratios(&conv).expect("conversion ratios");
        assert!(!conv_data.unexecutable);
        assert_eq!(conv_data.legs[0].smallest, RatioPair { want: 1, have: 25 });
        assert_eq!(
            conv_data.legs[0].scaled,
            Some(RatioPair {
                want: 12,
                have: 300
            })
        );
        assert_eq!(conv_data.legs[1].smallest, RatioPair { want: 84, have: 1 });
        assert_eq!(
            conv_data.legs[1].scaled,
            Some(RatioPair { want: 336, have: 4 })
        );

        // Sub-unit buy leg where `0 < qty < base.want` (ask 0.25 -> base 4:1, need 3 items)
        // must buy 1 base batch (`4 : 1`) instead of truncating `desired_have` to 0.
        let mut sub_conv = conv.clone();
        sub_conv.outputs = 1;
        sub_conv.buy = sample_quote("CheapRune", 0.25, 0.22);
        sub_conv.buy.currency = PricingCurrency::Exalted;
        let sub_data = conversion_ratios(&sub_conv).expect("sub-unit conversion ratios");
        assert!(!sub_data.unexecutable);
        assert_eq!(sub_data.legs[0].smallest, RatioPair { want: 4, have: 1 });
        assert_eq!(
            sub_data.legs[0].scaled,
            Some(RatioPair { want: 4, have: 1 })
        );

        // Non-multiple `qty > base.want` (ask 0.5 -> base 2:1, need 3 items) must round up to 4:2.
        let mut non_mult = conv;
        non_mult.outputs = 1;
        non_mult.buy = sample_quote("HalfRune", 0.5, 0.45);
        non_mult.buy.currency = PricingCurrency::Exalted;
        let non_mult_data = conversion_ratios(&non_mult).expect("non-multiple conversion ratios");
        assert!(!non_mult_data.unexecutable);
        assert_eq!(
            non_mult_data.legs[0].smallest,
            RatioPair { want: 2, have: 1 }
        );
        assert_eq!(
            non_mult_data.legs[0].scaled,
            Some(RatioPair { want: 4, have: 2 })
        );
    }

    #[test]
    fn reroll_preserves_whole_number_ratios() {
        // Reroll: 4 runs * ratio 3 = 12 inputs at 25.08 ex with 3.01 div budget -> exact 12 : 300.
        let mut buy_q = sample_quote("RuneRenown", 25.08, 22.0);
        buy_q.currency = PricingCurrency::Exalted;
        let reroll = avarum_core::conversions::RerollRow {
            id: "soulcore-test".to_owned(),
            pool_id: "soulcore".to_owned(),
            pool_label: "Soul Core".to_owned(),
            venue: Venue::ReforgingBench,
            chained: false,
            chain_label: None,
            ratio: 3,
            from_path: buy_q.item_path.clone(),
            from_name: "Rune of Renown".to_owned(),
            from_icon: None,
            target_path: buy_q.item_path.clone(),
            target_name: "Rune of Renown".to_owned(),
            target_icon: None,
            buy: buy_q,
            aux: Vec::new(),
            input_cost: 0.7524,
            aux_cost: 0.0,
            cost: 0.7524,
            value: 0.90,
            profit: 0.1476,
            margin: 0.1476 / 0.7524,
            pays: 0.5,
            lottery: false,
            unpriced: 0,
            pool_size: 4,
            gold: GoldCost::default(),
            thin: false,
        };
        let reroll_data = reroll_ratios(&reroll, Some(3.01)).expect("reroll ratios");
        assert!(!reroll_data.unexecutable);
        assert_eq!(
            reroll_data.legs[0].smallest,
            RatioPair { want: 1, have: 25 }
        );
        assert_eq!(
            reroll_data.legs[0].scaled,
            Some(RatioPair {
                want: 12,
                have: 300
            })
        );
    }

    #[test]
    fn parse_have_amount_accepts_grouped_integers_and_rejects_invalid_values() {
        assert_eq!(parse_have_amount("").unwrap(), None);
        assert_eq!(parse_have_amount("   ").unwrap(), None);
        assert_eq!(parse_have_amount("250").unwrap(), Some(250));
        assert_eq!(parse_have_amount(" 1,500 ").unwrap(), Some(1_500));
        assert_eq!(parse_have_amount("1_250_000").unwrap(), Some(1_250_000));
        assert_eq!(parse_have_amount("2 500").unwrap(), Some(2_500));

        for bad in [
            "0",
            "-10",
            "12.5",
            "abc",
            "_",
            "___",
            "_ _",
            "1e4",
            "1,50",
            "01,000",
            "99999999999999999999",
        ] {
            let err = parse_have_amount(bad).expect_err(&format!("expected error for {bad:?}"));
            assert_eq!(err, "Amount must be a positive whole number.");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn invest_direct_custom_have_scales_and_warns_over_liquidity() {
        let direct_play = FaustusPlay {
            id: "d:42".to_owned(),
            kind: avarum_core::invest::FaustusKind::Direct,
            item_path: "Metadata/Items/Currency/RuneRenown".to_owned(),
            item: "Rune of Renown".to_owned(),
            item_icon: None,
            buy_market_id: 42,
            sell_market_id: 42,
            buy_currency: PricingCurrency::Exalted,
            sell_currency: PricingCurrency::Exalted,
            buy_rate: 25.08,
            sell_rate: 57.0,
            spread: 57.0 / 25.08 - 1.0,
            entry_div: 0.2508,
            liquidity_cap_div: 5.0, // 500 ex at 0.01 div/ex
            effective_cap_div: Some(0.0),
            capital_div: None,
            items: None,
            pass_profit_div: None,
            daily_div: None,
            est_profit_per_hour_div: None,
            gold: GoldCost::default(),
            velocity: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            held: 18,
            hours: 20,
            far: false,
            thin: false,
            unexecutable: true,
            gold_capped_out: true,
            slot_index: None,
            at: 0,
            backing: FaustusBacking::Direct {
                worst: 24.0,
                best: 58.0,
                each: Some(0.01),
                turnover: Some(5.0),
                listed: Some(5.0),
                pricing_name: "Exalted Orb".to_owned(),
            },
        };

        // Even though gold_capped_out is true, entering Spend(185) scales Buy to 7:175 (10 spare) and Sell to 399:7.
        let resized =
            invest_faustus_ratios(&direct_play, true, Some(FaustusCustomSize::Spend(185)))
                .expect("resized 185 ex");
        assert!(!resized.unexecutable);
        assert_eq!(resized.over_liquidity_detail, None);
        assert_eq!(resized.buy_unit(), Some("ex"));
        assert_eq!(resized.buy_scaled_have(), Some(175));
        assert_eq!(resized.unspent_buy_have, Some(10));
        assert_eq!(
            resized.legs[0].scaled,
            Some(RatioPair { want: 7, have: 175 })
        );
        assert_eq!(
            resized.legs[1].scaled,
            Some(RatioPair { want: 399, have: 7 })
        );
        assert_eq!(resized.est_profit_native, Some((224.0, "ex".to_owned())));

        // Entering Spend(1000) exceeds the 500 ex liquidity cap: still scales, and flags Over liquidity.
        let over_liq =
            invest_faustus_ratios(&direct_play, true, Some(FaustusCustomSize::Spend(1_000)))
                .expect("resized 1000 ex");
        assert!(!over_liq.unexecutable);
        assert_eq!(
            over_liq.legs[0].scaled,
            Some(RatioPair {
                want: 40,
                have: 1_000
            })
        );
        assert_eq!(
            over_liq.legs[1].scaled,
            Some(RatioPair {
                want: 2_280,
                have: 40
            })
        );
        assert!(
            over_liq
                .over_liquidity_detail
                .as_deref()
                .is_some_and(|d| d.contains("1,000 ex") && d.contains("500 ex"))
        );

        // Entering Spend(10) is below minimum ratio (1:25): marks unexecutable with "Too small".
        let too_small =
            invest_faustus_ratios(&direct_play, true, Some(FaustusCustomSize::Spend(10)))
                .expect("10 ex too small");
        assert!(too_small.unexecutable);
        assert_eq!(too_small.unavailable_label, "Too small");
        assert_eq!(too_small.legs[0].scaled, None);
        assert_eq!(too_small.legs[1].scaled, None);
        assert_eq!(too_small.over_liquidity_detail, None);

        // Sizing By Units (14 items) solves Buy 14 : 351 (25.07 ex) and links Sell 798 : 14 (0 left)!
        let by_units =
            invest_faustus_ratios(&direct_play, true, Some(FaustusCustomSize::Units(14)))
                .expect("by units 14");
        assert!(!by_units.unexecutable);
        assert_eq!(
            by_units.legs[0].scaled,
            Some(RatioPair {
                want: 14,
                have: 351
            })
        );
        assert_eq!(
            by_units.legs[1].scaled,
            Some(RatioPair {
                want: 798,
                have: 14
            })
        );
        assert_eq!(by_units.legs[1].leftover_have, None);
        assert_eq!(by_units.est_profit_native, Some((447.0, "ex".to_owned())));
        // 14 items exceeds sell liquidity cap (~500 / 57 = 8 items) -> sell warning.
        assert!(
            by_units.legs[1]
                .over_liquidity_detail
                .as_deref()
                .is_some_and(|d| d.contains("14 items") && d.contains("sell liquidity cap"))
        );
    }

    fn sample_custom_cross_row() -> CrossSpreadRow {
        CrossSpreadRow {
            id: "c:10->11".to_owned(),
            item_path: "Metadata/Items/Currency/CrossScarab".to_owned(),
            item: "Cross Scarab".to_owned(),
            item_icon: None,
            buy_market_id: 10,
            sell_market_id: 11,
            buy_currency: PricingCurrency::Chaos,
            sell_currency: PricingCurrency::Exalted,
            buy_rate: 1.37,
            sell_rate: 1.42,
            buy_div: 0.0137,
            sell_div: 0.0142,
            buy_each: 0.01,
            sell_each: 0.01,
            spread: 0.0142 / 0.0137 - 1.0,
            buy_cap: 1.0,  // 100 c buy liquidity
            sell_cap: 0.2, // 20 ex -> ~14 items sell liquidity
            entry: 0.0137,
            min_bundle: 1,
            items: None,
            margin: None,
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            sell_trap: false,
            far: CrossFarFlags::default(),
            thin: false,
            unexecutable: true,
            gold_capped_out: false,
            effective_cap_div: None,
            hours: 8,
            held: 8,
            at: 0,
        }
    }

    #[test]
    fn cross_custom_have_scales_and_warns_over_liquidity() {
        let cross_row = sample_custom_cross_row();

        // 50c fits buy cap (100c) but buys ~36 items which exceeds sell cap (~14 items).
        let sell_over =
            cross_spread_ratios(&cross_row, Some(0.05), Some(FaustusCustomSize::Spend(50)))
                .expect("cross 50c");
        assert!(!sell_over.unexecutable);
        assert!(sell_over.legs[0].scaled.is_some());
        assert!(sell_over.legs[1].scaled.is_some());
        assert!(
            sell_over
                .over_liquidity_detail
                .as_deref()
                .is_some_and(|d| d.contains("sell liquidity cap"))
        );

        // 250c exceeds buy cap (100c).
        let buy_over =
            cross_spread_ratios(&cross_row, Some(0.05), Some(FaustusCustomSize::Spend(250)))
                .expect("cross 250c");
        assert!(!buy_over.unexecutable);
        assert!(
            buy_over
                .over_liquidity_detail
                .as_deref()
                .is_some_and(|d| d.contains("buy liquidity cap") && d.contains("250 c"))
        );

        // 5c is too small for any profitable integer ratio.
        let cross_small =
            cross_spread_ratios(&cross_row, Some(0.50), Some(FaustusCustomSize::Spend(5)))
                .expect("cross 5c too small");
        assert!(cross_small.unexecutable);
        assert_eq!(cross_small.unavailable_label, "Too small");

        // Sizing By Units (37 items) solves Buy 37 : 51 c and linked Sell 52 ex : 37 items!
        let cross_units =
            cross_spread_ratios(&cross_row, Some(0.05), Some(FaustusCustomSize::Units(37)))
                .expect("cross units 37");
        assert!(!cross_units.unexecutable);
        let bp = cross_units.legs[0].scaled.expect("buy scaled for 37");
        let sp = cross_units.legs[1].scaled.expect("sell scaled for 37");
        assert_eq!(bp.want, 37);
        assert_eq!(bp.have, 51);
        assert_eq!(sp.have, 37);
        assert_eq!(sp.want, 52);
        assert_eq!(cross_units.legs[1].leftover_have, None);
        assert!(cross_units.est_profit_div.is_some_and(|d| d > 0.0));
        assert!(
            cross_units.legs[1]
                .over_liquidity_detail
                .as_deref()
                .is_some_and(|d| d.contains("37 items") && d.contains("sell liquidity cap"))
        );
    }

    #[test]
    fn invest_cross_custom_have_overrides_gold_cap_and_warns_over_liquidity() {
        let cross_row = sample_custom_cross_row();
        let cross_play = FaustusPlay {
            id: "c:10->11".to_owned(),
            kind: avarum_core::invest::FaustusKind::Cross,
            item_path: cross_row.item_path.clone(),
            item: cross_row.item.clone(),
            item_icon: None,
            buy_market_id: cross_row.buy_market_id,
            sell_market_id: cross_row.sell_market_id,
            buy_currency: cross_row.buy_currency,
            sell_currency: cross_row.sell_currency,
            buy_rate: cross_row.buy_rate,
            sell_rate: cross_row.sell_rate,
            spread: cross_row.spread,
            entry_div: cross_row.entry,
            liquidity_cap_div: cross_row.buy_cap,
            effective_cap_div: Some(0.0),
            capital_div: None,
            items: None,
            pass_profit_div: None,
            daily_div: None,
            est_profit_per_hour_div: None,
            gold: GoldCost::default(),
            velocity: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            held: 8,
            hours: 8,
            far: false,
            thin: false,
            unexecutable: true,
            gold_capped_out: true,
            slot_index: None,
            at: 0,
            backing: FaustusBacking::Cross {
                row: Box::new(cross_row),
            },
        };
        let inv_cross =
            invest_faustus_ratios(&cross_play, true, Some(FaustusCustomSize::Spend(250)))
                .expect("gold-capped cross invest override");
        assert!(!inv_cross.unexecutable);
        assert!(inv_cross.legs[0].scaled.is_some());
        assert!(inv_cross.legs[1].scaled.is_some());
        assert!(
            inv_cross
                .over_liquidity_detail
                .as_deref()
                .is_some_and(|d| d.contains("buy liquidity cap") && d.contains("250 c"))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn direct_spread_custom_have_overrides_tight_budget_and_flags_liquidity() {
        let row = SpreadRow {
            market: ResolvedMarket {
                id: 7,
                ggg_id: "c|item".to_owned(),
                orientation: Orientation {
                    pricing: "Metadata/Items/Currency/CurrencyRerollRare".to_owned(),
                    item: "Metadata/Items/Currency/ScarabTest".to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Base,
                },
                item: "Test Scarab".to_owned(),
                item_icon: None,
                pricing: "Chaos Orb".to_owned(),
                pricing_icon: None,
            },
            at: 0,
            hour: 0,
            best: 1.40,
            worst: 1.34,
            buy: 1.35,
            sell: 1.39,
            spread: 1.40 / 1.34 - 1.0,
            middle: (0.03, 0.05),
            now: None,
            hours: 10,
            held: 10,
            far: FarFlags::default(),
            each: Some(0.01),
            turnover: Some(2.0), // 200c liquidity cap
            listed: Some(2.0),
            entry: Some(0.0135),
            items: None,
            margin: None,
            daily: None,
            buy_gold_fee: None,
            sell_gold_fee: None,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            sell_trap: false,
            bid_ask_wall_ratio: None,
            thin: false,
            unexecutable: true,
            gold_capped_out: false,
            effective_cap_div: None,
            day: Vec::new(),
        };

        let within = direct_spread_ratios(&row, Some(0.10), Some(FaustusCustomSize::Spend(100)))
            .expect("100c override");
        assert!(!within.unexecutable);
        assert_eq!(within.over_liquidity_detail, None);
        assert!(within.legs[0].scaled.unwrap().have <= 100);

        let over = direct_spread_ratios(&row, Some(0.10), Some(FaustusCustomSize::Spend(500)))
            .expect("500c override");
        assert!(!over.unexecutable);
        assert!(over.legs[0].scaled.unwrap().have > 200);
        assert!(
            over.over_liquidity_detail
                .as_deref()
                .is_some_and(|d| d.contains("500 c") && d.contains("200 c"))
        );

        // Sizing By Units (37 items at buy=1.35, sell=1.39, best=1.40) -> Buy 37:50 & Sell 51:37 (0 left).
        let by_units = direct_spread_ratios(&row, Some(0.10), Some(FaustusCustomSize::Units(37)))
            .expect("37 items by units");
        assert!(!by_units.unexecutable);
        assert_eq!(
            by_units.legs[0].scaled,
            Some(RatioPair { want: 37, have: 50 })
        );
        assert_eq!(
            by_units.legs[1].scaled,
            Some(RatioPair { want: 51, have: 37 })
        );
        assert_eq!(by_units.legs[1].leftover_have, None);
        assert_eq!(by_units.est_profit_native, Some((1.0, "c".to_owned())));

        // Sizing By Units (1 item) cannot fit profitable integer spread on 1.35->1.39 -> unexecutable.
        let units_too_small =
            direct_spread_ratios(&row, Some(1.0), Some(FaustusCustomSize::Units(1)))
                .expect("1 item too small on 1.35->1.39c");
        assert!(units_too_small.unexecutable);
        assert_eq!(units_too_small.legs[1].scaled, None);
        assert_eq!(units_too_small.legs[1].unavailable_label, "Too small");
        assert_eq!(units_too_small.residual_ratio, None);

        // Gold-capped-out direct and cross rows report "Over gold" with scaled = None,
        // while custom sizing still overrides cleanly.
        let mut gold_direct = row;
        gold_direct.unexecutable = false;
        gold_direct.gold_capped_out = true;
        gold_direct.effective_cap_div = Some(0.0);
        let gd = direct_spread_ratios(&gold_direct, None, None).expect("gold capped direct");
        assert!(gd.unexecutable);
        assert_eq!(gd.unavailable_label, "Over gold");
        assert!(
            gd.legs
                .iter()
                .all(|l| l.scaled.is_none() && l.leftover_have.is_none())
        );
        assert_eq!(gd.snap_buy_up, None);
        assert_eq!(gd.snap_sell_full_units, None);
        assert_eq!(gd.unspent_buy_have, None);
        let direct_override =
            direct_spread_ratios(&gold_direct, None, Some(FaustusCustomSize::Spend(100)))
                .expect("custom spend direct");
        assert!(!direct_override.unexecutable);
        assert!(direct_override.legs.iter().all(|l| l.scaled.is_some()));

        let mut gold_cross = sample_custom_cross_row();
        gold_cross.unexecutable = false;
        gold_cross.gold_capped_out = true;
        gold_cross.effective_cap_div = Some(0.0);
        let gc = cross_spread_ratios(&gold_cross, None, None).expect("gold capped cross");
        assert!(gc.unexecutable);
        assert_eq!(gc.unavailable_label, "Over gold");
        assert!(
            gc.legs
                .iter()
                .all(|l| l.scaled.is_none() && l.leftover_have.is_none())
        );
        assert_eq!(gc.snap_buy_up, None);
        assert_eq!(gc.snap_sell_full_units, None);
        assert_eq!(gc.unspent_buy_have, None);
        let cross_override =
            cross_spread_ratios(&gold_cross, None, Some(FaustusCustomSize::Spend(50)))
                .expect("custom spend cross");
        assert!(!cross_override.unexecutable);
        assert!(cross_override.legs.iter().all(|l| l.scaled.is_some()));
    }

    #[test]
    fn profit_prorates_both_cost_and_revenue_for_mismatched_pairs() {
        // Sell larger than Buy: buy 10 for 100c (10c/ea), sell 20 for 220c (11c/ea).
        // Matched qty = 10 -> cost = 100c, revenue = 110c, profit = +10c, ROI = +10%.
        let buy = RatioPair {
            want: 10,
            have: 100,
        };
        let sell = RatioPair {
            want: 220,
            have: 20,
        };
        let (native, div, roi) = compute_direct_profit(buy, sell, "c", Some(0.01));
        assert!((native.unwrap().0 - 10.0).abs() < 1e-9);
        assert!((div.unwrap() - 0.10).abs() < 1e-9);
        assert!((roi.unwrap() - 0.10).abs() < 1e-9);

        // Sell smaller than Buy: buy 20 for 200c (10c/ea), sell 10 for 110c (11c/ea).
        // Matched qty = 10 -> cost = 100c, revenue = 110c, profit = +10c, ROI = +10%.
        let buy2 = RatioPair {
            want: 20,
            have: 200,
        };
        let sell2 = RatioPair {
            want: 110,
            have: 10,
        };
        let (native2, _, roi2) = compute_direct_profit(buy2, sell2, "c", None);
        assert!((native2.unwrap().0 - 10.0).abs() < 1e-9);
        assert!((roi2.unwrap() - 0.10).abs() < 1e-9);

        // Same symmetry for cross-spread profit (buy in chaos @ 0.01 div, sell in div @ 1.0 div).
        let mut cross = sample_custom_cross_row();
        cross.buy_each = 0.01;
        cross.sell_each = 1.0;
        let (c_profit, c_roi) = compute_cross_profit(
            &cross,
            RatioPair { want: 2, have: 80 },
            RatioPair { want: 2, have: 4 },
        );
        // Matched = 2 items: buy cost = 80 * 0.01 = 0.80 div, sell rev = 2 * (2/4) * 1.0 = 1.00 div -> +0.20 div, +25%.
        assert!((c_profit.unwrap() - 0.20).abs() < 1e-9);
        assert!((c_roi.unwrap() - 0.25).abs() < 1e-9);
    }

    #[test]
    fn checked_snap_helpers_enforce_max_have_amount_and_overflow_safety() {
        assert_eq!(checked_snap_units(10, 5), Some(15));
        assert_eq!(checked_snap_units(0, 0), None);
        assert_eq!(
            checked_snap_units(MAX_HAVE_AMOUNT, 0),
            Some(MAX_HAVE_AMOUNT)
        );
        assert_eq!(checked_snap_units(MAX_HAVE_AMOUNT, 1), None);
        assert_eq!(checked_snap_units(u64::MAX, 1), None);
        assert_eq!(checked_snap_pair(10, 5, 20, 10), Some((15, 30)));
        assert_eq!(checked_snap_pair(MAX_HAVE_AMOUNT, 1, 10, 1), None);
        assert_eq!(checked_snap_pair(10, 1, u64::MAX, 1), None);
    }

    #[test]
    fn buy_ok_but_sell_too_small_marks_trade_unexecutable() {
        // Cross spread: buy 1 item at 40c (exact 1:40 works), sell at 0.50 div/item
        // (needs min_bundle = 2 items to sell for 1 div). Sizing By Units(1) succeeds
        // on Buy (1:40) but Sell cannot fit 1 item -> trade must be unexecutable.
        let mut cross = sample_custom_cross_row();
        cross.buy_currency = PricingCurrency::Chaos;
        cross.buy_rate = 40.0;
        cross.buy_div = 0.40;
        cross.buy_each = 0.01;
        cross.sell_currency = PricingCurrency::Divine;
        cross.sell_rate = 0.50;
        cross.sell_div = 0.50;
        cross.sell_each = 1.0;
        cross.spread = 0.25;
        cross.min_bundle = 2;
        cross.unexecutable = false;
        let data = cross_spread_ratios(&cross, None, Some(FaustusCustomSize::Units(1)))
            .expect("1 item cross spread");
        assert!(data.legs[0].scaled.is_some());
        assert_eq!(data.legs[1].scaled, None);
        assert!(data.unexecutable);
        assert_eq!(data.snap_sell_full_units, Some(2));
    }

    #[test]
    fn carried_raw_on_mode_switch_carries_valid_clears_unexecutable_and_preserves_invalid() {
        // Empty or invalid input -> None (leaves input unchanged).
        assert_eq!(
            carried_raw_on_mode_switch("", FaustusSizeMode::Spend, Some(10), Some(50)),
            None
        );
        assert_eq!(
            carried_raw_on_mode_switch("abc", FaustusSizeMode::Spend, Some(10), Some(50)),
            None
        );
        // Valid custom with in-bounds counterpart -> carries exact counterpart.
        assert_eq!(
            carried_raw_on_mode_switch("10", FaustusSizeMode::Spend, Some(10), Some(50)),
            Some("50".to_owned())
        );
        assert_eq!(
            carried_raw_on_mode_switch("50", FaustusSizeMode::Units, Some(10), Some(50)),
            Some("10".to_owned())
        );
        // Valid custom whose counterpart is None (unexecutable) -> clears to default.
        assert_eq!(
            carried_raw_on_mode_switch("2000", FaustusSizeMode::Spend, None, None),
            Some(String::new())
        );
        // Valid custom whose counterpart exceeds MAX_HAVE_AMOUNT -> clears to default.
        assert_eq!(
            carried_raw_on_mode_switch(
                "1000000000",
                FaustusSizeMode::Spend,
                Some(1_000_000_000),
                Some(MAX_HAVE_AMOUNT + 1),
            ),
            Some(String::new())
        );
    }
}

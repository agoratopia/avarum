//! Shared wire DTOs and pure budget/ratio/sorting helpers for single-market
//! and cross-quote maker spreads.

use serde::{Deserialize, Serialize};

use crate::exchange::ResolvedMarket;
use crate::faustus_ratio;
use crate::pricing::{self, DivineWorth, OutlierFlags, PricingCurrency};
use crate::quotes::{self, BookVelocity, GoldCost};

const COARSE_STEP: f64 = 0.05;

/// Maximum fraction of 24-hour server turnover a single maker realistically captures.
pub const MAKER_VOLUME_SHARE: f64 = 0.20;

/// Coarse-granularity flags for `best` and `worst` rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoarseFlags {
    /// `true` when `best` is in the coarse zone (`0.05 < rate < 20.0`).
    #[serde(default)]
    pub best: bool,
    /// `true` when `worst` is in the coarse zone (`0.05 < rate < 20.0`).
    #[serde(default)]
    pub worst: bool,
}

/// Neighbor far-off flags for `best` and `worst` rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FarFlags {
    /// `true` when `best` differs >25% from its neighboring usual hours' median.
    #[serde(default)]
    pub best: bool,
    /// `true` when `worst` differs >25% from its neighboring usual hours' median.
    #[serde(default)]
    pub worst: bool,
}

/// One hour in a market's 24-hour spread breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpreadDayHour {
    /// Hour timestamp (Unix seconds).
    pub hour: i64,
    /// Mirrored (or raw outlier) `best` rate.
    pub best: f64,
    /// Mirrored (or raw outlier) `worst` rate.
    pub worst: f64,
    /// Hourly traded price (`volume / item_volume`), if both volumes positive.
    pub traded: Option<f64>,
    /// Validated hourly spread (`best / worst - 1`), or `None` if off/coarse.
    pub spread: Option<f64>,
    /// Outlier judgement flags.
    pub outliers: OutlierFlags,
    /// Coarse-rate flags.
    pub coarse: CoarseFlags,
    /// Neighbor far-off flags.
    pub far: FarFlags,
}

/// Single-market maker spread opportunity row.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpreadRow {
    /// Resolved market metadata.
    pub market: ResolvedMarket,
    /// Representative hour timestamp (`usual` stand-in or newest rated hour).
    pub at: i64,
    /// Newest rated hour timestamp.
    pub hour: i64,
    /// Representative `best` rate.
    pub best: f64,
    /// Representative `worst` rate.
    pub worst: f64,
    /// Suggested maker buy price (`centre(best, worst, traded, lower)`).
    pub buy: f64,
    /// Suggested maker sell price (`sell_price(buy, best, lower)`).
    pub sell: f64,
    /// Median hourly spread over the 24-hour window.
    pub spread: f64,
    /// Interquartile range `(q25, q75)` of valid hourly spreads.
    pub middle: (f64, f64),
    /// Current hour spread (`None` if `best` or `worst` is coarse).
    pub now: Option<f64>,
    /// Count of valid non-coarse usual spread hours in the 24-hour window.
    pub hours: usize,
    /// Count of hours in the 24-hour window whose spread held at least the order spread.
    pub held: usize,
    /// Far-off flags at `at` (with `worst` cleared when `buy > worst`).
    pub far: FarFlags,
    /// Pricing currency worth in Divine Orbs, if known.
    pub each: Option<f64>,
    /// 24-hour market volume in Divine Orbs, if `each` is known.
    pub turnover: Option<f64>,
    /// Minimum of buyer and seller midpoint stock in Divine Orbs.
    pub listed: Option<f64>,
    /// Minimum order entry cost in Divine Orbs (`max(buy, 1.0) * each`).
    pub entry: Option<f64>,
    /// Whole item count executable within `min(turnover, listed)`.
    pub items: Option<u64>,
    /// Pass profit in Divine Orbs for `items`.
    pub margin: Option<f64>,
    /// Expected daily profit in Divine Orbs (`margin * held / 24`, capped at
    /// [`MAKER_VOLUME_SHARE`] of 24-hour server turnover during `held` hours).
    pub daily: Option<f64>,
    /// Per-unit gold fee for receiving the item on the buy leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buy_gold_fee: Option<f64>,
    /// Per-unit gold fee for receiving the pricing currency on the sell leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sell_gold_fee: Option<f64>,
    /// Estimated Currency Exchange gold cost and profit per 10k gold.
    #[serde(default)]
    pub gold: GoldCost,
    /// Trailing 24h order-book turnover velocity and queue-clear fill-time estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<BookVelocity>,
    /// Estimated profit per hour in Divine Orbs per Faustus slot (`margin / velocity.round_trip_hours`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_profit_per_hour: Option<f64>,
    /// `true` when maker sell queue clears `>= 3x` slower than buy queue and takes `>= 1h`.
    #[serde(default)]
    pub sell_trap: bool,
    /// Ratio of resting bid wall to resting ask wall (`pricing_stock / (item_stock * traded)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bid_ask_wall_ratio: Option<f64>,
    /// `true` when `hours < 6` or `turnover < 2.0` divines.
    #[serde(default)]
    pub thin: bool,
    /// `true` when no integer Faustus ratio fits the active budget/cap while
    /// preserving a strictly positive maker spread (`sell_effective > buy_effective`).
    #[serde(default)]
    pub unexecutable: bool,
    /// `true` when an active gold budget prevents sizing even the minimum executable order.
    #[serde(default)]
    pub gold_capped_out: bool,
    /// Active capital cap in Divine Orbs after applying Divine and gold budgets (`None` when unbounded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_cap_div: Option<f64>,
    /// Per-hour 24-hour breakdown, newest first.
    #[serde(default)]
    pub day: Vec<SpreadDayHour>,
}

/// Far-off flags on the buy and sell legs of a cross-quote spread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CrossFarFlags {
    /// Buy-market `worst` far-off flag.
    #[serde(default)]
    pub buy: bool,
    /// Sell-market `best` far-off flag.
    #[serde(default)]
    pub sell: bool,
}

/// Cross-quote maker spread row (buy item in one pricing currency, sell in another).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrossSpreadRow {
    /// Stable identifier (`"<buy_market_id>-><sell_market_id>"`).
    pub id: String,
    /// Item metadata path.
    pub item_path: String,
    /// Item display name.
    pub item: String,
    /// Optional cached icon filename.
    pub item_icon: Option<String>,
    /// Buy-side market ID.
    pub buy_market_id: i64,
    /// Buy-side pricing currency.
    pub buy_currency: PricingCurrency,
    /// Buy rate in `buy_currency`.
    pub buy_rate: f64,
    /// Buy price in Divine Orbs.
    pub buy_div: f64,
    /// Buy-side pricing currency worth in Divine Orbs.
    pub buy_each: f64,
    /// Buy-side liquidity cap in Divine Orbs (`min(turnover, listed)`).
    pub buy_cap: f64,
    /// Sell-side market ID.
    pub sell_market_id: i64,
    /// Sell-side pricing currency.
    pub sell_currency: PricingCurrency,
    /// Sell rate in `sell_currency`.
    pub sell_rate: f64,
    /// Sell price in Divine Orbs.
    pub sell_div: f64,
    /// Sell-side pricing currency worth in Divine Orbs.
    pub sell_each: f64,
    /// Sell-side liquidity cap in Divine Orbs (`min(turnover, listed)`).
    pub sell_cap: f64,
    /// Minimum discrete item bundle required to clear whole-unit pricing on both sides.
    pub min_bundle: u64,
    /// Minimum capital required in Divine Orbs.
    pub entry: f64,
    /// Relative spread (`sell_div / buy_div - 1.0`).
    pub spread: f64,
    /// Whole item count executable within both legs' caps.
    pub items: Option<u64>,
    /// Pass profit in Divine Orbs for `items`.
    pub margin: Option<f64>,
    /// Per-unit gold fee for receiving the item on the buy leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buy_gold_fee: Option<f64>,
    /// Per-unit gold fee for receiving the sell pricing currency on the sell leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sell_gold_fee: Option<f64>,
    /// Estimated Currency Exchange gold cost and profit per 10k gold.
    #[serde(default)]
    pub gold: GoldCost,
    /// Combined buy-market and sell-market order-book velocity and fill-time estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<BookVelocity>,
    /// Estimated profit per hour in Divine Orbs per Faustus slot (`margin / velocity.round_trip_hours`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_profit_per_hour: Option<f64>,
    /// `true` when maker sell queue clears `>= 3x` slower than buy queue and takes `>= 1h`.
    #[serde(default)]
    pub sell_trap: bool,
    /// Far-off flags on buy and sell legs.
    pub far: CrossFarFlags,
    /// `true` when either leg, conversion market, or common-hour sample is thin.
    #[serde(default)]
    pub thin: bool,
    /// `true` when no integer Faustus ratio fits the active budget/cap while
    /// preserving a strictly positive cross-quote spread.
    #[serde(default)]
    pub unexecutable: bool,
    /// `true` when an active gold budget prevents sizing even the minimum executable order.
    #[serde(default)]
    pub gold_capped_out: bool,
    /// Active buy-leg capital cap in Divine Orbs after applying Divine and gold budgets (`None` when unbounded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_cap_div: Option<f64>,
    /// Count of common usable non-coarse, non-far hours across buy and sell markets in the last 24h.
    #[serde(default)]
    pub hours: usize,
    /// Count of those common hours where the centered cross-quote spread held positive after live rebalancing.
    #[serde(default)]
    pub held: usize,
    /// Earlier of the two legs' timestamps (Unix seconds).
    pub at: i64,
}

/// Sort order for maker spread rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpreadSort {
    /// Rank by expected daily profit (`margin * held / 24`), solid first.
    Margin,
    /// Rank by order spread percentage (`sell / buy - 1`), solid first.
    Spread,
    /// Rank by pass profit per 10,000 gold spent, solid first.
    Gold,
    /// Rank by estimated profit per hour per Faustus slot, solid first.
    #[serde(rename = "profit_per_hour")]
    ProfitPerHour,
}

/// Complete maker spreads board (single-market + cross-quote spreads).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpreadsBoard {
    /// Newest exchange hour across the board (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Divine Orb worth in base currency, if known.
    pub divine_worth: Option<DivineWorth>,
    /// Single-market spread rows sorted by [`SpreadSort::Margin`].
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<SpreadRow>,
    /// Cross-quote spread rows sorted by profitability.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub cross: Vec<CrossSpreadRow>,
}

/// Returns `true` when a 1-unit step on the cheaper side moves price more than 5%
/// (`0.05 < rate < 20.0`).
pub fn coarse(rate: f64) -> bool {
    if rate >= 1.0 {
        (1.0 / rate) > COARSE_STEP
    } else {
        rate > COARSE_STEP
    }
}

/// Computes relative spread `best / worst - 1.0` when `worst > 0.0`.
pub fn spread(best: f64, worst: f64) -> Option<f64> {
    (worst > 0.0).then_some(best / worst - 1.0)
}

/// Symmetrically trims `(best, worst)` around `traded` when `worst <= traded <= best`.
pub fn mirror(best: f64, worst: f64, traded: Option<f64>) -> (f64, f64) {
    if let Some(t) = traded
        && worst <= t
        && t <= best
    {
        let reach = (best - t).min(t - worst);
        return (t + reach, t - reach);
    }
    (best, worst)
}

/// Computes the maker buy order price centered on `traded` with width `target_spread`.
pub fn centre(best: f64, worst: f64, traded: Option<f64>, target_spread: f64) -> f64 {
    if let Some(t) = traded
        && worst <= t
        && t <= best
    {
        return worst.max(t * 2.0 / (2.0 + target_spread));
    }
    worst
}

/// Computes the maker sell order price capped by `best`.
pub fn sell_price(buy: f64, best: f64, target_spread: f64) -> f64 {
    (buy * (1.0 + target_spread)).min(best)
}

/// Computes relative order spread `sell / buy - 1.0`, returning `0.0` when `buy <= 0.0`.
pub fn order_spread(buy: f64, sell: f64) -> f64 {
    if buy > 0.0 { sell / buy - 1.0 } else { 0.0 }
}

/// Re-sorts single-market spread rows in-place by `sort`.
pub fn sort_rows(rows: &mut [SpreadRow], sort: SpreadSort) {
    match sort {
        SpreadSort::Margin => rows.sort_by(|a, b| {
            let order_sp_a = order_spread(a.buy, a.sell);
            let order_sp_b = order_spread(b.buy, b.sell);
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| a.margin.is_none().cmp(&b.margin.is_none()))
                .then_with(|| b.daily.unwrap_or(0.0).total_cmp(&a.daily.unwrap_or(0.0)))
                .then_with(|| order_sp_b.total_cmp(&order_sp_a))
                .then_with(|| a.market.item.cmp(&b.market.item))
                .then_with(|| a.market.id.cmp(&b.market.id))
        }),
        SpreadSort::Spread => rows.sort_by(|a, b| {
            let order_sp_a = order_spread(a.buy, a.sell);
            let order_sp_b = order_spread(b.buy, b.sell);
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| order_sp_b.total_cmp(&order_sp_a))
                .then_with(|| a.market.item.cmp(&b.market.item))
                .then_with(|| a.market.id.cmp(&b.market.id))
        }),
        SpreadSort::Gold => rows.sort_by(|a, b| {
            let order_sp_a = order_spread(a.buy, a.sell);
            let order_sp_b = order_spread(b.buy, b.sell);
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| {
                    a.gold
                        .profit_per_10k_gold
                        .is_none()
                        .cmp(&b.gold.profit_per_10k_gold.is_none())
                })
                .then_with(|| {
                    b.gold
                        .profit_per_10k_gold
                        .unwrap_or(f64::NEG_INFINITY)
                        .total_cmp(&a.gold.profit_per_10k_gold.unwrap_or(f64::NEG_INFINITY))
                })
                .then_with(|| b.daily.unwrap_or(0.0).total_cmp(&a.daily.unwrap_or(0.0)))
                .then_with(|| order_sp_b.total_cmp(&order_sp_a))
                .then_with(|| a.market.item.cmp(&b.market.item))
                .then_with(|| a.market.id.cmp(&b.market.id))
        }),
        SpreadSort::ProfitPerHour => rows.sort_by(|a, b| {
            let order_sp_a = order_spread(a.buy, a.sell);
            let order_sp_b = order_spread(b.buy, b.sell);
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            let a_pos = a.est_profit_per_hour.is_some_and(|v| v > 0.0);
            let b_pos = b.est_profit_per_hour.is_some_and(|v| v > 0.0);
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| b_pos.cmp(&a_pos))
                .then_with(|| {
                    a.est_profit_per_hour
                        .is_none()
                        .cmp(&b.est_profit_per_hour.is_none())
                })
                .then_with(|| {
                    b.est_profit_per_hour
                        .unwrap_or(f64::NEG_INFINITY)
                        .total_cmp(&a.est_profit_per_hour.unwrap_or(f64::NEG_INFINITY))
                })
                .then_with(|| b.daily.unwrap_or(0.0).total_cmp(&a.daily.unwrap_or(0.0)))
                .then_with(|| order_sp_b.total_cmp(&order_sp_a))
                .then_with(|| a.market.item.cmp(&b.market.item))
                .then_with(|| a.market.id.cmp(&b.market.id))
        }),
    }
}

/// Computes the maximum buy-leg capital in Divine Orbs affordable within `gold_budget`
/// given per-item Divine buy cost `buy_unit_div`, sell rate `sell_rate`, and per-unit
/// Currency Exchange buy/sell gold fees.
pub fn gold_budget_cap_div(
    buy_unit_div: f64,
    sell_rate: f64,
    buy_fee: Option<f64>,
    sell_fee: Option<f64>,
    gold_budget: u64,
) -> Option<f64> {
    let (Some(bf), Some(sf)) = (buy_fee, sell_fee) else {
        return None;
    };
    let gold_per_item = bf + sell_rate * sf;
    if !gold_per_item.is_finite()
        || gold_per_item <= 0.0
        || !buy_unit_div.is_finite()
        || buy_unit_div <= 0.0
    {
        return None;
    }
    let max_items = (pricing::to_f64_u64(gold_budget) / gold_per_item).floor();
    Some(max_items * buy_unit_div)
}

/// Recomputes `(items, margin, daily, gold, est_profit_per_hour, unexecutable)` for a
/// single-market spread row under `budget` (in Divines).
pub fn budgeted(row: &SpreadRow, budget: f64) -> SpreadRow {
    let mut updated = row.clone();
    updated.gold_capped_out = false;
    updated.effective_cap_div = None;
    if budget.is_nan() || budget <= 0.0 || row.entry.is_some_and(|e| e > budget) {
        updated.items = None;
        updated.margin = None;
        updated.daily = None;
        updated.gold = GoldCost::default();
        updated.est_profit_per_hour = None;
        updated.unexecutable = false;
        return updated;
    }
    let cap = match (row.turnover, row.listed) {
        (Some(t), Some(l)) => Some(budget.min(t.min(l))),
        _ => None,
    };
    let (items, margin, unexecutable) =
        compute_feasible_order(row.buy, row.sell, row.worst, row.best, row.each, cap);
    updated.items = items;
    updated.margin = margin;
    updated.unexecutable = unexecutable;
    updated.daily = realistic_daily(items, margin, row.buy, row.sell, row.turnover, row.held);
    updated.gold = spread_gold_cost(items, row.sell, margin, row.buy_gold_fee, row.sell_gold_fee);
    updated.est_profit_per_hour = quotes::est_profit_per_hour(margin, updated.velocity);
    updated
}

/// Recomputes a single-market spread row under optional Divine `budget` and optional
/// Currency Exchange `gold_budget`, setting [`SpreadRow::gold_capped_out`] and
/// [`SpreadRow::effective_cap_div`] when constrained.
pub fn budgeted_with_gold(
    row: &SpreadRow,
    budget: Option<f64>,
    gold_budget: Option<u64>,
) -> SpreadRow {
    if budget.is_none() && gold_budget.is_none() {
        return row.clone();
    }
    if budget.is_some_and(|b| b.is_nan() || b <= 0.0) {
        let mut s = budgeted(row, 0.0);
        s.gold_capped_out = gold_budget == Some(0);
        s.effective_cap_div = Some(0.0);
        return s;
    }
    let liquidity_cap_div = match (row.turnover, row.listed) {
        (Some(t), Some(l)) if t.is_finite() && l.is_finite() => Some(t.min(l).max(0.0)),
        _ => None,
    };
    if gold_budget == Some(0) {
        let mut s = budgeted(row, 0.0);
        s.gold_capped_out = true;
        s.effective_cap_div = Some(0.0);
        return s;
    }

    let mut cap_override = budget;
    let mut gold_capped_out = false;

    if let Some(gb) = gold_budget
        && let Some(each) = row.each.filter(|e| e.is_finite() && *e > 0.0)
        && let Some(g_cap) = gold_budget_cap_div(
            row.buy * each,
            row.sell,
            row.buy_gold_fee,
            row.sell_gold_fee,
            gb,
        )
    {
        if g_cap <= 0.0 {
            gold_capped_out = true;
            cap_override = Some(0.0);
        } else if let Some(entry) = row.entry
            && g_cap < entry
        {
            // Sub-1-unit markets (buy < 1.0) have `entry = 1.0 * each`, which can exceed
            // `floor(1 / buy) * buy * each` even when the minimum 1-unit order fits `gb`.
            if budget.is_none_or(|b| b >= entry) {
                let probe = budgeted(row, entry);
                if probe.unexecutable
                    || (probe.items.is_some() && probe.gold.gold.is_none_or(|g| g <= gb))
                {
                    cap_override = Some(cap_override.map_or(entry, |b| b.min(entry)));
                } else {
                    gold_capped_out = true;
                    cap_override = Some(0.0);
                }
            } else {
                cap_override = Some(cap_override.map_or(g_cap, |b| b.min(g_cap)));
            }
        } else {
            cap_override = Some(cap_override.map_or(g_cap, |b| b.min(g_cap)));
        }
    }

    let mut sized = if gold_capped_out {
        budgeted(row, 0.0)
    } else if let Some(cap) = cap_override {
        let mut s = budgeted(row, cap);
        // Guard against ceil-rounding of gold fees exceeding gold_budget by 1 item.
        if let Some(gb) = gold_budget
            && s.gold.gold.is_some_and(|g| g > gb)
        {
            let actual_g = s.gold.gold.unwrap_or(gb);
            let shrunk =
                (cap * (pricing::to_f64_u64(gb) / pricing::to_f64_u64(actual_g)) * 0.99).max(0.0);
            s = budgeted(row, shrunk);
            if (s.items.is_none() && !s.unexecutable) || s.gold.gold.is_some_and(|g| g > gb) {
                gold_capped_out = true;
                s = budgeted(row, 0.0);
            } else {
                cap_override = Some(shrunk);
            }
        }
        s
    } else {
        row.clone()
    };

    sized.gold_capped_out = gold_capped_out;
    sized.effective_cap_div = if gold_capped_out {
        Some(0.0)
    } else {
        cap_override.map(|c| liquidity_cap_div.map_or(c, |liq| c.min(liq)))
    };
    sized
}

/// Recomputes `(items, margin, gold, est_profit_per_hour, unexecutable)` for a
/// cross-quote spread row under `budget` (in Divines).
pub fn cross_budgeted(row: &CrossSpreadRow, budget: f64) -> CrossSpreadRow {
    let mut updated = row.clone();
    updated.gold_capped_out = false;
    updated.effective_cap_div = None;
    if budget.is_nan() || budget <= 0.0 || row.entry > budget {
        updated.items = None;
        updated.margin = None;
        updated.gold = GoldCost::default();
        updated.est_profit_per_hour = None;
        updated.unexecutable = false;
        return updated;
    }
    let buy_cap = row.buy_cap.min(budget);
    let (items, margin) = compute_cross_order(
        row.buy_rate,
        row.buy_each,
        buy_cap,
        row.sell_rate,
        row.sell_each,
        row.sell_cap,
        row.buy_div,
        row.sell_div,
        row.min_bundle,
    );
    let unexecutable = items.is_some()
        && solve_cross_spread_ratios(row, buy_cap).is_none_or(|sol| !sol.executable);
    if unexecutable {
        updated.items = None;
        updated.margin = None;
        updated.gold = GoldCost::default();
        updated.est_profit_per_hour = None;
        updated.unexecutable = true;
    } else {
        updated.items = items;
        updated.margin = margin;
        updated.gold = spread_gold_cost(
            items,
            row.sell_rate,
            margin,
            row.buy_gold_fee,
            row.sell_gold_fee,
        );
        updated.est_profit_per_hour = quotes::est_profit_per_hour(margin, updated.velocity);
        updated.unexecutable = false;
    }
    updated
}

/// Recomputes a cross-quote spread row under optional Divine `budget` and optional
/// Currency Exchange `gold_budget`, setting [`CrossSpreadRow::gold_capped_out`] and
/// [`CrossSpreadRow::effective_cap_div`] when constrained.
pub fn cross_budgeted_with_gold(
    row: &CrossSpreadRow,
    budget: Option<f64>,
    gold_budget: Option<u64>,
) -> CrossSpreadRow {
    if budget.is_none() && gold_budget.is_none() {
        return row.clone();
    }
    if budget.is_some_and(|b| b.is_nan() || b <= 0.0) {
        let mut s = cross_budgeted(row, 0.0);
        s.gold_capped_out = gold_budget == Some(0);
        s.effective_cap_div = Some(0.0);
        return s;
    }
    if gold_budget == Some(0) {
        let mut s = cross_budgeted(row, 0.0);
        s.gold_capped_out = true;
        s.effective_cap_div = Some(0.0);
        return s;
    }

    let mut cap_override = budget;
    let mut gold_capped_out = false;

    if let Some(gb) = gold_budget
        && let Some(g_cap) = gold_budget_cap_div(
            row.buy_div,
            row.sell_rate,
            row.buy_gold_fee,
            row.sell_gold_fee,
            gb,
        )
    {
        if g_cap <= 0.0 {
            gold_capped_out = true;
            cap_override = Some(0.0);
        } else if g_cap < row.entry {
            if budget.is_none_or(|b| b >= row.entry) {
                let probe = cross_budgeted(row, row.entry);
                if probe.unexecutable
                    || (probe.items.is_some() && probe.gold.gold.is_none_or(|g| g <= gb))
                {
                    cap_override = Some(cap_override.map_or(row.entry, |b| b.min(row.entry)));
                } else {
                    gold_capped_out = true;
                    cap_override = Some(0.0);
                }
            } else {
                cap_override = Some(cap_override.map_or(g_cap, |b| b.min(g_cap)));
            }
        } else {
            cap_override = Some(cap_override.map_or(g_cap, |b| b.min(g_cap)));
        }
    }

    let mut sized = if gold_capped_out {
        cross_budgeted(row, 0.0)
    } else if let Some(cap) = cap_override {
        let mut s = cross_budgeted(row, cap);
        if let Some(gb) = gold_budget
            && s.gold.gold.is_some_and(|g| g > gb)
        {
            let actual_g = s.gold.gold.unwrap_or(gb);
            let shrunk =
                (cap * (pricing::to_f64_u64(gb) / pricing::to_f64_u64(actual_g)) * 0.99).max(0.0);
            s = cross_budgeted(row, shrunk);
            if (s.items.is_none() && !s.unexecutable) || s.gold.gold.is_some_and(|g| g > gb) {
                gold_capped_out = true;
                s = cross_budgeted(row, 0.0);
            } else {
                cap_override = Some(shrunk);
            }
        }
        s
    } else {
        row.clone()
    };

    sized.gold_capped_out = gold_capped_out;
    sized.effective_cap_div = if gold_capped_out {
        Some(0.0)
    } else {
        cap_override.map(|c| c.min(row.buy_cap))
    };
    sized
}

/// Computes Currency Exchange gold cost and efficiency for a maker spread pass
/// of `items` sold at `sell_rate` with `margin` Divine profit.
pub fn spread_gold_cost(
    items: Option<u64>,
    sell_rate: f64,
    margin: Option<f64>,
    buy_fee: Option<f64>,
    sell_fee: Option<f64>,
) -> GoldCost {
    let (Some(n), Some(bf), Some(sf)) = (items, buy_fee, sell_fee) else {
        return GoldCost::default();
    };
    if n == 0 || sell_rate <= 0.0 {
        return GoldCost::default();
    }
    let qty = pricing::to_f64_u64(n);
    let buy_gold = quotes::order_gold(qty, bf);
    let sell_gold = quotes::order_gold(qty * sell_rate, sf);
    quotes::gold_cost(margin, Some(buy_gold.saturating_add(sell_gold)))
}

fn order_items(rate: f64, units: f64) -> u64 {
    if rate <= 0.0 || units <= 0.0 {
        return 0;
    }
    if rate < 1.0 {
        let whole_units = pricing::whole_u64(units);
        pricing::whole_u64(pricing::to_f64_u64(whole_units) / rate)
    } else {
        pricing::whole_u64(units / rate)
    }
}

fn compute_order(
    buy: f64,
    sell: f64,
    each: Option<f64>,
    cap: Option<f64>,
) -> (Option<u64>, Option<f64>) {
    let (Some(each), Some(cap)) = (each, cap) else {
        return (None, None);
    };
    if each <= 0.0 || buy <= 0.0 || sell <= buy {
        return (None, None);
    }
    let units = cap / each;
    let items = order_items(buy, units);
    if items == 0 {
        return (None, None);
    }
    let margin = pricing::to_f64_u64(items) * (sell - buy) * each;
    (Some(items), Some(margin))
}

/// Computes order `(items, margin, unexecutable)` and verifies that an executable
/// integer Faustus ratio pair preserving strictly positive spread
/// (`sell_effective > buy_effective`) exists within `cap / each`.
///
/// When integer quantization eliminates the spread, clears `(items, margin)` to
/// `(None, None)` and returns `unexecutable = true`.
pub fn compute_feasible_order(
    buy: f64,
    sell: f64,
    worst: f64,
    best: f64,
    each: Option<f64>,
    cap: Option<f64>,
) -> (Option<u64>, Option<f64>, bool) {
    let (items, margin) = compute_order(buy, sell, each, cap);
    let (Some(each), Some(cap)) = (each, cap) else {
        return (items, margin, false);
    };
    if items.is_none() || each <= 0.0 || cap <= 0.0 || buy <= 0.0 || sell <= buy {
        return (items, margin, false);
    }
    let max_have_pricing = pricing::whole_u64(cap / each);
    let buy_low = worst.min(buy);
    let sell_high = best.max(sell);
    let executable = faustus_ratio::solve_spread_ratios(
        buy,
        buy_low,
        sell,
        sell,
        buy,
        sell_high,
        Some(max_have_pricing),
    )
    .is_some_and(|sol| sol.executable);

    if executable {
        (items, margin, false)
    } else {
        (None, None, true)
    }
}

/// Shared Faustus integer-ratio solution for a cross-quote spread row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossSpreadRatioSolution {
    /// Buy-leg rational solution (`want` = items, `have` = buy pricing currency).
    pub buy: faustus_ratio::RatioSolution,
    /// Sell-leg rational solution (`want` = sell pricing currency, `have` = items).
    pub sell: faustus_ratio::RatioSolution,
    /// Residual net cross-quote spread after integer rounding (`> 0` when `executable`).
    pub residual_spread: Option<f64>,
    /// `true` when both scaled integer legs exist within liquidity/budget caps and
    /// preserve a strictly positive cross-quote net spread.
    pub executable: bool,
}

/// Returns the maximum sellable item count implied by `row.sell_cap` in the
/// sell market's currency, or `None` when sell cap/rate inputs are invalid.
pub fn cross_spread_sell_cap_items(row: &CrossSpreadRow) -> Option<u64> {
    if !row.sell_cap.is_finite()
        || row.sell_cap < 0.0
        || !row.sell_each.is_finite()
        || row.sell_each <= 0.0
        || !row.sell_rate.is_finite()
        || row.sell_rate <= 0.0
    {
        return None;
    }
    Some(order_items(row.sell_rate, row.sell_cap / row.sell_each))
}

/// Solves executable integer Faustus buy and sell ratios for a cross-quote spread
/// under `buy_cap` (in Divines) and `row.sell_cap`, shared between server-side
/// feasibility checks and the `avarum-desktop` detail pane.
pub fn solve_cross_spread_ratios(
    row: &CrossSpreadRow,
    buy_cap: f64,
) -> Option<CrossSpreadRatioSolution> {
    solve_cross_spread_ratios_raw(
        row.buy_rate,
        row.buy_div,
        row.buy_each,
        buy_cap,
        row.sell_rate,
        row.sell_div,
        row.sell_each,
        row.sell_cap,
        row.spread,
    )
}

/// Solves executable integer Faustus buy and sell ratios for a cross-quote spread
/// sized directly to an explicit whole-number `max_have_buy` quantity in the
/// buy leg's pricing currency, ignoring buy/sell liquidity caps so the user can
/// size an order to arbitrary currency on hand.
pub fn solve_cross_spread_ratios_for_have(
    row: &CrossSpreadRow,
    max_have_buy: u64,
) -> Option<CrossSpreadRatioSolution> {
    if max_have_buy == 0 {
        return None;
    }
    solve_cross_spread_ratios_with_caps(
        row.buy_rate,
        row.buy_div,
        row.sell_rate,
        row.sell_div,
        row.spread,
        max_have_buy,
        None,
    )
}

/// Solves only the buy leg of a cross-quote [`CrossSpreadRow`] sized to an
/// explicit user-supplied `buy_items` unit count (preferring an exact-stack in-band
/// ratio and falling back to clean multiples when impossible).
pub fn solve_cross_buy_ratio_for_items(
    row: &CrossSpreadRow,
    buy_items: u64,
) -> Option<faustus_ratio::RatioSolution> {
    if !row.buy_rate.is_finite()
        || row.buy_rate <= 0.0
        || !row.spread.is_finite()
        || row.spread <= 0.0
    {
        return None;
    }
    let buy_low = row.buy_rate * (1.0 - 1.0e-12);
    let mid_factor = (1.0 + row.spread).sqrt();
    let buy_high_1 = row.buy_rate * mid_factor;
    let centered = faustus_ratio::solve_buy_ratio_for_exact_want(
        row.buy_rate,
        buy_low,
        buy_high_1,
        buy_items,
    )?;
    if centered.executable {
        return Some(centered);
    }
    let buy_high_2 = (row.buy_rate * (1.0 + row.spread)) * (1.0 - 1.0e-12);
    if buy_high_2 >= buy_low
        && let Some(wider) = faustus_ratio::solve_buy_ratio_for_exact_want(
            row.buy_rate,
            buy_low,
            buy_high_2,
            buy_items,
        )
        && wider.executable
    {
        return Some(wider);
    }
    Some(centered)
}

/// Solves only the Sell leg of a cross-quote spread for a user-supplied `sell_items`
/// stack, optionally clamping the sell band strictly above `min_sell_rate` (such as
/// the realized buy leg's equivalent unit price in `sell_currency`).
pub fn solve_cross_sell_ratio_for_items_above(
    row: &CrossSpreadRow,
    sell_items: u64,
    min_sell_rate: Option<f64>,
) -> Option<faustus_ratio::RatioSolution> {
    if !row.sell_rate.is_finite()
        || row.sell_rate <= 0.0
        || !row.spread.is_finite()
        || row.spread <= 0.0
    {
        return None;
    }
    let sell_high = row.sell_rate * (1.0 + 1.0e-12);
    let floor = min_sell_rate
        .filter(|r| r.is_finite() && *r > 0.0)
        .map(|r| (r * (1.0 + 1.0e-12)).min(sell_high));
    let mid_factor = (1.0 + row.spread).sqrt();
    let sell_low_1 = match floor {
        Some(f) => (row.sell_rate / mid_factor).max(f),
        None => row.sell_rate / mid_factor,
    };
    let centered = faustus_ratio::solve_ratio_for_exact_have(
        row.sell_rate,
        sell_low_1,
        sell_high,
        sell_items,
    )?;
    if centered.executable {
        return Some(centered);
    }
    let base_low_2 = (row.sell_rate / (1.0 + row.spread)) * (1.0 + 1.0e-12);
    let sell_low_2 = match floor {
        Some(f) => base_low_2.max(f),
        None => base_low_2,
    };
    if sell_low_2 <= sell_high
        && let Some(wider) = faustus_ratio::solve_ratio_for_exact_have(
            row.sell_rate,
            sell_low_2,
            sell_high,
            sell_items,
        )
        && wider.executable
    {
        return Some(wider);
    }
    Some(centered)
}

/// Solves only the Sell leg of a cross-quote spread for a user-supplied `sell_items` stack.
pub fn solve_cross_sell_ratio_for_items(
    row: &CrossSpreadRow,
    sell_items: u64,
) -> Option<faustus_ratio::RatioSolution> {
    solve_cross_sell_ratio_for_items_above(row, sell_items, None)
}

/// Solves executable integer Faustus buy and sell ratios from raw cross-quote
/// spread parameters and buy/sell liquidity caps (in Divines).
#[allow(clippy::too_many_arguments)]
pub fn solve_cross_spread_ratios_raw(
    buy_rate: f64,
    buy_div: f64,
    buy_each: f64,
    buy_cap: f64,
    sell_rate: f64,
    sell_div: f64,
    sell_each: f64,
    sell_cap: f64,
    spread: f64,
) -> Option<CrossSpreadRatioSolution> {
    if !buy_cap.is_finite()
        || buy_cap <= 0.0
        || !sell_cap.is_finite()
        || sell_cap <= 0.0
        || !buy_each.is_finite()
        || buy_each <= 0.0
        || !sell_each.is_finite()
        || sell_each <= 0.0
        || !sell_rate.is_finite()
        || sell_rate <= 0.0
    {
        return None;
    }

    let max_have_buy = pricing::whole_u64(buy_cap / buy_each);
    let max_sell_items = order_items(sell_rate, sell_cap / sell_each);
    solve_cross_spread_ratios_with_caps(
        buy_rate,
        buy_div,
        sell_rate,
        sell_div,
        spread,
        max_have_buy,
        Some(max_sell_items),
    )
}

#[allow(clippy::too_many_arguments)]
fn solve_cross_spread_ratios_with_caps(
    buy_rate: f64,
    buy_div: f64,
    sell_rate: f64,
    sell_div: f64,
    spread: f64,
    max_have_buy: u64,
    max_sell_items: Option<u64>,
) -> Option<CrossSpreadRatioSolution> {
    if !buy_rate.is_finite()
        || buy_rate <= 0.0
        || !sell_rate.is_finite()
        || sell_rate <= 0.0
        || !buy_div.is_finite()
        || buy_div <= 0.0
        || !sell_div.is_finite()
        || sell_div <= 0.0
        || !spread.is_finite()
        || spread <= 0.0
    {
        return None;
    }

    let cap_sell = |want: u64| max_sell_items.map_or(want, |cap| want.min(cap));
    let buy_low = buy_rate * (1.0 - 1.0e-12);
    let sell_high = sell_rate * (1.0 + 1.0e-12);
    // Geometric split guarantees buy_high_div == sell_low_div (zero overlap).
    let mid_factor = (1.0 + spread).sqrt();

    let eval_pair = |buy_sol: faustus_ratio::RatioSolution,
                     sell_sol: faustus_ratio::RatioSolution|
     -> Option<CrossSpreadRatioSolution> {
        let (Some(bp), Some(sp)) = (buy_sol.scaled, sell_sol.scaled) else {
            return None;
        };
        if !buy_sol.executable || !sell_sol.executable {
            return None;
        }
        let buy_eff = bp.inverse_rate();
        let sell_eff = sp.effective_rate();
        let adj_buy = (buy_eff / buy_rate) * buy_div;
        let adj_sell = (sell_eff / sell_rate) * sell_div;
        if adj_buy > 0.0 && adj_sell > adj_buy + 1.0e-12 {
            Some(CrossSpreadRatioSolution {
                buy: buy_sol,
                sell: sell_sol,
                residual_spread: Some(adj_sell / adj_buy - 1.0),
                executable: true,
            })
        } else {
            None
        }
    };

    // Strategy 1: symmetric geometric split around the cross-quote midpoint.
    let buy_high_1 = buy_rate * mid_factor;
    let sell_low_1 = sell_rate / mid_factor;
    let buy_sol_1 = faustus_ratio::solve_ratio(
        1.0 / buy_rate,
        1.0 / buy_high_1,
        1.0 / buy_low,
        Some(max_have_buy),
    )?;
    let sell_cap_1 = buy_sol_1.scaled.map_or(0, |bp| cap_sell(bp.want));
    let sell_sol_1 =
        faustus_ratio::solve_ratio(sell_rate, sell_low_1, sell_high, Some(sell_cap_1))?;
    if let Some(win) = eval_pair(buy_sol_1, sell_sol_1) {
        return Some(win);
    }

    // Strategy 2: allow full positive-spread buy band, then constrain sell_low strictly
    // above the realized buy Divine cost (mirrors `solve_spread_ratios`).
    let buy_high_2 = buy_rate * (1.0 + spread) * (1.0 - 1.0e-12);
    if buy_high_2 > buy_low
        && let Some(buy_sol_2) = faustus_ratio::solve_ratio(
            1.0 / buy_rate,
            1.0 / buy_high_2,
            1.0 / buy_low,
            Some(max_have_buy),
        )
        && buy_sol_2.executable
        && let Some(bp) = buy_sol_2.scaled
    {
        let adj_buy = (bp.inverse_rate() / buy_rate) * buy_div;
        let req_sell_low = (adj_buy * sell_rate / sell_div) * (1.0 + 1.0e-12);
        let sell_cap_2 = cap_sell(bp.want);
        if req_sell_low < sell_high
            && sell_cap_2 > 0
            && let Some(sell_sol_2) =
                faustus_ratio::solve_ratio(sell_rate, req_sell_low, sell_high, Some(sell_cap_2))
            && let Some(win) = eval_pair(buy_sol_2, sell_sol_2)
        {
            return Some(win);
        }
    }

    Some(CrossSpreadRatioSolution {
        buy: buy_sol_1,
        sell: sell_sol_1,
        residual_spread: None,
        executable: false,
    })
}

/// Computes realistic daily profit in Divine Orbs by taking the minimum of the
/// single-pass daily estimate (`margin * held / 24`) and [`MAKER_VOLUME_SHARE`]
/// of 24-hour server turnover captured during `held` hours.
pub fn realistic_daily(
    items: Option<u64>,
    margin: Option<f64>,
    buy: f64,
    sell: f64,
    turnover: Option<f64>,
    held: usize,
) -> Option<f64> {
    let margin = margin?;
    let held_frac = pricing::to_f64_usize(held) / 24.0;
    let pass_daily = margin * held_frac;
    let (Some(count), Some(turnover)) = (items, turnover) else {
        return Some(pass_daily);
    };
    if count == 0 || buy <= 0.0 || sell <= buy || turnover <= 0.0 {
        return Some(pass_daily);
    }
    let share_cap_daily = turnover * MAKER_VOLUME_SHARE * held_frac * order_spread(buy, sell);
    Some(pass_daily.min(share_cap_daily))
}

/// Computes executable whole-item count and pass Divine margin for a cross-quote
/// spread bounded by both legs' liquidity caps and `min_bundle`.
#[allow(clippy::too_many_arguments)]
pub fn compute_cross_order(
    buy_rate: f64,
    buy_each: f64,
    buy_cap: f64,
    sell_rate: f64,
    sell_each: f64,
    sell_cap: f64,
    buy_div: f64,
    sell_div: f64,
    min_bundle: u64,
) -> (Option<u64>, Option<f64>) {
    let can_buy = order_items(buy_rate, buy_cap / buy_each);
    let can_sell = order_items(sell_rate, sell_cap / sell_each);
    let count = can_buy.min(can_sell);
    if count >= min_bundle {
        let margin = pricing::to_f64_u64(count) * (sell_div - buy_div);
        (Some(count), Some(margin))
    } else {
        (None, None)
    }
}

/// Sorts cross-quote spread rows solid-first, highest held-weighted daily margin first.
pub fn sort_cross_rows(rows: &mut [CrossSpreadRow]) {
    sort_cross_rows_by(rows, SpreadSort::Margin);
}

/// Re-sorts cross-quote spread rows in-place according to `sort`.
pub fn sort_cross_rows_by(rows: &mut [CrossSpreadRow], sort: SpreadSort) {
    match sort {
        SpreadSort::Margin => rows.sort_by(|a, b| {
            let eff_a = a.margin.unwrap_or(0.0) * pricing::to_f64_usize(a.held) / 24.0;
            let eff_b = b.margin.unwrap_or(0.0) * pricing::to_f64_usize(b.held) / 24.0;
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| a.margin.is_none().cmp(&b.margin.is_none()))
                .then_with(|| eff_b.total_cmp(&eff_a))
                .then_with(|| b.margin.unwrap_or(0.0).total_cmp(&a.margin.unwrap_or(0.0)))
                .then_with(|| b.spread.total_cmp(&a.spread))
                .then_with(|| a.item.cmp(&b.item))
                .then_with(|| a.id.cmp(&b.id))
        }),
        SpreadSort::Spread => rows.sort_by(|a, b| {
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| b.spread.total_cmp(&a.spread))
                .then_with(|| b.margin.unwrap_or(0.0).total_cmp(&a.margin.unwrap_or(0.0)))
                .then_with(|| a.item.cmp(&b.item))
                .then_with(|| a.id.cmp(&b.id))
        }),
        SpreadSort::Gold => rows.sort_by(|a, b| {
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| {
                    a.gold
                        .profit_per_10k_gold
                        .is_none()
                        .cmp(&b.gold.profit_per_10k_gold.is_none())
                })
                .then_with(|| {
                    b.gold
                        .profit_per_10k_gold
                        .unwrap_or(f64::NEG_INFINITY)
                        .total_cmp(&a.gold.profit_per_10k_gold.unwrap_or(f64::NEG_INFINITY))
                })
                .then_with(|| b.margin.unwrap_or(0.0).total_cmp(&a.margin.unwrap_or(0.0)))
                .then_with(|| b.spread.total_cmp(&a.spread))
                .then_with(|| a.item.cmp(&b.item))
                .then_with(|| a.id.cmp(&b.id))
        }),
        SpreadSort::ProfitPerHour => rows.sort_by(|a, b| {
            let a_blocked = a.unexecutable || a.gold_capped_out;
            let b_blocked = b.unexecutable || b.gold_capped_out;
            let a_pos = a.est_profit_per_hour.is_some_and(|v| v > 0.0);
            let b_pos = b.est_profit_per_hour.is_some_and(|v| v > 0.0);
            a_blocked
                .cmp(&b_blocked)
                .then_with(|| a.thin.cmp(&b.thin))
                .then_with(|| b_pos.cmp(&a_pos))
                .then_with(|| {
                    a.est_profit_per_hour
                        .is_none()
                        .cmp(&b.est_profit_per_hour.is_none())
                })
                .then_with(|| {
                    b.est_profit_per_hour
                        .unwrap_or(f64::NEG_INFINITY)
                        .total_cmp(&a.est_profit_per_hour.unwrap_or(f64::NEG_INFINITY))
                })
                .then_with(|| b.margin.unwrap_or(0.0).total_cmp(&a.margin.unwrap_or(0.0)))
                .then_with(|| b.spread.total_cmp(&a.spread))
                .then_with(|| a.item.cmp(&b.item))
                .then_with(|| a.id.cmp(&b.id))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coarse_and_mirror_match_exact_boundaries() {
        assert!(!coarse(20.0));
        assert!(coarse(19.9));
        assert!(coarse(1.0));
        assert!(coarse(0.051));
        assert!(!coarse(0.05));

        let (b, w) = mirror(210.0, 195.0, Some(200.0));
        assert!((b - 205.0).abs() < 1e-12);
        assert!((w - 195.0).abs() < 1e-12);
    }
}

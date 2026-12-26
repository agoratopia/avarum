//! Shared Currency Exchange quote wire types, gold-cost primitives, and
//! order-book velocity/skew metrics.

use std::collections::HashMap;
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};

use crate::pricing::{self, PricingCurrency};

/// Minimum 24-hour market turnover in Divine Orbs before a quote is marked thin.
pub const FLOOR_DIVINES: f64 = 2.0;

/// Minimum usable hours in the last 24 hours before a quote is marked thin.
pub const MIN_HOURS: usize = 6;

/// Maximum IQR-to-median dispersion ratio (`(q75 - q25) / median`) before
/// order-book velocity is flagged as volatile.
pub const VELOCITY_VOLATILE_IQR_RATIO: f64 = 1.5;

/// Minimum fill-time ratio between the slower and faster maker queue before a
/// market is flagged as one-sided (`Sell trap` or `Buy slow`).
pub const FILL_SKEW_THRESHOLD: f64 = 3.0;

/// Minimum queue fill time in hours on the slower side before one-sided skew is
/// flagged (avoids false positives on sub-hour fast markets).
pub const FILL_SKEW_MIN_HOURS: f64 = 1.0;

/// Gold denominator (`10,000` gold) used for [`GoldCost::profit_per_10k_gold`].
pub const GOLD_EFFICIENCY_SCALE: f64 = 10_000.0;

/// Order-book turnover velocity and queue-clear fill-time estimate derived from
/// trailing 24-hour usable hourly observations.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BookVelocity {
    /// Trailing 24h median buy-side hourly turnover (`hourly_item_volume / midpoint_item_stock`).
    /// Units: resting ask-book depths cleared per hour (`x/hr`).
    pub buy_turnover: f64,
    /// Trailing 24h median sell-side hourly turnover (`hourly_pricing_volume / midpoint_pricing_stock`).
    /// Units: resting bid-book depths cleared per hour (`x/hr`).
    pub sell_turnover: f64,
    /// Estimated hours to clear the resting buy-side queue (`1.0 / buy_turnover`).
    pub buy_fill_hours: f64,
    /// Estimated hours to clear the resting sell-side queue (`1.0 / sell_turnover`).
    pub sell_fill_hours: f64,
    /// Combined round-trip estimated fill time in hours (`buy_fill_hours + sell_fill_hours`).
    pub round_trip_hours: f64,
    /// Number of usable 24h hours with positive volume and stock on both sides.
    pub sample_hours: usize,
    /// `true` when velocity has fewer than [`MIN_HOURS`] usable samples or wide
    /// hourly dispersion (`(q75 - q25) / median > VELOCITY_VOLATILE_IQR_RATIO`).
    #[serde(default)]
    pub volatile: bool,
}

impl BookVelocity {
    /// Converts book-side (taker) velocity into maker limit-order queue orientation:
    /// a maker buy order joins the bid queue (`pricing_stock`), and a maker sell
    /// order joins the ask queue (`item_stock`).
    #[must_use]
    pub const fn maker_view(self) -> Self {
        Self {
            buy_turnover: self.sell_turnover,
            sell_turnover: self.buy_turnover,
            buy_fill_hours: self.sell_fill_hours,
            sell_fill_hours: self.buy_fill_hours,
            round_trip_hours: self.round_trip_hours,
            sample_hours: self.sample_hours,
            volatile: self.volatile,
        }
    }

    /// Ratio (`>= 1.0`) of the slower queue fill time to the faster queue fill time,
    /// or `None` when either queue fill time is non-positive or non-finite.
    #[must_use]
    pub fn fill_skew_ratio(self) -> Option<f64> {
        if !self.buy_fill_hours.is_finite()
            || !self.sell_fill_hours.is_finite()
            || self.buy_fill_hours <= 0.0
            || self.sell_fill_hours <= 0.0
        {
            return None;
        }
        let ratio = self.buy_fill_hours.max(self.sell_fill_hours)
            / self.buy_fill_hours.min(self.sell_fill_hours);
        ratio.is_finite().then_some(ratio)
    }

    /// Returns `true` when the sell queue clears at least [`FILL_SKEW_THRESHOLD`]x
    /// slower than the buy queue and takes at least [`FILL_SKEW_MIN_HOURS`] hours
    /// (a one-sided maker sell trap).
    #[must_use]
    pub fn is_sell_trap(self) -> bool {
        self.sell_fill_hours.is_finite()
            && self.buy_fill_hours.is_finite()
            && self.sell_fill_hours >= FILL_SKEW_MIN_HOURS
            && self.buy_fill_hours > 0.0
            && self.sell_fill_hours >= self.buy_fill_hours * FILL_SKEW_THRESHOLD
    }

    /// Returns `true` when the buy queue clears at least [`FILL_SKEW_THRESHOLD`]x
    /// slower than the sell queue and takes at least [`FILL_SKEW_MIN_HOURS`] hours.
    #[must_use]
    pub fn is_buy_slow(self) -> bool {
        self.buy_fill_hours.is_finite()
            && self.sell_fill_hours.is_finite()
            && self.buy_fill_hours >= FILL_SKEW_MIN_HOURS
            && self.sell_fill_hours > 0.0
            && self.buy_fill_hours >= self.sell_fill_hours * FILL_SKEW_THRESHOLD
    }
}

/// Whether a quote came from a clean live mirrored hour or fell back to 24h traded price.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RateKind {
    /// Derived from the newest clean, non-outlier rated hour (mirrored around traded price).
    Live,
    /// Fallback to the 24-hour volume-weighted traded price when no usable hour exists.
    Traded,
    /// Forward-compatibility fallback for quote rate kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

/// One oriented currency-priced market quote normalized into Divine Orbs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuoteInfo {
    /// Surrogate market ID (`cx_markets.id`).
    pub market_id: i64,
    /// Item metadata path.
    pub item_path: String,
    /// Item display name.
    pub item_name: String,
    /// Pricing currency metadata path.
    pub pricing_path: String,
    /// Pricing currency descriptor.
    pub currency: PricingCurrency,
    /// Ask rate (`best`) in pricing currency units.
    pub ask_rate: f64,
    /// Bid rate (`worst`) in pricing currency units.
    pub bid_rate: f64,
    /// Ask price normalized to Divine Orbs.
    pub ask: f64,
    /// Bid price normalized to Divine Orbs.
    pub bid: f64,
    /// 24-hour market volume normalized to Divine Orbs.
    pub turnover: f64,
    /// Midpoint seller item stock value in Divine Orbs at `ask`.
    pub buy_listed: f64,
    /// Midpoint buyer pricing stock value in Divine Orbs.
    pub sell_listed: f64,
    /// Count of usable rated hours in the last 24 hours.
    pub hours: usize,
    /// Timestamp of the hour this quote reflects (Unix seconds).
    pub hour: i64,
    /// Live mirrored rate vs 24h traded fallback.
    pub rate_kind: RateKind,
    /// `true` when fallback traded, turnover < `FLOOR_DIVINES`, `hours < MIN_HOURS`,
    /// `coarse`, or `far`.
    #[serde(default)]
    pub thin: bool,
    /// `true` when `ask_rate` or `bid_rate` falls in the coarse integer-tick zone (`0.05 < rate < 20.0`).
    #[serde(default)]
    pub coarse: bool,
    /// `true` when the picked live hour's `ask_rate` or `bid_rate` jumps >25% from neighboring usual hours.
    #[serde(default)]
    pub far: bool,
    /// Per-unit Currency Exchange gold fee paid when receiving `item_path` (buy leg).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buy_gold_fee: Option<f64>,
    /// Per-unit Currency Exchange gold fee paid when receiving `pricing_path` (sell leg).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sell_gold_fee: Option<f64>,
    /// Trailing 24h order-book turnover velocity and queue-clear fill-time estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<BookVelocity>,
}

/// Estimated Currency Exchange gold cost and efficiency (`profit` per 10,000 gold).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct GoldCost {
    /// Total estimated gold spent across Currency Exchange orders, or `None` when
    /// fee data is unavailable or the craft is not CX-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<u64>,
    /// Expected/pass profit per 10,000 gold spent, or `None` when `gold` is `None` or `0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_per_10k_gold: Option<f64>,
}

/// Looks up a valid positive Currency Exchange per-unit gold fee for `metadata_id`.
pub fn lookup_gold_fee<S: BuildHasher>(
    gold_fees: &HashMap<String, f64, S>,
    metadata_id: &str,
) -> Option<f64> {
    gold_fees
        .get(metadata_id)
        .copied()
        .filter(|&fee| fee.is_finite() && fee > 0.0)
}

/// Computes the whole gold fee for a single Currency Exchange order receiving
/// `received_qty` units of an item with `fee_per_unit` gold per unit.
///
/// Returns `0` for non-positive quantities, and rounds positive fractional totals
/// up to the next integer (minimum `1` gold).
pub fn order_gold(received_qty: f64, fee_per_unit: f64) -> u64 {
    if !received_qty.is_finite()
        || !fee_per_unit.is_finite()
        || received_qty <= 0.0
        || fee_per_unit <= 0.0
    {
        return 0;
    }
    let raw = (received_qty * fee_per_unit).ceil().max(1.0);
    if !raw.is_finite() {
        return u64::MAX;
    }
    pricing::whole_u64(raw)
}

/// Computes [`GoldCost`] (`gold` and `profit_per_10k_gold`) from optional `profit`
/// and optional total `gold` spent.
pub fn gold_cost(profit: Option<f64>, gold: Option<u64>) -> GoldCost {
    let profit_per_10k_gold = match (profit, gold) {
        (Some(p), Some(g)) if p.is_finite() && g > 0 => {
            Some(p * GOLD_EFFICIENCY_SCALE / pricing::to_f64_u64(g))
        }
        _ => None,
    };
    GoldCost {
        gold,
        profit_per_10k_gold,
    }
}

/// Combines buy-side velocity from one market with sell-side velocity from another
/// (used for cross-quote spreads and two-market crafts).
pub fn combine_leg_velocities(
    buy: Option<BookVelocity>,
    sell: Option<BookVelocity>,
) -> Option<BookVelocity> {
    let b = buy?;
    let s = sell?;
    let round_trip_hours = b.buy_fill_hours + s.sell_fill_hours;
    if !round_trip_hours.is_finite() || round_trip_hours <= 0.0 {
        return None;
    }
    Some(BookVelocity {
        buy_turnover: b.buy_turnover,
        sell_turnover: s.sell_turnover,
        buy_fill_hours: b.buy_fill_hours,
        sell_fill_hours: s.sell_fill_hours,
        round_trip_hours,
        sample_hours: b.sample_hours.min(s.sample_hours),
        volatile: b.volatile || s.volatile,
    })
}

/// Computes estimated profit per hour (`pass_profit / round_trip_hours`) for a
/// Faustus order-book cycle, returning `None` when profit or velocity is missing
/// or non-finite.
pub fn est_profit_per_hour(
    pass_profit: Option<f64>,
    velocity: Option<BookVelocity>,
) -> Option<f64> {
    let profit = pass_profit.filter(|p| p.is_finite())?;
    let v = velocity?;
    if !v.round_trip_hours.is_finite() || v.round_trip_hours <= 0.0 {
        return None;
    }
    let rate = profit / v.round_trip_hours;
    rate.is_finite().then_some(rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_gold_and_gold_cost_handle_fractional_fees_and_edge_cases() {
        assert_eq!(order_gold(0.0, 15.0), 0);
        assert_eq!(order_gold(-5.0, 15.0), 0);
        assert_eq!(order_gold(10.0, 0.0), 0);
        assert_eq!(order_gold(f64::NAN, 15.0), 0);
        // Fractional Lifeforce (0.125 gold/unit): 3 units -> 0.375 -> ceil = 1; 800 units -> 100.
        assert_eq!(order_gold(3.0, 0.125), 1);
        assert_eq!(order_gold(800.0, 0.125), 100);
        // Rogue's Marker (0.001 gold/unit): 1,500 units -> 1.5 -> ceil = 2.
        assert_eq!(order_gold(1_500.0, 0.001), 2);
        // Overflow saturates to u64::MAX instead of dropping to 0.
        assert_eq!(order_gold(f64::MAX, 2.0), u64::MAX);

        let gc = gold_cost(Some(25.0), Some(5_000));
        assert_eq!(gc.gold, Some(5_000));
        assert!((gc.profit_per_10k_gold.unwrap() - 50.0).abs() < 1e-9);

        let none_gc = gold_cost(Some(25.0), None);
        assert_eq!(none_gc, GoldCost::default());

        let zero_gc = gold_cost(Some(25.0), Some(0));
        assert_eq!(zero_gc.gold, Some(0));
        assert_eq!(zero_gc.profit_per_10k_gold, None);
    }

    #[test]
    fn book_velocity_fill_skew_flags_sell_traps_and_buy_slow_above_one_hour_floor() {
        let sell_trap = BookVelocity {
            buy_turnover: 2.0,
            sell_turnover: 0.25,
            buy_fill_hours: 0.5,
            sell_fill_hours: 4.0,
            round_trip_hours: 4.5,
            sample_hours: 12,
            volatile: false,
        };
        assert!((sell_trap.fill_skew_ratio().unwrap() - 8.0).abs() < 1e-12);
        assert!(sell_trap.is_sell_trap());
        assert!(!sell_trap.is_buy_slow());

        // Flipped orientation becomes buy-slow.
        let buy_slow = sell_trap.maker_view();
        assert!(!buy_slow.is_sell_trap());
        assert!(buy_slow.is_buy_slow());
        assert!((buy_slow.fill_skew_ratio().unwrap() - 8.0).abs() < 1e-12);

        // Sub-hour fast markets (< 1.0h slower queue) must NOT trigger sell-trap despite >= 3x ratio.
        let fast = BookVelocity {
            buy_turnover: 20.0,
            sell_turnover: 2.5,
            buy_fill_hours: 0.05,
            sell_fill_hours: 0.4,
            round_trip_hours: 0.45,
            sample_hours: 12,
            volatile: false,
        };
        assert!((fast.fill_skew_ratio().unwrap() - 8.0).abs() < 1e-12);
        assert!(!fast.is_sell_trap());
        assert!(!fast.is_buy_slow());

        // Balanced queues (< 3x ratio) are neither sell-trap nor buy-slow.
        let balanced = BookVelocity {
            buy_turnover: 0.5,
            sell_turnover: 0.25,
            buy_fill_hours: 2.0,
            sell_fill_hours: 4.0,
            round_trip_hours: 6.0,
            sample_hours: 12,
            volatile: false,
        };
        assert!((balanced.fill_skew_ratio().unwrap() - 2.0).abs() < 1e-12);
        assert!(!balanced.is_sell_trap());
        assert!(!balanced.is_buy_slow());
    }
}

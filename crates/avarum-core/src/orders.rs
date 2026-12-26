//! Shared Faustus Active Order Monitor model, band-drift & shock evaluation,
//! and rising-edge alert latch state machine.
//!
//! Active orders are keyed by `(game, realm, league)` and hard-capped at 10
//! Faustus slots (`1..=10`) per league so local desktop persistence
//! (`orders.json`) can migrate to user-scoped server storage without schema
//! changes.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};

use crate::{Game, Realm};

/// Current JSON schema version for persisted active Faustus order stores.
pub const ORDERS_SCHEMA_VERSION: u32 = 1;

/// Maximum active Faustus Currency Exchange slots per `(game, realm, league)`.
pub const MAX_FAUSTUS_SLOTS: u8 = 10;

/// Maximum item display name length in characters.
pub const MAX_ORDER_ITEM_LEN: usize = 120;

/// Maximum pricing currency unit length in characters.
pub const MAX_ORDER_UNIT_LEN: usize = 24;

/// Minimum relative undercut drift (`2%`) before an `Undercut` alert fires.
pub const DEFAULT_UNDERCUT_ALERT_PCT: f64 = 0.02;

/// Tolerance band (`2%`) used when comparing against `traded` alone (no `best`/`worst`).
const TRADED_BAND_TOLERANCE: f64 = 0.02;

/// Side of a resting Faustus Currency Exchange order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderSide {
    /// Buying `item` with pricing currency (`I Want: item`, `I Have: currency`).
    #[default]
    Buy,
    /// Selling `item` for pricing currency (`I Want: currency`, `I Have: item`).
    Sell,
}

impl OrderSide {
    /// Concise display label shown in boards, tags, and notifications.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Buy => "Buy",
            Self::Sell => "Sell",
        }
    }

    /// Returns the opposite side (`Buy` <-> `Sell`).
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Buy => Self::Sell,
            Self::Sell => Self::Buy,
        }
    }
}

/// Source board that originated a pinned Faustus order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderOrigin {
    /// Pinned from `Invest -> Faustus` (single row or allocated slot plan).
    Faustus,
    /// Pinned from the `Spreads` board.
    Spreads,
    /// Pinned from the `Exchange` board.
    Exchange,
    /// Pinned from the `Swings` board.
    Swings,
    /// Pinned from `Best Crafts`.
    BestCrafts,
    /// Entered or edited manually.
    #[default]
    Manual,
}

impl OrderOrigin {
    /// Concise display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Faustus => "Faustus",
            Self::Spreads => "Spreads",
            Self::Exchange => "Exchange",
            Self::Swings => "Swings",
            Self::BestCrafts => "Best Crafts",
            Self::Manual => "Manual",
        }
    }
}

/// Live band status of a pinned active Faustus order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderBandState {
    /// Posted rate sits competitively inside the current live maker band.
    InBand,
    /// Market moved away from the posted order (`Buy < live worst` or `Sell > live best`).
    Undercut,
    /// Live market crossed through the posted order (`Buy >= live best` or `Sell <= live worst`).
    LikelyFilled,
    /// Active 4-hour demand squeeze or supply dump detected on this market.
    Shocked,
    /// Market has no live quote in the newest exchange hour.
    #[default]
    NoQuote,
}

impl OrderBandState {
    /// Concise display label (always paired with a glyph and semantic colour in UI).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::InBand => "In-band",
            Self::Undercut => "Undercut",
            Self::LikelyFilled => "Likely filled",
            Self::Shocked => "Shocked",
            Self::NoQuote => "No quote",
        }
    }

    /// Returns `true` when this state requires player review (cancel, re-post, or collect).
    #[must_use]
    pub const fn needs_action(self) -> bool {
        matches!(self, Self::Undercut | Self::LikelyFilled | Self::Shocked)
    }

    /// Priority rank for default table sorting (actionable states first, `InBand` last).
    #[must_use]
    pub const fn urgency_rank(self) -> u8 {
        match self {
            Self::Shocked => 0,
            Self::Undercut => 1,
            Self::LikelyFilled => 2,
            Self::NoQuote => 3,
            Self::InBand => 4,
        }
    }
}

/// Active shock radar signal attached to an order's live market quote.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrderShockSignal {
    /// 4-hour demand squeeze (rising price + draining seller stock).
    Squeeze {
        /// Relative price increase vs 7-day baseline (e.g. `+0.18`).
        price_change: f64,
        /// Volume surge ratio vs 7-day baseline.
        vol_ratio: f64,
    },
    /// 4-hour supply dump (falling price + building seller stock).
    Dump {
        /// Relative price drop vs 7-day baseline (e.g. `-0.14`).
        price_change: f64,
        /// Volume surge ratio vs 7-day baseline.
        vol_ratio: f64,
    },
}

impl OrderShockSignal {
    /// Concise direction label (`"Squeeze"` or `"Dump"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Squeeze { .. } => "Squeeze",
            Self::Dump { .. } => "Dump",
        }
    }

    /// Signed relative price change vs 7-day baseline.
    #[must_use]
    pub const fn price_change(self) -> f64 {
        match self {
            Self::Squeeze { price_change, .. } | Self::Dump { price_change, .. } => price_change,
        }
    }

    /// Volume surge multiple vs 7-day baseline.
    #[must_use]
    pub const fn vol_ratio(self) -> f64 {
        match self {
            Self::Squeeze { vol_ratio, .. } | Self::Dump { vol_ratio, .. } => vol_ratio,
        }
    }
}

/// Live Exchange and Shock inputs used to evaluate a resting [`ActiveOrder`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LiveOrderMarket {
    /// Current hour seller ask (`best`) rate in pricing currency per item.
    pub best: Option<f64>,
    /// Current hour buyer bid (`worst`) rate in pricing currency per item.
    pub worst: Option<f64>,
    /// Current hour volume-weighted traded price in pricing currency per item.
    pub traded: Option<f64>,
    /// Newest exchange hour timestamp for this market (Unix seconds).
    pub updated_at: Option<i64>,
    /// Active demand squeeze or supply dump on this market, if any.
    pub shock: Option<OrderShockSignal>,
}

/// Result of comparing an [`ActiveOrder`] against its [`LiveOrderMarket`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OrderEvaluation {
    /// Primary status shown in the Orders board and alerts.
    pub state: OrderBandState,
    /// Pure price-band classification independent of `shock` (`InBand`/`Undercut`/`LikelyFilled`/`NoQuote`).
    pub band_state: OrderBandState,
    /// Live seller ask (`best`), if available.
    pub live_best: Option<f64>,
    /// Live buyer bid (`worst`), if available.
    pub live_worst: Option<f64>,
    /// Live traded price, if available.
    pub live_traded: Option<f64>,
    /// Signed drift outside the live band (`< 0` for Buy below `worst`, `> 0` for Sell above `best`, `0.0` in-band).
    pub drift_pct: Option<f64>,
    /// Suggested re-post rate at the competitive edge of the live band (`worst` for Buy, `best` for Sell) when undercut.
    pub suggested_rate: Option<f64>,
    /// Active shock signal on this market, if any.
    pub shock: Option<OrderShockSignal>,
    /// Timestamp of the underlying Exchange quote (Unix seconds).
    pub updated_at: Option<i64>,
}

impl OrderEvaluation {
    /// Unsigned undercut distance (`|drift_pct|`) when the order is undercut outside the live band.
    #[must_use]
    pub fn undercut_magnitude(&self) -> Option<f64> {
        if self.band_state != OrderBandState::Undercut {
            return None;
        }
        self.drift_pct.map(f64::abs).filter(|v| v.is_finite())
    }
}

/// Editable fields supplied when updating an existing [`ActiveOrder`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrderUpdate {
    /// Target Faustus slot (`1..=10`).
    pub slot: u8,
    /// Order side (`Buy` or `Sell`).
    pub side: OrderSide,
    /// Integer Faustus "I Want" box quantity (`> 0`).
    pub want_qty: u64,
    /// Integer Faustus "I Have" box quantity (`> 0`).
    pub have_qty: u64,
    /// Whether status transitions trigger desktop `Orders` notifications.
    pub alert_enabled: bool,
}

/// Input payload used to create a new [`ActiveOrder`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewOrderInput {
    /// Target Faustus slot (`1..=10`).
    pub slot: u8,
    /// Game scope (`poe1` or `poe2`).
    pub game: Game,
    /// Realm scope (`pc`, `xbox`, `sony`).
    pub realm: Realm,
    /// League display name.
    pub league: String,
    /// Source board.
    pub origin: OrderOrigin,
    /// Resting order side (`Buy` or `Sell`).
    pub side: OrderSide,
    /// Item display name.
    pub item: String,
    /// Optional RePoE item metadata path (used to exclude overlapping items in the allocator).
    pub item_path: Option<String>,
    /// Optional cached server icon filename.
    pub icon: Option<String>,
    /// Active Currency Exchange market ID (`cx_markets.id`).
    pub market_id: i64,
    /// Pricing currency unit (`"c"`, `"ex"`, `"div"`).
    pub unit: String,
    /// Integer Faustus "I Want" box quantity (`> 0`).
    pub want_qty: u64,
    /// Integer Faustus "I Have" box quantity (`> 0`).
    pub have_qty: u64,
    /// Optional paired sell-leg market ID (for 1-click Flip to Sell / Move to Positions).
    pub paired_sell_market_id: Option<i64>,
    /// Optional paired sell-leg pricing currency unit.
    pub paired_sell_unit: Option<String>,
    /// Optional paired sell-leg target rate in `paired_sell_unit`.
    pub paired_sell_rate: Option<f64>,
    /// Whether status transitions emit desktop `Orders` notifications.
    pub alert_enabled: bool,
}

/// One persisted active Faustus resting limit order in slots `1..=10`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveOrder {
    /// Stable monotonic local identifier.
    pub id: u64,
    /// Monotonic edit counter incremented on user edits so background SSE
    /// evaluation merges never clobber concurrent user updates.
    #[serde(default)]
    pub revision: u64,
    /// Assigned Faustus slot (`1..=10`), unique within `(game, realm, league)`.
    pub slot: u8,
    /// Game scope (`poe1` or `poe2`).
    pub game: Game,
    /// Realm scope (`pc`, `xbox`, `sony`).
    pub realm: Realm,
    /// League display name.
    pub league: String,
    /// Source board that originated this order.
    #[serde(default)]
    pub origin: OrderOrigin,
    /// Order side (`Buy` or `Sell`).
    #[serde(default)]
    pub side: OrderSide,
    /// Item display name.
    pub item: String,
    /// Optional RePoE item metadata path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_path: Option<String>,
    /// Optional cached server icon filename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Currency Exchange market ID (`cx_markets.id`) for this active order leg.
    pub market_id: i64,
    /// Pricing currency unit (`"c"`, `"ex"`, `"div"`).
    pub unit: String,
    /// Integer Faustus "I Want" box quantity (`> 0`).
    pub want_qty: u64,
    /// Integer Faustus "I Have" box quantity (`> 0`).
    pub have_qty: u64,
    /// Effective posted unit rate (pricing units per 1 item).
    pub posted_rate: f64,
    /// Item quantity being bought (`want_qty` on Buy) or sold (`have_qty` on Sell).
    pub quantity: f64,
    /// Optional paired sell-leg market ID (carried from Spreads/Faustus for 1-click Flip to Sell).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_sell_market_id: Option<i64>,
    /// Optional paired sell-leg pricing currency unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_sell_unit: Option<String>,
    /// Optional paired sell-leg target unit price in `paired_sell_unit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_sell_rate: Option<f64>,
    /// UTC Unix timestamp when this order was pinned or last re-posted.
    pub posted_at: i64,
    /// Whether Undercut / Shocked / Likely Filled transitions emit `Orders` alerts.
    #[serde(default = "default_true")]
    pub alert_enabled: bool,
    /// Deduplication key of the last status alert fired for this order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status_alert_key: Option<String>,
    /// Last evaluated band state latched for rising-edge alert suppression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_alerted_status: Option<OrderBandState>,
}

const fn default_true() -> bool {
    true
}

/// Computes `(posted_rate, item_quantity)` from an integer Faustus `want : have` pair.
///
/// - On `Buy` (`I Want: item`, `I Have: currency`): `rate = have / want`, `qty = want`.
/// - On `Sell` (`I Want: currency`, `I Have: item`): `rate = want / have`, `qty = have`.
#[must_use]
pub fn rate_and_quantity_from_ratio(
    side: OrderSide,
    want_qty: u64,
    have_qty: u64,
) -> Option<(f64, f64)> {
    if want_qty == 0 || have_qty == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let want = want_qty as f64;
    #[allow(clippy::cast_precision_loss)]
    let have = have_qty as f64;
    let (rate, qty) = match side {
        OrderSide::Buy => (have / want, want),
        OrderSide::Sell => (want / have, have),
    };
    (rate.is_finite() && rate > 0.0 && qty.is_finite() && qty > 0.0).then_some((rate, qty))
}

impl ActiveOrder {
    /// Total pricing currency value of this order (`posted_rate * quantity`) in `unit`.
    #[must_use]
    pub fn total_pricing_value(&self) -> f64 {
        self.posted_rate * self.quantity
    }

    /// Records a live evaluation and returns `true` iff a new desktop `Orders` alert
    /// should fire (rising edge into `Shocked`, `LikelyFilled`, or `Undercut >= 2%`).
    pub fn record_status_eval(&mut self, eval: &OrderEvaluation, event_key: Option<&str>) -> bool {
        let actionable = match eval.state {
            OrderBandState::Shocked | OrderBandState::LikelyFilled => true,
            OrderBandState::Undercut => eval
                .undercut_magnitude()
                .is_some_and(|mag| mag >= DEFAULT_UNDERCUT_ALERT_PCT),
            OrderBandState::InBand | OrderBandState::NoQuote => false,
        };

        if !actionable {
            if eval.state == OrderBandState::InBand {
                self.last_alerted_status = Some(OrderBandState::InBand);
            }
            return false;
        }

        if !self.alert_enabled {
            self.last_alerted_status = Some(eval.state);
            return false;
        }

        let prev = self.last_alerted_status;
        self.last_alerted_status = Some(eval.state);
        if prev == Some(eval.state) {
            return false;
        }

        if let Some(key) = event_key {
            if self.last_status_alert_key.as_deref() == Some(key) {
                return false;
            }
            self.last_status_alert_key = Some(key.to_owned());
        }
        true
    }
}

fn positive_finite(val: Option<f64>) -> Option<f64> {
    val.filter(|v| v.is_finite() && *v > 0.0)
}

fn evaluate_price_band(
    side: OrderSide,
    posted_rate: f64,
    best: Option<f64>,
    worst: Option<f64>,
    traded: Option<f64>,
) -> (OrderBandState, Option<f64>, Option<f64>) {
    match side {
        OrderSide::Buy => {
            if let Some(b) = best
                && posted_rate >= b
            {
                let over = (posted_rate - b) / b;
                return (
                    OrderBandState::LikelyFilled,
                    over.is_finite().then_some(over),
                    None,
                );
            }
            if let Some(w) = worst
                && posted_rate < w
            {
                let drift = (posted_rate - w) / w;
                return (
                    OrderBandState::Undercut,
                    drift.is_finite().then_some(drift),
                    Some(w),
                );
            }
            if best.is_some() || worst.is_some() {
                return (OrderBandState::InBand, Some(0.0), None);
            }
            if let Some(t) = traded {
                let rel = (posted_rate - t) / t;
                if rel >= TRADED_BAND_TOLERANCE {
                    return (
                        OrderBandState::LikelyFilled,
                        rel.is_finite().then_some(rel),
                        None,
                    );
                }
                if rel < -TRADED_BAND_TOLERANCE {
                    return (
                        OrderBandState::Undercut,
                        rel.is_finite().then_some(rel),
                        Some(t),
                    );
                }
                return (OrderBandState::InBand, Some(0.0), None);
            }
            (OrderBandState::NoQuote, None, None)
        }
        OrderSide::Sell => {
            if let Some(w) = worst
                && posted_rate <= w
            {
                let under = (posted_rate - w) / w;
                return (
                    OrderBandState::LikelyFilled,
                    under.is_finite().then_some(under),
                    None,
                );
            }
            if let Some(b) = best
                && posted_rate > b
            {
                let drift = (posted_rate - b) / b;
                return (
                    OrderBandState::Undercut,
                    drift.is_finite().then_some(drift),
                    Some(b),
                );
            }
            if best.is_some() || worst.is_some() {
                return (OrderBandState::InBand, Some(0.0), None);
            }
            if let Some(t) = traded {
                let rel = (posted_rate - t) / t;
                if rel <= -TRADED_BAND_TOLERANCE {
                    return (
                        OrderBandState::LikelyFilled,
                        rel.is_finite().then_some(rel),
                        None,
                    );
                }
                if rel > TRADED_BAND_TOLERANCE {
                    return (
                        OrderBandState::Undercut,
                        rel.is_finite().then_some(rel),
                        Some(t),
                    );
                }
                return (OrderBandState::InBand, Some(0.0), None);
            }
            (OrderBandState::NoQuote, None, None)
        }
    }
}

/// Evaluates an [`ActiveOrder`] against its current [`LiveOrderMarket`] quote and shock signal.
#[must_use]
pub fn evaluate_order(order: &ActiveOrder, market: Option<&LiveOrderMarket>) -> OrderEvaluation {
    if !order.posted_rate.is_finite() || order.posted_rate <= 0.0 {
        return OrderEvaluation::default();
    }
    let Some(m) = market else {
        return OrderEvaluation::default();
    };
    let best = positive_finite(m.best);
    let worst = positive_finite(m.worst);
    let traded = positive_finite(m.traded);

    let (band_state, drift_pct, suggested_rate) =
        evaluate_price_band(order.side, order.posted_rate, best, worst, traded);
    let state = if m.shock.is_some() {
        OrderBandState::Shocked
    } else {
        band_state
    };

    OrderEvaluation {
        state,
        band_state,
        live_best: best,
        live_worst: worst,
        live_traded: traded,
        drift_pct,
        suggested_rate,
        shock: m.shock,
        updated_at: m.updated_at,
    }
}

/// Aggregate slot counts and status breakdown for a league's active Faustus orders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrdersSummary {
    /// Occupied Faustus slots (`0..=10`).
    pub active_slots: usize,
    /// Remaining open Faustus slots (`0..=10`).
    pub free_slots: usize,
    /// Orders currently inside the live maker band.
    pub in_band: usize,
    /// Orders undercut outside the live maker band.
    pub undercut: usize,
    /// Orders crossed by the live market (likely filled).
    pub likely_filled: usize,
    /// Orders on a market with an active 4-hour shock or supply dump.
    pub shocked: usize,
    /// Orders without a live quote in the latest hour.
    pub no_quote: usize,
}

impl OrdersSummary {
    /// Total orders needing player review (`undercut + likely_filled + shocked`).
    #[must_use]
    pub const fn needs_action(self) -> usize {
        self.undercut + self.likely_filled + self.shocked
    }
}

/// Computes an [`OrdersSummary`] for a league's active orders and live evaluations.
#[must_use]
pub fn summarize_orders<S: BuildHasher>(
    orders: &[&ActiveOrder],
    evals: &HashMap<u64, OrderEvaluation, S>,
) -> OrdersSummary {
    let active_slots = orders.len().min(usize::from(MAX_FAUSTUS_SLOTS));
    let mut summary = OrdersSummary {
        active_slots,
        free_slots: usize::from(MAX_FAUSTUS_SLOTS).saturating_sub(active_slots),
        ..OrdersSummary::default()
    };
    for order in orders {
        let state = evals
            .get(&order.id)
            .map_or(OrderBandState::NoQuote, |e| e.state);
        match state {
            OrderBandState::InBand => summary.in_band += 1,
            OrderBandState::Undercut => summary.undercut += 1,
            OrderBandState::LikelyFilled => summary.likely_filled += 1,
            OrderBandState::Shocked => summary.shocked += 1,
            OrderBandState::NoQuote => summary.no_quote += 1,
        }
    }
    summary
}

/// Terminal outcome recorded when an active Faustus order transitions into history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderHistoryOutcome {
    /// Buy order was flipped in-place into its Sell leg.
    Flipped,
    /// Order was marked filled and its slot freed.
    Filled,
    /// Filled Buy inventory was moved to `Invest -> Positions`.
    MovedToPositions,
    /// Slot was freed or cleared manually.
    #[default]
    Cleared,
}

impl OrderHistoryOutcome {
    /// Concise display label shown in the History board and detail pane.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Flipped => "Flipped",
            Self::Filled => "Filled",
            Self::MovedToPositions => "Positions",
            Self::Cleared => "Cleared",
        }
    }
}

/// Archived snapshot of a previously tracked Faustus order (Buy or Sell),
/// preserving its posted ratio and planned sell target so players can look up
/// or size their exit even after freeing or flipping a slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderHistoryEntry {
    /// Stable monotonic local identifier.
    pub id: u64,
    /// Identifier of the originating [`ActiveOrder`] (used to roll back on Undo).
    pub source_order_id: u64,
    /// Faustus slot (`1..=10`) this order occupied.
    pub slot: u8,
    /// Game scope (`poe1` or `poe2`).
    pub game: Game,
    /// Realm scope (`pc`, `xbox`, `sony`).
    pub realm: Realm,
    /// League display name.
    pub league: String,
    /// Source board that originated this order.
    #[serde(default)]
    pub origin: OrderOrigin,
    /// Order side (`Buy` or `Sell`).
    #[serde(default)]
    pub side: OrderSide,
    /// Item display name.
    pub item: String,
    /// Optional RePoE item metadata path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_path: Option<String>,
    /// Optional cached server icon filename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Currency Exchange market ID (`cx_markets.id`).
    pub market_id: i64,
    /// Pricing currency unit (`"c"`, `"ex"`, `"div"`).
    pub unit: String,
    /// Integer Faustus "I Want" box quantity (`> 0`).
    pub want_qty: u64,
    /// Integer Faustus "I Have" box quantity (`> 0`).
    pub have_qty: u64,
    /// Effective posted unit rate (pricing units per 1 item).
    pub posted_rate: f64,
    /// Item quantity (`want_qty` on Buy, `have_qty` on Sell).
    pub quantity: f64,
    /// Optional paired sell-leg market ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_sell_market_id: Option<i64>,
    /// Optional paired sell-leg pricing currency unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_sell_unit: Option<String>,
    /// Optional paired sell-leg target unit price in `paired_sell_unit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_sell_rate: Option<f64>,
    /// UTC Unix timestamp when this order was originally posted.
    pub posted_at: i64,
    /// UTC Unix timestamp when this order was flipped, filled, moved, or cleared.
    pub closed_at: i64,
    /// How this order left active tracking.
    #[serde(default)]
    pub outcome: OrderHistoryOutcome,
}

/// Persistent collection of active Faustus resting orders across games and leagues.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrdersStore {
    /// Schema version for forward-compatible migrations.
    #[serde(default = "default_schema_version")]
    pub version: u32,
    /// Next monotonic order ID to issue.
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    /// All active pinned Faustus orders.
    #[serde(default)]
    pub orders: Vec<ActiveOrder>,
    /// Rolling history of flipped, filled, moved, and cleared orders (newest first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<OrderHistoryEntry>,
}

const fn default_schema_version() -> u32 {
    ORDERS_SCHEMA_VERSION
}

const fn default_next_id() -> u64 {
    1
}

impl Default for OrdersStore {
    fn default() -> Self {
        Self {
            version: ORDERS_SCHEMA_VERSION,
            next_id: 1,
            orders: Vec::new(),
            history: Vec::new(),
        }
    }
}

impl OrdersStore {
    /// Returns all active orders matching `(game, realm, league)`, sorted by slot `1..=10`.
    #[must_use]
    pub fn orders_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&ActiveOrder> {
        let mut out: Vec<&ActiveOrder> = self
            .orders
            .iter()
            .filter(|o| o.game == game && o.realm == realm && o.league == league)
            .collect();
        out.sort_by_key(|o| (o.slot, o.id));
        out
    }

    /// Returns archived order history entries matching `(game, realm, league)`, newest first.
    #[must_use]
    pub fn history_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&OrderHistoryEntry> {
        let mut out: Vec<&OrderHistoryEntry> = self
            .history
            .iter()
            .filter(|h| h.game == game && h.realm == realm && h.league == league)
            .collect();
        out.sort_by(|a, b| b.closed_at.cmp(&a.closed_at).then_with(|| b.id.cmp(&a.id)));
        out
    }

    fn record_history(
        &mut self,
        order: &ActiveOrder,
        outcome: OrderHistoryOutcome,
        closed_at: i64,
    ) {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let entry = OrderHistoryEntry {
            id,
            source_order_id: order.id,
            slot: order.slot,
            game: order.game,
            realm: order.realm,
            league: order.league.clone(),
            origin: order.origin,
            side: order.side,
            item: order.item.clone(),
            item_path: order.item_path.clone(),
            icon: order.icon.clone(),
            market_id: order.market_id,
            unit: order.unit.clone(),
            want_qty: order.want_qty,
            have_qty: order.have_qty,
            posted_rate: order.posted_rate,
            quantity: order.quantity,
            paired_sell_market_id: order.paired_sell_market_id,
            paired_sell_unit: order.paired_sell_unit.clone(),
            paired_sell_rate: order.paired_sell_rate,
            posted_at: order.posted_at,
            closed_at,
            outcome,
        };
        self.history.insert(0, entry);
    }

    /// Returns the lowest unoccupied slot (`1..=10`) for `(game, realm, league)`, or `None` when full.
    #[must_use]
    pub fn next_free_slot(&self, game: Game, realm: Realm, league: &str) -> Option<u8> {
        let used: HashSet<u8> = self
            .orders_for(game, realm, league)
            .into_iter()
            .map(|o| o.slot)
            .collect();
        (1..=MAX_FAUSTUS_SLOTS).find(|s| !used.contains(s))
    }

    /// Returns the number of free Faustus slots (`0..=10`) in `(game, realm, league)`.
    #[must_use]
    pub fn free_slots_count(&self, game: Game, realm: Realm, league: &str) -> usize {
        let used = self.orders_for(game, realm, league).len();
        usize::from(MAX_FAUSTUS_SLOTS).saturating_sub(used)
    }

    /// Returns sorted, deduplicated Currency Exchange market IDs currently occupied
    /// by active orders in `(game, realm, league)`.
    #[must_use]
    pub fn occupied_market_ids(&self, game: Game, realm: Realm, league: &str) -> Vec<i64> {
        let mut ids: Vec<i64> = self
            .orders_for(game, realm, league)
            .into_iter()
            .flat_map(|o| std::iter::once(o.market_id).chain(o.paired_sell_market_id))
            .filter(|&id| id > 0)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Validates and adds a new [`ActiveOrder`] into an unoccupied slot `1..=10`.
    ///
    /// # Errors
    /// Returns a plain-sentence validation message when the slot, quantities, or labels are invalid.
    pub fn add_order(
        &mut self,
        input: NewOrderInput,
        now_secs: i64,
    ) -> Result<&ActiveOrder, String> {
        if !(1..=MAX_FAUSTUS_SLOTS).contains(&input.slot) {
            return Err(format!("Slot must be between 1 and {MAX_FAUSTUS_SLOTS}."));
        }
        let item = input.item.trim();
        if item.is_empty() || item.chars().count() > MAX_ORDER_ITEM_LEN {
            return Err("Item name is required.".to_owned());
        }
        let league = input.league.trim();
        if league.is_empty() {
            return Err("League name is required.".to_owned());
        }
        let unit = input.unit.trim();
        if unit.is_empty() || unit.chars().count() > MAX_ORDER_UNIT_LEN {
            return Err("Currency unit is required.".to_owned());
        }
        if input.market_id <= 0 {
            return Err("A valid Currency Exchange market is required.".to_owned());
        }
        let Some((posted_rate, quantity)) =
            rate_and_quantity_from_ratio(input.side, input.want_qty, input.have_qty)
        else {
            return Err("Want and Have quantities must be positive whole numbers.".to_owned());
        };

        let slot_taken = self.orders.iter().any(|o| {
            o.game == input.game
                && o.realm == input.realm
                && o.league == league
                && o.slot == input.slot
        });
        if slot_taken {
            return Err(format!(
                "Slot #{} is already occupied in {league}. Choose an open slot or free it first.",
                input.slot
            ));
        }

        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.orders.push(ActiveOrder {
            id,
            revision: 1,
            slot: input.slot,
            game: input.game,
            realm: input.realm,
            league: league.to_owned(),
            origin: input.origin,
            side: input.side,
            item: item.to_owned(),
            item_path: input.item_path.filter(|s| !s.trim().is_empty()),
            icon: input.icon.filter(|s| !s.trim().is_empty()),
            market_id: input.market_id,
            unit: unit.to_owned(),
            want_qty: input.want_qty,
            have_qty: input.have_qty,
            posted_rate,
            quantity,
            paired_sell_market_id: input.paired_sell_market_id.filter(|&id| id > 0),
            paired_sell_unit: input.paired_sell_unit.filter(|s| !s.trim().is_empty()),
            paired_sell_rate: input.paired_sell_rate.filter(|r| r.is_finite() && *r > 0.0),
            posted_at: now_secs,
            alert_enabled: input.alert_enabled,
            last_status_alert_key: None,
            last_alerted_status: None,
        });
        self.orders
            .last()
            .ok_or_else(|| "Could not record the new Faustus order.".to_owned())
    }

    /// Updates an existing order's slot, side, ratio, or alert toggle.
    ///
    /// # Errors
    /// Returns a plain-sentence validation message if the order is missing or invalid.
    pub fn update_order(
        &mut self,
        id: u64,
        update: OrderUpdate,
        now_secs: i64,
    ) -> Result<&ActiveOrder, String> {
        if !(1..=MAX_FAUSTUS_SLOTS).contains(&update.slot) {
            return Err(format!("Slot must be between 1 and {MAX_FAUSTUS_SLOTS}."));
        }
        let Some((posted_rate, quantity)) =
            rate_and_quantity_from_ratio(update.side, update.want_qty, update.have_qty)
        else {
            return Err("Want and Have quantities must be positive whole numbers.".to_owned());
        };

        let Some(idx) = self.orders.iter().position(|o| o.id == id) else {
            return Err("That Faustus order no longer exists.".to_owned());
        };
        let (game, realm, league) = (
            self.orders[idx].game,
            self.orders[idx].realm,
            self.orders[idx].league.clone(),
        );
        let slot_collision = self.orders.iter().any(|o| {
            o.id != id
                && o.game == game
                && o.realm == realm
                && o.league == league
                && o.slot == update.slot
        });
        if slot_collision {
            return Err(format!(
                "Slot #{} is already occupied by another order.",
                update.slot
            ));
        }

        let order = &mut self.orders[idx];
        let terms_changed = order.side != update.side
            || order.want_qty != update.want_qty
            || order.have_qty != update.have_qty;
        order.slot = update.slot;
        order.side = update.side;
        order.want_qty = update.want_qty;
        order.have_qty = update.have_qty;
        order.posted_rate = posted_rate;
        order.quantity = quantity;
        order.alert_enabled = update.alert_enabled;
        order.revision = order.revision.saturating_add(1);
        if update.side == OrderSide::Sell {
            order.paired_sell_market_id = None;
            order.paired_sell_unit = None;
            order.paired_sell_rate = None;
        }
        if terms_changed {
            order.posted_at = now_secs;
            order.last_status_alert_key = None;
            order.last_alerted_status = None;
        }
        Ok(&self.orders[idx])
    }

    /// Converts an active `Buy` order in-place into its `Sell` leg in the same slot
    /// (updating market/unit if cross-quote and resetting alert latches).
    ///
    /// # Errors
    /// Returns a plain-sentence message if the order is missing or quantities are invalid.
    pub fn flip_buy_to_sell(
        &mut self,
        id: u64,
        want_qty: u64,
        have_qty: u64,
        sell_market_id: i64,
        sell_unit: &str,
        now_secs: i64,
    ) -> Result<&ActiveOrder, String> {
        let unit = sell_unit.trim();
        if unit.is_empty() || unit.chars().count() > MAX_ORDER_UNIT_LEN {
            return Err("Sell currency unit is required.".to_owned());
        }
        if sell_market_id <= 0 {
            return Err("A valid sell market is required.".to_owned());
        }
        let Some((posted_rate, quantity)) =
            rate_and_quantity_from_ratio(OrderSide::Sell, want_qty, have_qty)
        else {
            return Err("Want and Have quantities must be positive whole numbers.".to_owned());
        };
        let Some(idx) = self.orders.iter().position(|o| o.id == id) else {
            return Err("That Faustus order no longer exists.".to_owned());
        };
        let snapshot = self.orders[idx].clone();
        self.record_history(&snapshot, OrderHistoryOutcome::Flipped, now_secs);

        let order = &mut self.orders[idx];
        order.side = OrderSide::Sell;
        order.market_id = sell_market_id;
        unit.clone_into(&mut order.unit);
        order.want_qty = want_qty;
        order.have_qty = have_qty;
        order.posted_rate = posted_rate;
        order.quantity = quantity;
        order.paired_sell_market_id = None;
        order.paired_sell_unit = None;
        order.paired_sell_rate = None;
        order.posted_at = now_secs;
        order.last_status_alert_key = None;
        order.last_alerted_status = None;
        order.revision = order.revision.saturating_add(1);
        Ok(&self.orders[idx])
    }

    /// Removes an order by `id`, returning the removed entry for Undo support.
    pub fn remove_order(&mut self, id: u64) -> Option<ActiveOrder> {
        let idx = self.orders.iter().position(|o| o.id == id)?;
        Some(self.orders.remove(idx))
    }

    /// Removes an order by `id`, archives a history entry with `outcome`, and returns the removed entry for Undo.
    pub fn remove_order_with_outcome(
        &mut self,
        id: u64,
        outcome: OrderHistoryOutcome,
        now_secs: i64,
    ) -> Option<ActiveOrder> {
        let idx = self.orders.iter().position(|o| o.id == id)?;
        let removed = self.orders.remove(idx);
        self.record_history(&removed, outcome, now_secs);
        Some(removed)
    }

    /// Removes a single history entry by `id`.
    pub fn remove_history_entry(&mut self, id: u64) -> bool {
        let before = self.history.len();
        self.history.retain(|h| h.id != id);
        self.history.len() != before
    }

    /// Clears all history entries in `(game, realm, league)`, returning how many were removed.
    pub fn clear_history(&mut self, game: Game, realm: Realm, league: &str) -> usize {
        let before = self.history.len();
        self.history
            .retain(|h| !(h.game == game && h.realm == realm && h.league == league));
        before.saturating_sub(self.history.len())
    }

    /// Restores a previously removed order if its `id` and `(game, realm, league, slot)` are free,
    /// rolling back the most recent matching history snapshot if one was just recorded.
    pub fn restore_order(&mut self, order: ActiveOrder) -> bool {
        if !(1..=MAX_FAUSTUS_SLOTS).contains(&order.slot) {
            return false;
        }
        let conflict = self.orders.iter().any(|o| {
            o.id == order.id
                || (o.game == order.game
                    && o.realm == order.realm
                    && o.league == order.league
                    && o.slot == order.slot)
        });
        if conflict {
            return false;
        }
        if self.next_id <= order.id {
            self.next_id = order.id.saturating_add(1);
        }
        if let Some(h_idx) = self.history.iter().position(|h| {
            h.source_order_id == order.id && h.outcome != OrderHistoryOutcome::Flipped
        }) {
            self.history.remove(h_idx);
        }
        self.orders.push(order);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_input(slot: u8, side: OrderSide, want_qty: u64, have_qty: u64) -> NewOrderInput {
        NewOrderInput {
            slot,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: OrderOrigin::Faustus,
            side,
            item: "Deafening Essence of Loathing".to_owned(),
            item_path: Some("Metadata/Items/Currency/EssenceLoathing7".to_owned()),
            icon: None,
            market_id: 42,
            unit: "c".to_owned(),
            want_qty,
            have_qty,
            paired_sell_market_id: Some(42),
            paired_sell_unit: Some("c".to_owned()),
            paired_sell_rate: Some(12.0),
            alert_enabled: true,
        }
    }

    #[test]
    fn ratio_computes_rate_and_quantity_for_both_sides() {
        // Buy: want 10 items, have 95 chaos -> 9.5 c/item, qty 10
        let (rate, qty) = rate_and_quantity_from_ratio(OrderSide::Buy, 10, 95).unwrap();
        assert!((rate - 9.5).abs() < 1e-9);
        assert!((qty - 10.0).abs() < 1e-9);

        // Sell: want 120 chaos, have 10 items -> 12.0 c/item, qty 10
        let (rate, qty) = rate_and_quantity_from_ratio(OrderSide::Sell, 120, 10).unwrap();
        assert!((rate - 12.0).abs() < 1e-9);
        assert!((qty - 10.0).abs() < 1e-9);

        assert!(rate_and_quantity_from_ratio(OrderSide::Buy, 0, 10).is_none());
        assert!(rate_and_quantity_from_ratio(OrderSide::Sell, 10, 0).is_none());
    }

    #[test]
    fn store_enforces_ten_unique_slots_per_league() {
        let mut store = OrdersStore::default();
        assert_eq!(
            store.next_free_slot(Game::Poe1, Realm::Pc, "Mirage"),
            Some(1)
        );

        for slot in 1..=MAX_FAUSTUS_SLOTS {
            let mut input = sample_input(slot, OrderSide::Buy, 10, 100);
            input.market_id = i64::from(slot);
            input.paired_sell_market_id = None;
            store.add_order(input, 1_000).unwrap();
        }
        assert_eq!(store.next_free_slot(Game::Poe1, Realm::Pc, "Mirage"), None);
        assert_eq!(store.free_slots_count(Game::Poe1, Realm::Pc, "Mirage"), 0);

        // Different league still has all 10 slots free.
        assert_eq!(store.next_free_slot(Game::Poe2, Realm::Pc, "Dawn"), Some(1));

        // Duplicate slot in same league fails cleanly.
        let err = store
            .add_order(sample_input(3, OrderSide::Buy, 10, 100), 1_000)
            .unwrap_err();
        assert!(err.contains("Slot #3"));

        // Removing slot 3 frees it and allows restore.
        let id3 = store.orders_for(Game::Poe1, Realm::Pc, "Mirage")[2].id;
        let removed = store.remove_order(id3).unwrap();
        assert_eq!(
            store.next_free_slot(Game::Poe1, Realm::Pc, "Mirage"),
            Some(3)
        );
        assert!(store.restore_order(removed));
        assert_eq!(store.next_free_slot(Game::Poe1, Realm::Pc, "Mirage"), None);
    }

    #[test]
    fn evaluate_buy_order_band_states() {
        let mut store = OrdersStore::default();
        // Buy at 10.0c (want 10, have 100)
        let order = store
            .add_order(sample_input(1, OrderSide::Buy, 10, 100), 1_000)
            .unwrap()
            .clone();

        // In-band: worst 9.5, best 11.5
        let in_band = evaluate_order(
            &order,
            Some(&LiveOrderMarket {
                best: Some(11.5),
                worst: Some(9.5),
                traded: Some(10.5),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(in_band.state, OrderBandState::InBand);
        assert_eq!(in_band.drift_pct, Some(0.0));
        assert_eq!(in_band.suggested_rate, None);

        // Undercut: worst rose to 10.5 -> posted 10.0 is -4.76% below live buyer bid
        let undercut = evaluate_order(
            &order,
            Some(&LiveOrderMarket {
                best: Some(12.0),
                worst: Some(10.5),
                traded: Some(11.0),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(undercut.state, OrderBandState::Undercut);
        assert!((undercut.drift_pct.unwrap() - (-0.5 / 10.5)).abs() < 1e-9);
        assert_eq!(undercut.suggested_rate, Some(10.5));

        // LikelyFilled: best dropped to 9.8 <= posted 10.0
        let filled = evaluate_order(
            &order,
            Some(&LiveOrderMarket {
                best: Some(9.8),
                worst: Some(9.0),
                traded: Some(9.4),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(filled.state, OrderBandState::LikelyFilled);

        // Shocked overrides primary state while preserving band_state & drift_pct
        let shocked = evaluate_order(
            &order,
            Some(&LiveOrderMarket {
                best: Some(13.0),
                worst: Some(11.0),
                traded: Some(12.0),
                updated_at: Some(2_000),
                shock: Some(OrderShockSignal::Squeeze {
                    price_change: 0.22,
                    vol_ratio: 3.1,
                }),
            }),
        );
        assert_eq!(shocked.state, OrderBandState::Shocked);
        assert_eq!(shocked.band_state, OrderBandState::Undercut);
        assert_eq!(shocked.suggested_rate, Some(11.0));
    }

    #[test]
    fn evaluate_sell_order_band_states() {
        let mut store = OrdersStore::default();
        // Sell at 12.0c (want 120, have 10)
        let order = store
            .add_order(sample_input(1, OrderSide::Sell, 120, 10), 1_000)
            .unwrap()
            .clone();

        // In-band: worst 10.5, best 12.5
        let in_band = evaluate_order(
            &order,
            Some(&LiveOrderMarket {
                best: Some(12.5),
                worst: Some(10.5),
                traded: Some(11.5),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(in_band.state, OrderBandState::InBand);

        // Undercut: best fell to 11.4 -> posted 12.0 is +5.26% above live seller ask
        let undercut = evaluate_order(
            &order,
            Some(&LiveOrderMarket {
                best: Some(11.4),
                worst: Some(10.0),
                traded: Some(10.8),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(undercut.state, OrderBandState::Undercut);
        assert!((undercut.drift_pct.unwrap() - (0.6 / 11.4)).abs() < 1e-9);
        assert_eq!(undercut.suggested_rate, Some(11.4));

        // LikelyFilled: worst rose to 12.2 >= posted 12.0
        let filled = evaluate_order(
            &order,
            Some(&LiveOrderMarket {
                best: Some(13.0),
                worst: Some(12.2),
                traded: Some(12.5),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(filled.state, OrderBandState::LikelyFilled);
    }

    #[test]
    fn alert_latch_fires_on_rising_edge_and_rearms_after_in_band() {
        let mut store = OrdersStore::default();
        let mut order = store
            .add_order(sample_input(1, OrderSide::Buy, 10, 100), 1_000)
            .unwrap()
            .clone();

        // Tiny 1% undercut stays silent
        let tiny = OrderEvaluation {
            state: OrderBandState::Undercut,
            band_state: OrderBandState::Undercut,
            drift_pct: Some(-0.01),
            ..OrderEvaluation::default()
        };
        assert!(!order.record_status_eval(&tiny, Some("h:1")));

        // 4% undercut fires once
        let big = OrderEvaluation {
            state: OrderBandState::Undercut,
            band_state: OrderBandState::Undercut,
            drift_pct: Some(-0.04),
            ..OrderEvaluation::default()
        };
        assert!(order.record_status_eval(&big, Some("h:2")));
        // Repeated undercut stays latched
        assert!(!order.record_status_eval(&big, Some("h:3")));

        // Transition to Shocked fires
        let shocked = OrderEvaluation {
            state: OrderBandState::Shocked,
            band_state: OrderBandState::Undercut,
            drift_pct: Some(-0.06),
            ..OrderEvaluation::default()
        };
        assert!(order.record_status_eval(&shocked, Some("h:4")));

        // Returning InBand re-arms
        let in_band = OrderEvaluation {
            state: OrderBandState::InBand,
            band_state: OrderBandState::InBand,
            drift_pct: Some(0.0),
            ..OrderEvaluation::default()
        };
        assert!(!order.record_status_eval(&in_band, Some("h:5")));
        assert!(order.record_status_eval(&big, Some("h:6")));
    }

    #[test]
    fn flip_buy_to_sell_replaces_slot_in_place() {
        let mut store = OrdersStore::default();
        let id = store
            .add_order(sample_input(2, OrderSide::Buy, 10, 100), 1_000)
            .unwrap()
            .id;
        let flipped = store
            .flip_buy_to_sell(id, 120, 10, 99, "div", 2_000)
            .unwrap();
        assert_eq!(flipped.slot, 2);
        assert_eq!(flipped.side, OrderSide::Sell);
        assert_eq!(flipped.market_id, 99);
        assert_eq!(flipped.unit, "div");
        assert!((flipped.posted_rate - 12.0).abs() < 1e-9);
        assert_eq!(flipped.revision, 2);
        assert!(flipped.paired_sell_market_id.is_none());
    }

    #[test]
    fn update_order_refreshes_posted_at_and_clears_paired_sell_on_sell_side() {
        let mut store = OrdersStore::default();
        let mut inp = sample_input(1, OrderSide::Buy, 10, 100);
        inp.paired_sell_market_id = Some(99);
        let id = store.add_order(inp, 1_000).unwrap().id;
        assert_eq!(
            store.occupied_market_ids(Game::Poe1, Realm::Pc, "Mirage"),
            vec![42, 99]
        );

        // Changing alert toggle alone keeps original posted_at.
        let same_terms = store
            .update_order(
                id,
                OrderUpdate {
                    slot: 1,
                    side: OrderSide::Buy,
                    want_qty: 10,
                    have_qty: 100,
                    alert_enabled: false,
                },
                2_000,
            )
            .unwrap();
        assert_eq!(same_terms.posted_at, 1_000);
        assert_eq!(same_terms.paired_sell_market_id, Some(99));

        // Changing side to Sell refreshes posted_at and clears paired_sell_*.
        let as_sell = store
            .update_order(
                id,
                OrderUpdate {
                    slot: 1,
                    side: OrderSide::Sell,
                    want_qty: 120,
                    have_qty: 10,
                    alert_enabled: true,
                },
                3_000,
            )
            .unwrap();
        assert_eq!(as_sell.posted_at, 3_000);
        assert!(as_sell.paired_sell_market_id.is_none());
        assert_eq!(
            store.occupied_market_ids(Game::Poe1, Realm::Pc, "Mirage"),
            vec![42]
        );
    }

    #[test]
    fn store_records_history_on_flip_and_removal_and_rolls_back_on_undo() {
        let mut store = OrdersStore::default();
        let buy_id = store
            .add_order(sample_input(1, OrderSide::Buy, 10, 100), 1_000)
            .unwrap()
            .id;

        // Flipping records the Buy leg in history with its planned sell target.
        store
            .flip_buy_to_sell(buy_id, 120, 10, 42, "c", 1_500)
            .unwrap();
        let hist = store.history_for(Game::Poe1, Realm::Pc, "Mirage");
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].side, OrderSide::Buy);
        assert_eq!(hist[0].outcome, OrderHistoryOutcome::Flipped);
        assert_eq!(hist[0].paired_sell_rate, Some(12.0));
        assert_eq!(hist[0].closed_at, 1_500);

        // Removing with Filled records a second history entry.
        let removed = store
            .remove_order_with_outcome(buy_id, OrderHistoryOutcome::Filled, 2_000)
            .unwrap();
        assert_eq!(store.history_for(Game::Poe1, Realm::Pc, "Mirage").len(), 2);
        assert_eq!(
            store.history_for(Game::Poe1, Realm::Pc, "Mirage")[0].outcome,
            OrderHistoryOutcome::Filled
        );

        // Undo (restore_order) rolls back the Filled history entry while preserving Flipped.
        assert!(store.restore_order(removed));
        let after_undo = store.history_for(Game::Poe1, Realm::Pc, "Mirage");
        assert_eq!(after_undo.len(), 1);
        assert_eq!(after_undo[0].outcome, OrderHistoryOutcome::Flipped);

        // Large per-league history is preserved unbounded without evicting other leagues.
        let mut other = sample_input(1, OrderSide::Buy, 5, 50);
        other.league = "Settlers".to_owned();
        let other_id = store.add_order(other, 1_000).unwrap().id;
        store
            .remove_order_with_outcome(other_id, OrderHistoryOutcome::Cleared, 2_100)
            .unwrap();
        let extra_runs = 105usize;
        for i in 0..extra_runs {
            let oid = store
                .add_order(
                    sample_input(2, OrderSide::Buy, 1, 10),
                    3_000 + i64::try_from(i).unwrap_or(0),
                )
                .unwrap()
                .id;
            store
                .remove_order_with_outcome(
                    oid,
                    OrderHistoryOutcome::Cleared,
                    3_001 + i64::try_from(i).unwrap_or(0),
                )
                .unwrap();
        }
        let expected_mirage = extra_runs + 1;
        assert_eq!(
            store.history_for(Game::Poe1, Realm::Pc, "Mirage").len(),
            expected_mirage
        );
        assert_eq!(
            store.history_for(Game::Poe1, Realm::Pc, "Settlers").len(),
            1
        );

        // Legacy JSON without `history` deserializes cleanly.
        let legacy = r#"{"version":1,"next_id":5,"orders":[]}"#;
        let parsed: OrdersStore = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.history, Vec::<OrderHistoryEntry>::new());

        // Single-entry removal and league-scoped clear_history preserve other leagues.
        let mirage_first_id = store.history_for(Game::Poe1, Realm::Pc, "Mirage")[0].id;
        assert!(store.remove_history_entry(mirage_first_id));
        assert!(!store.remove_history_entry(mirage_first_id));
        assert_eq!(
            store.history_for(Game::Poe1, Realm::Pc, "Mirage").len(),
            expected_mirage - 1
        );
        let cleared = store.clear_history(Game::Poe1, Realm::Pc, "Mirage");
        assert_eq!(cleared, expected_mirage - 1);
        assert_eq!(
            store.history_for(Game::Poe1, Realm::Pc, "Mirage"),
            Vec::<&OrderHistoryEntry>::new()
        );
        assert_eq!(
            store.history_for(Game::Poe1, Realm::Pc, "Settlers").len(),
            1
        );
    }
}

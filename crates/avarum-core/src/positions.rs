//! Shared Held Positions model, mark-to-market P&L valuation, and exit-alert
//! edge-trigger state machine.
//!
//! Positions are keyed by `(game, realm, league)` so local desktop persistence
//! (`positions.json`) can transition to user-scoped server storage without
//! schema changes.

use std::collections::HashMap;
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};

use crate::{Game, Realm};

/// Current JSON schema version for persisted held-positions stores.
pub const POSITIONS_SCHEMA_VERSION: u32 = 1;

/// Maximum item label length in characters.
pub const MAX_POSITION_ITEM_LEN: usize = 120;

/// Maximum unit string length in characters.
pub const MAX_UNIT_LEN: usize = 24;

/// Origin of a tracked investment position.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionOrigin {
    /// Pinned from an `Invest -> Faustus` maker spread play.
    Faustus,
    /// Pinned from an `Invest -> Buy Now` Daily or Weekly Swing play.
    Swing,
    /// Pinned from an `Invest -> Buy Now` 4-hour supply Dump play.
    Dump,
    /// Pinned from an `Invest -> Buy Now` multi-day Dip play.
    Dip,
    /// Pinned from an `Invest -> Buy Now` Divine-shock FX-lag play.
    FxLag,
    /// Pinned from an `Invest -> Buy Now` multi-day Trend play.
    Trend,
    /// Manually added or custom position.
    #[default]
    Manual,
}

impl PositionOrigin {
    /// Concise display label shown in tables and tags.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Faustus => "Faustus",
            Self::Swing => "Swing",
            Self::Dump => "Dump",
            Self::Dip => "Dip",
            Self::FxLag => "FX Lag",
            Self::Trend => "Trend",
            Self::Manual => "Manual",
        }
    }
}

/// Optional seasonal sell window attached to a Swing position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SellWindow {
    /// Daily UTC hour-of-day sell window (`0..24`).
    Daily {
        /// UTC hour (`0..24`) when the seasonal sell window opens.
        sell_hour: u8,
    },
    /// Weekly UTC day-of-week sell window (`0 = Mon .. 6 = Sun`).
    Weekly {
        /// UTC weekday (`0 = Mon .. 6 = Sun`) when the seasonal sell window opens.
        sell_day: u8,
    },
}

impl SellWindow {
    /// Validates UTC bounds for the sell window.
    ///
    /// # Errors
    /// Returns a human-readable validation sentence when out of range.
    pub const fn validate(self) -> Result<(), &'static str> {
        match self {
            Self::Daily { sell_hour } if sell_hour < 24 => Ok(()),
            Self::Daily { .. } => Err("Daily sell window hour must be between 0 and 23 UTC."),
            Self::Weekly { sell_day } if sell_day < 7 => Ok(()),
            Self::Weekly { .. } => Err("Weekly sell window day must be between Monday and Sunday."),
        }
    }

    /// Returns `true` when the sell window is currently open at `(utc_hour, utc_weekday)`.
    ///
    /// `utc_weekday` uses `0 = Mon .. 6 = Sun` matching `WeeklySwingRow`.
    #[must_use]
    pub const fn is_open_at(self, utc_hour: u8, utc_weekday: u8) -> bool {
        match self {
            Self::Daily { sell_hour } => utc_hour == sell_hour,
            Self::Weekly { sell_day } => utc_weekday == sell_day,
        }
    }

    /// Returns a deterministic deduplication key for an active sell window occurrence.
    #[must_use]
    pub fn event_key(self, utc_year: i32, utc_month: u32, utc_day: u32, utc_hour: u8) -> String {
        match self {
            Self::Daily { .. } => {
                format!("win:d:{utc_year:04}{utc_month:02}{utc_day:02}h{utc_hour:02}")
            }
            Self::Weekly { .. } => {
                format!("win:w:{utc_year:04}{utc_month:02}{utc_day:02}")
            }
        }
    }
}

/// Lifecycle state of a [`HeldPosition`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PositionStatus {
    /// Position is currently held and marked to live Exchange exit quotes.
    #[default]
    Open,
    /// Position has been closed with a recorded realized exit outcome.
    Closed {
        /// UTC Unix timestamp when the position was closed.
        closed_at: i64,
        /// Per-unit exit price realized in `exit_unit`.
        exit_price: f64,
        /// Realized P&L in quote currency (`Some` when `entry_unit == exit_unit`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        realized_pnl_quote: Option<f64>,
        /// Realized P&L normalized in Divine Orbs, when Divine rate was known at close.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        realized_pnl_div: Option<f64>,
    },
}

/// Editable fields supplied when pinning or updating a [`HeldPosition`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionUpdate {
    /// Per-unit entry cost in `entry_unit`.
    pub entry_price: f64,
    /// Quantity of items held (`> 0`).
    pub quantity: f64,
    /// Optional target exit price per unit in `exit_unit`.
    pub target_exit_price: Option<f64>,
    /// Optional seasonal sell window.
    pub sell_window: Option<SellWindow>,
    /// Whether reaching target exit price or sell window triggers desktop Orders alerts.
    pub alert_enabled: bool,
}

/// One persisted investment position tracked from entry to exit.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldPosition {
    /// Stable monotonic local identifier.
    pub id: u64,
    /// Monotonic edit counter incremented on user edits so background evaluation
    /// merges never clobber concurrent user updates.
    #[serde(default)]
    pub revision: u64,
    /// Game scope (`poe1` or `poe2`).
    pub game: Game,
    /// Realm scope (`pc`, `xbox`, `sony`).
    pub realm: Realm,
    /// League display name.
    pub league: String,
    /// Source signal or play category.
    #[serde(default)]
    pub origin: PositionOrigin,
    /// Item display name.
    pub item: String,
    /// Optional cached server icon filename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Buy-leg Currency Exchange market ID (`cx_markets.id`).
    pub buy_market_id: i64,
    /// Sell-leg Currency Exchange market ID (`cx_markets.id`; equals `buy_market_id` unless cross-quote).
    pub sell_market_id: i64,
    /// Entry price currency unit (`"c"`, `"ex"`, `"div"`).
    pub entry_unit: String,
    /// Exit price currency unit (`"c"`, `"ex"`, `"div"`).
    pub exit_unit: String,
    /// Per-unit entry price in `entry_unit`.
    pub entry_price: f64,
    /// Worth of 1 `entry_unit` in Divine Orbs recorded when the position was opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_div_each: Option<f64>,
    /// Number of items held (`> 0`).
    pub quantity: f64,
    /// Optional per-unit target exit price in `exit_unit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_exit_price: Option<f64>,
    /// Optional Swing sell window schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sell_window: Option<SellWindow>,
    /// UTC Unix timestamp when the position was pinned.
    pub opened_at: i64,
    /// Whether target-hit and sell-window alerts are active for this position.
    #[serde(default = "default_true")]
    pub alert_enabled: bool,
    /// Deduplication key of the last target-hit alert fired for this position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_target_alert_key: Option<String>,
    /// Deduplication key of the last sell-window alert fired for this position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_window_alert_key: Option<String>,
    /// Edge-trigger latch: `true` while live price remained at or above `target_exit_price`.
    #[serde(default)]
    pub target_was_met: bool,
    /// Edge-trigger latch: `true` while `sell_window` remained open.
    #[serde(default)]
    pub window_was_open: bool,
    /// Open or closed lifecycle state.
    #[serde(default)]
    pub status: PositionStatus,
}

const fn default_true() -> bool {
    true
}

impl HeldPosition {
    /// Returns `true` when this position is currently open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self.status, PositionStatus::Open)
    }

    /// Returns `true` when entry and exit legs use different or unrecognized quote currencies.
    #[must_use]
    pub fn is_cross_currency(&self) -> bool {
        let entry = self.entry_unit.trim();
        let exit = self.exit_unit.trim();
        entry.is_empty()
            || exit.is_empty()
            || entry == "?"
            || exit == "?"
            || !entry.eq_ignore_ascii_case(exit)
    }

    /// Total entry cost in `entry_unit`.
    #[must_use]
    pub fn entry_cost_quote(&self) -> f64 {
        self.entry_price * self.quantity
    }

    /// Entry cost normalized in Divine Orbs using the `entry_div_each` captured
    /// at entry, falling back to `live_entry_div_each` when missing or invalid.
    #[must_use]
    pub fn entry_cost_div(&self, live_entry_div_each: Option<f64>) -> Option<f64> {
        let each = self
            .entry_div_each
            .filter(|v| v.is_finite() && *v > 0.0)
            .or_else(|| live_entry_div_each.filter(|v| v.is_finite() && *v > 0.0))?;
        let cost = self.entry_cost_quote() * each;
        cost.is_finite().then_some(cost)
    }

    /// Records a live target-exit evaluation and returns `true` iff a new alert
    /// should fire (rising edge, alerts enabled, open, and distinct `event_key`).
    pub fn record_target_eval(&mut self, hit: bool, event_key: Option<&str>) -> bool {
        if !hit {
            self.target_was_met = false;
            return false;
        }
        if !self.is_open() || !self.alert_enabled {
            self.target_was_met = true;
            return false;
        }
        let was_met = self.target_was_met;
        self.target_was_met = true;
        if was_met {
            return false;
        }
        if let Some(key) = event_key {
            if self.last_target_alert_key.as_deref() == Some(key) {
                return false;
            }
            self.last_target_alert_key = Some(key.to_owned());
        }
        true
    }

    /// Records a sell-window evaluation and returns `true` iff a new alert should
    /// fire (rising edge, alerts enabled, open, and distinct `event_key`).
    pub fn record_window_eval(&mut self, open: bool, event_key: Option<&str>) -> bool {
        if !open {
            self.window_was_open = false;
            return false;
        }
        if !self.is_open() || !self.alert_enabled {
            self.window_was_open = true;
            return false;
        }
        let was_open = self.window_was_open;
        self.window_was_open = true;
        if was_open {
            return false;
        }
        if let Some(key) = event_key {
            if self.last_window_alert_key.as_deref() == Some(key) {
                return false;
            }
            self.last_window_alert_key = Some(key.to_owned());
        }
        true
    }
}

/// Live Exchange exit quote inputs for marking a [`HeldPosition`] to market.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LiveExitQuote {
    /// Immediate sell-at-once rate (`Exchange` `worst`).
    pub sell_at_once: Option<f64>,
    /// 24-hour volume-weighted traded price fallback (`Exchange` `traded`).
    pub traded: Option<f64>,
    /// Worth of 1 `exit_unit` in Divine Orbs (e.g. `1.0` for Divine, `1 / div_rate` for base).
    pub exit_div_each: Option<f64>,
    /// Worth of 1 `entry_unit` in Divine Orbs (used for cost normalization).
    pub entry_div_each: Option<f64>,
    /// Newest exchange hour timestamp for the sell market (Unix seconds).
    pub updated_at: Option<i64>,
}

impl LiveExitQuote {
    /// Resolves the mark-to-market exit price: immediate `sell_at_once` (`worst`),
    /// falling back to `traded` when `sell_at_once` is unavailable.
    ///
    /// Returns `(price, used_traded_fallback)`.
    #[must_use]
    pub fn immediate_exit_price(self) -> Option<(f64, bool)> {
        if let Some(w) = self.sell_at_once.filter(|v| v.is_finite() && *v > 0.0) {
            return Some((w, false));
        }
        if let Some(t) = self.traded.filter(|v| v.is_finite() && *v > 0.0) {
            return Some((t, true));
        }
        None
    }
}

/// Computed mark-to-market snapshot for an open [`HeldPosition`].
#[derive(Debug, Clone, PartialEq)]
pub struct PositionMarkToMarket {
    /// Current immediate exit price per unit in `exit_unit` (`worst`, or `traded` fallback).
    pub live_price: Option<f64>,
    /// `true` when `live_price` fell back to 24h `traded` because `worst` was unavailable.
    pub used_traded_fallback: bool,
    /// Total entry cost normalized in Divine Orbs.
    pub cost_div: Option<f64>,
    /// Current liquidation value normalized in Divine Orbs.
    pub value_div: Option<f64>,
    /// Unrealized P&L in `exit_unit` (`Some` when `entry_unit == exit_unit`).
    pub pnl_quote: Option<f64>,
    /// Unrealized P&L normalized in Divine Orbs.
    pub pnl_div: Option<f64>,
    /// Unrealized return ratio (`(value - cost) / cost`).
    pub pnl_pct: Option<f64>,
    /// `true` when `live_price >= target_exit_price`.
    pub target_hit: bool,
    /// `true` when the attached Swing `sell_window` is currently open.
    pub sell_window_open: bool,
    /// Newest exchange hour timestamp used for `live_price`.
    pub updated_at: Option<i64>,
}

impl PositionMarkToMarket {
    /// Returns `true` when either the target exit price is met or the sell window is open.
    #[must_use]
    pub const fn is_exit_ready(&self) -> bool {
        self.target_hit || self.sell_window_open
    }
}

/// Computes realized `(pnl_quote, pnl_div)` when closing `pos` at `exit_price` (in `exit_unit`).
///
/// For same-currency positions (`entry_unit == exit_unit`), Divine P&L converts `pnl_quote`
/// at `exit_div_each` so quote P&L and Divine P&L always share the same sign.
/// For cross-currency positions (e.g., buy in Chaos, sell in Divine), exit value in Divines
/// is compared against entry cost in Divines (`pos.entry_div_each` falling back to
/// `live_entry_div_each`).
#[must_use]
pub fn compute_close_outcome(
    pos: &HeldPosition,
    exit_price: f64,
    exit_div_each: Option<f64>,
    live_entry_div_each: Option<f64>,
) -> (Option<f64>, Option<f64>) {
    if !exit_price.is_finite() || exit_price <= 0.0 {
        return (None, None);
    }
    let clean_exit_each = exit_div_each.filter(|v| v.is_finite() && *v > 0.0);
    if !pos.is_cross_currency() {
        let pnl_quote = (exit_price - pos.entry_price) * pos.quantity;
        let pnl_div = clean_exit_each
            .map(|e| pnl_quote * e)
            .filter(|v| v.is_finite());
        return (pnl_quote.is_finite().then_some(pnl_quote), pnl_div);
    }

    let entry_each = pos
        .entry_div_each
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| live_entry_div_each.filter(|v| v.is_finite() && *v > 0.0));
    let pnl_div = match (clean_exit_each, entry_each) {
        (Some(ex), Some(en)) => {
            let value_div = exit_price * pos.quantity * ex;
            let cost_div = pos.entry_price * pos.quantity * en;
            let diff = value_div - cost_div;
            diff.is_finite().then_some(diff)
        }
        _ => None,
    };
    (None, pnl_div)
}

/// Computes live mark-to-market P&L and exit-readiness cues for `pos`.
#[must_use]
pub fn evaluate_position_mtm(
    pos: &HeldPosition,
    quote: Option<&LiveExitQuote>,
    utc_hour: u8,
    utc_weekday: u8,
) -> PositionMarkToMarket {
    let sell_window_open = pos
        .sell_window
        .is_some_and(|w| w.is_open_at(utc_hour, utc_weekday));

    let Some(q) = quote else {
        return PositionMarkToMarket {
            live_price: None,
            used_traded_fallback: false,
            cost_div: pos.entry_cost_div(None),
            value_div: None,
            pnl_quote: None,
            pnl_div: None,
            pnl_pct: None,
            target_hit: false,
            sell_window_open,
            updated_at: None,
        };
    };

    let (live_price, used_traded_fallback) = match q.immediate_exit_price() {
        Some((p, fb)) => (Some(p), fb),
        None => (None, false),
    };

    let clean_exit_each = q.exit_div_each.filter(|v| v.is_finite() && *v > 0.0);
    let clean_entry_each = if pos.is_cross_currency() {
        pos.entry_div_each
            .filter(|v| v.is_finite() && *v > 0.0)
            .or_else(|| q.entry_div_each.filter(|v| v.is_finite() && *v > 0.0))
    } else {
        clean_exit_each.or_else(|| pos.entry_div_each.filter(|v| v.is_finite() && *v > 0.0))
    };

    let cost_div = clean_entry_each
        .map(|e| pos.entry_price * pos.quantity * e)
        .filter(|v| v.is_finite() && *v > 0.0);

    let value_div = live_price
        .zip(clean_exit_each)
        .map(|(p, e)| p * pos.quantity * e)
        .filter(|v| v.is_finite());

    let (pnl_quote, pnl_div, pnl_pct) = if let Some(live) = live_price {
        let (pq, pd) = compute_close_outcome(pos, live, clean_exit_each, q.entry_div_each);
        let pct = if !pos.is_cross_currency() && pos.entry_price > 0.0 {
            let r = (live - pos.entry_price) / pos.entry_price;
            r.is_finite().then_some(r)
        } else if let (Some(val), Some(cost)) = (value_div, cost_div) {
            let r = (val - cost) / cost;
            r.is_finite().then_some(r)
        } else {
            None
        };
        (pq, pd, pct)
    } else {
        (None, None, None)
    };

    let target_hit = match (live_price, pos.target_exit_price) {
        (Some(live), Some(target)) if target.is_finite() && target > 0.0 => live >= target,
        _ => false,
    };

    PositionMarkToMarket {
        live_price,
        used_traded_fallback,
        cost_div,
        value_div,
        pnl_quote,
        pnl_div,
        pnl_pct,
        target_hit,
        sell_window_open,
        updated_at: q.updated_at,
    }
}

/// Aggregate portfolio totals for the active `(game, realm, league)`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PositionsSummary {
    /// Count of open positions in the active league.
    pub open_count: usize,
    /// Count of open positions whose target exit or sell window is currently met.
    pub ready_count: usize,
    /// Sum of open entry cost in Divine Orbs (for positions with a known Divine rate).
    pub open_cost_div: f64,
    /// Sum of open unrealized P&L in Divine Orbs (`None` when no open position has a live quote).
    pub open_unrealized_pnl_div: Option<f64>,
    /// Count of closed positions in the active league.
    pub closed_count: usize,
    /// Count of closed positions with positive realized P&L.
    pub closed_wins: usize,
    /// Sum of realized P&L in Divine Orbs across closed positions (`None` when none have Divine P&L).
    pub realized_pnl_div: Option<f64>,
}

/// Summarizes open and closed positions in a league using live MTM readings.
#[must_use]
pub fn summarize_positions<S: BuildHasher>(
    positions: &[&HeldPosition],
    mtms: &HashMap<u64, PositionMarkToMarket, S>,
) -> PositionsSummary {
    let mut summary = PositionsSummary::default();
    let mut unreal_sum = 0.0;
    let mut unreal_any = false;
    let mut real_sum = 0.0;
    let mut real_any = false;

    for pos in positions {
        match &pos.status {
            PositionStatus::Open => {
                summary.open_count += 1;
                if let Some(m) = mtms.get(&pos.id) {
                    if m.is_exit_ready() {
                        summary.ready_count += 1;
                    }
                    if let Some(c) = m.cost_div.filter(|v| v.is_finite()) {
                        summary.open_cost_div += c;
                    }
                    if let Some(p) = m.pnl_div.filter(|v| v.is_finite()) {
                        unreal_sum += p;
                        unreal_any = true;
                    }
                } else if let Some(c) = pos.entry_cost_div(None) {
                    summary.open_cost_div += c;
                }
            }
            PositionStatus::Closed {
                realized_pnl_quote,
                realized_pnl_div,
                ..
            } => {
                summary.closed_count += 1;
                let is_win = realized_pnl_div
                    .or(*realized_pnl_quote)
                    .is_some_and(|v| v > 0.0);
                if is_win {
                    summary.closed_wins += 1;
                }
                if let Some(d) = realized_pnl_div.filter(|v| v.is_finite()) {
                    real_sum += d;
                    real_any = true;
                }
            }
        }
    }

    if unreal_any {
        summary.open_unrealized_pnl_div = Some(unreal_sum);
    }
    if real_any {
        summary.realized_pnl_div = Some(real_sum);
    }
    summary
}

/// Validates a [`HeldPosition`] before insertion or persistence.
///
/// # Errors
/// Returns a plain, human-readable sentence describing the first invalid field.
pub fn validate_position(pos: &HeldPosition) -> Result<(), &'static str> {
    if pos.league.trim().is_empty() {
        return Err("Position must belong to a league.");
    }
    let item = pos.item.trim();
    if item.is_empty() {
        return Err("Item name cannot be empty.");
    }
    if item.chars().count() > MAX_POSITION_ITEM_LEN {
        return Err("Item name is too long.");
    }
    if pos.buy_market_id <= 0 || pos.sell_market_id <= 0 {
        return Err("Position must reference a valid Currency Exchange market.");
    }
    let entry_unit = pos.entry_unit.trim();
    let exit_unit = pos.exit_unit.trim();
    if entry_unit.is_empty()
        || exit_unit.is_empty()
        || entry_unit.chars().count() > MAX_UNIT_LEN
        || exit_unit.chars().count() > MAX_UNIT_LEN
    {
        return Err("Position currency unit is invalid.");
    }
    if !pos.entry_price.is_finite() || pos.entry_price <= 0.0 {
        return Err("Entry price must be greater than zero.");
    }
    if !pos.quantity.is_finite() || pos.quantity <= 0.0 {
        return Err("Quantity must be greater than zero.");
    }
    if let Some(target) = pos.target_exit_price
        && (!target.is_finite() || target <= 0.0)
    {
        return Err("Target exit price must be greater than zero.");
    }
    if let Some(each) = pos.entry_div_each
        && (!each.is_finite() || each <= 0.0)
    {
        return Err("Entry Divine rate must be greater than zero.");
    }
    if let Some(win) = pos.sell_window {
        win.validate()?;
    }
    if let PositionStatus::Closed { exit_price, .. } = pos.status
        && (!exit_price.is_finite() || exit_price <= 0.0)
    {
        return Err("Exit price must be greater than zero.");
    }
    Ok(())
}

/// Root persisted held-positions document (`positions.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionsStore {
    /// Schema version (`POSITIONS_SCHEMA_VERSION`).
    #[serde(default = "default_schema_version")]
    pub version: u32,
    /// Next monotonic local position ID to allocate.
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    /// Saved positions across all `(game, realm, league)` scopes (newest first in UI).
    #[serde(default)]
    pub positions: Vec<HeldPosition>,
}

const fn default_schema_version() -> u32 {
    POSITIONS_SCHEMA_VERSION
}

const fn default_next_id() -> u64 {
    1
}

impl Default for PositionsStore {
    fn default() -> Self {
        Self {
            version: POSITIONS_SCHEMA_VERSION,
            next_id: 1,
            positions: Vec::new(),
        }
    }
}

fn trim_in_place(s: &mut String) {
    let trimmed = s.trim();
    if trimmed.len() == s.len() {
        return;
    }
    let start = trimmed.as_ptr() as usize - s.as_ptr() as usize;
    let end = start + trimmed.len();
    s.truncate(end);
    s.drain(..start);
}

impl PositionsStore {
    /// Validates and inserts a new position, assigning its ID and returning that ID.
    ///
    /// # Errors
    /// Returns a human-readable error if the store is full or validation fails.
    pub fn add_position(&mut self, mut pos: HeldPosition) -> Result<u64, &'static str> {
        trim_in_place(&mut pos.item);
        trim_in_place(&mut pos.league);
        trim_in_place(&mut pos.entry_unit);
        trim_in_place(&mut pos.exit_unit);
        validate_position(&pos)?;

        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        pos.id = id;
        pos.revision = 1;
        self.positions.push(pos);
        Ok(id)
    }

    /// Updates editable fields on an existing position, bumping `revision` and
    /// clearing stale alert latches when targets or alert toggles change.
    ///
    /// # Errors
    /// Returns a human-readable validation or missing-position sentence.
    pub fn update_position(&mut self, id: u64, patch: PositionUpdate) -> Result<(), &'static str> {
        let Some(existing) = self.positions.iter_mut().find(|p| p.id == id) else {
            return Err("Position could not be found.");
        };
        let mut candidate = existing.clone();
        candidate.entry_price = patch.entry_price;
        candidate.quantity = patch.quantity;
        candidate.target_exit_price = patch.target_exit_price;
        candidate.sell_window = patch.sell_window;
        candidate.alert_enabled = patch.alert_enabled;
        validate_position(&candidate)?;

        let target_changed = existing.target_exit_price != candidate.target_exit_price;
        let window_changed = existing.sell_window != candidate.sell_window;
        let alerts_reenabled = !existing.alert_enabled && candidate.alert_enabled;
        if target_changed || alerts_reenabled {
            candidate.target_was_met = false;
            candidate.last_target_alert_key = None;
        }
        if window_changed || alerts_reenabled {
            candidate.window_was_open = false;
            candidate.last_window_alert_key = None;
        }
        candidate.revision = existing.revision.saturating_add(1);
        *existing = candidate;
        Ok(())
    }

    /// Marks open position `id` closed at `exit_price`, computing and recording realized P&L.
    ///
    /// # Errors
    /// Returns a human-readable error if the position is missing, already closed, or `exit_price <= 0`.
    pub fn close_position(
        &mut self,
        id: u64,
        exit_price: f64,
        closed_at: i64,
        exit_div_each: Option<f64>,
        live_entry_div_each: Option<f64>,
    ) -> Result<(), &'static str> {
        if !exit_price.is_finite() || exit_price <= 0.0 {
            return Err("Exit price must be greater than zero.");
        }
        let Some(pos) = self.positions.iter_mut().find(|p| p.id == id) else {
            return Err("Position could not be found.");
        };
        if !pos.is_open() {
            return Err("Position is already closed.");
        }
        let (realized_pnl_quote, realized_pnl_div) =
            compute_close_outcome(pos, exit_price, exit_div_each, live_entry_div_each);
        if pos.entry_div_each.is_none()
            && let Some(each) = live_entry_div_each.filter(|v| v.is_finite() && *v > 0.0)
        {
            pos.entry_div_each = Some(each);
        }
        pos.status = PositionStatus::Closed {
            closed_at,
            exit_price,
            realized_pnl_quote,
            realized_pnl_div,
        };
        pos.revision = pos.revision.saturating_add(1);
        Ok(())
    }

    /// Re-opens a closed position (clearing its closed outcome and resetting alert latches).
    pub fn reopen_position(&mut self, id: u64) -> bool {
        let Some(pos) = self.positions.iter_mut().find(|p| p.id == id) else {
            return false;
        };
        if pos.is_open() {
            return false;
        }
        pos.status = PositionStatus::Open;
        pos.target_was_met = false;
        pos.window_was_open = false;
        pos.last_target_alert_key = None;
        pos.last_window_alert_key = None;
        pos.revision = pos.revision.saturating_add(1);
        true
    }

    /// Toggles `alert_enabled` on position `id`, returning the new state if found.
    pub fn toggle_alert(&mut self, id: u64) -> Option<bool> {
        let pos = self.positions.iter_mut().find(|p| p.id == id)?;
        pos.alert_enabled = !pos.alert_enabled;
        if pos.alert_enabled {
            pos.target_was_met = false;
            pos.window_was_open = false;
            pos.last_target_alert_key = None;
            pos.last_window_alert_key = None;
        }
        pos.revision = pos.revision.saturating_add(1);
        Some(pos.alert_enabled)
    }

    /// Removes position `id` and returns it (supporting Undo).
    pub fn remove_position(&mut self, id: u64) -> Option<HeldPosition> {
        let idx = self.positions.iter().position(|p| p.id == id)?;
        Some(self.positions.remove(idx))
    }

    /// Restores a previously deleted position (no-op if ID already exists or invalid).
    pub fn restore_position(&mut self, pos: HeldPosition) -> bool {
        if self.positions.iter().any(|p| p.id == pos.id) || validate_position(&pos).is_err() {
            return false;
        }
        if self.next_id <= pos.id {
            self.next_id = pos.id.saturating_add(1);
        }
        self.positions.push(pos);
        true
    }

    /// Removes all closed positions in `(game, realm, league)`, returning the
    /// removed records so callers can offer an undo action.
    pub fn clear_closed(&mut self, game: Game, realm: Realm, league: &str) -> Vec<HeldPosition> {
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.positions.len());
        for pos in self.positions.drain(..) {
            if !pos.is_open() && pos.game == game && pos.realm == realm && pos.league == league {
                removed.push(pos);
            } else {
                kept.push(pos);
            }
        }
        self.positions = kept;
        removed
    }

    /// Re-inserts previously removed positions (used by batch undo), returning
    /// how many unique records were restored.
    pub fn restore_positions(&mut self, positions: Vec<HeldPosition>) -> usize {
        let mut restored = 0;
        for pos in positions {
            if self.restore_position(pos) {
                restored += 1;
            }
        }
        restored
    }

    /// Returns all positions (open and closed) matching `(game, realm, league)`.
    #[must_use]
    pub fn positions_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&HeldPosition> {
        self.positions
            .iter()
            .filter(|p| p.game == game && p.realm == realm && p.league == league)
            .collect()
    }

    /// Returns `true` when at least one open position in `(game, realm, league)` holds `sell_market_id`.
    #[must_use]
    pub fn has_open_market(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        buy_market_id: i64,
        sell_market_id: i64,
    ) -> bool {
        self.positions.iter().any(|p| {
            p.is_open()
                && p.game == game
                && p.realm == realm
                && p.league == league
                && p.buy_market_id == buy_market_id
                && p.sell_market_id == sell_market_id
        })
    }

    /// Returns `true` when at least one open position in `(game, realm, league)` needs live Exchange quotes.
    #[must_use]
    pub fn has_open_positions(&self, game: Game, realm: Realm, league: &str) -> bool {
        self.positions
            .iter()
            .any(|p| p.is_open() && p.game == game && p.realm == realm && p.league == league)
    }

    /// Returns `true` when at least one open position in `(game, realm, league)` has a `sell_window`.
    #[must_use]
    pub fn has_open_sell_window(&self, game: Game, realm: Realm, league: &str) -> bool {
        self.positions.iter().any(|p| {
            p.is_open()
                && p.sell_window.is_some()
                && p.game == game
                && p.realm == realm
                && p.league == league
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_position(origin: PositionOrigin) -> HeldPosition {
        HeldPosition {
            id: 0,
            revision: 0,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin,
            item: "Veiled Chaos Orb".to_owned(),
            icon: None,
            buy_market_id: 42,
            sell_market_id: 42,
            entry_unit: "c".to_owned(),
            exit_unit: "c".to_owned(),
            entry_price: 50.0,
            entry_div_each: Some(0.01),
            quantity: 20.0,
            target_exit_price: Some(60.0),
            sell_window: None,
            opened_at: 1_700_000_000,
            alert_enabled: true,
            last_target_alert_key: None,
            last_window_alert_key: None,
            target_was_met: false,
            window_was_open: false,
            status: PositionStatus::Open,
        }
    }

    #[test]
    fn mtm_prefers_sell_at_once_and_falls_back_to_traded() {
        let pos = sample_position(PositionOrigin::Dump);
        let q_worst = LiveExitQuote {
            sell_at_once: Some(62.0),
            traded: Some(55.0),
            exit_div_each: Some(0.01),
            entry_div_each: Some(0.01),
            updated_at: Some(1_700_003_600),
        };
        let mtm = evaluate_position_mtm(&pos, Some(&q_worst), 12, 2);
        assert_eq!(mtm.live_price, Some(62.0));
        assert!(!mtm.used_traded_fallback);
        assert!(mtm.target_hit);
        assert!((mtm.pnl_quote.unwrap() - 240.0).abs() < 1e-9);
        assert!((mtm.pnl_div.unwrap() - 2.4).abs() < 1e-9);
        assert!((mtm.pnl_pct.unwrap() - 0.24).abs() < 1e-9);

        let q_fallback = LiveExitQuote {
            sell_at_once: None,
            traded: Some(55.0),
            exit_div_each: Some(0.01),
            entry_div_each: Some(0.01),
            updated_at: Some(1_700_003_600),
        };
        let mtm_fb = evaluate_position_mtm(&pos, Some(&q_fallback), 12, 2);
        assert_eq!(mtm_fb.live_price, Some(55.0));
        assert!(mtm_fb.used_traded_fallback);
        assert!(!mtm_fb.target_hit);
        assert!((mtm_fb.pnl_quote.unwrap() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn mtm_cross_currency_normalizes_in_divines() {
        let mut pos = sample_position(PositionOrigin::Faustus);
        pos.buy_market_id = 10;
        pos.sell_market_id = 11;
        pos.entry_unit = "c".to_owned();
        pos.exit_unit = "div".to_owned();
        pos.entry_price = 100.0;
        pos.entry_div_each = Some(0.005); // 200 c / div -> 0.5 div each
        pos.quantity = 10.0; // 5.0 div cost
        pos.target_exit_price = Some(0.60);

        let q = LiveExitQuote {
            sell_at_once: Some(0.60),
            traded: Some(0.58),
            exit_div_each: Some(1.0),
            entry_div_each: Some(0.005),
            updated_at: Some(1_700_003_600),
        };
        let mtm = evaluate_position_mtm(&pos, Some(&q), 12, 2);
        assert_eq!(mtm.pnl_quote, None);
        assert!((mtm.cost_div.unwrap() - 5.0).abs() < 1e-9);
        assert!((mtm.value_div.unwrap() - 6.0).abs() < 1e-9);
        assert!((mtm.pnl_div.unwrap() - 1.0).abs() < 1e-9);
        assert!((mtm.pnl_pct.unwrap() - 0.20).abs() < 1e-9);
        assert!(mtm.target_hit);
    }

    #[test]
    fn alert_latches_fire_once_per_rising_edge_and_rearm_after_drop() {
        let mut pos = sample_position(PositionOrigin::Swing);
        pos.sell_window = Some(SellWindow::Daily { sell_hour: 19 });

        assert!(pos.record_target_eval(true, Some("cx:42:100")));
        assert!(!pos.record_target_eval(true, Some("cx:42:100")));
        assert!(!pos.record_target_eval(true, Some("cx:42:200")));
        // Drops below target -> resets latch.
        assert!(!pos.record_target_eval(false, None));
        // Same hour does not re-fire, new hour does.
        assert!(!pos.record_target_eval(true, Some("cx:42:100")));
        assert!(!pos.record_target_eval(false, None));
        assert!(pos.record_target_eval(true, Some("cx:42:200")));

        // Window edge trigger.
        assert!(pos.record_window_eval(true, Some("win:d:20261222h19")));
        assert!(!pos.record_window_eval(true, Some("win:d:20261222h19")));
        assert!(!pos.record_window_eval(false, None));
        assert!(pos.record_window_eval(true, Some("win:d:20261223h19")));
    }

    #[test]
    fn store_crud_close_reopen_and_summary() {
        let mut store = PositionsStore::default();
        let id = store
            .add_position(sample_position(PositionOrigin::Dip))
            .unwrap();
        assert_eq!(id, 1);
        assert!(store.has_open_market(Game::Poe1, Realm::Pc, "Mirage", 42, 42));

        store
            .close_position(id, 65.0, 1_700_010_000, Some(0.01), Some(0.01))
            .unwrap();
        assert!(!store.has_open_market(Game::Poe1, Realm::Pc, "Mirage", 42, 42));

        let rows = store.positions_for(Game::Poe1, Realm::Pc, "Mirage");
        let summary = summarize_positions(&rows, &HashMap::new());
        assert_eq!(summary.open_count, 0);
        assert_eq!(summary.closed_count, 1);
        assert_eq!(summary.closed_wins, 1);
        assert!((summary.realized_pnl_div.unwrap() - 3.0).abs() < 1e-9);

        assert!(store.reopen_position(id));
        assert!(store.has_open_market(Game::Poe1, Realm::Pc, "Mirage", 42, 42));
    }

    #[test]
    fn sell_window_open_matching_and_validation() {
        assert!(SellWindow::Daily { sell_hour: 18 }.is_open_at(18, 0));
        assert!(!SellWindow::Daily { sell_hour: 18 }.is_open_at(19, 0));
        assert!(SellWindow::Weekly { sell_day: 5 }.is_open_at(4, 5));
        assert!(!SellWindow::Weekly { sell_day: 5 }.is_open_at(4, 4));
        assert!(SellWindow::Daily { sell_hour: 24 }.validate().is_err());
        assert!(SellWindow::Weekly { sell_day: 7 }.validate().is_err());
    }

    #[test]
    fn entry_cost_div_filters_invalid_values_and_cross_close_backfills_cost_basis() {
        let mut pos = sample_position(PositionOrigin::Faustus);
        pos.entry_unit = "c".to_owned();
        pos.exit_unit = "div".to_owned();
        pos.entry_price = 100.0;
        pos.quantity = 10.0;
        pos.entry_div_each = Some(0.0);
        // Invalid stored rate falls back cleanly to live rate.
        assert!((pos.entry_cost_div(Some(0.005)).unwrap() - 5.0).abs() < 1e-9);
        assert_eq!(pos.entry_cost_div(Some(f64::NAN)), None);

        // Closing a cross-currency position whose entry_div_each was None backfills it
        // so subsequent Return% calculations agree with realized_pnl_div.
        pos.entry_div_each = None;
        let mut store = PositionsStore::default();
        let id = store.add_position(pos).unwrap();
        store
            .close_position(id, 0.60, 1_700_010_000, Some(1.0), Some(0.005))
            .unwrap();
        let closed = &store.positions[0];
        assert_eq!(closed.entry_div_each, Some(0.005));
        assert!((closed.entry_cost_div(None).unwrap() - 5.0).abs() < 1e-9);
        let PositionStatus::Closed {
            realized_pnl_div, ..
        } = closed.status
        else {
            panic!("expected closed status");
        };
        assert!((realized_pnl_div.unwrap() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn update_position_resets_latches_on_target_window_and_alert_reenable() {
        let mut store = PositionsStore::default();
        let mut pos = sample_position(PositionOrigin::Swing);
        pos.sell_window = Some(SellWindow::Daily { sell_hour: 18 });
        pos.alert_enabled = false;
        pos.target_was_met = true;
        pos.window_was_open = true;
        pos.last_target_alert_key = Some("cx:42:100".to_owned());
        pos.last_window_alert_key = Some("win:d:20261222h18".to_owned());
        let id = store.add_position(pos).unwrap();

        // Re-enabling alerts via update_position clears stuck latches.
        store
            .update_position(
                id,
                PositionUpdate {
                    entry_price: 50.0,
                    quantity: 20.0,
                    target_exit_price: Some(60.0),
                    sell_window: Some(SellWindow::Daily { sell_hour: 18 }),
                    alert_enabled: true,
                },
            )
            .unwrap();
        let updated = &store.positions[0];
        assert!(updated.alert_enabled);
        assert!(!updated.target_was_met);
        assert!(!updated.window_was_open);
        assert_eq!(updated.last_target_alert_key, None);
        assert_eq!(updated.last_window_alert_key, None);
        assert_eq!(updated.revision, 2);

        // Changing target resets target latch only.
        store.positions[0].target_was_met = true;
        store.positions[0].window_was_open = true;
        store
            .update_position(
                id,
                PositionUpdate {
                    entry_price: 50.0,
                    quantity: 20.0,
                    target_exit_price: Some(65.0),
                    sell_window: Some(SellWindow::Daily { sell_hour: 18 }),
                    alert_enabled: true,
                },
            )
            .unwrap();
        assert!(!store.positions[0].target_was_met);
        assert!(store.positions[0].window_was_open);
    }

    #[test]
    fn fx_lag_origin_round_trips_serde_and_label() {
        let json = serde_json::to_string(&PositionOrigin::FxLag).unwrap();
        assert_eq!(json, "\"fx_lag\"");
        let parsed: PositionOrigin = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, PositionOrigin::FxLag);
        assert_eq!(PositionOrigin::FxLag.label(), "FX Lag");
    }

    #[test]
    fn clear_closed_returns_removed_records_and_restore_positions_undoes_batch() {
        let mut store = PositionsStore::default();
        let open_id = store
            .add_position(sample_position(PositionOrigin::Faustus))
            .unwrap();
        let closed_a = store
            .add_position(sample_position(PositionOrigin::Swing))
            .unwrap();
        let closed_b = store
            .add_position(sample_position(PositionOrigin::Dump))
            .unwrap();
        store
            .close_position(closed_a, 120.0, 1_700_020_000, Some(1.0), Some(1.0))
            .unwrap();
        store
            .close_position(closed_b, 130.0, 1_700_030_000, Some(1.0), Some(1.0))
            .unwrap();

        let removed = store.clear_closed(Game::Poe1, Realm::Pc, "Mirage");
        assert_eq!(removed.len(), 2);
        assert_eq!(store.positions.len(), 1);
        assert_eq!(store.positions[0].id, open_id);

        let restored = store.restore_positions(removed);
        assert_eq!(restored, 2);
        assert_eq!(store.positions.len(), 3);
    }

    #[test]
    fn unknown_currency_placeholder_units_never_compare_as_same_currency() {
        let mut pos = sample_position(PositionOrigin::Faustus);
        pos.entry_unit = "?".to_owned();
        pos.exit_unit = "?".to_owned();
        pos.entry_div_each = None;

        assert!(pos.is_cross_currency());
        let (pnl_quote, pnl_div) = compute_close_outcome(&pos, 150.0, None, None);
        assert_eq!(pnl_quote, None);
        assert_eq!(pnl_div, None);

        let mtm = evaluate_position_mtm(
            &pos,
            Some(&LiveExitQuote {
                sell_at_once: Some(150.0),
                traded: Some(150.0),
                exit_div_each: None,
                entry_div_each: None,
                updated_at: Some(1_700_000_000),
            }),
            0,
            0,
        );
        assert_eq!(mtm.pnl_quote, None);
        assert_eq!(mtm.pnl_div, None);
        assert_eq!(mtm.pnl_pct, None);
    }
}

//! Realized flip & crafting P&L ledger model, strategy attribution, hideout-vs-map
//! session time tracking, and trade whisper parser.
//!
//! All records are keyed by `(game, realm, league)` so local desktop persistence
//! (`flips.json`) can migrate to server-synced user accounts at public launch
//! without schema redesign.

use std::cmp::Ordering;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{Game, Realm};

/// Current JSON schema version for persisted flip ledgers.
pub const FLIPS_SCHEMA_VERSION: u32 = 1;

/// Maximum item display label length in characters.
pub const MAX_FLIP_ITEM_LEN: usize = 140;

/// Maximum notes length in characters.
pub const MAX_FLIP_NOTES_LEN: usize = 280;

/// Maximum currency unit string length in characters.
pub const MAX_FLIP_UNIT_LEN: usize = 24;

/// Source tool or trading strategy attributed to a flip or craft.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum FlipStrategy {
    /// Faustus Currency Exchange maker spreads (`Invest -> Faustus` / `Spreads`).
    Spreads,
    /// Multi-leg Currency Exchange arbitrage loops (`Loops`).
    Loops,
    /// Hideout / Harvest / Reforge conversions (`Conversions` / `Reforge`).
    Conversions,
    /// Unified crafting & conversion chains (`Best Crafts`).
    BestCrafts,
    /// Skill Gem corruption, quality, or levelling flips (`Gems`).
    Gems,
    /// 6-Link Bench or Bestiary flips (`6-Links`).
    Links,
    /// Divination Card turn-in flips (`Cards`).
    Cards,
    /// Trade-site item flips priced via `Price Check`.
    PriceCheck,
    /// Resting Faustus limit orders (`Invest -> Orders`).
    Orders,
    /// Held directional / swing investments (`Invest -> Positions`).
    Positions,
    /// Trade whisper captured from `Client.txt` / `LatestClient.txt`.
    TradeWhisper,
    /// Manually recorded custom flip or craft.
    #[default]
    Manual,
}

impl FlipStrategy {
    /// All strategies in canonical filter display order.
    pub const ALL: [Self; 12] = [
        Self::Spreads,
        Self::Orders,
        Self::Positions,
        Self::BestCrafts,
        Self::PriceCheck,
        Self::Conversions,
        Self::Gems,
        Self::Links,
        Self::Cards,
        Self::Loops,
        Self::TradeWhisper,
        Self::Manual,
    ];

    /// Concise human-readable label shown in tables, tags, and strategy summaries.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spreads => "Spreads",
            Self::Loops => "Loops",
            Self::Conversions => "Conversions",
            Self::BestCrafts => "Best Crafts",
            Self::Gems => "Gems",
            Self::Links => "6-Links",
            Self::Cards => "Cards",
            Self::PriceCheck => "Price Check",
            Self::Orders => "Orders",
            Self::Positions => "Positions",
            Self::TradeWhisper => "Whisper",
            Self::Manual => "Manual",
        }
    }

    /// Canonical wire slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spreads => "spreads",
            Self::Loops => "loops",
            Self::Conversions => "conversions",
            Self::BestCrafts => "best_crafts",
            Self::Gems => "gems",
            Self::Links => "links",
            Self::Cards => "cards",
            Self::PriceCheck => "price_check",
            Self::Orders => "orders",
            Self::Positions => "positions",
            Self::TradeWhisper => "trade_whisper",
            Self::Manual => "manual",
        }
    }
}

/// Lifecycle state of a [`FlipEntry`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FlipStatus {
    /// Capital is currently deployed; awaiting sale or completion.
    #[default]
    Open,
    /// Flip or craft completed with a recorded realized exit value.
    Closed {
        /// UTC Unix timestamp (seconds) when the flip was closed.
        closed_at: i64,
        /// Total realized exit proceeds in [`FlipEntry::unit`].
        realized_exit: f64,
        /// Optional Divine-normalized exit proceeds (computed using Divine rate at close or open).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        realized_exit_div: Option<f64>,
    },
}

/// Input payload for creating a new [`FlipEntry`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewFlipInput {
    /// Game scope.
    pub game: Game,
    /// Realm scope.
    pub realm: Realm,
    /// League name.
    pub league: String,
    /// Attributed source tool / strategy.
    pub strategy: FlipStrategy,
    /// Display name of the flipped or crafted item.
    pub item: String,
    /// Quantity traded (`> 0.0`).
    pub quantity: f64,
    /// Total capital spent (cost basis) in `unit` (`>= 0.0`).
    pub cost_basis: f64,
    /// Currency unit suffix (`"div"`, `"c"`, `"ex"`).
    pub unit: String,
    /// Optional base-units-per-Divine rate used to normalize `cost_basis` into Divine Orbs.
    pub divine_rate: Option<f64>,
    /// Optional Kingsmarch / Faustus gold spent.
    pub gold_spent: Option<u64>,
    /// Optional realized exit if logging an already-completed flip in one step.
    pub realized_exit: Option<f64>,
    /// Optional freeform notes.
    pub notes: String,
}

/// Editable fields supplied when updating an existing [`FlipEntry`].
#[derive(Debug, Clone, PartialEq)]
pub struct FlipUpdate {
    /// Updated strategy attribution.
    pub strategy: FlipStrategy,
    /// Updated item name.
    pub item: String,
    /// Updated quantity (`> 0.0`).
    pub quantity: f64,
    /// Updated total cost basis in `unit` (`>= 0.0`).
    pub cost_basis: f64,
    /// Updated currency unit suffix.
    pub unit: String,
    /// Optional Divine rate for normalization.
    pub divine_rate: Option<f64>,
    /// Optional gold spent.
    pub gold_spent: Option<u64>,
    /// Updated notes.
    pub notes: String,
}

/// One realized or in-progress flip / crafting ledger entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlipEntry {
    /// Unique monotonic entry ID within [`FlipsStore`].
    pub id: u64,
    /// Game scope.
    pub game: Game,
    /// Realm scope.
    pub realm: Realm,
    /// League name.
    pub league: String,
    /// Attributed trading or crafting strategy.
    pub strategy: FlipStrategy,
    /// Item display label.
    pub item: String,
    /// Quantity traded (`> 0.0`).
    pub quantity: f64,
    /// Total cost basis in `unit`.
    pub cost_basis: f64,
    /// Currency unit suffix (`"div"`, `"c"`, `"ex"`).
    pub unit: String,
    /// Cost basis normalized to Divine Orbs, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_basis_div: Option<f64>,
    /// Optional Divine rate (`base units per 1 div`) captured when opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// Optional Kingsmarch / Faustus gold spent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold_spent: Option<u64>,
    /// UTC Unix timestamp (seconds) when opened.
    pub opened_at: i64,
    /// Open vs. Closed lifecycle state.
    pub status: FlipStatus,
    /// Optional user notes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

impl FlipEntry {
    /// Returns `true` when this entry is still open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self.status, FlipStatus::Open)
    }

    /// Returns the realized exit amount in `unit` when closed.
    #[must_use]
    pub const fn realized_exit(&self) -> Option<f64> {
        match self.status {
            FlipStatus::Open => None,
            FlipStatus::Closed { realized_exit, .. } => Some(realized_exit),
        }
    }

    /// Returns the UTC timestamp when closed, if closed.
    #[must_use]
    pub const fn closed_at(&self) -> Option<i64> {
        match self.status {
            FlipStatus::Open => None,
            FlipStatus::Closed { closed_at, .. } => Some(closed_at),
        }
    }

    /// Returns net realized P&L in `unit` (`realized_exit - cost_basis`), or `None` while open.
    #[must_use]
    pub fn net_pnl_unit(&self) -> Option<f64> {
        self.realized_exit().map(|exit| exit - self.cost_basis)
    }

    /// Returns net realized P&L normalized in Divine Orbs, when closed and convertible.
    #[must_use]
    pub fn net_pnl_div(&self) -> Option<f64> {
        let FlipStatus::Closed {
            realized_exit,
            realized_exit_div,
            ..
        } = self.status
        else {
            return None;
        };
        let cost_div = self.cost_basis_div.or_else(|| {
            normalize_to_div(self.game, self.cost_basis, &self.unit, self.divine_rate)
        })?;
        let exit_div = realized_exit_div
            .or_else(|| normalize_to_div(self.game, realized_exit, &self.unit, self.divine_rate))?;
        let net = exit_div - cost_div;
        net.is_finite().then_some(net)
    }

    /// Returns realized ROI ratio (`(exit - cost) / cost`), or `None` while open or when `cost == 0`.
    #[must_use]
    pub fn roi_ratio(&self) -> Option<f64> {
        if self.cost_basis <= 0.0 {
            return None;
        }
        let net = self.net_pnl_unit()?;
        let ratio = net / self.cost_basis;
        ratio.is_finite().then_some(ratio)
    }

    /// Returns `Some(true)` for a profitable closed flip, `Some(false)` for breakeven/loss,
    /// or `None` while open.
    #[must_use]
    pub fn is_win(&self) -> Option<bool> {
        self.net_pnl_unit().map(|net| net > 1.0e-9)
    }

    /// Returns hold duration in seconds from `opened_at` to `closed_at` (or `now_secs` if open).
    #[must_use]
    pub fn hold_duration_secs(&self, now_secs: i64) -> u64 {
        let end = self.closed_at().unwrap_or(now_secs);
        u64::try_from(end.saturating_sub(self.opened_at).max(0)).unwrap_or(0)
    }
}

/// Normalizes an amount in `unit` into Divine Orbs given `game` and an optional `divine_rate`
/// (`base units per 1 Divine Orb`).
///
/// Only `"div"` (identity) and `game`'s primary base pricing currency (`"c"` / `"chaos"` for
/// PoE 1, `"ex"` / `"exalt"` / `"exalted"` for PoE 2) are converted; any other currency unit
/// returns `None` rather than dividing by an unrelated exchange rate.
#[must_use]
pub fn normalize_to_div(
    game: Game,
    amount: f64,
    unit: &str,
    divine_rate: Option<f64>,
) -> Option<f64> {
    if !amount.is_finite() {
        return None;
    }
    let normalized = unit.trim().to_ascii_lowercase();
    if normalized == "div" || normalized == "divine" || normalized == "divines" {
        return Some(amount);
    }
    let is_game_base = match game {
        Game::Poe1 => matches!(normalized.as_str(), "c" | "chaos" | "chaos orb"),
        Game::Poe2 => matches!(
            normalized.as_str(),
            "ex" | "exa" | "exalt" | "exalted" | "exalted orb"
        ),
    };
    if !is_game_base {
        return None;
    }
    let rate = divine_rate.filter(|r| r.is_finite() && *r > 0.0)?;
    let div = amount / rate;
    div.is_finite().then_some(div)
}

/// Cumulative active hideout vs. mapping time tracked for one `(game, realm, league)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScopeTimeLedger {
    /// Active (non-AFK) seconds spent in Hideout / Town (used as the denominator for flip Div/hr).
    pub hideout_secs: u64,
    /// Active (non-AFK) seconds spent in Maps / Combat encounters.
    pub map_secs: u64,
}

/// Aggregated realized performance for a single [`FlipStrategy`].
#[derive(Debug, Clone, PartialEq)]
pub struct StrategySummaryRow {
    /// Strategy identifier.
    pub strategy: FlipStrategy,
    /// Currently open flips under this strategy.
    pub open_count: usize,
    /// Completed (closed) flips under this strategy.
    pub closed_count: usize,
    /// Profitable closed flips (`net_pnl > 0`).
    pub win_count: usize,
    /// Win rate ratio (`0.0..=1.0`), or `None` when `closed_count == 0`.
    pub win_rate: Option<f64>,
    /// Total cost basis across closed flips normalized in Divine Orbs.
    pub closed_cost_div: f64,
    /// Total exit proceeds across closed flips normalized in Divine Orbs.
    pub closed_exit_div: f64,
    /// Total realized net P&L in Divine Orbs across closed flips.
    pub net_pnl_div: f64,
    /// Aggregate realized ROI ratio (`net_pnl_div / closed_cost_div`), if `closed_cost_div > 0`.
    pub roi_ratio: Option<f64>,
    /// Total Kingsmarch / Faustus gold spent across closed flips.
    pub total_gold: u64,
    /// Realized Divine profit per 10,000 gold spent, when `total_gold > 0`.
    pub div_per_10k_gold: Option<f64>,
}

/// Overall realized P&L and session-time summary for a `(game, realm, league)`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FlipsSummary {
    /// Number of currently open flips.
    pub open_count: usize,
    /// Number of closed flips.
    pub closed_count: usize,
    /// Number of profitable closed flips.
    pub win_count: usize,
    /// Overall win rate ratio (`0.0..=1.0`), when `closed_count > 0`.
    pub win_rate: Option<f64>,
    /// Total open capital deployed in Divine Orbs.
    pub open_cost_div: f64,
    /// Total cost basis across closed flips in Divine Orbs.
    pub closed_cost_div: f64,
    /// Total realized net P&L across closed flips in Divine Orbs.
    pub realized_net_div: f64,
    /// Aggregate realized ROI ratio across closed flips.
    pub realized_roi: Option<f64>,
    /// Total gold spent across closed flips.
    pub total_gold: u64,
    /// Active hideout flipping seconds recorded for this scope.
    pub hideout_secs: u64,
    /// Active mapping seconds recorded for this scope.
    pub map_secs: u64,
    /// Realized Divine/hr computed against active hideout flipping time (when `hideout_secs >= 60`).
    pub realized_div_per_hr: Option<f64>,
    /// Closed flips whose currency could not be normalized to Divine Orbs (excluded from Divine totals).
    pub unconverted_closed_count: usize,
    /// Per-strategy attribution rows sorted by `net_pnl_div DESC`.
    pub by_strategy: Vec<StrategySummaryRow>,
}

/// Direction of a parsed trade whisper from `Client.txt` / `LatestClient.txt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeDirection {
    /// Incoming `@From` whisper (another player wants to buy your listed item).
    IncomingSale,
    /// Outgoing `@To` whisper (you offered to buy another player's item).
    OutgoingBuy,
}

impl TradeDirection {
    /// Concise display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::IncomingSale => "Sale",
            Self::OutgoingBuy => "Buy",
        }
    }
}

/// Structured trade-site whisper parsed from a local `Client.txt` or `LatestClient.txt` line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeWhisperEvent {
    /// Incoming sale vs. outgoing purchase whisper.
    pub direction: TradeDirection,
    /// Counterparty character name (guild tag stripped).
    pub player: String,
    /// Item name mentioned in the trade whisper.
    pub item: String,
    /// Quantity implied by bulk whispers (defaults to `1.0`).
    pub quantity: f64,
    /// Listed price amount.
    pub price: f64,
    /// Normalized currency short unit (`"c"`, `"div"`, `"ex"`, or raw currency token).
    pub unit: String,
    /// Optional league name mentioned in the whisper.
    pub league: Option<String>,
    /// UTC Unix timestamp (seconds) when observed locally.
    pub observed_at: i64,
}

/// Normalizes a PoE trade-whisper currency phrase (`"chaos"`, `"divine"`, `"exalted"`,
/// `"Chaos Orb"`, `"Divine Orbs"`, etc.) into a concise unit slug (`"c"`, `"div"`, `"ex"`).
#[must_use]
pub fn normalize_whisper_currency(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['.', '!', ',']);
    let lower = trimmed.to_ascii_lowercase();
    if lower == "c" || lower == "chaos" || lower.starts_with("chaos orb") {
        "c".to_owned()
    } else if lower == "div"
        || lower == "divine"
        || lower == "divines"
        || lower.starts_with("divine orb")
    {
        "div".to_owned()
    } else if lower == "ex"
        || lower == "exa"
        || lower == "exalt"
        || lower == "exalted"
        || lower.starts_with("exalted orb")
    {
        "ex".to_owned()
    } else if lower == "alch" || lower.starts_with("orb of alchemy") {
        "alch".to_owned()
    } else {
        trimmed.chars().take(MAX_FLIP_UNIT_LEN).collect()
    }
}

/// Parses a single `Client.txt` / `LatestClient.txt` payload (after the `[INFO ...]` header)
/// into a [`TradeWhisperEvent`] when it matches a standard PoE 1 or PoE 2 trade-site whisper.
///
/// Ignores all non-trade whispers, guild/party/global chat, and system messages.
#[must_use]
pub fn parse_trade_whisper_payload(payload: &str, observed_at: i64) -> Option<TradeWhisperEvent> {
    let (direction, rest) = if let Some(after) = payload.strip_prefix("@From ") {
        (TradeDirection::IncomingSale, after)
    } else {
        let after = payload.strip_prefix("@To ")?;
        (TradeDirection::OutgoingBuy, after)
    };

    let (raw_sender, msg_raw) = rest.split_once(": ")?;
    let player = raw_sender
        .split_once("> ")
        .map_or(raw_sender, |(_, name)| name)
        .trim();
    if player.is_empty() {
        return None;
    }
    let msg = msg_raw.trim();

    // Pattern 1: Standard item trade whisper
    // "Hi, I would like to buy your <item> listed for <amount> <currency> in <league> (stash tab ...)"
    if let Some(after_buy) = strip_buy_your_prefix(msg) {
        if let Some((item_part, price_tail)) = after_buy.split_once(" listed for ") {
            let item = item_part.trim();
            if item.is_empty() {
                return None;
            }
            let (price, unit, league) = parse_price_and_league(price_tail)?;
            return Some(TradeWhisperEvent {
                direction,
                player: player.to_owned(),
                item: item.chars().take(MAX_FLIP_ITEM_LEN).collect(),
                quantity: 1.0,
                price,
                unit,
                league,
                observed_at,
            });
        }

        // Pattern 2: Bulk trade whisper
        // "Hi, I'd like to buy your <qty> <item> for my <amount> <currency> in <league>"
        if let Some((item_part, price_tail)) = after_buy.split_once(" for my ") {
            let trimmed_item = item_part.trim();
            let (quantity, item) = match trimmed_item.split_once(' ') {
                Some((qty_str, rest_item)) => match qty_str.replace(',', "").parse::<f64>() {
                    Ok(q) if q.is_finite() && q > 0.0 && !rest_item.trim().is_empty() => {
                        (q, rest_item.trim())
                    }
                    _ => (1.0, trimmed_item),
                },
                None => (1.0, trimmed_item),
            };
            if item.is_empty() {
                return None;
            }
            let (price, unit, league) = parse_price_and_league(price_tail)?;
            return Some(TradeWhisperEvent {
                direction,
                player: player.to_owned(),
                item: item.chars().take(MAX_FLIP_ITEM_LEN).collect(),
                quantity,
                price,
                unit,
                league,
                observed_at,
            });
        }
    }

    None
}

fn strip_buy_your_prefix(msg: &str) -> Option<&str> {
    for prefix in [
        "Hi, I would like to buy your ",
        "Hi, I'd like to buy your ",
        "Hello, I would like to buy your ",
        "Hello, I'd like to buy your ",
    ] {
        if let Some(rest) = msg.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

fn parse_price_and_league(tail: &str) -> Option<(f64, String, Option<String>)> {
    let trimmed = tail.trim();
    let (amount_str, after_amount) = trimmed.split_once(' ')?;
    let price: f64 = amount_str.replace(',', "").parse().ok()?;
    if !price.is_finite() || price <= 0.0 {
        return None;
    }

    let (currency_part, league) = if let Some((cur, after_in)) = after_amount.split_once(" in ") {
        let league_clean = after_in
            .split(" (")
            .next()
            .unwrap_or(after_in)
            .trim()
            .trim_end_matches(['.', '!', ',']);
        let league_opt = (!league_clean.is_empty()).then(|| league_clean.to_owned());
        (cur, league_opt)
    } else {
        let cur = after_amount.split(" (").next().unwrap_or(after_amount);
        (cur, None)
    };

    let unit = normalize_whisper_currency(currency_part);
    if unit.is_empty() {
        return None;
    }
    Some((price, unit, league))
}

/// Builds a canonical scope key `"{game}:{realm}:{league}"`.
#[must_use]
pub fn scope_key(game: Game, realm: Realm, league: &str) -> String {
    format!("{}:{}:{}", game.as_str(), realm.as_str(), league)
}

/// Persistent local flip & realized P&L ledger store (`flips.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlipsStore {
    /// Persisted schema version.
    pub schema_version: u32,
    /// Next monotonic entry ID to assign.
    pub next_id: u64,
    /// Tracked flips ordered newest-opened first.
    pub entries: Vec<FlipEntry>,
    /// Cumulative active hideout vs. mapping time keyed by `"{game}:{realm}:{league}"`.
    pub time_by_scope: HashMap<String, ScopeTimeLedger>,
}

impl Default for FlipsStore {
    fn default() -> Self {
        Self {
            schema_version: FLIPS_SCHEMA_VERSION,
            next_id: 1,
            entries: Vec::new(),
            time_by_scope: HashMap::new(),
        }
    }
}

impl FlipsStore {
    /// Ensures `next_id` is strictly greater than any existing entry ID after load.
    pub fn normalize_counters(&mut self) {
        let max_id = self.entries.iter().map(|e| e.id).max().unwrap_or(0);
        if self.next_id <= max_id {
            self.next_id = max_id.saturating_add(1);
        }
        if self.schema_version == 0 {
            self.schema_version = FLIPS_SCHEMA_VERSION;
        }
    }

    /// Validates and records a new flip entry, returning the assigned entry ID.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error if any input field is invalid or capacity is full.
    pub fn add_flip(&mut self, input: NewFlipInput, now_secs: i64) -> Result<u64, String> {
        let item = input.item.trim();
        if item.is_empty() {
            return Err("Item name cannot be empty.".to_owned());
        }
        let unit = input.unit.trim();
        if unit.is_empty() {
            return Err("Currency unit cannot be empty.".to_owned());
        }
        if !input.quantity.is_finite() || input.quantity <= 0.0 {
            return Err("Quantity must be greater than zero.".to_owned());
        }
        if !input.cost_basis.is_finite() || input.cost_basis < 0.0 {
            return Err("Cost basis must be zero or positive.".to_owned());
        }
        if let Some(exit) = input.realized_exit
            && (!exit.is_finite() || exit < 0.0)
        {
            return Err("Realized exit must be zero or positive.".to_owned());
        }

        let clean_item: String = item.chars().take(MAX_FLIP_ITEM_LEN).collect();
        let clean_unit: String = unit.chars().take(MAX_FLIP_UNIT_LEN).collect();
        let clean_notes: String = input
            .notes
            .trim()
            .chars()
            .take(MAX_FLIP_NOTES_LEN)
            .collect();
        let divine_rate = input.divine_rate.filter(|r| r.is_finite() && *r > 0.0);
        let cost_basis_div =
            normalize_to_div(input.game, input.cost_basis, &clean_unit, divine_rate);

        let status = match input.realized_exit {
            Some(exit) => FlipStatus::Closed {
                closed_at: now_secs,
                realized_exit: exit,
                realized_exit_div: normalize_to_div(input.game, exit, &clean_unit, divine_rate),
            },
            None => FlipStatus::Open,
        };

        self.normalize_counters();
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.entries.insert(
            0,
            FlipEntry {
                id,
                game: input.game,
                realm: input.realm,
                league: input.league,
                strategy: input.strategy,
                item: clean_item,
                quantity: input.quantity,
                cost_basis: input.cost_basis,
                unit: clean_unit,
                cost_basis_div,
                divine_rate,
                gold_spent: input.gold_spent.filter(|&g| g > 0),
                opened_at: now_secs,
                status,
                notes: clean_notes,
            },
        );
        Ok(id)
    }

    /// Closes an open flip with `realized_exit` proceeds in its `unit`.
    ///
    /// # Errors
    /// Returns a plain-sentence error if the entry is missing or `realized_exit` is invalid.
    pub fn close_flip(
        &mut self,
        id: u64,
        realized_exit: f64,
        divine_rate_at_close: Option<f64>,
        gold_spent_extra: Option<u64>,
        now_secs: i64,
    ) -> Result<(), String> {
        if !realized_exit.is_finite() || realized_exit < 0.0 {
            return Err("Realized exit must be zero or positive.".to_owned());
        }
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Err("That flip entry could not be found.".to_owned());
        };
        let eff_rate = divine_rate_at_close
            .filter(|r| r.is_finite() && *r > 0.0)
            .or(entry.divine_rate);
        if entry.cost_basis_div.is_none() {
            entry.cost_basis_div =
                normalize_to_div(entry.game, entry.cost_basis, &entry.unit, eff_rate);
        }
        if let Some(extra) = gold_spent_extra.filter(|&g| g > 0) {
            entry.gold_spent = Some(entry.gold_spent.unwrap_or(0).saturating_add(extra));
        }
        entry.status = FlipStatus::Closed {
            closed_at: now_secs,
            realized_exit,
            realized_exit_div: normalize_to_div(entry.game, realized_exit, &entry.unit, eff_rate),
        };
        Ok(())
    }

    /// Reopens a closed flip entry back to [`FlipStatus::Open`].
    pub fn reopen_flip(&mut self, id: u64) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        if matches!(entry.status, FlipStatus::Closed { .. }) {
            entry.status = FlipStatus::Open;
            return true;
        }
        false
    }

    /// Updates editable metadata on an existing flip entry.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error if inputs are invalid or entry is missing.
    pub fn update_flip(&mut self, id: u64, update: &FlipUpdate) -> Result<(), String> {
        let item = update.item.trim();
        if item.is_empty() {
            return Err("Item name cannot be empty.".to_owned());
        }
        let unit = update.unit.trim();
        if unit.is_empty() {
            return Err("Currency unit cannot be empty.".to_owned());
        }
        if !update.quantity.is_finite() || update.quantity <= 0.0 {
            return Err("Quantity must be greater than zero.".to_owned());
        }
        if !update.cost_basis.is_finite() || update.cost_basis < 0.0 {
            return Err("Cost basis must be zero or positive.".to_owned());
        }
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Err("That flip entry could not be found.".to_owned());
        };
        let new_unit: String = unit.chars().take(MAX_FLIP_UNIT_LEN).collect();
        let cost_changed = (entry.cost_basis - update.cost_basis).abs() > 1.0e-12;
        let unit_changed = !entry.unit.eq_ignore_ascii_case(&new_unit);

        entry.strategy = update.strategy;
        entry.item = item.chars().take(MAX_FLIP_ITEM_LEN).collect();
        entry.quantity = update.quantity;
        entry.cost_basis = update.cost_basis;
        entry.unit = new_unit;

        // Preserve the entry's recorded historical Divine rate whenever already known so
        // editing notes/strategy never re-values historical P&L at today's spot rate.
        let eff_rate = entry
            .divine_rate
            .filter(|r| r.is_finite() && *r > 0.0)
            .or_else(|| update.divine_rate.filter(|r| r.is_finite() && *r > 0.0));
        entry.divine_rate = eff_rate;

        if cost_changed || unit_changed || entry.cost_basis_div.is_none() {
            entry.cost_basis_div =
                normalize_to_div(entry.game, entry.cost_basis, &entry.unit, eff_rate);
        }
        entry.gold_spent = update.gold_spent.filter(|&g| g > 0);
        entry.notes = update
            .notes
            .trim()
            .chars()
            .take(MAX_FLIP_NOTES_LEN)
            .collect();
        if let FlipStatus::Closed {
            realized_exit,
            ref mut realized_exit_div,
            ..
        } = entry.status
            && (unit_changed || realized_exit_div.is_none())
        {
            *realized_exit_div = normalize_to_div(entry.game, realized_exit, &entry.unit, eff_rate);
        }
        Ok(())
    }

    /// Removes a flip entry by `id`, returning it for Undo support.
    pub fn remove_flip(&mut self, id: u64) -> Option<FlipEntry> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(pos))
    }

    /// Restores a previously removed flip entry while preserving newest-first order.
    pub fn restore_flip(&mut self, entry: FlipEntry) {
        if self.entries.iter().any(|e| e.id == entry.id) {
            return;
        }
        self.entries.push(entry);
        self.entries
            .sort_by(|a, b| b.opened_at.cmp(&a.opened_at).then_with(|| b.id.cmp(&a.id)));
        self.normalize_counters();
    }

    /// Increments active hideout or map time for `(game, realm, league)`.
    pub fn add_scope_seconds(
        &mut self,
        game: Game,
        realm: Realm,
        league: &str,
        hideout_delta: u64,
        map_delta: u64,
    ) {
        if hideout_delta == 0 && map_delta == 0 {
            return;
        }
        let key = scope_key(game, realm, league);
        let entry = self.time_by_scope.entry(key).or_default();
        entry.hideout_secs = entry.hideout_secs.saturating_add(hideout_delta);
        entry.map_secs = entry.map_secs.saturating_add(map_delta);
    }

    /// Resets accumulated hideout/map time counters for `(game, realm, league)`,
    /// returning the prior counters for undo support.
    pub fn reset_scope_time(&mut self, game: Game, realm: Realm, league: &str) -> ScopeTimeLedger {
        self.time_by_scope
            .remove(&scope_key(game, realm, league))
            .unwrap_or_default()
    }

    /// Restores previously captured hideout/map time counters for `(game, realm, league)`,
    /// preserving any active seconds accumulated since the reset.
    pub fn restore_scope_time(
        &mut self,
        game: Game,
        realm: Realm,
        league: &str,
        prior: ScopeTimeLedger,
    ) {
        self.add_scope_seconds(game, realm, league, prior.hideout_secs, prior.map_secs);
    }

    /// Sets the accumulated hideout/map time counters for `(game, realm, league)` directly.
    pub fn set_scope_time(
        &mut self,
        game: Game,
        realm: Realm,
        league: &str,
        time: ScopeTimeLedger,
    ) {
        let key = scope_key(game, realm, league);
        if time.hideout_secs == 0 && time.map_secs == 0 {
            self.time_by_scope.remove(&key);
        } else {
            self.time_by_scope.insert(key, time);
        }
    }

    /// Lists entries matching `(game, realm, league)`.
    #[must_use]
    pub fn entries_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&FlipEntry> {
        self.entries
            .iter()
            .filter(|e| e.game == game && e.realm == realm && e.league == league)
            .collect()
    }

    /// Computes aggregate P&L, ROI, win rate, hideout Div/hr, and per-strategy breakdown
    /// for `(game, realm, league)`.
    #[must_use]
    pub fn summarize(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        live_div_rate: Option<f64>,
    ) -> FlipsSummary {
        let time = self
            .time_by_scope
            .get(&scope_key(game, realm, league))
            .copied()
            .unwrap_or_default();
        self.summarize_with_time(game, realm, league, live_div_rate, time)
    }

    /// Computes aggregate P&L, ROI, win rate, hideout Div/hr, and per-strategy breakdown
    /// using an explicit [`ScopeTimeLedger`] override (avoids mutating entries at 1 Hz).
    #[must_use]
    pub fn summarize_with_time(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        live_div_rate: Option<f64>,
        time: ScopeTimeLedger,
    ) -> FlipsSummary {
        let mut summary = FlipsSummary {
            hideout_secs: time.hideout_secs,
            map_secs: time.map_secs,
            ..FlipsSummary::default()
        };

        let mut strat_map: HashMap<FlipStrategy, StrategySummaryRow> = HashMap::new();

        for entry in self.entries_for(game, realm, league) {
            let eff_rate = entry.divine_rate.or(live_div_rate);
            let cost_div = entry
                .cost_basis_div
                .or_else(|| normalize_to_div(entry.game, entry.cost_basis, &entry.unit, eff_rate));

            let strat_row = strat_map
                .entry(entry.strategy)
                .or_insert_with(|| StrategySummaryRow {
                    strategy: entry.strategy,
                    open_count: 0,
                    closed_count: 0,
                    win_count: 0,
                    win_rate: None,
                    closed_cost_div: 0.0,
                    closed_exit_div: 0.0,
                    net_pnl_div: 0.0,
                    roi_ratio: None,
                    total_gold: 0,
                    div_per_10k_gold: None,
                });

            match entry.status {
                FlipStatus::Open => {
                    summary.open_count += 1;
                    if let Some(cd) = cost_div {
                        summary.open_cost_div += cd;
                    }
                    strat_row.open_count += 1;
                }
                FlipStatus::Closed {
                    realized_exit,
                    realized_exit_div,
                    ..
                } => {
                    let exit_div = realized_exit_div.or_else(|| {
                        normalize_to_div(entry.game, realized_exit, &entry.unit, eff_rate)
                    });
                    let div_pair = cost_div.zip(exit_div);
                    let win = match div_pair {
                        Some((cd, ed)) => (ed - cd) > 1.0e-9,
                        None => entry.is_win().unwrap_or(false),
                    };

                    summary.closed_count += 1;
                    if win {
                        summary.win_count += 1;
                    }
                    strat_row.closed_count += 1;
                    if win {
                        strat_row.win_count += 1;
                    }

                    if let Some((cd, ed)) = div_pair {
                        let net_div = ed - cd;
                        let gold = entry.gold_spent.unwrap_or(0);
                        summary.closed_cost_div += cd;
                        summary.realized_net_div += net_div;
                        summary.total_gold = summary.total_gold.saturating_add(gold);

                        strat_row.closed_cost_div += cd;
                        strat_row.closed_exit_div += ed;
                        strat_row.net_pnl_div += net_div;
                        strat_row.total_gold = strat_row.total_gold.saturating_add(gold);
                    } else {
                        summary.unconverted_closed_count += 1;
                    }
                }
            }
        }

        #[allow(clippy::cast_precision_loss)]
        if summary.closed_count > 0 {
            summary.win_rate = Some(summary.win_count as f64 / summary.closed_count as f64);
        }
        if summary.closed_cost_div > 0.0 {
            summary.realized_roi = Some(summary.realized_net_div / summary.closed_cost_div);
        }
        let converted_closed = summary
            .closed_count
            .saturating_sub(summary.unconverted_closed_count);
        #[allow(clippy::cast_precision_loss)]
        if summary.hideout_secs >= 60 && converted_closed > 0 {
            let hours = summary.hideout_secs as f64 / 3_600.0;
            summary.realized_div_per_hr = Some(summary.realized_net_div / hours);
        }

        summary.by_strategy = finalize_strategy_rows(strat_map);
        summary
    }
}

fn finalize_strategy_rows(
    strat_map: HashMap<FlipStrategy, StrategySummaryRow>,
) -> Vec<StrategySummaryRow> {
    let mut by_strategy: Vec<StrategySummaryRow> = strat_map
        .into_values()
        .map(|mut row| {
            #[allow(clippy::cast_precision_loss)]
            if row.closed_count > 0 {
                row.win_rate = Some(row.win_count as f64 / row.closed_count as f64);
            }
            if row.closed_cost_div > 0.0 {
                row.roi_ratio = Some(row.net_pnl_div / row.closed_cost_div);
            }
            #[allow(clippy::cast_precision_loss)]
            if row.total_gold > 0 {
                row.div_per_10k_gold = Some(row.net_pnl_div / (row.total_gold as f64 / 10_000.0));
            }
            row
        })
        .collect();

    by_strategy.sort_by(|a, b| {
        b.net_pnl_div
            .total_cmp(&a.net_pnl_div)
            .then_with(|| b.closed_count.cmp(&a.closed_count))
            .then_with(|| a.strategy.cmp(&b.strategy))
    });
    by_strategy
}

/// Helper for comparing optional floats in UI sort tables.
#[must_use]
pub fn cmp_opt_f64_asc(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_bulk_trade_whispers_and_ignores_chat() {
        let sale = parse_trade_whisper_payload(
            "@From <Guild> TraderName: Hi, I would like to buy your Mageblood listed for 185 divine in Covens (stash tab \"Sales\"; position: left 3, top 4)",
            1_700_000_000,
        )
        .expect("should parse incoming sale");
        assert_eq!(sale.direction, TradeDirection::IncomingSale);
        assert_eq!(sale.player, "TraderName");
        assert_eq!(sale.item, "Mageblood");
        assert!((sale.quantity - 1.0).abs() < 1e-6);
        assert!((sale.price - 185.0).abs() < 1e-6);
        assert_eq!(sale.unit, "div");
        assert_eq!(sale.league.as_deref(), Some("Covens"));

        let bulk = parse_trade_whisper_payload(
            "@To SellerX: Hi, I'd like to buy your 40 Scarab of Containment for my 1,200 chaos in Covens",
            1_700_000_010,
        )
        .expect("should parse outgoing bulk buy");
        assert_eq!(bulk.direction, TradeDirection::OutgoingBuy);
        assert_eq!(bulk.player, "SellerX");
        assert_eq!(bulk.item, "Scarab of Containment");
        assert!((bulk.quantity - 40.0).abs() < 1e-6);
        assert!((bulk.price - 1200.0).abs() < 1e-6);
        assert_eq!(bulk.unit, "c");
        assert_eq!(bulk.league.as_deref(), Some("Covens"));

        let poe2 = parse_trade_whisper_payload(
            "@From ExileTwo: Hi, I would like to buy your Ingenuity Utility Belt listed for 450 exalted in Dawn of the Hunt",
            1_700_000_020,
        )
        .expect("should parse PoE 2 exalted whisper");
        assert_eq!(poe2.unit, "ex");
        assert_eq!(poe2.league.as_deref(), Some("Dawn of the Hunt"));

        // Non-trade whispers and normal chat are ignored.
        assert!(parse_trade_whisper_payload("@From Friend: hey want to run a map?", 100).is_none());
        assert!(
            parse_trade_whisper_payload(
                "#Global: Hi, I would like to buy your Headhunter listed for 100 divine in Covens",
                100
            )
            .is_none()
        );
    }

    #[test]
    fn flips_store_lifecycle_strategy_attribution_and_hideout_div_per_hr() {
        let mut store = FlipsStore::default();
        let id1 = store
            .add_flip(
                NewFlipInput {
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    strategy: FlipStrategy::BestCrafts,
                    item: "Awakened Multistrike".to_owned(),
                    quantity: 1.0,
                    cost_basis: 10.0,
                    unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    gold_spent: Some(50_000),
                    realized_exit: None,
                    notes: "Harvest flip".to_owned(),
                },
                1_000,
            )
            .unwrap();
        store
            .close_flip(id1, 14.0, Some(150.0), None, 2_000)
            .unwrap();

        let _id2 = store
            .add_flip(
                NewFlipInput {
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    strategy: FlipStrategy::Spreads,
                    item: "Sacred Orb".to_owned(),
                    quantity: 5.0,
                    cost_basis: 300.0,
                    unit: "c".to_owned(),
                    divine_rate: Some(150.0),
                    gold_spent: Some(10_000),
                    realized_exit: Some(225.0), // -0.5 div loss
                    notes: String::new(),
                },
                1_500,
            )
            .unwrap();

        // Record 30 minutes of active hideout time and 1 hour of mapping time.
        store.add_scope_seconds(Game::Poe1, Realm::Pc, "Covens", 1_800, 3_600);

        let sum = store.summarize(Game::Poe1, Realm::Pc, "Covens", Some(150.0));
        assert_eq!(sum.open_count, 0);
        assert_eq!(sum.closed_count, 2);
        assert_eq!(sum.win_count, 1);
        assert!((sum.win_rate.unwrap() - 0.5).abs() < 1e-6);
        // Net = +4.0 div (BestCrafts) - 0.5 div (Spreads) = +3.5 div over 0.5h hideout = 7.0 div/hr.
        assert!((sum.realized_net_div - 3.5).abs() < 1e-6);
        assert!((sum.realized_div_per_hr.unwrap() - 7.0).abs() < 1e-6);
        assert_eq!(sum.hideout_secs, 1_800);
        assert_eq!(sum.map_secs, 3_600);
        assert_eq!(sum.by_strategy.len(), 2);
        assert_eq!(sum.by_strategy[0].strategy, FlipStrategy::BestCrafts);
        assert!((sum.by_strategy[0].div_per_10k_gold.unwrap() - 0.8).abs() < 1e-6);
        assert_eq!(sum.by_strategy[1].strategy, FlipStrategy::Spreads);
    }

    #[test]
    fn normalize_to_div_rejects_non_base_units_and_summarize_excludes_unconvertible() {
        assert_eq!(normalize_to_div(Game::Poe1, 5.0, "div", None), Some(5.0));
        assert_eq!(
            normalize_to_div(Game::Poe1, 300.0, "c", Some(150.0)),
            Some(2.0)
        );
        assert_eq!(
            normalize_to_div(Game::Poe2, 200.0, "ex", Some(100.0)),
            Some(2.0)
        );
        assert_eq!(
            normalize_to_div(Game::Poe1, 2.0, "Mirror of Kalandra", Some(150.0)),
            None
        );
        assert_eq!(
            normalize_to_div(Game::Poe1, 50.0, "alch", Some(150.0)),
            None
        );
        assert_eq!(normalize_to_div(Game::Poe1, 50.0, "ex", Some(150.0)), None);
        assert_eq!(normalize_to_div(Game::Poe2, 50.0, "c", Some(100.0)), None);

        let mut store = FlipsStore::default();
        store
            .add_flip(
                NewFlipInput {
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    strategy: FlipStrategy::TradeWhisper,
                    item: "Mirror Ring".to_owned(),
                    quantity: 1.0,
                    cost_basis: 1.0,
                    unit: "Mirror of Kalandra".to_owned(),
                    divine_rate: Some(150.0),
                    gold_spent: None,
                    realized_exit: Some(2.0),
                    notes: String::new(),
                },
                1_000,
            )
            .unwrap();
        let sum = store.summarize(Game::Poe1, Realm::Pc, "Covens", Some(150.0));
        assert_eq!(sum.closed_count, 1);
        assert_eq!(sum.unconverted_closed_count, 1);
        assert!((sum.realized_net_div - 0.0).abs() < 1e-9);
        assert_eq!(sum.realized_div_per_hr, None);
    }

    #[test]
    fn update_reopen_remove_and_restore_preserve_historical_divine_rate() {
        let mut store = FlipsStore::default();
        let id = store
            .add_flip(
                NewFlipInput {
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    strategy: FlipStrategy::Manual,
                    item: "Nimis".to_owned(),
                    quantity: 1.0,
                    cost_basis: 300.0,
                    unit: "c".to_owned(),
                    divine_rate: Some(150.0),
                    gold_spent: None,
                    realized_exit: Some(450.0),
                    notes: "initial".to_owned(),
                },
                1_000,
            )
            .unwrap();

        store
            .update_flip(
                id,
                &FlipUpdate {
                    strategy: FlipStrategy::PriceCheck,
                    item: "Nimis".to_owned(),
                    quantity: 1.0,
                    cost_basis: 300.0,
                    unit: "c".to_owned(),
                    divine_rate: Some(200.0),
                    gold_spent: Some(5_000),
                    notes: "updated note".to_owned(),
                },
            )
            .unwrap();
        let e = &store.entries[0];
        assert_eq!(e.divine_rate, Some(150.0));
        assert!((e.cost_basis_div.unwrap() - 2.0).abs() < 1e-9);
        assert!((e.net_pnl_div().unwrap() - 1.0).abs() < 1e-9);

        assert!(store.reopen_flip(id));
        assert!(store.entries[0].is_open());

        let removed = store.remove_flip(id).expect("entry should be removed");
        assert_eq!(store.entries, Vec::new());
        store.restore_flip(removed);
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.entries[0].id, id);
    }

    #[test]
    fn reset_and_restore_scope_time_preserve_prior_and_new_ticks() {
        let mut store = FlipsStore::default();
        store.add_scope_seconds(Game::Poe1, Realm::Pc, "Covens", 420, 960);

        let prior = store.reset_scope_time(Game::Poe1, Realm::Pc, "Covens");
        assert_eq!(
            prior,
            ScopeTimeLedger {
                hideout_secs: 420,
                map_secs: 960,
            }
        );
        assert_eq!(
            store
                .time_by_scope
                .get(&scope_key(Game::Poe1, Realm::Pc, "Covens")),
            None
        );

        // Simulate 5 active hideout seconds ticking before the user clicks Undo.
        store.add_scope_seconds(Game::Poe1, Realm::Pc, "Covens", 5, 0);
        store.restore_scope_time(Game::Poe1, Realm::Pc, "Covens", prior);
        assert_eq!(
            store
                .time_by_scope
                .get(&scope_key(Game::Poe1, Realm::Pc, "Covens"))
                .copied(),
            Some(ScopeTimeLedger {
                hideout_secs: 425,
                map_secs: 960,
            })
        );
    }
}

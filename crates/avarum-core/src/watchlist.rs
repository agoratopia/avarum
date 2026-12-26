//! Shared watchlist alert rule model, validation, and re-arm state machine.
//!
//! Rules are keyed by `(game, realm, league)` so local desktop persistence can
//! transition to user-scoped server storage without schema changes.

use serde::{Deserialize, Serialize};

use crate::{Game, Realm};

/// Current JSON schema version for persisted watchlist stores.
pub const WATCHLIST_SCHEMA_VERSION: u32 = 1;

/// Default repeat cooldown in hours when a rule stays continuously triggered.
pub const DEFAULT_COOLDOWN_HOURS: u32 = 4;

/// Default minimum shock score when watching wildcard markets (`market_id == None`).
pub const DEFAULT_WILDCARD_SHOCK_SCORE: f64 = 6.0;

/// Default minimum 4-hour Divine volume when watching wildcard markets (`market_id == None`).
pub const DEFAULT_WILDCARD_SHOCK_DIVINES: f64 = 10.0;

/// High-level rule category for filtering and display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchRuleKind {
    /// Currency Exchange market rate crosses a target threshold.
    ExchangeRate,
    /// Demand squeeze or abrupt supply dump on a watched market (or any market).
    Shock,
    /// Daily or weekly seasonal swing buy/sell window opening.
    SwingWindow,
    /// Maker spread percentage or pass/daily profit clears a floor.
    Spread,
    /// `Best Crafts` opportunity clears a profit or margin floor.
    BestCraft,
}

impl WatchRuleKind {
    /// All rule kinds in canonical toolbar filter order.
    pub const ALL: [Self; 5] = [
        Self::ExchangeRate,
        Self::Shock,
        Self::SwingWindow,
        Self::Spread,
        Self::BestCraft,
    ];

    /// Concise 1-word display label shown in tags and filter chips.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ExchangeRate => "Rate",
            Self::Shock => "Shock",
            Self::SwingWindow => "Swing",
            Self::Spread => "Spread",
            Self::BestCraft => "Craft",
        }
    }
}

/// Which rate on an Exchange market row a rate threshold rule compares against.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExchangeRateMetric {
    /// Hour's highest rate (`best`, "Buy at once" taker ask).
    Buy,
    /// Hour's lowest rate (`worst`, "Sell at once" taker bid).
    Sell,
    /// 24-hour volume-weighted traded price (`traded`).
    #[default]
    Traded,
}

impl ExchangeRateMetric {
    /// All rate metrics in UI selector order.
    pub const ALL: [Self; 3] = [Self::Traded, Self::Buy, Self::Sell];

    /// Short display label matching the `Exchange` detail pane.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Buy => "Buy",
            Self::Sell => "Sell",
            Self::Traded => "Traded",
        }
    }
}

/// Comparison direction for numeric threshold rules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdDirection {
    /// Trigger when live value is `<= threshold`.
    #[default]
    AtOrBelow,
    /// Trigger when live value is `>= threshold`.
    AtOrAbove,
}

impl ThresholdDirection {
    /// Compact mathematical symbol for tabular target display.
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::AtOrBelow => "≤",
            Self::AtOrAbove => "≥",
        }
    }

    /// Evaluates `live` against `threshold`, rejecting non-finite numbers.
    pub fn matches(self, live: f64, threshold: f64) -> bool {
        if !live.is_finite() || !threshold.is_finite() {
            return false;
        }
        match self {
            Self::AtOrBelow => live <= threshold,
            Self::AtOrAbove => live >= threshold,
        }
    }
}

/// Which dislocation directions a shock rule monitors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShockWatchKind {
    /// Either a demand squeeze or an abrupt (`!downtrend`) supply dump.
    #[default]
    Any,
    /// Demand squeeze (`ShocksBoard.rows`) only.
    Squeeze,
    /// Abrupt (`!downtrend`) supply dump (`ShocksBoard.dumps`) only.
    Dump,
}

impl ShockWatchKind {
    /// All shock kinds in UI selector order.
    pub const ALL: [Self; 3] = [Self::Any, Self::Squeeze, Self::Dump];

    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Squeeze => "Squeeze",
            Self::Dump => "Dump",
        }
    }
}

/// Seasonality cadence monitored by a swing window rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwingCadence {
    /// Hour-of-day seasonal swing (`DailySwingsBoard`).
    #[default]
    Daily,
    /// Day-of-week seasonal swing (`WeeklySwingsBoard`).
    Weekly,
}

impl SwingCadence {
    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
        }
    }
}

/// Which leg(s) of a seasonal swing trigger alerts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwingSide {
    /// Buy window only.
    #[default]
    Buy,
    /// Sell window only.
    Sell,
    /// Both buy and sell windows.
    Both,
}

impl SwingSide {
    /// All side options in UI selector order.
    pub const ALL: [Self; 3] = [Self::Buy, Self::Sell, Self::Both];

    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Buy => "Buy",
            Self::Sell => "Sell",
            Self::Both => "Buy & Sell",
        }
    }
}

/// When a watched swing window fires relative to its UTC opening hour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwingAlertTiming {
    /// Fire 1 hour before the window opens (default heads-up).
    #[default]
    HeadsUp1h,
    /// Fire when the window opens at UTC top-of-hour.
    OnOpen,
}

impl SwingAlertTiming {
    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::HeadsUp1h => "1h before",
            Self::OnOpen => "On open",
        }
    }
}

/// Which metric a maker Spread rule monitors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpreadWatchMetric {
    /// Median 24h spread percentage (stored in percent points, e.g. `12.0` = `12%`).
    #[default]
    SpreadPct,
    /// Pass profit in Divine Orbs (`SpreadRow.margin`).
    PassProfitDiv,
    /// Expected daily profit in Divine Orbs (`SpreadRow.daily`).
    DailyProfitDiv,
}

impl SpreadWatchMetric {
    /// All spread metrics in UI selector order.
    pub const ALL: [Self; 3] = [Self::SpreadPct, Self::PassProfitDiv, Self::DailyProfitDiv];

    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::SpreadPct => "Spread %",
            Self::PassProfitDiv => "Pass Profit",
            Self::DailyProfitDiv => "Daily Profit",
        }
    }

    /// Short unit suffix for tabular formatting.
    pub const fn unit(self) -> &'static str {
        match self {
            Self::SpreadPct => "%",
            Self::PassProfitDiv | Self::DailyProfitDiv => "div",
        }
    }
}

/// Which metric a `Best Crafts` rule monitors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CraftWatchMetric {
    /// Net expected profit per craft in base currency (`CraftRow.profit`).
    #[default]
    Profit,
    /// Relative margin percentage (stored in percent points, e.g. `25.0` = `25%`).
    MarginPct,
    /// Pass profit in base currency (`CraftRow.pass_profit`).
    PassProfit,
}

impl CraftWatchMetric {
    /// All craft metrics in UI selector order.
    pub const ALL: [Self; 3] = [Self::Profit, Self::MarginPct, Self::PassProfit];

    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Profit => "Profit / Craft",
            Self::MarginPct => "Margin %",
            Self::PassProfit => "Pass Profit",
        }
    }
}

/// Composable trigger condition for a [`WatchlistRule`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchCondition {
    /// Trigger when an Exchange market's rate crosses `threshold`.
    ExchangeRate {
        /// Surrogate Exchange market ID (`cx_markets.id`).
        market_id: i64,
        /// Display name of the pricing currency (e.g. `"Chaos Orb"`).
        pricing_label: String,
        /// Short display unit (e.g. `"c"`, `"div"`, `"ex"`).
        unit: String,
        /// Rate field to evaluate (`Buy`, `Sell`, or `Traded`).
        metric: ExchangeRateMetric,
        /// Trigger direction (`AtOrBelow` or `AtOrAbove`).
        direction: ThresholdDirection,
        /// Target rate in `unit`.
        threshold: f64,
    },
    /// Trigger when a watched market (or any market) fires a demand squeeze or abrupt dump.
    Shock {
        /// Specific Exchange market ID, or `None` to watch any market (optionally filtered by pricing currency).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        market_id: Option<i64>,
        /// Optional pricing currency display filter (e.g. `"Chaos Orb"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pricing_label: Option<String>,
        /// Squeeze, abrupt dump, or either.
        shock_kind: ShockWatchKind,
        /// Optional minimum composite shock score.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_score: Option<f64>,
        /// Optional minimum 4-hour Divine volume.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_divines: Option<f64>,
    },
    /// Trigger when a watched seasonal swing's buy or sell window opens (or is 1h away).
    SwingWindow {
        /// Surrogate Exchange market ID (`cx_markets.id`).
        market_id: i64,
        /// Display name of the pricing currency.
        pricing_label: String,
        /// Daily (hour-of-day) or Weekly (day-of-week).
        cadence: SwingCadence,
        /// Buy, Sell, or Both windows.
        side: SwingSide,
        /// Alert 1h before open or on UTC top-of-hour open.
        timing: SwingAlertTiming,
    },
    /// Trigger when a watched maker spread clears `min_value`.
    Spread {
        /// Surrogate Exchange market ID (`cx_markets.id`).
        market_id: i64,
        /// Display name of the pricing currency.
        pricing_label: String,
        /// Spread percentage, pass profit, or daily profit.
        metric: SpreadWatchMetric,
        /// Minimum floor value (`%` for `SpreadPct`, Divine Orbs for profits).
        min_value: f64,
        /// When `true`, suppress alerts while the spread row is marked thin.
        #[serde(default = "default_true")]
        skip_thin: bool,
    },
    /// Trigger when a watched `Best Crafts` row clears `min_value`.
    BestCraft {
        /// Stable `CraftRow.id` identifier.
        craft_id: String,
        /// Base currency short unit (`"c"` or `"ex"`).
        unit: String,
        /// Profit per craft, margin %, or pass profit.
        metric: CraftWatchMetric,
        /// Minimum floor value (`unit` for profits, `%` for `MarginPct`).
        min_value: f64,
        /// When `true`, suppress alerts while the craft row is marked thin.
        #[serde(default = "default_true")]
        skip_thin: bool,
    },
}

const fn default_true() -> bool {
    true
}

impl WatchCondition {
    /// Returns the high-level [`WatchRuleKind`] for this condition.
    pub const fn kind(&self) -> WatchRuleKind {
        match self {
            Self::ExchangeRate { .. } => WatchRuleKind::ExchangeRate,
            Self::Shock { .. } => WatchRuleKind::Shock,
            Self::SwingWindow { .. } => WatchRuleKind::SwingWindow,
            Self::Spread { .. } => WatchRuleKind::Spread,
            Self::BestCraft { .. } => WatchRuleKind::BestCraft,
        }
    }

    /// Returns the target Exchange `market_id`, if this condition targets a specific market.
    pub const fn market_id(&self) -> Option<i64> {
        match self {
            Self::ExchangeRate { market_id, .. }
            | Self::SwingWindow { market_id, .. }
            | Self::Spread { market_id, .. } => Some(*market_id),
            Self::Shock { market_id, .. } => *market_id,
            Self::BestCraft { .. } => None,
        }
    }

    /// Returns the target `craft_id`, if this is a [`WatchCondition::BestCraft`] rule.
    pub fn craft_id(&self) -> Option<&str> {
        match self {
            Self::BestCraft { craft_id, .. } => Some(craft_id.as_str()),
            _ => None,
        }
    }

    /// Validates numeric fields and required identifiers, returning a plain-sentence
    /// error suitable for UI display.
    ///
    /// # Errors
    /// Returns a human-readable sentence if any target or threshold is invalid.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::ExchangeRate {
                market_id,
                threshold,
                ..
            } => {
                if *market_id <= 0 {
                    return Err("Select an Exchange market to watch.");
                }
                if !threshold.is_finite() || *threshold <= 0.0 {
                    return Err("Target price must be greater than zero.");
                }
            }
            Self::Shock {
                market_id,
                min_score,
                min_divines,
                ..
            } => {
                if let Some(id) = market_id
                    && *id <= 0
                {
                    return Err("Selected Exchange market is invalid.");
                }
                if let Some(score) = min_score
                    && (!score.is_finite() || *score < 0.0)
                {
                    return Err("Minimum shock score must be zero or higher.");
                }
                if let Some(div) = min_divines
                    && (!div.is_finite() || *div < 0.0)
                {
                    return Err("Minimum 4h Divine volume must be zero or higher.");
                }
            }
            Self::SwingWindow { market_id, .. } => {
                if *market_id <= 0 {
                    return Err("Select an Exchange market to watch.");
                }
            }
            Self::Spread {
                market_id,
                min_value,
                ..
            } => {
                if *market_id <= 0 {
                    return Err("Select an Exchange market to watch.");
                }
                if !min_value.is_finite() || *min_value <= 0.0 {
                    return Err("Minimum spread floor must be greater than zero.");
                }
            }
            Self::BestCraft {
                craft_id,
                min_value,
                ..
            } => {
                if craft_id.trim().is_empty() {
                    return Err("Select a Best Crafts play to watch.");
                }
                if !min_value.is_finite() || *min_value <= 0.0 {
                    return Err("Minimum profit or margin floor must be greater than zero.");
                }
            }
        }
        Ok(())
    }
}

/// Controls how a rule behaves after firing once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RearmMode {
    /// Re-arms automatically whenever the condition clears; while continuously met,
    /// waits `cooldown_hours` before reminding again (`0` = edge-trigger only).
    Repeat {
        /// Minimum hours between repeated alerts while continuously met (`0..=168`).
        cooldown_hours: u32,
    },
    /// Fires once and automatically pauses the rule (`enabled = false`).
    OneShot,
}

impl Default for RearmMode {
    fn default() -> Self {
        Self::Repeat {
            cooldown_hours: DEFAULT_COOLDOWN_HOURS,
        }
    }
}

impl RearmMode {
    /// Short display label for tables and selectors.
    pub fn short_label(self) -> String {
        match self {
            Self::OneShot => "One-shot".to_owned(),
            Self::Repeat { cooldown_hours: 0 } => "Edge".to_owned(),
            Self::Repeat { cooldown_hours } => format!("{cooldown_hours}h"),
        }
    }
}

/// One persisted watchlist alert rule scoped to `(game, realm, league)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchlistRule {
    /// Unique monotonic rule ID within the local store.
    pub id: u64,
    /// Path of Exile game (`poe1` or `poe2`).
    pub game: Game,
    /// Realm (`pc`, `xbox`, `sony`). Defaults to `Realm::Pc`.
    #[serde(default = "default_realm")]
    pub realm: Realm,
    /// League name this rule is scoped to.
    pub league: String,
    /// Whether this rule is actively evaluated on live SSE updates.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Concise display title (item or craft name).
    pub label: String,
    /// Optional cached server icon filename (`/icons/<file>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Trigger condition.
    pub condition: WatchCondition,
    /// Post-trigger re-arm behavior.
    #[serde(default)]
    pub rearm: RearmMode,
    /// Unix timestamp (seconds) when the rule was created.
    #[serde(default)]
    pub created_at: i64,
    /// Unix timestamp (seconds) when this rule last fired an alert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_triggered_at: Option<i64>,
    /// Deduplication token of the last emitted event (for example exchange hour or UTC swing window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_triggered_key: Option<String>,
    /// Whether the condition was met on the most recent evaluation (tracks edge transitions).
    #[serde(default)]
    pub condition_was_met: bool,
    /// Monotonic edit/re-arm revision bumped on condition changes or re-enable so
    /// bus-level deduplication never suppresses a freshly re-armed alert.
    #[serde(default)]
    pub revision: u64,
}

const fn default_realm() -> Realm {
    Realm::Pc
}

impl WatchlistRule {
    /// Validates the rule's league, label, and condition.
    ///
    /// # Errors
    /// Returns a human-readable sentence if the rule is incomplete or invalid.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.league.trim().is_empty() {
            return Err("Select an active league before adding an alert.");
        }
        if self.label.trim().is_empty() {
            return Err("Alert label cannot be empty.");
        }
        self.condition.validate()
    }

    /// Evaluates the re-arm state machine for one board refresh and mutates trigger
    /// tracking state in place.
    ///
    /// Returns `true` when this evaluation should emit a notification.
    pub fn record_evaluation(
        &mut self,
        condition_met: bool,
        event_key: Option<&str>,
        now_unix: i64,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        if !condition_met {
            self.condition_was_met = false;
            return false;
        }

        if let (Some(key), Some(prev_key)) = (event_key, self.last_triggered_key.as_deref())
            && key == prev_key
        {
            self.condition_was_met = true;
            return false;
        }

        // Swing windows and wildcard shocks are discrete occurrences (e.g. Buy vs Sell
        // windows or distinct markets shocking in consecutive hours), so any new distinct
        // event key fires unless OneShot already paused the rule.
        let is_discrete_event = matches!(
            self.condition,
            WatchCondition::SwingWindow { .. }
                | WatchCondition::Shock {
                    market_id: None,
                    ..
                }
        );

        let should_fire = match self.rearm {
            RearmMode::OneShot => true,
            RearmMode::Repeat { cooldown_hours } => {
                if is_discrete_event || !self.condition_was_met {
                    true
                } else if cooldown_hours == 0 {
                    false
                } else {
                    let cooldown_secs = i64::from(cooldown_hours.min(168)).saturating_mul(3_600);
                    self.last_triggered_at
                        .is_none_or(|prev| now_unix.saturating_sub(prev) >= cooldown_secs)
                }
            }
        };

        self.condition_was_met = true;
        if should_fire {
            self.last_triggered_at = Some(now_unix);
            self.last_triggered_key = event_key.map(str::to_owned);
            if matches!(self.rearm, RearmMode::OneShot) {
                self.enabled = false;
            }
        }
        should_fire
    }
}

/// Indicates which server boards have at least one enabled rule in a `(game, realm, league)` scope
/// so the background evaluator fetches zero unnecessary endpoints.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchlistBoardNeeds {
    /// At least one enabled [`WatchCondition::ExchangeRate`] rule.
    pub exchange: bool,
    /// At least one enabled [`WatchCondition::Shock`] rule.
    pub shocks: bool,
    /// At least one enabled [`WatchCondition::SwingWindow`] rule.
    pub swings: bool,
    /// At least one enabled [`WatchCondition::Spread`] rule.
    pub spreads: bool,
    /// At least one enabled [`WatchCondition::BestCraft`] rule.
    pub best_crafts: bool,
}

impl WatchlistBoardNeeds {
    /// Returns `true` when at least one board needs evaluation.
    pub const fn any(self) -> bool {
        self.exchange || self.shocks || self.swings || self.spreads || self.best_crafts
    }
}

/// Persistent collection of user watchlist rules keyed by `(game, realm, league)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchlistStore {
    /// Schema version for forward-compatible migrations.
    pub version: u32,
    /// Next monotonic rule ID to assign.
    pub next_id: u64,
    /// All saved rules across games and leagues (newest first).
    pub rules: Vec<WatchlistRule>,
}

impl Default for WatchlistStore {
    fn default() -> Self {
        Self {
            version: WATCHLIST_SCHEMA_VERSION,
            next_id: 1,
            rules: Vec::new(),
        }
    }
}

impl WatchlistStore {
    /// Returns all rules scoped to `(game, realm, league)` in stored order.
    pub fn rules_for(&self, game: Game, realm: Realm, league: &str) -> Vec<&WatchlistRule> {
        self.rules
            .iter()
            .filter(|r| r.game == game && r.realm == realm && r.league == league)
            .collect()
    }

    /// Computes which boards require live SSE evaluation for `(game, realm, league)`.
    pub fn active_board_needs(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> WatchlistBoardNeeds {
        let mut needs = WatchlistBoardNeeds::default();
        for rule in &self.rules {
            if !rule.enabled || rule.game != game || rule.realm != realm || rule.league != league {
                continue;
            }
            match rule.condition {
                WatchCondition::ExchangeRate { .. } => needs.exchange = true,
                WatchCondition::Shock { .. } => needs.shocks = true,
                WatchCondition::SwingWindow { .. } => needs.swings = true,
                WatchCondition::Spread { .. } => needs.spreads = true,
                WatchCondition::BestCraft { .. } => needs.best_crafts = true,
            }
        }
        needs
    }

    /// Returns `true` when at least one rule in `(game, realm, league)` watches `market_id`
    /// with an optional `kind` filter.
    pub fn has_market_rule(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        market_id: i64,
        kind: Option<WatchRuleKind>,
    ) -> bool {
        self.rules.iter().any(|r| {
            r.game == game
                && r.realm == realm
                && r.league == league
                && r.condition.market_id() == Some(market_id)
                && kind.is_none_or(|k| r.condition.kind() == k)
        })
    }

    /// Returns `true` when at least one rule in `(game, realm, league)` watches `craft_id`.
    pub fn has_craft_rule(&self, game: Game, realm: Realm, league: &str, craft_id: &str) -> bool {
        self.rules.iter().any(|r| {
            r.game == game
                && r.realm == realm
                && r.league == league
                && r.condition.craft_id() == Some(craft_id)
        })
    }

    /// Validates and inserts a new rule at the front of the list, assigning a monotonic ID.
    ///
    /// # Errors
    /// Returns a human-readable error if the store is full or the rule is invalid.
    pub fn add_rule(&mut self, mut rule: WatchlistRule) -> Result<u64, &'static str> {
        rule.validate()?;
        let max_existing = self.rules.iter().map(|r| r.id).max().unwrap_or(0);
        let id = self.next_id.max(max_existing.saturating_add(1)).max(1);
        self.next_id = id.saturating_add(1);
        rule.id = id;
        self.rules.insert(0, rule);
        Ok(id)
    }

    /// Replaces an existing rule by `updated.id`. Resets trigger edge state if its
    /// condition changed so an edited threshold can fire cleanly.
    ///
    /// # Errors
    /// Returns a human-readable error if validation fails or the rule no longer exists.
    pub fn update_rule(&mut self, updated: WatchlistRule) -> Result<(), &'static str> {
        updated.validate()?;
        let Some(slot) = self.rules.iter_mut().find(|r| r.id == updated.id) else {
            return Err("That watchlist alert no longer exists.");
        };
        let condition_changed = slot.condition != updated.condition || slot.rearm != updated.rearm;
        let prev_rev = slot.revision;
        *slot = updated;
        slot.revision = if condition_changed {
            prev_rev.wrapping_add(1)
        } else {
            prev_rev
        };
        if condition_changed {
            slot.condition_was_met = false;
            slot.last_triggered_key = None;
        }
        Ok(())
    }

    /// Toggles `enabled` on rule `id`, resetting edge state when re-enabling so a
    /// paused one-shot or manually paused alert can fire cleanly on the next refresh.
    pub fn toggle_enabled(&mut self, id: u64) -> Option<bool> {
        let rule = self.rules.iter_mut().find(|r| r.id == id)?;
        rule.enabled = !rule.enabled;
        if rule.enabled {
            rule.condition_was_met = false;
            rule.last_triggered_key = None;
            rule.revision = rule.revision.wrapping_add(1);
        }
        Some(rule.enabled)
    }

    /// Removes rule `id`, returning it so the UI can offer Undo.
    pub fn remove_rule(&mut self, id: u64) -> Option<WatchlistRule> {
        let pos = self.rules.iter().position(|r| r.id == id)?;
        Some(self.rules.remove(pos))
    }

    /// Restores a previously removed rule if its ID is not already present.
    pub fn restore_rule(&mut self, rule: WatchlistRule) -> bool {
        if self.rules.iter().any(|r| r.id == rule.id) {
            return false;
        }
        self.next_id = self.next_id.max(rule.id.saturating_add(1));
        self.rules.insert(0, rule);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rate_rule(rearm: RearmMode) -> WatchlistRule {
        WatchlistRule {
            id: 0,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            enabled: true,
            label: "Divine Orb".to_owned(),
            icon: Some("divine.png".to_owned()),
            condition: WatchCondition::ExchangeRate {
                market_id: 42,
                pricing_label: "Chaos Orb".to_owned(),
                unit: "c".to_owned(),
                metric: ExchangeRateMetric::Buy,
                direction: ThresholdDirection::AtOrBelow,
                threshold: 150.0,
            },
            rearm,
            created_at: 1_700_000_000,
            last_triggered_at: None,
            last_triggered_key: None,
            condition_was_met: false,
            revision: 0,
        }
    }

    #[test]
    fn validation_rejects_non_positive_and_non_finite_thresholds() {
        let mut rule = sample_rate_rule(RearmMode::default());
        assert!(rule.validate().is_ok());

        rule.condition = WatchCondition::ExchangeRate {
            market_id: 42,
            pricing_label: "Chaos Orb".to_owned(),
            unit: "c".to_owned(),
            metric: ExchangeRateMetric::Buy,
            direction: ThresholdDirection::AtOrBelow,
            threshold: 0.0,
        };
        assert!(rule.validate().is_err());

        rule.condition = WatchCondition::ExchangeRate {
            market_id: 42,
            pricing_label: "Chaos Orb".to_owned(),
            unit: "c".to_owned(),
            metric: ExchangeRateMetric::Buy,
            direction: ThresholdDirection::AtOrBelow,
            threshold: f64::NAN,
        };
        assert!(rule.validate().is_err());

        rule.condition = WatchCondition::BestCraft {
            craft_id: "   ".to_owned(),
            unit: "c".to_owned(),
            metric: CraftWatchMetric::Profit,
            min_value: 20.0,
            skip_thin: true,
        };
        assert!(rule.validate().is_err());
    }

    #[test]
    fn repeat_rearm_fires_on_edge_suppresses_same_hour_and_rearms_after_clear_or_cooldown() {
        let mut rule = sample_rate_rule(RearmMode::Repeat { cooldown_hours: 4 });
        let h0 = 1_700_000_000;

        // First crossing fires.
        assert!(rule.record_evaluation(true, Some("h:100"), h0));
        assert!(rule.enabled);
        assert!(rule.condition_was_met);

        // Same exchange hour never re-fires even if evaluated again.
        assert!(!rule.record_evaluation(true, Some("h:100"), h0 + 60));

        // Next hour still met, within 4h cooldown -> suppressed.
        assert!(!rule.record_evaluation(true, Some("h:101"), h0 + 3_600));

        // 4 hours later, still met, new exchange hour -> fires reminder.
        assert!(rule.record_evaluation(true, Some("h:104"), h0 + 4 * 3_600));

        // Clears on hour 105 -> re-arms immediately for next crossing on hour 106.
        assert!(!rule.record_evaluation(false, Some("h:105"), h0 + 5 * 3_600));
        assert!(!rule.condition_was_met);
        assert!(rule.record_evaluation(true, Some("h:106"), h0 + 6 * 3_600));
    }

    #[test]
    fn edge_only_mode_never_repeats_while_continuously_met() {
        let mut rule = sample_rate_rule(RearmMode::Repeat { cooldown_hours: 0 });
        let h0 = 1_700_000_000;

        assert!(rule.record_evaluation(true, Some("h:100"), h0));
        assert!(!rule.record_evaluation(true, Some("h:110"), h0 + 10 * 3_600));
        assert!(!rule.record_evaluation(false, Some("h:111"), h0 + 11 * 3_600));
        assert!(rule.record_evaluation(true, Some("h:112"), h0 + 12 * 3_600));
    }

    #[test]
    fn one_shot_disables_rule_after_first_trigger() {
        let mut rule = sample_rate_rule(RearmMode::OneShot);
        assert!(rule.record_evaluation(true, Some("h:100"), 1_700_000_000));
        assert!(!rule.enabled);
        assert!(!rule.record_evaluation(true, Some("h:101"), 1_700_003_600));
    }

    #[test]
    fn swing_window_fires_for_adjacent_buy_and_sell_windows() {
        let mut rule = WatchlistRule {
            id: 1,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            enabled: true,
            label: "Divine Orb".to_owned(),
            icon: None,
            condition: WatchCondition::SwingWindow {
                market_id: 42,
                pricing_label: "Chaos Orb".to_owned(),
                cadence: SwingCadence::Daily,
                side: SwingSide::Both,
                timing: SwingAlertTiming::OnOpen,
            },
            rearm: RearmMode::Repeat { cooldown_hours: 4 },
            created_at: 1_700_000_000,
            last_triggered_at: None,
            last_triggered_key: None,
            condition_was_met: false,
            revision: 0,
        };

        assert!(rule.record_evaluation(true, Some("daily:2026-12-22T14:buy"), 1_700_000_000));
        assert!(!rule.record_evaluation(true, Some("daily:2026-12-22T14:buy"), 1_700_000_060));
        // Adjacent sell window 1h later has a distinct key and still fires.
        assert!(rule.record_evaluation(true, Some("daily:2026-12-22T15:sell"), 1_700_003_600));
    }

    #[test]
    fn wildcard_shock_fires_on_distinct_markets_even_in_edge_mode() {
        let mut rule = WatchlistRule {
            id: 2,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            enabled: true,
            label: "Any shock".to_owned(),
            icon: None,
            condition: WatchCondition::Shock {
                market_id: None,
                pricing_label: None,
                shock_kind: ShockWatchKind::Any,
                min_score: Some(6.0),
                min_divines: Some(10.0),
            },
            rearm: RearmMode::Repeat { cooldown_hours: 0 },
            created_at: 1_700_000_000,
            last_triggered_at: None,
            last_triggered_key: None,
            condition_was_met: false,
            revision: 0,
        };

        assert!(rule.record_evaluation(true, Some("shock:squeeze:10:100"), 1_700_000_000));
        assert!(!rule.record_evaluation(true, Some("shock:squeeze:10:100"), 1_700_000_060));
        assert!(rule.record_evaluation(true, Some("shock:squeeze:20:101"), 1_700_003_600));
    }

    #[test]
    fn update_and_reenable_bump_revision_for_dedupe() {
        let mut store = WatchlistStore::default();
        let id = store
            .add_rule(sample_rate_rule(RearmMode::OneShot))
            .unwrap();
        assert_eq!(store.rules[0].revision, 0);

        let mut edited = store.rules[0].clone();
        edited.condition = WatchCondition::ExchangeRate {
            market_id: 42,
            pricing_label: "Chaos Orb".to_owned(),
            unit: "c".to_owned(),
            metric: ExchangeRateMetric::Buy,
            direction: ThresholdDirection::AtOrBelow,
            threshold: 145.0,
        };
        store.update_rule(edited).unwrap();
        assert_eq!(store.rules[0].revision, 1);

        assert_eq!(store.toggle_enabled(id), Some(false));
        assert_eq!(store.rules[0].revision, 1);
        assert_eq!(store.toggle_enabled(id), Some(true));
        assert_eq!(store.rules[0].revision, 2);
    }

    #[test]
    fn store_crud_scoping_board_needs_and_json_round_trip() {
        let mut store = WatchlistStore::default();
        let id = store
            .add_rule(sample_rate_rule(RearmMode::default()))
            .unwrap();
        assert_eq!(id, 1);
        assert!(store.has_market_rule(
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            42,
            Some(WatchRuleKind::ExchangeRate)
        ));
        assert!(!store.has_market_rule(Game::Poe2, Realm::Pc, "Mirage", 42, None));

        let needs = store.active_board_needs(Game::Poe1, Realm::Pc, "Mirage");
        assert!(needs.exchange);
        assert!(!needs.shocks);
        assert!(!needs.swings);
        assert!(!needs.spreads);
        assert!(!needs.best_crafts);

        assert_eq!(store.toggle_enabled(id), Some(false));
        assert!(
            !store
                .active_board_needs(Game::Poe1, Realm::Pc, "Mirage")
                .any()
        );

        let json = serde_json::to_string(&store).unwrap();
        let decoded: WatchlistStore = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, store);

        let removed = store.remove_rule(id).unwrap();
        assert_eq!(
            store.rules_for(Game::Poe1, Realm::Pc, "Mirage"),
            Vec::<&WatchlistRule>::new()
        );
        assert!(store.restore_rule(removed));
        assert_eq!(store.rules_for(Game::Poe1, Realm::Pc, "Mirage").len(), 1);
    }
}

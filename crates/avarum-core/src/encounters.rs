//! Shared boss & encounter drop-tracking domain types, API wire DTOs,
//! validation helpers, and pure `Client.txt` / `LatestClient.txt` boss-arena
//! zone detection.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Game, Realm};

/// Default account identifier for single-owner submissions prior to OAuth support.
pub const DEFAULT_OWNER_ACCOUNT_ID: &str = "owner";

/// Maximum distinct drop entries permitted in a single boss run submission.
pub const MAX_DROPS_PER_SUBMISSION: usize = 16;

/// Maximum stack quantity permitted for one drop entry in a submission.
pub const MAX_DROP_QUANTITY: u32 = 100;

/// Maximum UTF-8 character length of optional run notes.
pub const MAX_SUBMISSION_NOTES_LEN: usize = 240;

/// Maximum UTF-8 character length of an optional deduplication instance key.
pub const MAX_INSTANCE_KEY_LEN: usize = 128;

/// Maximum valid area monster level recorded on a boss run submission.
pub const MAX_AREA_LEVEL: u8 = 100;

/// Minimum poe.ninja listing count before a unique or fallback quote is flagged `thin`.
pub const THIN_LISTINGS: i64 = 5;

/// Prior pseudo-run weight used by [`DropRateMode::Blended`] empirical-Bayes shrinkage.
///
/// At 0 logged runs, blended rates equal curated priors; at 20 logged runs, empirical
/// and prior weights are equal (50/50); at 100 logged runs, empirical data carries ~83%.
pub const BLEND_PRIOR_PSEUDO_RUNS: f64 = 20.0;

/// Number of histogram buckets used when convolving single-run boss payout PMFs.
const PMF_BUCKETS: usize = 256;

/// Maximum run horizon scanned when searching for the median break-even run count.
pub const MAX_BREAKEVEN_RUNS: u32 = 500;

/// Default run horizons summarized in [`BossEvMetrics`].
pub const DEFAULT_STREAK_HORIZON_SHORT: u32 = 10;
/// Medium run horizon summarized in [`BossEvMetrics`].
pub const DEFAULT_STREAK_HORIZON_MEDIUM: u32 = 25;
/// Long run horizon summarized in [`BossEvMetrics`].
pub const DEFAULT_STREAK_HORIZON_LONG: u32 = 50;

/// High-level boss encounter tier used for board filtering and badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncounterCategory {
    /// Standard endgame pinnacle boss.
    Pinnacle,
    /// Level 85 / unleashed Uber pinnacle boss.
    Uber,
    /// Multi-boss gauntlet or Atlas invitation (for example The Feared).
    Invitation,
    /// Forward-compatibility fallback for encounter tiers added by newer servers.
    #[serde(other)]
    Unknown,
}

impl EncounterCategory {
    /// Short display label for filter controls and badges.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pinnacle => "Pinnacle",
            Self::Uber => "Uber",
            Self::Invitation => "Invitation",
            Self::Unknown => "Other",
        }
    }
}

/// Interaction mode for the post-boss HUD drop-picker notification card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropPromptMode {
    /// Boss awards a single marquee drop; clicking a drop logs immediately with Undo.
    SinglePick,
    /// Boss can award multiple distinct drops in one kill; chips toggle then submit via `Log`.
    MultiToggle,
    /// Forward-compatibility fallback for prompt modes added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Drop-rate weighting mode for boss EV and variance calculation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropRateMode {
    /// Curated baseline numeric priors only (ignores empirical counts).
    Priors,
    /// Empirical logged run counts only (returns uncomputed EV when `n == 0`).
    Logged,
    /// Empirical-Bayes blend shrinking logged counts smoothly toward curated priors.
    #[default]
    Blended,
}

impl DropRateMode {
    /// Short display label for segmented controls.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Priors => "Priors",
            Self::Logged => "Logged",
            Self::Blended => "Blended",
        }
    }

    /// Stable integer code for desktop view-memory persistence.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Priors => 0,
            Self::Logged => 1,
            Self::Blended => 2,
        }
    }

    /// Restores a [`DropRateMode`] from its desktop view-memory integer code.
    #[must_use]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Priors,
            1 => Self::Logged,
            _ => Self::Blended,
        }
    }
}

/// Single dropped item recorded inside a boss run submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropSubmissionItem {
    /// Canonical drop display name (for example `"Nimis"`, `"Watcher's Eye"`, `"Progenesis"`).
    pub item_name: String,
    /// Drop count observed in this run (defaults to `1`).
    #[serde(default = "default_drop_quantity")]
    pub quantity: u32,
}

const fn default_drop_quantity() -> u32 {
    1
}

/// Request payload for `POST /api/v1/{game}/leagues/{league}/encounters/submissions`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateDropSubmissionRequest {
    /// Stable encounter identifier slug (for example `"poe1-uber-eater"`, `"poe2-arbiter"`).
    pub encounter_id: String,
    /// Items dropped during this run (empty vector logs a confirmed run with no tracked drops).
    #[serde(default)]
    pub drops: Vec<DropSubmissionItem>,
    /// Optional client instance deduplication key (`Client-Safe Instance ID` or `<area>:<seed>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_key: Option<String>,
    /// Optional zone monster level reported by `Client.txt` / `LatestClient.txt` (`1..=100`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    /// Optional elapsed encounter duration in seconds measured by `Client.txt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u32>,
    /// Optional player-supplied entry cost override in league base currency (`c` or `ex`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_cost_override: Option<f64>,
    /// Optional short run notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl CreateDropSubmissionRequest {
    /// Validates and normalizes `self` before server persistence.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error if any field is invalid.
    pub fn validate_and_normalize(&mut self) -> Result<(), &'static str> {
        self.encounter_id = self.encounter_id.trim().to_owned();
        if self.encounter_id.is_empty() || self.encounter_id.len() > 64 {
            return Err("Encounter identifier must be between 1 and 64 characters.");
        }
        if !self
            .encounter_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err("Encounter identifier contains invalid characters.");
        }

        if self.drops.len() > MAX_DROPS_PER_SUBMISSION {
            return Err("A single run can record at most 16 drop items.");
        }

        let mut seen = BTreeSet::new();
        for drop in &mut self.drops {
            drop.item_name = drop.item_name.trim().to_owned();
            if drop.item_name.is_empty() || drop.item_name.len() > 120 {
                return Err("Each drop item name must be between 1 and 120 characters.");
            }
            if drop.quantity == 0 || drop.quantity > MAX_DROP_QUANTITY {
                return Err("Each drop quantity must be between 1 and 100.");
            }
            let key = drop.item_name.to_ascii_lowercase();
            if !seen.insert(key) {
                return Err("Duplicate drop items must be combined into a single quantity.");
            }
        }

        if let Some(ref mut key) = self.instance_key {
            let trimmed = key.trim().to_owned();
            if trimmed.is_empty() {
                self.instance_key = None;
            } else if trimmed.chars().count() > MAX_INSTANCE_KEY_LEN {
                return Err("Instance key must be 128 characters or fewer.");
            } else {
                *key = trimmed;
            }
        }

        if let Some(level) = self.area_level
            && (level == 0 || level > MAX_AREA_LEVEL)
        {
            return Err("Area level must be between 1 and 100.");
        }

        if let Some(cost) = self.entry_cost_override
            && (!cost.is_finite() || cost < 0.0)
        {
            return Err("Entry cost override must be zero or greater.");
        }

        if let Some(ref mut notes) = self.notes {
            let trimmed = notes.trim().to_owned();
            if trimmed.is_empty() {
                self.notes = None;
            } else if trimmed.chars().count() > MAX_SUBMISSION_NOTES_LEN {
                return Err("Run notes must be 240 characters or fewer.");
            } else {
                *notes = trimmed;
            }
        }

        Ok(())
    }
}

/// Optional retraction metadata for `POST .../submissions/{id}/retract`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetractDropSubmissionRequest {
    /// Optional concise retraction reason (for example `"undo"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Immutable boss-run submission record returned by the server API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DropSubmissionRecord {
    /// Server-assigned monotonic submission ID.
    pub id: i64,
    /// Game this submission belongs to.
    pub game: Game,
    /// Realm this submission belongs to.
    pub realm: Realm,
    /// League name this submission belongs to.
    pub league: String,
    /// Encounter identifier slug.
    pub encounter_id: String,
    /// Submitting account identifier (`"owner"` prior to OAuth support).
    pub account_id: String,
    /// Recorded drops for this run (empty = no tracked drops).
    #[serde(default)]
    pub drops: Vec<DropSubmissionItem>,
    /// Optional deduplication instance key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_key: Option<String>,
    /// Optional zone monster level (`1..=100`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    /// Optional elapsed duration in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u32>,
    /// Optional player entry-cost override in league base currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_cost_override: Option<f64>,
    /// Optional run notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// UTC Unix timestamp (seconds) when the submission was recorded.
    pub submitted_at: i64,
    /// `true` when an append-only retraction tombstone excludes this run from aggregates.
    #[serde(default)]
    pub retracted: bool,
}

/// Response payload for `GET /api/v1/{game}/leagues/{league}/encounters/submissions`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DropSubmissionsResponse {
    /// Recent submissions ordered newest first.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub submissions: Vec<DropSubmissionRecord>,
}

/// Aggregated empirical drop statistics for one item within an encounter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropAggregateItem {
    /// Canonical drop item name as recorded in submissions.
    pub item_name: String,
    /// Number of non-retracted runs in which this item dropped at least once.
    pub runs_with_drop: u64,
    /// Total quantity of this item dropped across all non-retracted runs.
    pub total_quantity: u64,
}

/// Server-computed aggregate counts for one `(league, encounter_id)` slice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncounterDropAggregate {
    /// Encounter identifier slug.
    pub encounter_id: String,
    /// Total non-retracted logged runs for this encounter.
    pub run_count: u64,
    /// Per-item empirical drop tallies.
    #[serde(default)]
    pub drops: Vec<DropAggregateItem>,
}

/// One priced drop input fed into [`compute_boss_ev_metrics`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PricedDropInput {
    /// Effective drop rate per run (`0.0..=1.0` for single-drop outcomes).
    pub rate: f64,
    /// Immediate liquidation (`profit-now`) value in league base currency (`c` or `ex`).
    pub value: f64,
}

/// Computed EV, ROI, and payout-variance metrics for one boss encounter under one rate mode.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BossEvMetrics {
    /// Total entry investment per run in league base currency.
    pub entry_cost: f64,
    /// Expected gross liquidation payout per run in league base currency.
    pub gross_ev: f64,
    /// Expected net profit per run (`gross_ev - entry_cost`) in league base currency.
    pub net_profit: f64,
    /// Relative return on investment (`net_profit / entry_cost`), or `0.0` when `entry_cost == 0`.
    pub roi: f64,
    /// Standard deviation of single-run gross payout (sigma).
    pub std_dev: f64,
    /// Probability (`0.0..=1.0`) of finishing net negative after 10 runs.
    pub loss_prob_10: f64,
    /// Probability (`0.0..=1.0`) of finishing net negative after 25 runs.
    pub loss_prob_25: f64,
    /// Probability (`0.0..=1.0`) of finishing net negative after 50 runs.
    pub loss_prob_50: f64,
    /// Smallest run count `N` (`1..=500`) where `P(total payout >= N * entry_cost) >= 0.50`,
    /// or `None` when the encounter is negative EV or requires more than `500` runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakeven_runs: Option<u32>,
}

/// Derived profit, ROI, and break-even clear rate for one Sekhemas Unique Relic run.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SekhemaRunMetrics {
    /// Total investment (`relic_cost + entry_cost`) in league base currency (`ex`).
    pub total_cost: f64,
    /// Net profit on a successful clear (`drop_value - total_cost`) in base currency (`ex`).
    pub net_profit: f64,
    /// Relative return on investment (`net_profit / total_cost`).
    pub roi: f64,
    /// Minimum clear success rate (`total_cost / drop_value`) required to break even
    /// against selling the relic raw. Values `> 1.0` cannot break even at 100% clear rate.
    pub min_clear_rate: f64,
}

impl SekhemaRunMetrics {
    /// Computes run margins for a given `relic_cost`, `entry_cost` (Djinn Barya),
    /// and `drop_value` (uncorrupted non-foil non-Runeforged floor price).
    #[must_use]
    pub fn compute(relic_cost: f64, entry_cost: f64, drop_value: f64) -> Option<Self> {
        if !relic_cost.is_finite()
            || relic_cost < 0.0
            || !entry_cost.is_finite()
            || entry_cost < 0.0
            || !drop_value.is_finite()
            || drop_value <= 0.0
        {
            return None;
        }
        let total_cost = relic_cost + entry_cost;
        let net_profit = drop_value - total_cost;
        let roi = if total_cost > 0.0 {
            net_profit / total_cost
        } else {
            0.0
        };
        let min_clear_rate = total_cost / drop_value;
        Some(Self {
            total_cost,
            net_profit,
            roi,
            min_clear_rate,
        })
    }

    /// Expected net profit per run at `clear_rate` (`0.0..=1.0`) vs. selling the relic raw.
    ///
    /// Returns `None` if any input is non-finite.
    #[must_use]
    pub fn ev_at_clear_rate(
        relic_cost: f64,
        entry_cost: f64,
        drop_value: f64,
        clear_rate: f64,
    ) -> Option<f64> {
        if !relic_cost.is_finite()
            || !entry_cost.is_finite()
            || !drop_value.is_finite()
            || !clear_rate.is_finite()
        {
            return None;
        }
        let p = clear_rate.clamp(0.0, 1.0);
        Some(p * drop_value - (relic_cost + entry_cost))
    }
}

/// One deterministic PoE 2 Trial of the Sekhemas Zarokh Unique Relic margin row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SekhemaRelicRow {
    /// Stable row identifier slug.
    pub id: String,
    /// Unique Relic display name.
    pub relic_name: String,
    /// Unique Relic base shape (e.g. `"Incense Relic"`).
    pub relic_base: String,
    /// Short run condition label (e.g. `"1-Honour Lv 80+"`).
    pub run_condition: String,
    /// Optional cached relic icon filename served at `/icons/{file}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relic_icon_file: Option<String>,
    /// Uncorrupted non-foil Unique Relic floor price in base currency (`ex`), if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relic_cost: Option<f64>,
    /// Unique Relic poe.ninja listing count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relic_listings: Option<i64>,
    /// Guaranteed Zarokh unique drop name.
    pub drop_name: String,
    /// Canonical non-Runeforged drop base item name.
    pub drop_base: String,
    /// Optional cached drop icon filename served at `/icons/{file}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_icon_file: Option<String>,
    /// Uncorrupted non-foil non-Runeforged drop floor price in base currency (`ex`), if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_value: Option<f64>,
    /// Guaranteed drop poe.ninja listing count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_listings: Option<i64>,
    /// Server-computed baseline margins using `default_barya_cost.unwrap_or(0.0)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<SekhemaRunMetrics>,
    /// `true` when either leg has `< THIN_LISTINGS` listings.
    #[serde(default)]
    pub thin: bool,
}

/// One live Trialmaster Fate or Soul Core liquidation quote for Trial of Chaos.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChaosQuoteRow {
    /// Item display name (e.g. `"Cowardly Fate"` or `"Soul Core of Azcapa"`).
    pub name: String,
    /// Optional cached icon filename served at `/icons/{file}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Immediate liquidation (sell) price in league base currency (`ex`).
    pub sell_value: f64,
    /// Optional instant-buy ask price in league base currency (`ex`), populated for Fates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buy_cost: Option<f64>,
    /// `true` when priced from a live Currency Exchange quote; `false` for poe.ninja fallback.
    #[serde(default)]
    pub from_exchange: bool,
    /// 24-hour turnover / volume in Divine Orbs, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_24h: Option<f64>,
    /// `true` when turnover or listing depth is thin.
    #[serde(default)]
    pub thin: bool,
    /// Optional Currency Exchange market ID (`cx_markets.id`) for jump-to-Exchange navigation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
}

/// Trial of Chaos section inside [`EncountersBoard`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrialOfChaosSection {
    /// Auto-filled Inscribed Ultimatum entry cost in base currency (`ex`), if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ultimatum_cost: Option<f64>,
    /// Live quotes for the 3 guaranteed 10th-room Trialmaster Fates.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub fates: Vec<ChaosQuoteRow>,
    /// Equal-weight 1/3 mean immediate liquidation value of a 10th-room Fate (`ex`),
    /// populated when all 3 Fates are priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_fate_payout: Option<f64>,
    /// Combined buy cost of all 3 Fates for a full Trialmaster key set (`ex`),
    /// populated when all 3 Fates are priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_key_set_cost: Option<f64>,
    /// Live `SoulCores` liquidation quotes sorted liquid-first, highest value first
    /// (zero guessed Soul Core drop weights).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub soul_cores: Vec<ChaosQuoteRow>,
}

/// One priced entry fragment / invitation ingredient for a boss encounter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BossEntryItemRow {
    /// Canonical in-game display name.
    pub name: String,
    /// Quantity consumed per run.
    pub qty: u32,
    /// Optional cached icon filename served at `/icons/{file}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Immediate buy cost per unit in league base currency (`c` or `ex`), if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_cost: Option<f64>,
    /// Total cost (`qty * unit_cost`) in league base currency, if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost: Option<f64>,
    /// `true` when priced from Currency Exchange (`QuoteBook`); `false` for poe.ninja fallback.
    #[serde(default)]
    pub from_exchange: bool,
    /// Optional Currency Exchange market ID (`cx_markets.id`) for jump-to-Exchange navigation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// `true` when liquidity or listings are thin.
    #[serde(default)]
    pub thin: bool,
}

/// One tracked drop row inside a [`BossEncounterRow`], keeping curated priors and
/// empirical logged counts strictly separate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BossDropRow {
    /// Canonical drop item name.
    pub name: String,
    /// Optional cached icon filename served at `/icons/{file}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Immediate liquidation (`profit-now`) unit value in league base currency, if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_value: Option<f64>,
    /// Listing count (trade-site uniques) when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// Curated baseline expected drop rate per run (`0.0..=1.0`).
    pub prior_rate: f64,
    /// Number of non-retracted logged runs in which this drop was observed.
    pub logged_hits: u64,
    /// Total quantity of this drop observed across non-retracted logged runs.
    pub logged_qty: u64,
    /// Empirical rate (`logged_qty / logged_runs`), or `None` when `logged_runs == 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logged_rate: Option<f64>,
    /// Empirical-Bayes blended rate shrinking logged counts smoothly toward `prior_rate`.
    pub blended_rate: f64,
    /// `true` when priced from Currency Exchange (`QuoteBook`).
    #[serde(default)]
    pub from_exchange: bool,
    /// Optional Currency Exchange market ID (`cx_markets.id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// `true` when liquidity or listings are thin.
    #[serde(default)]
    pub thin: bool,
}

/// Complete live Boss EV row inside [`EncountersBoard`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BossEncounterRow {
    /// Stable encounter identifier slug.
    pub id: String,
    /// Display name of the boss or invitation.
    pub name: String,
    /// Tier classification (`Pinnacle`, `Uber`, `Invitation`).
    pub category: EncounterCategory,
    /// HUD drop-picker interaction mode (`SinglePick` vs. `MultiToggle`).
    pub prompt_mode: DropPromptMode,
    /// Entry fragments / invitations consumed per run.
    #[serde(default)]
    pub entry_items: Vec<BossEntryItemRow>,
    /// Combined live buy cost of all entry items in league base currency, when every leg is priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_cost: Option<f64>,
    /// Tracked signature drop table with live `profit-now` prices and separate prior/logged rates.
    #[serde(default)]
    pub drops: Vec<BossDropRow>,
    /// Total non-retracted logged runs aggregated for this encounter in the active league.
    pub logged_runs: u64,
    /// EV & variance metrics under [`DropRateMode::Priors`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_priors: Option<BossEvMetrics>,
    /// EV & variance metrics under [`DropRateMode::Logged`] (`None` until at least 1 run is logged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_logged: Option<BossEvMetrics>,
    /// EV & variance metrics under [`DropRateMode::Blended`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_blended: Option<BossEvMetrics>,
    /// `true` when any entry item or priced drop contributing meaningful EV is thin.
    #[serde(default)]
    pub thin: bool,
}

impl BossEncounterRow {
    /// Returns the precomputed server EV metrics for `mode`.
    #[must_use]
    pub const fn metrics_for(&self, mode: DropRateMode) -> Option<BossEvMetrics> {
        match mode {
            DropRateMode::Priors => self.metrics_priors,
            DropRateMode::Logged => self.metrics_logged,
            DropRateMode::Blended => self.metrics_blended,
        }
    }

    /// Recomputes EV & variance metrics locally using a custom `entry_cost` override.
    #[must_use]
    pub fn recompute_metrics(&self, mode: DropRateMode, entry_cost: f64) -> Option<BossEvMetrics> {
        if mode == DropRateMode::Logged && self.logged_runs == 0 {
            return None;
        }
        let priced: Vec<PricedDropInput> = self
            .drops
            .iter()
            .filter_map(|d| {
                let value = d.unit_value.filter(|v| v.is_finite() && *v > 0.0)?;
                let rate = effective_drop_rate(mode, d.prior_rate, self.logged_runs, d.logged_qty)?;
                Some(PricedDropInput { rate, value })
            })
            .collect();
        compute_boss_ev_metrics(entry_cost, self.prompt_mode, &priced)
    }

    /// Returns priced drop inputs under `mode` for interactive losing-streak horizon queries.
    #[must_use]
    pub fn priced_drop_inputs(&self, mode: DropRateMode) -> Vec<PricedDropInput> {
        self.drops
            .iter()
            .filter_map(|d| {
                let value = d.unit_value.filter(|v| v.is_finite() && *v > 0.0)?;
                let rate = effective_drop_rate(mode, d.prior_rate, self.logged_runs, d.logged_qty)?;
                Some(PricedDropInput { rate, value })
            })
            .collect()
    }
}

/// Complete Boss & Encounter EV board payload (`GET /api/v1/{game}/leagues/{league}/encounters`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncountersBoard {
    /// League base currency slug (`"c"` for PoE 1, `"ex"` for PoE 2).
    pub base_unit: String,
    /// Divine Orb price in `base_unit`, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// Newest market quote timestamp across Exchange and poe.ninja (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    /// Live Boss & Invitation EV rows for this game (`PoE 1` & `PoE 2`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub bosses: Vec<BossEncounterRow>,
    /// Auto-filled Djinn Barya entry cost in base currency (`ex`, PoE 2 only), if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_barya_cost: Option<f64>,
    /// All 5 deterministic PoE 2 Trial of the Sekhemas Zarokh Unique Relics (empty on PoE 1).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub sekhemas: Vec<SekhemaRelicRow>,
    /// PoE 2 Trial of Chaos guaranteed 10th-room Fates and live `SoulCores` quotes (empty on PoE 1).
    #[serde(default)]
    pub chaos: TrialOfChaosSection,
}

/// Computes the empirical-Bayes blended drop rate from `prior_rate`, `logged_runs`, and `logged_qty`.
#[must_use]
pub fn blended_drop_rate(prior_rate: f64, logged_runs: u64, logged_qty: u64) -> f64 {
    let prior = if prior_rate.is_finite() && prior_rate > 0.0 {
        prior_rate
    } else {
        0.0
    };
    if logged_runs == 0 {
        return prior;
    }
    #[allow(clippy::cast_precision_loss)]
    let runs = logged_runs as f64;
    #[allow(clippy::cast_precision_loss)]
    let qty = logged_qty as f64;
    (qty + prior * BLEND_PRIOR_PSEUDO_RUNS) / (runs + BLEND_PRIOR_PSEUDO_RUNS)
}

/// Resolves the effective rate for one drop under `mode`.
///
/// Returns `None` under [`DropRateMode::Logged`] when `logged_runs == 0`.
#[must_use]
pub fn effective_drop_rate(
    mode: DropRateMode,
    prior_rate: f64,
    logged_runs: u64,
    logged_qty: u64,
) -> Option<f64> {
    match mode {
        DropRateMode::Priors => Some(prior_rate.max(0.0)),
        DropRateMode::Logged => {
            if logged_runs == 0 {
                None
            } else {
                #[allow(clippy::cast_precision_loss)]
                Some((logged_qty as f64) / (logged_runs as f64))
            }
        }
        DropRateMode::Blended => Some(blended_drop_rate(prior_rate, logged_runs, logged_qty)),
    }
}

/// Computes EV, ROI, payout standard deviation, multi-run losing-streak probabilities,
/// and median break-even run count for `drops` against `entry_cost`.
#[must_use]
pub fn compute_boss_ev_metrics(
    entry_cost: f64,
    prompt_mode: DropPromptMode,
    drops: &[PricedDropInput],
) -> Option<BossEvMetrics> {
    if !entry_cost.is_finite() || entry_cost < 0.0 {
        return None;
    }

    let clean: Vec<PricedDropInput> = drops
        .iter()
        .copied()
        .filter(|d| d.rate.is_finite() && d.rate > 0.0 && d.value.is_finite() && d.value > 0.0)
        .collect();

    let (gross_ev, variance) = match prompt_mode {
        DropPromptMode::SinglePick => {
            let total_p: f64 = clean.iter().map(|d| d.rate).sum();
            let scale = if total_p > 1.0 { 1.0 / total_p } else { 1.0 };
            let mean: f64 = clean.iter().map(|d| (d.rate * scale) * d.value).sum();
            let second_moment: f64 = clean
                .iter()
                .map(|d| (d.rate * scale) * d.value * d.value)
                .sum();
            (mean, (second_moment - mean * mean).max(0.0))
        }
        DropPromptMode::MultiToggle | DropPromptMode::Unknown => {
            let mean: f64 = clean.iter().map(|d| d.rate * d.value).sum();
            let var: f64 = clean
                .iter()
                .map(|d| {
                    // Split stacked rates `r > 1` into `floor(r)` guaranteed copies (zero variance)
                    // plus a Bernoulli remainder `rem = r - floor(r)`.
                    let rem = (d.rate - d.rate.floor()).clamp(0.0, 1.0);
                    rem * (1.0 - rem) * d.value * d.value
                })
                .sum();
            (mean, var.max(0.0))
        }
    };

    let net_profit = gross_ev - entry_cost;
    let roi = if entry_cost > 0.0 {
        net_profit / entry_cost
    } else {
        0.0
    };
    let std_dev = variance.sqrt();

    let pmf = build_single_run_pmf(prompt_mode, &clean);
    let loss_prob_10 = losing_streak_prob_from_pmf(&pmf, entry_cost, DEFAULT_STREAK_HORIZON_SHORT);
    let loss_prob_25 = losing_streak_prob_from_pmf(&pmf, entry_cost, DEFAULT_STREAK_HORIZON_MEDIUM);
    let loss_prob_50 = losing_streak_prob_from_pmf(&pmf, entry_cost, DEFAULT_STREAK_HORIZON_LONG);
    let breakeven_runs = if net_profit > 1.0e-9 {
        find_median_breakeven_runs(&pmf, entry_cost)
    } else if entry_cost == 0.0 && gross_ev > 0.0 {
        Some(1)
    } else {
        None
    };

    Some(BossEvMetrics {
        entry_cost,
        gross_ev,
        net_profit,
        roi,
        std_dev,
        loss_prob_10,
        loss_prob_25,
        loss_prob_50,
        breakeven_runs,
    })
}

/// Computes the probability (`0.0..=1.0`) of finishing net negative (`total payout < n * entry_cost`)
/// over an arbitrary `n` runs (`1..=500`), suitable for live desktop horizon controls.
#[must_use]
pub fn losing_streak_probability(
    entry_cost: f64,
    prompt_mode: DropPromptMode,
    drops: &[PricedDropInput],
    runs: u32,
) -> f64 {
    if !entry_cost.is_finite() || entry_cost <= 0.0 || runs == 0 {
        return 0.0;
    }
    let clean: Vec<PricedDropInput> = drops
        .iter()
        .copied()
        .filter(|d| d.rate.is_finite() && d.rate > 0.0 && d.value.is_finite() && d.value > 0.0)
        .collect();
    let pmf = build_single_run_pmf(prompt_mode, &clean);
    losing_streak_prob_from_pmf(&pmf, entry_cost, runs.min(MAX_BREAKEVEN_RUNS))
}

/// Discrete probability mass function of a single boss run's gross payout.
struct SingleRunPmf {
    /// Pair of `(payout_value, probability)` sorted by payout ascending.
    outcomes: Vec<(f64, f64)>,
}

fn build_single_run_pmf(prompt_mode: DropPromptMode, drops: &[PricedDropInput]) -> SingleRunPmf {
    if drops.is_empty() {
        return SingleRunPmf {
            outcomes: vec![(0.0, 1.0)],
        };
    }

    match prompt_mode {
        DropPromptMode::SinglePick => {
            let total_p: f64 = drops.iter().map(|d| d.rate).sum();
            let scale = if total_p > 1.0 { 1.0 / total_p } else { 1.0 };
            let mut outcomes = Vec::with_capacity(drops.len() + 1);
            let mut used_p = 0.0;
            for d in drops {
                let p = (d.rate * scale).clamp(0.0, 1.0);
                if p > 0.0 {
                    outcomes.push((d.value, p));
                    used_p += p;
                }
            }
            let miss = (1.0 - used_p).max(0.0);
            if miss > 1.0e-12 {
                outcomes.push((0.0, miss));
            }
            outcomes.sort_by(|a, b| a.0.total_cmp(&b.0));
            SingleRunPmf { outcomes }
        }
        DropPromptMode::MultiToggle | DropPromptMode::Unknown => {
            // Exact convolution over independent drops: split `r > 1` into deterministic
            // `floor(r)` guaranteed copies plus a Bernoulli remainder `r - floor(r)`.
            let mut guaranteed_base = 0.0_f64;
            let mut dist = vec![(0.0_f64, 1.0_f64)];
            for d in drops {
                let whole = d.rate.floor();
                if whole > 0.0 {
                    guaranteed_base += whole * d.value;
                }
                let p = (d.rate - whole).clamp(0.0, 1.0);
                if p <= 1.0e-12 {
                    continue;
                }
                let q = 1.0 - p;
                let mut next = Vec::with_capacity(dist.len() * 2);
                for &(val, prob) in &dist {
                    if q > 1.0e-12 {
                        next.push((val, prob * q));
                    }
                    next.push((val + d.value, prob * p));
                }
                dist = compress_outcomes(next, PMF_BUCKETS);
            }
            if guaranteed_base > 0.0 {
                for (val, _) in &mut dist {
                    *val += guaranteed_base;
                }
            }
            SingleRunPmf { outcomes: dist }
        }
    }
}

fn compress_outcomes(mut items: Vec<(f64, f64)>, max_bins: usize) -> Vec<(f64, f64)> {
    items.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Merge exact-value duplicates first so skewed distributions only compress when truly needed.
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(items.len());
    for (v, p) in items {
        if p <= 0.0 {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && (last.0 - v).abs() <= 1.0e-9
        {
            last.1 += p;
        } else {
            merged.push((v, p));
        }
    }
    if merged.len() <= max_bins || max_bins == 0 {
        return merged;
    }

    // Rank-preserving adjacent chunk compression: group consecutive sorted outcomes into
    // `max_bins` equal-cardinality buckets (weighted mean per bucket). Unlike uniform
    // `[min_v, max_v]` binning, a rare 1000x jackpot tail never collapses hundreds of low-value
    // outcomes into a single coarse bin across the break-even threshold.
    let len = merged.len();
    let mut out = Vec::with_capacity(max_bins);
    for b in 0..max_bins {
        let start = b * len / max_bins;
        let end = (b + 1) * len / max_bins;
        if start >= end {
            continue;
        }
        let mut w = 0.0_f64;
        let mut wv = 0.0_f64;
        for &(v, p) in &merged[start..end] {
            w += p;
            wv += v * p;
        }
        if w > 1.0e-15 {
            out.push((wv / w, w));
        }
    }
    out
}

fn convolve_compressed(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut raw = Vec::with_capacity(a.len() * b.len());
    for &(va, pa) in a {
        for &(vb, pb) in b {
            let p = pa * pb;
            if p > 1.0e-15 {
                raw.push((va + vb, p));
            }
        }
    }
    compress_outcomes(raw, PMF_BUCKETS)
}

fn pow_pmf(base: &[(f64, f64)], mut exp: u32) -> Vec<(f64, f64)> {
    let mut result = vec![(0.0_f64, 1.0_f64)];
    let mut cur = base.to_vec();
    while exp > 0 {
        if exp & 1 == 1 {
            result = convolve_compressed(&result, &cur);
        }
        exp >>= 1;
        if exp > 0 {
            cur = convolve_compressed(&cur, &cur);
        }
    }
    result
}

fn losing_streak_prob_from_pmf(pmf: &SingleRunPmf, entry_cost: f64, runs: u32) -> f64 {
    if entry_cost <= 0.0 || runs == 0 {
        return 0.0;
    }
    let dist = pow_pmf(&pmf.outcomes, runs);
    let threshold = entry_cost * f64::from(runs) - 1.0e-9;
    let loss_p: f64 = dist
        .iter()
        .filter(|&&(val, _)| val < threshold)
        .map(|&(_, p)| p)
        .sum();
    loss_p.clamp(0.0, 1.0)
}

fn find_median_breakeven_runs(pmf: &SingleRunPmf, entry_cost: f64) -> Option<u32> {
    if entry_cost <= 0.0 {
        return Some(1);
    }
    // Check 1..=32 linearly for snappy exact low-N answers, then binary-search up to MAX_BREAKEVEN_RUNS.
    for n in 1..=32 {
        if losing_streak_prob_from_pmf(pmf, entry_cost, n) <= 0.50 {
            return Some(n);
        }
    }
    if losing_streak_prob_from_pmf(pmf, entry_cost, MAX_BREAKEVEN_RUNS) > 0.50 {
        return None;
    }
    let mut lo = 33_u32;
    let mut hi = MAX_BREAKEVEN_RUNS;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if losing_streak_prob_from_pmf(pmf, entry_cost, mid) <= 0.50 {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Some(lo)
}

/// Match returned when a `Client.txt` / `LatestClient.txt` zone corresponds to a tracked boss arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BossZoneDetection {
    /// Primary inferred encounter slug.
    pub primary_encounter_id: &'static str,
    /// Alternate encounter slugs sharing the same arena (for example Shaper vs. Uber Elder
    /// inside `The Shaper's Realm`), surfaced as a 1-click variant pill on the HUD card.
    pub alternate_encounter_ids: &'static [&'static str],
}

/// Matches a `Client.txt` / `LatestClient.txt` internal area ID, localized area name,
/// or PoE 2 scene name against tracked pinnacle & Uber boss arenas.
///
/// Pure and deterministic so desktop watchers and tests share one exact classifier.
#[must_use]
pub fn detect_boss_zone(
    game: Game,
    area_id_or_name: &str,
    area_level: Option<u8>,
) -> Option<BossZoneDetection> {
    let lower = area_id_or_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }

    match game {
        Game::Poe1 => detect_poe1_boss_zone(&lower, area_level),
        Game::Poe2 => detect_poe2_boss_zone(&lower, area_level),
    }
}

const fn single_boss(primary_encounter_id: &'static str) -> BossZoneDetection {
    BossZoneDetection {
        primary_encounter_id,
        alternate_encounter_ids: &[],
    }
}

fn detect_poe1_boss_zone(lower: &str, area_level: Option<u8>) -> Option<BossZoneDetection> {
    let is_uber = area_level.is_some_and(|lvl| lvl >= 85);

    // The Shaper's Realm hosts both Shaper and Uber Elder (level 84 normal, level 85 Uber).
    if lower == "mapworldsshapersrealm"
        || lower == "the shaper's realm"
        || lower.contains("shapersrealm")
    {
        return if is_uber {
            Some(BossZoneDetection {
                primary_encounter_id: "poe1-uber-shaper",
                alternate_encounter_ids: &["poe1-uber-uber-elder"],
            })
        } else {
            Some(BossZoneDetection {
                primary_encounter_id: "poe1-shaper",
                alternate_encounter_ids: &["poe1-uber-elder"],
            })
        };
    }

    if lower == "mapworldselderarena" || lower == "absence of value and meaning" {
        return Some(single_boss("poe1-elder"));
    }

    if matches!(
        lower,
        "atlasexilesboss5" | "eye of the storm" | "the eye of the storm"
    ) {
        return Some(single_boss(if is_uber {
            "poe1-uber-sirus"
        } else {
            "poe1-sirus"
        }));
    }

    if matches!(
        lower,
        "absence of mercy and empathy"
            | "the absence of mercy and empathy"
            | "mavenhub"
            | "mapworldsmaven"
            | "atlas_maven_boss"
    ) {
        return Some(single_boss(if is_uber {
            "poe1-uber-maven"
        } else {
            "poe1-maven"
        }));
    }

    if matches!(
        lower,
        "absence of patience and wisdom"
            | "the absence of patience and wisdom"
            | "mapworldsprimordialboss3"
            | "mapworldsprimordialboss4"
    ) || lower.starts_with("searingexarch")
    {
        return Some(single_boss(if is_uber {
            "poe1-uber-exarch"
        } else {
            "poe1-exarch"
        }));
    }

    if matches!(
        lower,
        "absence of symmetry and harmony"
            | "the absence of symmetry and harmony"
            | "mapworldsprimordialboss1"
            | "mapworldsprimordialboss2"
    ) || lower.starts_with("eaterofworlds")
    {
        return Some(single_boss(if is_uber {
            "poe1-uber-eater"
        } else {
            "poe1-eater"
        }));
    }

    if matches!(
        lower,
        "cortex" | "the cortex" | "synthesis_mapboss" | "mapworldssynthesisboss"
    ) {
        return Some(single_boss(if is_uber {
            "poe1-uber-cortex"
        } else {
            "poe1-cortex"
        }));
    }

    None
}

struct Poe2BossZoneRule {
    encounter_id: &'static str,
    exact: &'static [&'static str],
    prefixes: &'static [&'static str],
    substrings: &'static [&'static str],
}

const POE2_BOSS_ZONE_RULES: &[Poe2BossZoneRule] = &[
    // The Arbiter of Ash: The Burning Monolith (`MapUberBoss_Monolith`).
    Poe2BossZoneRule {
        encounter_id: "poe2-arbiter",
        exact: &["the burning monolith", "burning monolith"],
        prefixes: &["mapuberboss_monolith"],
        substrings: &["monolith", "arbiter"],
    },
    // Endgame Atlas Citadels (`MapUberBoss_*Citadel*`) dropping Crisis Fragments.
    Poe2BossZoneRule {
        encounter_id: "poe2-stone-citadel",
        exact: &["stone citadel"],
        prefixes: &["mapuberboss_stonecitadel"],
        substrings: &[],
    },
    Poe2BossZoneRule {
        encounter_id: "poe2-copper-citadel",
        exact: &["copper citadel"],
        prefixes: &["mapuberboss_coppercitadel"],
        substrings: &[],
    },
    Poe2BossZoneRule {
        encounter_id: "poe2-iron-citadel",
        exact: &["iron citadel"],
        prefixes: &["mapuberboss_ironcitadel"],
        substrings: &[],
    },
    // Xesht, We That Are One: Twisted Domain (`BreachDomain_01`).
    Poe2BossZoneRule {
        encounter_id: "poe2-xesht",
        exact: &["twisted domain"],
        prefixes: &["breachdomain"],
        substrings: &["breachleagueboss", "breachboss", "xesht"],
    },
    // The King in the Mists: Crux of Nothingness (`RitualLeagueBoss`).
    Poe2BossZoneRule {
        encounter_id: "poe2-king-in-the-mists",
        exact: &["crux of nothingness", "the crux of nothingness"],
        prefixes: &["ritualleagueboss"],
        substrings: &["cruxofnothingness", "kinginthemists", "ritualboss"],
    },
    // Olroth, Origin of the Fall: Kalguuran Tomb (`ExpeditionLeagueBoss`) /
    // Obscure Island (`ExpeditionSubArea_OlrothBoss`).
    Poe2BossZoneRule {
        encounter_id: "poe2-olroth",
        exact: &[
            "obscure island",
            "kalguuran tomb",
            "ruins of kingsmarch",
            "mapuberboss_fallenstar",
        ],
        prefixes: &["expeditionleagueboss", "expeditionsubarea_olroth"],
        substrings: &["olroth", "expeditionboss"],
    },
    // Simulacrum: Delirium wave arena (`Delirium_Act1Town` / `Delirium_Act1Town_Quest`).
    Poe2BossZoneRule {
        encounter_id: "poe2-simulacrum",
        exact: &[],
        prefixes: &["delirium_act"],
        substrings: &["simulacrum"],
    },
    // The Trialmaster: The Tower of Ordeals (`MapWorldsUltimatumBossArena`).
    Poe2BossZoneRule {
        encounter_id: "poe2-trialmaster",
        exact: &["the tower of ordeals", "tower of ordeals"],
        prefixes: &["mapworldsultimatumboss"],
        substrings: &["ultimatumboss", "trialmaster"],
    },
    // Vessel of Kulemak: The Black Cathedral (`Abyss_Pinnacle`).
    // Exclude "The Well of Souls" - that is the non-boss Abyss unveiling hub.
    Poe2BossZoneRule {
        encounter_id: "poe2-kulemak",
        exact: &["the black cathedral", "black cathedral"],
        prefixes: &["abyss_pinnacle"],
        substrings: &[],
    },
    // Abyssal Depths (`Abyss_Depths1` etc.) - Abyssal Commander invitation farm.
    Poe2BossZoneRule {
        encounter_id: "poe2-abyssal-depths",
        exact: &["abyssal depths"],
        prefixes: &["abyss_depths"],
        substrings: &[],
    },
];

fn detect_poe2_boss_zone(lower: &str, _area_level: Option<u8>) -> Option<BossZoneDetection> {
    // Never treat hideout arenas (for example `HideoutArenaKulemak`) as combat boss zones.
    if lower.contains("hideout") {
        return None;
    }

    for rule in POE2_BOSS_ZONE_RULES {
        if rule.exact.contains(&lower)
            || rule.prefixes.iter().any(|p| lower.starts_with(p))
            || rule.substrings.iter().any(|s| lower.contains(s))
        {
            return Some(BossZoneDetection {
                primary_encounter_id: rule.encounter_id,
                alternate_encounter_ids: &[],
            });
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poe1_boss_detection_splits_normal_and_uber_by_area_level() {
        let normal = detect_boss_zone(Game::Poe1, "Absence of Patience and Wisdom", Some(84))
            .expect("normal exarch");
        assert_eq!(normal.primary_encounter_id, "poe1-exarch");
        assert_eq!(normal.alternate_encounter_ids, [] as [&str; 0]);

        let uber = detect_boss_zone(Game::Poe1, "MapWorldsPrimordialBoss3", Some(85))
            .expect("uber exarch");
        assert_eq!(uber.primary_encounter_id, "poe1-uber-exarch");

        let shaper =
            detect_boss_zone(Game::Poe1, "MapWorldsShapersRealm", Some(84)).expect("shaper realm");
        assert_eq!(shaper.primary_encounter_id, "poe1-shaper");
        assert_eq!(shaper.alternate_encounter_ids, &["poe1-uber-elder"]);

        let uber_shaper = detect_boss_zone(Game::Poe1, "The Shaper's Realm", Some(85))
            .expect("uber shaper realm");
        assert_eq!(uber_shaper.primary_encounter_id, "poe1-uber-shaper");
        assert_eq!(
            uber_shaper.alternate_encounter_ids,
            &["poe1-uber-uber-elder"]
        );
    }

    #[test]
    fn poe2_boss_detection_matches_area_ids_and_scene_names() {
        assert_eq!(
            detect_boss_zone(Game::Poe2, "MapUberBoss_Monolith", Some(82))
                .map(|m| m.primary_encounter_id),
            Some("poe2-arbiter")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "The Burning Monolith", None)
                .map(|m| m.primary_encounter_id),
            Some("poe2-arbiter")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "BreachDomain_01", Some(82))
                .map(|m| m.primary_encounter_id),
            Some("poe2-xesht")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "Crux of Nothingness", None)
                .map(|m| m.primary_encounter_id),
            Some("poe2-king-in-the-mists")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "RitualLeagueBoss", Some(80))
                .map(|m| m.primary_encounter_id),
            Some("poe2-king-in-the-mists")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "ExpeditionLeagueBoss", Some(80))
                .map(|m| m.primary_encounter_id),
            Some("poe2-olroth")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "ExpeditionSubArea_OlrothBoss", Some(80))
                .map(|m| m.primary_encounter_id),
            Some("poe2-olroth")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "MapUberBoss_FallenStar", Some(82))
                .map(|m| m.primary_encounter_id),
            Some("poe2-olroth")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "Simulacrum", Some(82)).map(|m| m.primary_encounter_id),
            Some("poe2-simulacrum")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "Delirium_Act1Town", Some(80))
                .map(|m| m.primary_encounter_id),
            Some("poe2-simulacrum")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "MapWorldsUltimatumBossArena", Some(80))
                .map(|m| m.primary_encounter_id),
            Some("poe2-trialmaster")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "MapUberBoss_StoneCitadel_Quest", Some(74))
                .map(|m| m.primary_encounter_id),
            Some("poe2-stone-citadel")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "MapUberBoss_CopperCitadel", Some(80))
                .map(|m| m.primary_encounter_id),
            Some("poe2-copper-citadel")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "MapUberBoss_IronCitadel_Quest", Some(79))
                .map(|m| m.primary_encounter_id),
            Some("poe2-iron-citadel")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "Abyss_Pinnacle", Some(79))
                .map(|m| m.primary_encounter_id),
            Some("poe2-kulemak")
        );
        assert_eq!(
            detect_boss_zone(Game::Poe2, "Abyss_Depths1", Some(80)).map(|m| m.primary_encounter_id),
            Some("poe2-abyssal-depths")
        );
        assert!(detect_boss_zone(Game::Poe2, "HideoutShoreline", None).is_none());
        assert!(detect_boss_zone(Game::Poe2, "HideoutArenaKulemak", Some(65)).is_none());
        assert!(detect_boss_zone(Game::Poe2, "The Well of Souls", None).is_none());
        assert!(detect_boss_zone(Game::Poe2, "G3_10", Some(75)).is_none());
        assert!(detect_boss_zone(Game::Poe2, "MapUniqueReactor_01", Some(74)).is_none());
        assert!(detect_boss_zone(Game::Poe1, "Strand Map", Some(83)).is_none());
        // The Maven's Crucible hosts all Maven invitations (10-boss, Formed, Feared, etc.),
        // so it must not auto-prompt as The Feared.
        assert!(detect_boss_zone(Game::Poe1, "The Maven's Crucible", Some(83)).is_none());
    }

    #[test]
    fn create_submission_validation_rejects_bad_inputs_and_normalizes() {
        let mut req = CreateDropSubmissionRequest {
            encounter_id: "  poe1-uber-eater ".to_owned(),
            drops: vec![DropSubmissionItem {
                item_name: " Nimis ".to_owned(),
                quantity: 1,
            }],
            instance_key: Some("  cid-123  ".to_owned()),
            area_level: Some(85),
            duration_secs: Some(42),
            entry_cost_override: Some(150.0),
            notes: Some("  clean kill ".to_owned()),
        };
        assert!(req.validate_and_normalize().is_ok());
        assert_eq!(req.encounter_id, "poe1-uber-eater");
        assert_eq!(req.drops[0].item_name, "Nimis");
        assert_eq!(req.instance_key.as_deref(), Some("cid-123"));
        assert_eq!(req.area_level, Some(85));
        assert_eq!(req.notes.as_deref(), Some("clean kill"));

        let mut dup = CreateDropSubmissionRequest {
            encounter_id: "poe1-uber-eater".to_owned(),
            drops: vec![
                DropSubmissionItem {
                    item_name: "Nimis".to_owned(),
                    quantity: 1,
                },
                DropSubmissionItem {
                    item_name: "nimis".to_owned(),
                    quantity: 1,
                },
            ],
            instance_key: None,
            area_level: None,
            duration_secs: None,
            entry_cost_override: None,
            notes: None,
        };
        assert!(dup.validate_and_normalize().is_err());

        let mut neg_cost = CreateDropSubmissionRequest {
            encounter_id: "poe1-uber-eater".to_owned(),
            drops: Vec::new(),
            instance_key: None,
            area_level: None,
            duration_secs: None,
            entry_cost_override: Some(-1.0),
            notes: None,
        };
        assert!(neg_cost.validate_and_normalize().is_err());

        let mut bad_lvl_zero = CreateDropSubmissionRequest {
            encounter_id: "poe2-arbiter".to_owned(),
            drops: Vec::new(),
            instance_key: None,
            area_level: Some(0),
            duration_secs: None,
            entry_cost_override: None,
            notes: None,
        };
        assert!(bad_lvl_zero.validate_and_normalize().is_err());

        let mut bad_lvl_high = CreateDropSubmissionRequest {
            encounter_id: "poe2-arbiter".to_owned(),
            drops: Vec::new(),
            instance_key: None,
            area_level: Some(101),
            duration_secs: None,
            entry_cost_override: None,
            notes: None,
        };
        assert!(bad_lvl_high.validate_and_normalize().is_err());
    }

    #[test]
    fn jackpot_single_pick_matches_exact_geometric_losing_streak() {
        // 2% chance of 100 div, 98% chance of 0, entry = 1.5 div -> EV = +0.5 div/run.
        // After 10 runs, P(0 hits) = 0.98^10 = 0.8170728.
        let drops = [PricedDropInput {
            rate: 0.02,
            value: 100.0,
        }];
        let m = compute_boss_ev_metrics(1.5, DropPromptMode::SinglePick, &drops)
            .expect("positive EV metrics");
        assert!((m.gross_ev - 2.0).abs() < 1.0e-9);
        assert!((m.net_profit - 0.5).abs() < 1.0e-9);
        assert!((m.loss_prob_10 - 0.98_f64.powi(10)).abs() < 1.0e-6);
        assert!((m.loss_prob_25 - 0.98_f64.powi(25)).abs() < 1.0e-6);
        // Median runs until >= 1 hit is ceil(ln(0.5)/ln(0.98)) = 35 runs!
        assert_eq!(m.breakeven_runs, Some(35));
    }

    #[test]
    fn negative_ev_encounter_has_no_breakeven_runs() {
        let drops = [PricedDropInput {
            rate: 0.20,
            value: 50.0,
        }];
        let m = compute_boss_ev_metrics(20.0, DropPromptMode::SinglePick, &drops)
            .expect("negative EV metrics");
        assert!(m.net_profit < 0.0);
        assert_eq!(m.breakeven_runs, None);
    }

    #[test]
    fn blended_rate_shrinks_smoothly_between_prior_and_logged() {
        assert!((blended_drop_rate(0.10, 0, 0) - 0.10).abs() < 1.0e-9);
        // 20 logged runs with 20% hit rate blends 50/50 with 10% prior -> 15%.
        assert!((blended_drop_rate(0.10, 20, 4) - 0.15).abs() < 1.0e-9);
        assert_eq!(effective_drop_rate(DropRateMode::Logged, 0.10, 0, 0), None);
        assert!(
            (effective_drop_rate(DropRateMode::Logged, 0.10, 20, 4).unwrap() - 0.20).abs() < 1.0e-9
        );
    }

    #[test]
    fn multi_toggle_handles_stacked_rates_above_one_consistently() {
        // 2.5x copies of a 10c drop (2 guaranteed + 50% chance of 3rd) vs 15c entry:
        // EV = 25c, Net = +10c, min payout per run = 20c > 15c -> 0% loss probability and 1-run breakeven!
        let drops = [PricedDropInput {
            rate: 2.5,
            value: 10.0,
        }];
        let m = compute_boss_ev_metrics(15.0, DropPromptMode::MultiToggle, &drops)
            .expect("positive stacked EV");
        assert!((m.gross_ev - 25.0).abs() < 1.0e-9);
        assert!((m.net_profit - 10.0).abs() < 1.0e-9);
        // Variance of Bernoulli(0.5) * 10 = 0.25 * 100 = 25 -> std_dev = 5.
        assert!((m.std_dev - 5.0).abs() < 1.0e-9);
        assert!(m.loss_prob_10 < 1.0e-9);
        assert_eq!(m.breakeven_runs, Some(1));
    }

    #[test]
    fn compress_outcomes_preserves_probability_mass_and_mean_above_bucket_cap() {
        let mut items = Vec::new();
        let n = 400_u32;
        let p = 1.0 / f64::from(n);
        for i in 0..n {
            items.push((f64::from(i) * 3.0, p));
        }
        let orig_mean: f64 = items.iter().map(|(v, prob)| v * prob).sum();
        let compressed = compress_outcomes(items, PMF_BUCKETS);
        assert!(compressed.len() <= PMF_BUCKETS);
        let mass: f64 = compressed.iter().map(|(_, prob)| prob).sum();
        let new_mean: f64 = compressed.iter().map(|(v, prob)| v * prob).sum();
        assert!((mass - 1.0).abs() < 1.0e-9);
        assert!((new_mean - orig_mean).abs() < 1.0e-6);
    }
}

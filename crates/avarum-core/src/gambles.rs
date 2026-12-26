//! Break-even hit-rate board wire DTOs and pure helpers for PoE 2 `Orb of Chance`
//! and PoE 1 `Tainted Mythic Orb` unique-base gambles.

use serde::{Deserialize, Serialize};

use crate::Game;

/// Minimum poe.ninja listing count before an outcome or orb quote is flagged `thin`.
pub const THIN_LISTINGS: i64 = 5;

/// Fallback RePoE metadata path for PoE 2 `Orb of Chance`.
pub const POE2_ORB_OF_CHANCE_PATH: &str = "Metadata/Items/Currency/CurrencyUpgradeRandomly";

/// Fallback RePoE metadata path for PoE 1 `Tainted Mythic Orb`.
pub const POE1_TAINTED_MYTHIC_PATH: &str =
    "Metadata/Items/Currency/CurrencyHellscapeUpgradetoUnique";

/// Which orb mechanic powers the break-even board for the active game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GambleOrbKind {
    /// PoE 2 `Orb of Chance` on a normal (white) base item.
    OrbOfChance,
    /// PoE 1 `Tainted Mythic Orb` on a corrupted rare base item.
    TaintedMythicOrb,
    /// Forward-compatibility fallback for gamble mechanics added by newer servers.
    #[serde(other)]
    Unknown,
}

impl GambleOrbKind {
    /// Returns the orb kind applicable to `game`.
    #[must_use]
    pub const fn for_game(game: Game) -> Self {
        match game {
            Game::Poe1 => Self::TaintedMythicOrb,
            Game::Poe2 => Self::OrbOfChance,
        }
    }

    /// Canonical English display name of the gamble currency.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::OrbOfChance => "Orb of Chance",
            Self::TaintedMythicOrb => "Tainted Mythic Orb",
            Self::Unknown => "Gamble Orb",
        }
    }

    /// Fallback RePoE metadata path if `base_items` has not yet been synced.
    #[must_use]
    pub const fn fallback_metadata_id(self) -> &'static str {
        match self {
            Self::OrbOfChance | Self::Unknown => POE2_ORB_OF_CHANCE_PATH,
            Self::TaintedMythicOrb => POE1_TAINTED_MYTHIC_PATH,
        }
    }
}

/// Live buy-side quote for the gamble orb (`Orb of Chance` or `Tainted Mythic Orb`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GambleOrbQuote {
    /// RePoE metadata path when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_id: Option<String>,
    /// Display name (e.g. `"Orb of Chance"` or `"Tainted Mythic Orb"`).
    pub name: String,
    /// Cached local icon filename served at `/icons/{file}`, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Per-orb buy price in league base currency (`c` in PoE 1, `ex` in PoE 2).
    pub unit_cost: f64,
    /// `true` when priced from a live Currency Exchange ask; `false` for poe.ninja fallback.
    #[serde(default)]
    pub from_exchange: bool,
    /// `true` when orb market liquidity or listing depth is thin.
    #[serde(default)]
    pub thin: bool,
    /// Optional Currency Exchange market ID (`cx_markets.id`) for jump-to-Exchange navigation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// Estimated Currency Exchange gold fee per orb, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<u64>,
}

/// One priced chanceable unique outcome belonging to a base item's pool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GambleOutcome {
    /// Unique display name (e.g. `"Headhunter"`).
    pub unique_name: String,
    /// poe.ninja `detailsId` slug.
    pub details_id: String,
    /// Live immediate-sale floor price in league base currency.
    pub price: f64,
    /// `true` when `price` comes from a corrupted listing (PoE 1 Tainted Mythic).
    #[serde(default)]
    pub price_is_corrupted: bool,
    /// poe.ninja listing count, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// `true` when `listings < 5` or missing.
    #[serde(default)]
    pub thin: bool,
    /// Exact break-even hit rate (`1 in N` attempts) at `base_cost = 0`: `price / orb_cost`.
    pub break_even_attempts: f64,
}

/// One chanceable base item row summarizing its top chase target and full chanceable pool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GambleBaseRow {
    /// Normalized lowercase base key (stable row identifier).
    pub base_key: String,
    /// Human-readable base type name (e.g. `"Heavy Belt"`).
    pub base_type: String,
    /// Resolved item class label (e.g. `"Belts"`, `"Amulets"`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_class: Option<String>,
    /// Cached local icon filename for the base item served at `/icons/{file}`, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Highest-value priced chanceable unique on this base.
    pub top_unique_name: String,
    /// Live immediate-sale price of `top_unique_name` in league base currency.
    pub top_price: f64,
    /// `true` when `top_price` comes from a corrupted listing.
    #[serde(default)]
    pub top_price_is_corrupted: bool,
    /// poe.ninja listing count for `top_unique_name`, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_listings: Option<i64>,
    /// Break-even hit rate (`1 in N`) for `top_unique_name` at `base_cost = 0`.
    pub top_break_even_attempts: f64,
    /// Lowest break-even hit rate (`1 in N`) among priced chanceable uniques on this base.
    pub min_break_even_attempts: f64,
    /// Total chanceable PoB uniques sharing this base (including unpriced ones).
    pub pool_size: usize,
    /// Number of priced chanceable uniques on this base.
    pub priced_pool_size: usize,
    /// Chanceable PoB uniques on this base currently missing a live price.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_uniques: Vec<String>,
    /// All priced chanceable uniques on this base, sorted highest `price` first.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub outcomes: Vec<GambleOutcome>,
    /// `true` when the top target unique or the gamble orb itself is thin.
    #[serde(default)]
    pub thin: bool,
}

/// Complete odds-free break-even gamble board for one league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GamblesBoard {
    /// Game this board belongs to.
    pub game: Game,
    /// Gamble orb mechanic (`OrbOfChance` in PoE 2, `TaintedMythicOrb` in PoE 1).
    pub orb_kind: GambleOrbKind,
    /// League base currency slug (`"c"` for PoE 1, `"ex"` for PoE 2).
    pub base_unit: String,
    /// Divine Orb price in `base_unit`, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// Newest timestamp across exchange and unique price sources (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    /// Live buy quote for the gamble orb, or `None` if unpriced in this league.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orb: Option<GambleOrbQuote>,
    /// Ranked chanceable base rows (solid first, highest break-even `1 in N` first).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<GambleBaseRow>,
}

/// Computes exact break-even hit rate (`1 in N` attempts) for a target unique price,
/// live orb cost, and optional base-item cost (`>= 0`).
#[must_use]
pub fn break_even_attempts(target_price: f64, orb_cost: f64, base_cost: f64) -> Option<f64> {
    if !target_price.is_finite()
        || target_price <= 0.0
        || !orb_cost.is_finite()
        || orb_cost <= 0.0
        || !base_cost.is_finite()
        || base_cost < 0.0
    {
        return None;
    }
    let attempt_cost = orb_cost + base_cost;
    (attempt_cost.is_finite() && attempt_cost > 0.0).then_some(target_price / attempt_cost)
}

/// Computes implied `(ev_per_attempt, roi_ratio)` for a user-supplied local hit-rate
/// assumption (`assumed_one_in >= 1.0`, representing a `1 in X` hit chance).
#[must_use]
pub fn implied_ev_and_roi(
    target_price: f64,
    orb_cost: f64,
    base_cost: f64,
    assumed_one_in: f64,
) -> Option<(f64, f64)> {
    if !target_price.is_finite()
        || target_price <= 0.0
        || !orb_cost.is_finite()
        || orb_cost <= 0.0
        || !base_cost.is_finite()
        || base_cost < 0.0
        || !assumed_one_in.is_finite()
        || assumed_one_in < 1.0
    {
        return None;
    }
    let attempt_cost = orb_cost + base_cost;
    if !attempt_cost.is_finite() || attempt_cost <= 0.0 {
        return None;
    }
    let expected_return = target_price / assumed_one_in;
    let ev = expected_return - attempt_cost;
    let roi = ev / attempt_cost;
    (ev.is_finite() && roi.is_finite()).then_some((ev, roi))
}

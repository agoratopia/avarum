//! PoE 2 Expedition Remnant / Runeshape recipes valuation board wire DTOs.

use serde::{Deserialize, Serialize};

/// Immediate-liquidation valuation state for one Remnant recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemnantRecipeValuation {
    /// Concrete item priced against the league's live market index.
    Priced {
        /// Matched `PriceIndexEntry::lookup_key`.
        entry_key: String,
        /// Optional cached local icon filename served at `/icons/{file}`.
        icon_file: Option<String>,
        /// Per-unit immediate liquidation value in league base currency (`ex`).
        unit_base: f64,
        /// Total immediate liquidation value (`unit_base * reward_count`) in base currency (`ex`).
        total_base: f64,
        /// Total value converted to Divine Orbs when `divine_rate` is known.
        total_divine: Option<f64>,
        /// `true` when `unit_base` comes from a live Currency Exchange instant sell bid.
        #[serde(default)]
        from_exchange_bid: bool,
        /// `true` when listings `< 5` or 24h turnover `< 1 div`.
        #[serde(default)]
        thin: bool,
        /// `true` when the underlying market quote is stale.
        #[serde(default)]
        stale: bool,
        /// Optional poe.ninja listing count.
        listings: Option<i64>,
        /// Optional 24h volume / turnover in Divine Orbs.
        volume_24h: Option<f64>,
    },
    /// Unweighted random reward category or currently unpriced item (never fabricated EV).
    UnpricedPool {
        /// Whether this recipe is inherently a random pool (`true`) or simply lacks a live quote (`false`).
        #[serde(default)]
        is_random_pool: bool,
    },
}

/// One ranked PoE 2 Remnant / Runeshape recipe row returned by `/api/v1/poe2/leagues/{league}/remnants`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemnantRecipeRow {
    /// Stable `Expedition2Recipes.csv` row ID.
    pub recipe_id: String,
    /// Category label (`Currency`, `Runes`, `Gems`, `Alloys`, `Uniques`).
    pub category: String,
    /// Number of rune slots required (`2..=10`).
    pub rune_count: u8,
    /// Ordered rune names required to inscribe the recipe.
    #[serde(default)]
    pub runes: Vec<String>,
    /// Minimum area level requirement.
    pub min_level: u8,
    /// Maximum area level requirement.
    pub max_level: u8,
    /// Clean English reward label (includes `(Level N)` suffix when `reward_gem_level > 0`).
    pub reward_name: String,
    /// Stack size granted by the recipe (`>= 1`).
    pub reward_count: u32,
    /// Explicit gem level (`0` when unspecified).
    pub reward_gem_level: u8,
    /// Immediate liquidation valuation or explicit unpriced pool marker.
    pub valuation: RemnantRecipeValuation,
}

/// Complete PoE 2 Remnant Recipes board payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemnantsBoard {
    /// League base currency slug (`"ex"` for PoE 2).
    pub base_unit: String,
    /// Divine Orb price in `base_unit`, if known.
    pub divine_rate: Option<f64>,
    /// Newest market quote timestamp across Exchange and poe.ninja (Unix seconds).
    pub market_updated_at: Option<i64>,
    /// Newest recipe catalog sync timestamp (Unix seconds).
    pub catalog_updated_at: Option<i64>,
    /// Distinct categories present on the board in canonical order.
    #[serde(default)]
    pub categories: Vec<String>,
    /// Distinct rune names referenced across recipes, sorted alphabetically.
    #[serde(default)]
    pub runes: Vec<String>,
    /// All recipes sorted liquid first (highest total value), then thin, then unpriced pools.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub recipes: Vec<RemnantRecipeRow>,
}

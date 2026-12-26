//! PoE 2 Distilled / Liquid Emotion Waystone instilling and Amulet Anoint wire DTOs.

use serde::{Deserialize, Serialize};

/// One Liquid Emotion Waystone instilling cost & efficiency row (1-layer basis;
/// 3-layer Waystone cost and stats scale linearly by `3x`, leaving `/ex` ratios invariant).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaystoneEmotionRow {
    /// 1-based ladder tier (`1..=10`).
    pub tier: u8,
    /// RePoE metadata path.
    pub metadata_id: String,
    /// Display name (e.g. `"Liquid Greed"` / `"Distilled Greed"`).
    pub name: String,
    /// Short emotion name (e.g. `"Greed"`).
    pub short_name: String,
    /// Optional cached icon filename served at `/icons/{file}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Delirium percentage added per single emotion layer.
    pub delirium_pct: u8,
    /// Single-layer Waystone modifier description.
    pub mod_label: String,
    /// Primary stat category label.
    pub stat_label: String,
    /// Primary stat magnitude per single layer, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat_per_layer: Option<f64>,
    /// Primary stat unit (`"%"` or `"mod"`).
    pub stat_unit: String,
    /// Direct Exchange instant-buy price in Exalted Orbs, if directly quoted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_buy_ex: Option<f64>,
    /// Cheapest acquisition cost in Exalted Orbs (direct buy or 3-to-1 reforge chain).
    pub best_buy_ex: f64,
    /// Number of 3-to-1 Reforging Bench upgrade steps (`0` when direct buy is optimal).
    pub reforge_steps: u8,
    /// Starting tier to purchase when `reforge_steps > 0`.
    pub source_tier: u8,
    /// Display name of the emotion to purchase on the Exchange.
    pub source_name: String,
    /// Quantity of `source_name` needed per 1 target emotion (`3^reforge_steps`).
    pub source_qty: u32,
    /// Exalted Orbs saved per 1 emotion vs. direct buy (`0.0` when direct buy is optimal or unquoted).
    pub savings_ex: f64,
    /// Fractional savings vs. direct buy (`0.0..1.0`).
    pub savings_pct: f64,
    /// Primary stat gained per Exalted Orb spent (`stat_per_layer / best_buy_ex`), if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat_per_ex: Option<f64>,
    /// Delirium percentage gained per Exalted Orb spent (`delirium_pct / best_buy_ex`).
    pub delirium_per_ex: f64,
    /// Direct Exchange market ID for this emotion, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_market_id: Option<i64>,
    /// Exchange market ID for the optimal source emotion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_market_id: Option<i64>,
    /// `true` when the optimal acquisition quote is thin.
    #[serde(default)]
    pub thin: bool,
}

/// One of the 3 emotions required for a PoE 2 Amulet Anoint recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnointEmotionLeg {
    /// 1-based ladder tier (`1..=10`, or `0` if outside the 10-tier ladder).
    pub tier: u8,
    /// RePoE metadata path.
    pub metadata_id: String,
    /// Display name.
    pub name: String,
    /// Short emotion name.
    pub short_name: String,
    /// Optional cached icon filename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Direct Exchange instant-buy price in Exalted Orbs, if directly quoted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_buy_ex: Option<f64>,
    /// Cheapest acquisition cost in Exalted Orbs.
    pub best_buy_ex: f64,
    /// Number of 3-to-1 reforge steps (`0` when direct buy is optimal).
    pub reforge_steps: u8,
    /// Display name of the emotion to buy on Exchange.
    pub source_name: String,
    /// Quantity of `source_name` to buy (`3^reforge_steps`).
    pub source_qty: u32,
    /// Exchange market ID for the optimal acquisition emotion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// `true` when the optimal acquisition quote is thin.
    #[serde(default)]
    pub thin: bool,
}

/// One priced PoE 2 Amulet Anoint notable passive row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnointCostRow {
    /// Stable recipe key from `anoint_recipes`.
    pub recipe_key: String,
    /// Internal passive skill ID.
    pub passive_id: String,
    /// Notable passive display name.
    pub passive_name: String,
    /// `true` when exclusive to amulet anointing.
    #[serde(default)]
    pub is_anointment_only: bool,
    /// Ordered 3 emotions required to anoint this passive.
    pub legs: [AnointEmotionLeg; 3],
    /// Sum of direct Exchange prices for all 3 emotions (`None` if any leg lacks a direct quote).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_cost_ex: Option<f64>,
    /// Total cheapest acquisition cost in Exalted Orbs (direct buy + 3-to-1 reforge DP).
    pub best_cost_ex: f64,
    /// Exalted Orbs saved vs. direct Exchange purchase (`0.0` when direct buy is cheapest or unquoted).
    pub savings_ex: f64,
    /// Fractional savings vs. direct Exchange purchase (`0.0..1.0`).
    pub savings_pct: f64,
    /// `true` when at least one emotion leg is cheaper via 3-to-1 reforging.
    #[serde(default)]
    pub uses_reforge: bool,
    /// `true` when any leg's optimal acquisition quote is thin.
    #[serde(default)]
    pub thin: bool,
}

/// Complete PoE 2 Waystone Instilling & Amulet Anoint section attached to [`crate::conversions::ReforgeBoard`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstillAnointSection {
    /// Priced Liquid Emotions (`1..=10`) with Waystone stat efficiency & direct vs. reforge costs.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub waystone_emotions: Vec<WaystoneEmotionRow>,
    /// Priced PoE 2 Amulet Anoint passive recipes sorted cheapest-first (liquid before thin).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub anoints: Vec<AnointCostRow>,
    /// Total ingested Amulet Anoint recipes in SQLite before pricing filter.
    #[serde(default)]
    pub total_recipes: usize,
}

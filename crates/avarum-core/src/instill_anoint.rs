//! PoE 2 Distilled / Liquid Emotion Amulet Anoint wire DTOs.

use serde::{Deserialize, Serialize};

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

/// PoE 2 Amulet Anoint section attached to [`crate::conversions::ReforgeBoard`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstillAnointSection {
    /// Priced PoE 2 Amulet Anoint passive recipes sorted cheapest-first (liquid before thin).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub anoints: Vec<AnointCostRow>,
    /// Total ingested Amulet Anoint recipes in SQLite before pricing filter.
    #[serde(default)]
    pub total_recipes: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_legacy_payload_ignoring_waystone_emotions() {
        let json = r#"{
            "waystone_emotions": [
                {
                    "tier": 1,
                    "metadata_id": "Metadata/Items/Currency/DistilledEmotion1",
                    "name": "Liquid Ire",
                    "short_name": "Ire",
                    "delirium_pct": 7,
                    "mod_label": "+20% Magic Monsters",
                    "stat_label": "Magic Monsters",
                    "stat_per_layer": 20.0,
                    "stat_unit": "%",
                    "best_buy_ex": 2.0,
                    "reforge_steps": 0,
                    "source_tier": 1,
                    "source_name": "Liquid Ire",
                    "source_qty": 1,
                    "savings_ex": 0.0,
                    "savings_pct": 0.0,
                    "delirium_per_ex": 3.5
                }
            ],
            "anoints": [
                {
                    "recipe_key": "r0",
                    "passive_id": "p0",
                    "passive_name": "Wild Storm",
                    "is_anointment_only": true,
                    "legs": [
                        {
                            "tier": 1,
                            "metadata_id": "Metadata/Items/Currency/DistilledEmotion1",
                            "name": "Liquid Ire",
                            "short_name": "Ire",
                            "best_buy_ex": 2.0,
                            "reforge_steps": 0,
                            "source_name": "Liquid Ire",
                            "source_qty": 1
                        },
                        {
                            "tier": 1,
                            "metadata_id": "Metadata/Items/Currency/DistilledEmotion1",
                            "name": "Liquid Ire",
                            "short_name": "Ire",
                            "best_buy_ex": 2.0,
                            "reforge_steps": 0,
                            "source_name": "Liquid Ire",
                            "source_qty": 1
                        },
                        {
                            "tier": 2,
                            "metadata_id": "Metadata/Items/Currency/DistilledEmotion2",
                            "name": "Liquid Guilt",
                            "short_name": "Guilt",
                            "direct_buy_ex": 8.0,
                            "best_buy_ex": 6.0,
                            "reforge_steps": 1,
                            "source_name": "Liquid Ire",
                            "source_qty": 3
                        }
                    ],
                    "direct_cost_ex": 12.0,
                    "best_cost_ex": 10.0,
                    "savings_ex": 2.0,
                    "savings_pct": 0.1666667,
                    "uses_reforge": true,
                    "thin": false
                }
            ],
            "total_recipes": 1
        }"#;

        let parsed: InstillAnointSection =
            serde_json::from_str(json).expect("legacy payload with waystone_emotions decodes");
        assert_eq!(parsed.total_recipes, 1);
        assert_eq!(parsed.anoints.len(), 1);
        assert_eq!(parsed.anoints[0].passive_name, "Wild Storm");
        assert!((parsed.anoints[0].best_cost_ex - 10.0).abs() < 1.0e-6);

        let serialized = serde_json::to_string(&parsed).expect("serialize");
        assert!(!serialized.contains("waystone_emotions"));
        let round_trip: InstillAnointSection =
            serde_json::from_str(&serialized).expect("payload without waystone_emotions decodes");
        assert_eq!(round_trip, parsed);
    }
}

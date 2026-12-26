//! PoE 2 Verisium Anvil Runeforging / Runemastered unique upgrade board wire DTOs.

use serde::{Deserialize, Serialize};

/// RePoE metadata path for `Exceptional Verisium`.
pub const EXCEPTIONAL_VERISIUM_PATH: &str = "Metadata/Items/Currency/CurrencyVerisiumMetal2";

/// Minimum poe.ninja listing count for fallback material quotes before a material is flagged `thin`.
pub const THIN_LISTINGS: i64 = 5;

/// Minimum poe.ninja listing count on the input unique before a row is flagged `thin`.
pub const THIN_BASE_LISTINGS: i64 = 10;

/// Minimum poe.ninja listing count on the upgraded output unique before a row is flagged `thin`.
pub const THIN_OUTPUT_LISTINGS: i64 = 20;

/// Minimum ratio (`output_listings / base_listings`) required to treat a unique upgrade
/// spread as liquid rather than selection-biased toward a tiny upgraded subset.
pub const MIN_OUTPUT_LISTING_SHARE: f64 = 0.02;

/// Upgrade tier produced by a Verisium Anvil unique craft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuneforgingTier {
    /// Standard Runeforged unique base upgrade.
    Runeforged,
    /// Top-tier Runemastered unique base upgrade.
    Runemastered,
    /// Forward-compatibility fallback for upgrade tiers added by newer servers.
    #[serde(other)]
    Unknown,
}

impl RuneforgingTier {
    /// Concise display label for badges and filters.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Runeforged => "Runeforged",
            Self::Runemastered => "Runemastered",
            Self::Unknown => "Other",
        }
    }
}

/// Priced crafting material leg consumed by one Verisium Anvil unique upgrade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneforgingMaterialPrice {
    /// RePoE / `BaseItemTypes.csv` metadata path.
    pub metadata_id: String,
    /// English display name (e.g. `"Verisium"`, `"Uhtred's Crest of the Chalice"`).
    pub name: String,
    /// Quantity consumed per craft (`>= 1`).
    pub qty: u32,
    /// Per-unit buy price in league base currency (`ex`).
    pub unit_cost: f64,
    /// Total material cost (`unit_cost * qty`) in base currency (`ex`).
    pub total_cost: f64,
    /// `true` when priced from a live Currency Exchange instant buy ask; `false` for poe.ninja fallback.
    #[serde(default)]
    pub from_exchange: bool,
    /// `true` when the underlying market quote or listing count is thin.
    #[serde(default)]
    pub thin: bool,
    /// Optional Currency Exchange market ID (`cx_markets.id`) for jump-to-Exchange navigation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// Estimated Currency Exchange gold fee for buying `qty` units, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<u64>,
}

/// Compact summary of a key Verisium Anvil crafting material shown in the board strip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneforgingMaterialSummary {
    /// RePoE metadata path.
    pub metadata_id: String,
    /// Display name.
    pub name: String,
    /// Per-unit buy price in base currency (`ex`).
    pub unit_cost: f64,
    /// `true` when priced from live Currency Exchange.
    #[serde(default)]
    pub from_exchange: bool,
    /// `true` when the material market is thin.
    #[serde(default)]
    pub thin: bool,
}

/// One priced PoE 2 Verisium Anvil unique upgrade row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneforgingRow {
    /// Stable deduplication key from `verisium_unique_crafts`.
    pub craft_key: String,
    /// Input unique display name.
    pub unique_name: String,
    /// Output unique display name (usually identical to `unique_name`).
    pub target_unique_name: String,
    /// Input base item name (e.g. `"Silk Robe"` or `"Runeforged Garment"`).
    pub orig_base_name: String,
    /// Output base item name (e.g. `"Runemastered Silk Robe"`).
    pub new_base_name: String,
    /// Source poe.ninja overview type (e.g. `"UniqueArmours"`, `"UniqueWeapons"`).
    pub overview_type: String,
    /// Upgrade tier (`Runeforged` vs `Runemastered`).
    pub tier: RuneforgingTier,
    /// Shared `poe.ninja` variant label when both legs matched a non-empty variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// Optional cached icon filename served at `/icons/{file}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Input unique price in base currency (`ex`).
    pub base_cost: f64,
    /// Input unique poe.ninja listing count.
    pub base_listings: Option<i64>,
    /// Itemized Verisium & Crest crafting materials with live costs.
    #[serde(default)]
    pub materials: Vec<RuneforgingMaterialPrice>,
    /// Total crafting materials cost in base currency (`ex`).
    pub materials_cost: f64,
    /// Total Currency Exchange gold fee across all materials when every material has a known CX fee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materials_gold: Option<u64>,
    /// Total craft cost (`base_cost + materials_cost`) in base currency (`ex`).
    pub total_cost: f64,
    /// Immediate output unique sale price in base currency (`ex`).
    pub output_value: f64,
    /// Output unique poe.ninja listing count.
    pub output_listings: Option<i64>,
    /// Net profit (`output_value - total_cost`) in base currency (`ex`).
    pub profit: f64,
    /// Relative margin (`profit / total_cost`).
    pub margin: f64,
    /// `true` when the unique pair is thin/selection-biased (`base < 10`, `output < 20`,
    /// or `output / base < 2%`) or any material quote is thin.
    #[serde(default)]
    pub thin: bool,
}

/// Complete PoE 2 Verisium Anvil Runeforging board payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuneforgingBoard {
    /// League base currency slug (`"ex"` for PoE 2).
    pub base_unit: String,
    /// Divine Orb price in `base_unit`, if known.
    pub divine_rate: Option<f64>,
    /// Newest market quote timestamp across Exchange and poe.ninja (Unix seconds).
    pub fetched_at: Option<i64>,
    /// Newest recipe catalog sync timestamp (Unix seconds).
    pub catalog_updated_at: Option<i64>,
    /// Key reference material prices (`Verisium`, `Exceptional Verisium`) for the board strip.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub key_materials: Vec<RuneforgingMaterialSummary>,
    /// Priced unique upgrade rows sorted liquid first, highest profit first.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<RuneforgingRow>,
}

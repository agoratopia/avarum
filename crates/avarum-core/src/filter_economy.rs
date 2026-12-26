//! Shared wire DTOs for the multi-user cached loot-filter economy board
//! (`GET /api/v1/{game}/leagues/{league}/filter-economy`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Game, Realm};

/// Economy category assigned to a valued item on [`FilterEconomyBoard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterCategory {
    /// Core and league currencies (Currency Exchange / Stackable Currency).
    Currency,
    /// Map fragments, breachstones, emblems, invitations, and boss keys.
    Fragment,
    /// PoE 1 Scarabs.
    Scarab,
    /// PoE 1 Divination Cards.
    DivinationCard,
    /// PoE 1 & PoE 2 Essences.
    Essence,
    /// PoE 1 Fossils and Resonators.
    Fossil,
    /// PoE 1 Blight Oils.
    Oil,
    /// PoE 1 Delirium Orbs and PoE 2 Distilled Emotions / Delirium currency.
    Delirium,
    /// PoE 1 & PoE 2 Ritual Omens.
    Omen,
    /// PoE 2 Runes, Soul Cores, Idols, and other socketables.
    Socketable,
    /// Unique equipment, jewellery, flasks, charms, jewels, and relics.
    Unique,
    /// Skill gems, imbued gems, uncut gems, and lineage support gems.
    Gem,
    /// Maps, blighted/ravaged maps, Valdo maps, memories, temples, and PoE 2 Precursor Tablets.
    Map,
    /// High-item-level crafting base items (`BaseType` in PoE 1; RePoE top bases in PoE 2).
    CraftingBase,
    /// PoE 1 Cluster Jewels.
    ClusterJewel,
    /// Other miscellaneous tradeable drops (incubators, corpses, beasts, vials, etc.).
    Other,
    /// Forward-compatibility fallback for categories added by newer servers.
    #[serde(other)]
    Unknown,
}

impl FilterCategory {
    /// Returns the human-readable category label used in desktop filter controls.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Currency => "Currency",
            Self::Fragment => "Fragments",
            Self::Scarab => "Scarabs",
            Self::DivinationCard => "Divination Cards",
            Self::Essence => "Essences",
            Self::Fossil => "Fossils",
            Self::Oil => "Oils",
            Self::Delirium => "Delirium",
            Self::Omen => "Omens",
            Self::Socketable => "Socketables",
            Self::Unique => "Uniques",
            Self::Gem => "Gems",
            Self::Map => "Maps & Tablets",
            Self::CraftingBase => "Crafting Bases",
            Self::ClusterJewel => "Cluster Jewels",
            Self::Other | Self::Unknown => "Other",
        }
    }
}

/// Valuation source backing a [`FilterEconomyItem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceSource {
    /// Valued strictly from GGG Currency Exchange 24-hour traded history.
    Cx,
    /// Valued from GGG Currency Exchange and enriched with poe.ninja listings/metadata.
    CxAndNinja,
    /// Valued strictly from poe.ninja overview lines.
    Ninja,
    /// Forward-compatibility fallback for valuation sources added by newer servers.
    #[serde(other)]
    Unknown,
}

/// One valued stackable or named economy item on [`FilterEconomyBoard`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterEconomyItem {
    /// Exact in-game `BaseType` / display name for `BaseType ==` filter matching.
    pub name: String,
    /// Economy family category.
    pub category: FilterCategory,
    /// Resolved in-game `.filter` `Class` string (via RePoE `item_classes`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_class: Option<String>,
    /// Normalized value in Chaos Orbs (primary low-tier unit for PoE 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chaos_value: Option<f64>,
    /// Normalized value in Exalted Orbs (primary low-tier unit for PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exalted_value: Option<f64>,
    /// Normalized value in Divine Orbs (anchor unit for both games).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_value: Option<f64>,
    /// GGG Currency Exchange 24-hour traded price in the game's base unit (`c` for PoE 1, `ex` for PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cx_traded_price: Option<f64>,
    /// GGG Currency Exchange 24-hour traded turnover in Divine Orbs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cx_volume_24h: Option<f64>,
    /// Currency Exchange per-unit gold purchase fee, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cx_gold_fee: Option<f64>,
    /// poe.ninja reference price in the game's base unit (`c` for PoE 1, `ex` for PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninja_value: Option<f64>,
    /// poe.ninja stash listing count, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninja_listings: Option<i64>,
    /// `true` when liquidity/listings are too thin to safely hide this item (`listings < 5` or thin CX-only).
    #[serde(default)]
    pub thin: bool,
    /// Underlying data source(s) that produced this valuation.
    pub price_source: PriceSource,
    /// RePoE full stack size, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_size: Option<u32>,
}

/// Unique items grouped by their shared in-game `BaseType` from the union of
/// poe.ninja `Unique*` lines and Path of Building `uniques`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct UniqueBaseGroup {
    /// Exact in-game `BaseType` name (e.g. `"Heavy Belt"`, `"Silk Robe"`).
    pub base_type: String,
    /// Resolved in-game `.filter` `Class` string, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_class: Option<String>,
    /// All known unique item names sharing this `base_type` (sorted, deduplicated).
    #[serde(default)]
    pub unique_names: Vec<String>,
    /// Minimum priced unique value on this base in the game's base currency (`c` / `ex`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_base_value: Option<f64>,
    /// Maximum priced unique value on this base in the game's base currency (`c` / `ex`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_base_value: Option<f64>,
    /// Minimum priced unique value on this base in Divine Orbs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_divine_value: Option<f64>,
    /// Maximum priced unique value on this base in Divine Orbs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_divine_value: Option<f64>,
    /// `true` when multiple uniques share this base (cannot identify exact unique on the ground).
    #[serde(default)]
    pub is_ambiguous: bool,
    /// `true` when at least one known unique on this base has no price (prevents blind hiding).
    #[serde(default)]
    pub has_unpriced_unique: bool,
    /// `true` when pricing on this base relies on thin listings (`listings < 5`) or no non-thin price exists.
    #[serde(default)]
    pub thin: bool,
    /// `true` when this unique base is a Jewel (protected even when corrupted).
    #[serde(default)]
    pub is_jewel: bool,
    /// `true` when pricing relied solely on corrupted listings (can promote, never auto-hide uncorrupted drops).
    #[serde(default)]
    pub corrupted_price_only: bool,
}

/// Auto-derived PoE 2 Orb of Chance white base candidate driven by live `Unique*` prices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChancingBaseEntry {
    /// Exact in-game `BaseType` name to highlight as a Normal (white) drop.
    pub base_type: String,
    /// Resolved in-game `.filter` `Class` string, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_class: Option<String>,
    /// Highest-value unique name sharing this base.
    pub top_unique_name: String,
    /// Value of `top_unique_name` in Divine Orbs.
    pub top_unique_divine: f64,
    /// Value of `top_unique_name` in the game's base currency (`ex` for PoE 2).
    pub top_unique_base_value: f64,
    /// `true` when the backing unique price has fewer than 5 listings.
    #[serde(default)]
    pub thin: bool,
}

/// High-item-level crafting base entry (PoE 1 `BaseType` pricing or PoE 2 RePoE top bases).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftingBaseEntry {
    /// Exact in-game `BaseType` name.
    pub base_type: String,
    /// Resolved in-game `.filter` `Class` string, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_class: Option<String>,
    /// Minimum item level threshold (`levelRequired` for PoE 1; `81`/`82` target for PoE 2).
    pub min_item_level: u8,
    /// Optional PoE 1 influence label (`"Shaper"`, `"Elder"`, `"Crusader"`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub influence: Option<String>,
    /// Priced value in the game's base unit (`c` for PoE 1), if priced on poe.ninja.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_value: Option<f64>,
    /// Priced value in Divine Orbs, if priced and `divine_rate` is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_value: Option<f64>,
    /// poe.ninja stash listing count, if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// `true` when priced on fewer than 5 listings.
    #[serde(default)]
    pub thin: bool,
    /// RePoE base `drop_level`, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_level: Option<u8>,
    /// RePoE armour defense archetype (`"str"`, `"dex"`, `"int"`, `"str_dex"`, etc.), if armour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defense_archetype: Option<String>,
    /// RePoE weapon/offhand archetype slug, if weapon/offhand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_archetype: Option<String>,
    /// `true` for the top-tier base(s) in each `(item_class, defense_archetype)` or marquee endgame bases.
    #[serde(default)]
    pub is_top_tier: bool,
}

/// Priced PoE 1 Cluster Jewel entry extracted from poe.ninja `ClusterJewel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterJewelEntry {
    /// Exact in-game `BaseType` (`"Large Cluster Jewel"`, `"Medium Cluster Jewel"`, `"Small Cluster Jewel"`).
    pub base_type: String,
    /// Cluster jewel enchant label.
    pub enchant: String,
    /// Added small passive skill count (e.g. `8`, `12`, `4`, `5`, `2`, `3`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passives: Option<u8>,
    /// Minimum item level (`levelRequired`, e.g. `50`, `68`, `75`, `84`).
    pub min_item_level: u8,
    /// Normalized value in Chaos Orbs.
    pub chaos_value: f64,
    /// Normalized value in Divine Orbs, if `divine_rate` is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_value: Option<f64>,
    /// poe.ninja listing count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// `true` when listings are fewer than 5.
    #[serde(default)]
    pub thin: bool,
}

/// Compact RePoE base-item metadata shipped inside [`FilterEconomyBoard`] for
/// local pure-Rust salvage footprint checks and data-driven campaign leveling compilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseItemCatalogEntry {
    /// Exact in-game `BaseType` name.
    pub name: String,
    /// Internal RePoE `item_class` identifier.
    pub item_class_id: String,
    /// Resolved in-game `.filter` `Class` string, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_class_name: Option<String>,
    /// Minimum drop level from RePoE `base_items.json`.
    pub drop_level: u8,
    /// Inventory width in grid cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_width: Option<u8>,
    /// Inventory height in grid cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_height: Option<u8>,
    /// Derived armour defense archetype, if armour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defense_archetype: Option<String>,
    /// Derived weapon/offhand archetype, if weapon/offhand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_archetype: Option<String>,
    /// Normal maximum socket count for this slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sockets: Option<u8>,
}

/// Complete multi-user cached loot-filter economy board for one `(game, realm, league)`.
///
/// Built once per league snapshot on the Avarum API server and served over
/// `GET /api/v1/{game}/leagues/{league}/filter-economy`; clients compile `.filter`
/// text locally in pure Rust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterEconomyBoard {
    /// Game this board belongs to.
    pub game: Game,
    /// Realm this board belongs to.
    pub realm: Realm,
    /// League name.
    pub league: String,
    /// Short base pricing currency suffix (`"c"` for PoE 1, `"ex"` for PoE 2).
    pub base_unit: String,
    /// Live price of 1 Divine Orb expressed in `base_unit` (`Chaos` for PoE 1, `Exalted` for PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// Price of 1 Exalted Orb expressed in `base_unit` (`Chaos/Ex` for PoE 1, `Some(1.0)` for PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exalted_rate: Option<f64>,
    /// Price of 1 Chaos Orb expressed in `base_unit` (`Some(1.0)` for PoE 1, `Ex/Chaos` for PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chaos_rate: Option<f64>,
    /// Newest data timestamp across Currency Exchange and poe.ninja (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    /// Newest Currency Exchange hour timestamp (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange_updated_at: Option<i64>,
    /// Newest poe.ninja overview fetch timestamp (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninja_updated_at: Option<i64>,
    /// Fail-open circuit-breaker flag: `true` only when `divine_rate` is known,
    /// valued economy items are non-empty, and the snapshot is within the freshness window.
    #[serde(default)]
    pub is_fresh: bool,
    /// Machine-readable reason why `is_fresh` is `false`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
    /// Priced stackable and named economy items across all categories.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub items: Vec<FilterEconomyItem>,
    /// Unique items grouped by `BaseType` from the union of poe.ninja and PoB `uniques`.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub unique_bases: Vec<UniqueBaseGroup>,
    /// Auto-derived PoE 2 Orb of Chance white bases (empty for PoE 1).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub chancing_bases: Vec<ChancingBaseEntry>,
    /// High-ilvl crafting bases (PoE 1 `BaseType` pricing + PoE 2 RePoE top bases).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub crafting_bases: Vec<CraftingBaseEntry>,
    /// Priced PoE 1 Cluster Jewels (empty for PoE 2).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub cluster_jewels: Vec<ClusterJewelEntry>,
    /// RePoE `item_classes.json` map: internal `class_id` -> exact in-game `.filter` `Class` string.
    #[serde(default)]
    pub item_classes: BTreeMap<String, String>,
    /// Compact RePoE equipment/flask/charm base catalog for local salvage & leveling compilation.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub base_catalog: Vec<BaseItemCatalogEntry>,
}

impl FilterEconomyBoard {
    /// Returns the primary base-currency price for `item` (`chaos_value` for PoE 1, `exalted_value` for PoE 2).
    pub fn primary_value(&self, item: &FilterEconomyItem) -> Option<f64> {
        match self.game {
            Game::Poe1 => item.chaos_value,
            Game::Poe2 => item.exalted_value,
        }
    }
}

/// Returns `true` for unreleased GGG/RePoE dev placeholder item names
/// (`[DNT] ...`, `[DNT-UNUSED] ...`, `[UNUSED] ...`, `[TEMP] ...`, `[NYI] ...`, `[TEST] ...`).
pub fn is_dev_placeholder_name(name: &str) -> bool {
    const PREFIXES: &[&str] = &["[dnt", "[unused", "[temp", "[nyi", "[test"];
    let trimmed = name.trim_start();
    PREFIXES.iter().any(|prefix| {
        trimmed
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

/// Returns `true` for PoE 2 Verisium Anvil craft-only upgraded unique base names
/// (`Runeforged ...` / `Runemastered ...`), which never drop as ground loot and are
/// rejected by PoE 2's exact `BaseType` filter parser.
pub fn is_poe2_verisium_base_name(name: &str) -> bool {
    const PREFIXES: &[&str] = &["runeforged ", "runemastered "];
    let trimmed = name.trim();
    PREFIXES.iter().any(|prefix| {
        trimmed.len() > prefix.len()
            && trimmed
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    })
}

/// Returns `true` for synthetic poe.ninja tier-bucket placeholder base names
/// (`Map (Tier N)`, `Waystone (Tier N)`) that are not valid in-game `BaseType`s.
pub fn is_placeholder_map_or_waystone_base(name: &str) -> bool {
    let trimmed = name.trim_start();
    trimmed.starts_with("Map (") || trimmed.starts_with("Waystone (")
}

/// PoE 2 equipment classes whose endgame viability is driven by per-base implicits or
/// innate granted skills rather than `drop_level` scaling (so every base stays relevant at ilvl 81+).
pub fn is_poe2_implicit_driven_class(class_id: &str) -> bool {
    matches!(class_id, "Quiver" | "Wand" | "Sceptre" | "Staff")
}

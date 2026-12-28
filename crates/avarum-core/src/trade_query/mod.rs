//! Pure GGG Trade API v1 & v2 mod matcher, pseudo-mod engine, smart filter
//! selector, query payload builder, and listing outlier analyzer.
//!
//! Performs zero I/O so both the in-game overlay and the in-app Price Check
//! Workbench share identical matching, valuation, and What-If preset logic.

mod desirability;
mod listings;
mod payload;
mod pseudo;
mod relax;
mod smart_filters;
mod stat_index;
mod what_if;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use crate::item_parser::ModKind;

pub use listings::{
    ComparedListingMod, DeltaDirection, HistogramBucket, ListingEquipmentStats, ListingMod,
    ListingSummary, ModRollDelta, TradeListing, analyze_listings, build_currency_lookup_map,
    compare_listing_mods, format_listing_age, normalize_trade_price_to_base,
    normalize_trade_price_to_base_indexed, normalize_trade_price_to_base_with_currencies,
};
pub use payload::{
    CraftTradeQueryError, CraftTradeTarget, build_craft_trade_payload, build_trade_search_payload,
    canonical_trade_base_type, craft_trade_browser_url, map_item_class_to_trade_category,
    trade_query_browser_url, trade_site_url,
};
pub use pseudo::{PseudoMod, compute_pseudo_mods};
pub use relax::{
    AUTO_RELAX_LOOSEN_PCT, compound_price_currency, default_price_currency_for_game,
    fallback_price_currency_for_empty_search, has_loosable_bounds, is_broad_price_currency,
    is_compound_price_currency, is_roll_sensitive_unique, loosen_filter_bounds,
    plan_empty_search_retry, relax_filters_for_empty_search,
};
pub use smart_filters::{
    build_smart_filters, can_normalize_q20, equipment_filter_specs, normalize_q20_u32,
    normalize_weapon_dps_q20, poe2_normal_max_rune_sockets,
};
pub use stat_index::{MatchedStat, StatIndex, WeightedStatTerm, normalize_mod_template};
pub use what_if::{
    IronRuneTier, Poe2FinishedStats, Poe2UpgradeEstimate, Poe2UpgradeMaterial, WhatIfPreset,
    apply_what_if, apply_what_if_for_item, compute_poe2_finished_stats,
    default_poe2_iron_rune_tier, eligible_what_if_presets, estimate_poe2_what_if_upgrade_cost,
    is_poe2_armour_slot, is_poe2_martial_weapon_slot, poe2_artificer_max_sockets,
    poe2_iron_rune_tier_upgrades_item,
};

/// Default percentage of rolled value used for initial `min` trade filters.
pub const DEFAULT_ROLL_TOLERANCE_PCT: u8 = 85;

/// Equipment defence or weapon DPS filter kind promoted into editable top-of-deck rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentStatKind {
    /// Local Energy Shield (`armour_filters.es` / `equipment_filters.es`).
    EnergyShield,
    /// Local Armour (`armour_filters.ar` / `equipment_filters.ar`).
    Armour,
    /// Local Evasion Rating (`armour_filters.ev` / `equipment_filters.ev`).
    Evasion,
    /// Local Ward (PoE 1 `armour_filters.ward`).
    Ward,
    /// Local Shield/Staff Block Chance (`armour_filters.block` / `equipment_filters.block`).
    Block,
    /// Local Spirit (PoE 2 `equipment_filters.spirit`).
    Spirit,
    /// Weapon Total DPS (`weapon_filters.dps` / `equipment_filters.dps`).
    TotalDps,
    /// Weapon Physical DPS (`weapon_filters.pdps` / `equipment_filters.pdps`).
    PhysDps,
    /// Weapon Elemental DPS (`weapon_filters.edps` / `equipment_filters.edps`).
    EleDps,
}

impl EquipmentStatKind {
    /// All equipment stat kinds in canonical UI display order.
    pub const ALL: [Self; 9] = [
        Self::EnergyShield,
        Self::Armour,
        Self::Evasion,
        Self::Ward,
        Self::Block,
        Self::Spirit,
        Self::TotalDps,
        Self::PhysDps,
        Self::EleDps,
    ];

    /// Compact badge label for `.mod-tier` alignment.
    pub const fn badge(self) -> &'static str {
        match self {
            Self::EnergyShield => "ES",
            Self::Armour => "AR",
            Self::Evasion => "EV",
            Self::Ward => "WD",
            Self::Block => "BK",
            Self::Spirit => "SP",
            Self::TotalDps => "DPS",
            Self::PhysDps => "pDPS",
            Self::EleDps => "eDPS",
        }
    }

    /// Concise display name for editable equipment rows.
    pub const fn label(self) -> &'static str {
        match self {
            Self::EnergyShield => "Energy Shield",
            Self::Armour => "Armour",
            Self::Evasion => "Evasion",
            Self::Ward => "Ward",
            Self::Block => "Block",
            Self::Spirit => "Spirit",
            Self::TotalDps => "Total DPS",
            Self::PhysDps => "Physical DPS",
            Self::EleDps => "Elemental DPS",
        }
    }

    /// Optional unit suffix (`"%"` for Block, `""` otherwise).
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Block => "%",
            _ => "",
        }
    }
}

/// Normalized equipment property spec derived from a [`crate::item_parser::ParsedItem`]
/// for both smart filter defaults and editable `ModFilterDeck` equipment rows.
#[derive(Debug, Clone, PartialEq)]
pub struct EquipmentStatSpec {
    /// Equipment stat category.
    pub kind: EquipmentStatKind,
    /// Raw value printed on the copied item at its current quality.
    pub raw_value: f64,
    /// Effective comparison value (scaled to 20% quality when eligible).
    pub effective_value: f64,
    /// `true` when `effective_value` was scaled up to 20% quality.
    pub q20_normalized: bool,
    /// Default minimum filter bound (`floor(effective_value * tolerance)`).
    pub default_min: f64,
}

/// Weapon DPS figures after optional 20% quality normalization of Physical DPS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedWeaponDps {
    /// Physical DPS (scaled to Q20 when eligible).
    pub phys_dps: f64,
    /// Elemental DPS (unaffected by quality).
    pub ele_dps: f64,
    /// Total DPS (`phys_dps + ele_dps + chaos_dps`).
    pub total_dps: f64,
    /// `true` when `phys_dps` was scaled up to 20% quality.
    pub q20_normalized: bool,
}

/// Interactive modifier filter row shared by both the Overlay and Workbench.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModFilter {
    /// Stable UI row index.
    pub id: usize,
    /// Resolved GGG trade stat ID, or `None` if catalog lacked a match (or uses `weighted_terms`).
    pub stat_id: Option<String>,
    /// Alternate GGG trade stat IDs sharing the exact same template and stat
    /// group as [`Self::stat_id`]. When non-empty, query generation emits a
    /// `"count"` (`min: 1`) stat group across `stat_id` and `alt_stat_ids`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alt_stat_ids: Vec<String>,
    /// Optional enumerated option ID.
    pub option_id: Option<i64>,
    /// Human-readable modifier line.
    pub label: String,
    /// Modifier kind (`Implicit`, `Fractured`, `Explicit`, `Crafted`, etc.).
    pub kind: ModKind,
    /// Compact tier badge (`"P1"`, `"S2"`, `"F"`, `"I"`, `"C"`, `"PS"`).
    pub tier_badge: String,
    /// Optional roll quality in `0.0..=1.0` from `Ctrl+Alt+C`.
    pub roll_percentile: Option<f64>,
    /// Optional `(min, max)` tier bounds for display.
    pub roll_range: Option<(f64, f64)>,
    /// Primary rolled numeric value (mean if multi-number damage range).
    pub rolled_value: Option<f64>,
    /// Whether this filter is currently active in the Trade search query.
    pub enabled: bool,
    /// Active minimum numeric bound.
    pub min: Option<f64>,
    /// Active maximum numeric bound.
    pub max: Option<f64>,
    /// `true` when this filter represents an aggregate [`PseudoMod`].
    pub is_pseudo: bool,
    /// Optional `weight` (Weighted Sum) constituent stat terms when no native `pseudo.*` ID is available.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weighted_terms: Vec<WeightedStatTerm>,
}

impl ModFilter {
    /// Returns `true` when this row can be sent to GGG Trade Search either via
    /// a direct `stat_id` or a `weight` (Weighted Sum) stat group.
    pub fn is_searchable(&self) -> bool {
        self.stat_id.is_some() || !self.weighted_terms.is_empty()
    }
}

/// Listing availability status sent to GGG Trade Search (`query.status.option`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeStatus {
    /// Instant buyout (Merchant's Tab) plus online in-person sellers (`"available"`).
    Available,
    /// Asynchronous instant-buyout / Merchant's Tab listings only (`"securable"`).
    #[default]
    InstantBuyout,
    /// Legacy online in-person sellers only (`"online"`).
    Online,
    /// Online, instant buyout, and offline listings (`"any"`).
    Any,
}

impl TradeStatus {
    /// GGG Trade API `query.status.option` string.
    pub const fn api_option(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::InstantBuyout => "securable",
            Self::Online => "online",
            Self::Any => "any",
        }
    }

    /// Short UI pill label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Available => "Available",
            Self::InstantBuyout => "Instant",
            Self::Online => "In Person",
            Self::Any => "Any Status",
        }
    }

    /// Cycles `InstantBuyout` -> `Available` -> `Online` -> `Any` -> `InstantBuyout`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::InstantBuyout => Self::Available,
            Self::Available => Self::Online,
            Self::Online => Self::Any,
            Self::Any => Self::InstantBuyout,
        }
    }
}

/// Non-unique item rarity filter sent to GGG Trade Search (`type_filters.filters.rarity.option`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeRarityFilter {
    /// Match Normal, Magic, and Rare items (`"nonunique"`).
    #[default]
    NonUnique,
    /// Match Normal (white) items only (`"normal"`).
    Normal,
    /// Match Magic (blue) items only (`"magic"`).
    Magic,
    /// Match Rare (yellow) items only (`"rare"`).
    Rare,
}

impl TradeRarityFilter {
    /// All selectable rarity options in UI dropdown order.
    pub const ALL: [Self; 4] = [Self::NonUnique, Self::Normal, Self::Magic, Self::Rare];

    /// GGG Trade API `type_filters.filters.rarity.option` string.
    pub const fn api_option(self) -> &'static str {
        match self {
            Self::NonUnique => "nonunique",
            Self::Normal => "normal",
            Self::Magic => "magic",
            Self::Rare => "rare",
        }
    }

    /// Short human-readable UI label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NonUnique => "Non-Unique",
            Self::Normal => "Normal",
            Self::Magic => "Magic",
            Self::Rare => "Rare",
        }
    }

    /// Parses a GGG Trade API `type_filters.filters.rarity.option` slug.
    pub fn from_api_option(raw: &str) -> Option<Self> {
        match raw.trim() {
            "nonunique" => Some(Self::NonUnique),
            "normal" => Some(Self::Normal),
            "magic" => Some(Self::Magic),
            "rare" => Some(Self::Rare),
            _ => None,
        }
    }
}

/// Complete interactive filter state for a live GGG Trade API search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveFilters {
    /// Whether to match exact canonical base type (uniques, crafting bases, cluster jewels).
    pub match_base_type: bool,
    /// Optional GGG Trade rarity filter (`NonUnique`, `Normal`, `Magic`, `Rare`) for
    /// non-unique, non-commodity items (`None` for Uniques, Gems, and commodities).
    #[serde(default)]
    pub rarity: Option<TradeRarityFilter>,
    /// Canonical base type resolved from the Trade catalog for identified Magic
    /// items (whose clipboard header includes prefix/suffix affixes) or base gem
    /// name for Transfigured/Trarthan gems.
    #[serde(default)]
    pub resolved_base_type: Option<String>,
    /// Optional GGG trade item discriminator (e.g. `"alt_x"`, `"alt_y"`, `"trarthan"`).
    #[serde(default)]
    pub gem_discriminator: Option<String>,
    /// Optional GGG Trade item category filter (e.g. `"armour.helmet"`).
    pub category: Option<String>,
    /// Optional exact map or waystone tier filter.
    #[serde(default)]
    pub map_tier: Option<u8>,
    /// Optional Blighted map filter (`Some(true)` for Blighted maps, PoE 1).
    #[serde(default)]
    pub map_blighted: Option<bool>,
    /// Optional Blight-ravaged map filter (`Some(true)` for Blight-ravaged maps, PoE 1).
    #[serde(default)]
    pub map_uberblighted: Option<bool>,
    /// Optional explicit unique item name selected for an unidentified unique
    /// (auto-resolved on single-unique bases, or chosen by the player on shared bases).
    #[serde(default)]
    pub selected_unique_name: Option<String>,
    /// Optional GGG Trade `misc_filters.filters.identified` filter (`Some(false)`
    /// for unidentified items by default, `Some(true)` for identified, `None` for any).
    #[serde(default)]
    pub identified: Option<bool>,
    /// Optional minimum item level filter.
    pub min_ilvl: Option<u16>,
    /// Optional maximum item level filter (used for ilvl-gated unid pools such
    /// as PoE 1 Watcher's Eye 85 vs 86 or regular vs Uber boss jewels).
    #[serde(default)]
    pub max_ilvl: Option<u16>,
    /// Optional minimum linked socket count (`5` or `6`, PoE 1).
    pub min_links: Option<u8>,
    /// Optional minimum rune socket count (PoE 2, e.g. `1`..=`3`).
    #[serde(default)]
    pub min_sockets: Option<u8>,
    /// Optional minimum non-gem item quality filter (e.g. PoE 2 over-quality `> 20%`).
    #[serde(default)]
    pub min_quality: Option<u8>,
    /// Optional corrupted state filter (`Some(true)` / `Some(false)` / `None` = any).
    pub corrupted: Option<bool>,
    /// Optional fractured filter.
    pub fractured: Option<bool>,
    /// Optional synthesised filter.
    pub synthesised: Option<bool>,
    /// Optional minimum gem level filter.
    pub min_gem_level: Option<u8>,
    /// Optional minimum gem quality filter.
    pub min_gem_quality: Option<u8>,
    /// Optional minimum PoE 2 Skill Gem support socket count (`3..=5`).
    #[serde(default)]
    pub min_gem_sockets: Option<u8>,
    /// Optional minimum total weapon DPS filter.
    pub min_dps: Option<f64>,
    /// Optional maximum total weapon DPS filter.
    #[serde(default)]
    pub max_dps: Option<f64>,
    /// Optional minimum physical weapon DPS filter.
    #[serde(default)]
    pub min_pdps: Option<f64>,
    /// Optional maximum physical weapon DPS filter.
    #[serde(default)]
    pub max_pdps: Option<f64>,
    /// Optional minimum elemental weapon DPS filter.
    #[serde(default)]
    pub min_edps: Option<f64>,
    /// Optional maximum elemental weapon DPS filter.
    #[serde(default)]
    pub max_edps: Option<f64>,
    /// Optional minimum Armour filter.
    #[serde(default)]
    pub min_armour: Option<u32>,
    /// Optional maximum Armour filter.
    #[serde(default)]
    pub max_armour: Option<u32>,
    /// Optional minimum Evasion filter.
    #[serde(default)]
    pub min_evasion: Option<u32>,
    /// Optional maximum Evasion filter.
    #[serde(default)]
    pub max_evasion: Option<u32>,
    /// Optional minimum Energy Shield filter.
    pub min_es: Option<u32>,
    /// Optional maximum Energy Shield filter.
    #[serde(default)]
    pub max_es: Option<u32>,
    /// Optional minimum Ward filter (PoE 1).
    #[serde(default)]
    pub min_ward: Option<u32>,
    /// Optional maximum Ward filter (PoE 1).
    #[serde(default)]
    pub max_ward: Option<u32>,
    /// Optional minimum Block Chance filter.
    #[serde(default)]
    pub min_block: Option<u8>,
    /// Optional maximum Block Chance filter.
    #[serde(default)]
    pub max_block: Option<u8>,
    /// Optional minimum Spirit filter (PoE 2).
    #[serde(default)]
    pub min_spirit: Option<u32>,
    /// Optional maximum Spirit filter (PoE 2).
    #[serde(default)]
    pub max_spirit: Option<u32>,
    /// Listing availability status (`Available`, `InstantBuyout`, `Online`, or `Any`).
    #[serde(default)]
    pub status: TradeStatus,
    /// Optional GGG listing price currency filter (`"chaos_divine"`,
    /// `"exalted_divine"`, `"chaos"`, `"exalted"`, `"divine"`).
    #[serde(default)]
    pub price_currency: Option<String>,
    /// Whether to auto-fire a live Trade query immediately on item capture.
    pub auto_search: bool,
    /// Interactive pseudo-mod and item-mod filter rows.
    pub mods: Vec<ModFilter>,
}

impl ActiveFilters {
    /// Returns the active `(min, max)` bounds for an [`EquipmentStatKind`].
    pub fn equipment_bounds(&self, kind: EquipmentStatKind) -> (Option<f64>, Option<f64>) {
        match kind {
            EquipmentStatKind::EnergyShield => {
                (self.min_es.map(f64::from), self.max_es.map(f64::from))
            }
            EquipmentStatKind::Armour => (
                self.min_armour.map(f64::from),
                self.max_armour.map(f64::from),
            ),
            EquipmentStatKind::Evasion => (
                self.min_evasion.map(f64::from),
                self.max_evasion.map(f64::from),
            ),
            EquipmentStatKind::Ward => (self.min_ward.map(f64::from), self.max_ward.map(f64::from)),
            EquipmentStatKind::Block => {
                (self.min_block.map(f64::from), self.max_block.map(f64::from))
            }
            EquipmentStatKind::Spirit => (
                self.min_spirit.map(f64::from),
                self.max_spirit.map(f64::from),
            ),
            EquipmentStatKind::TotalDps => (self.min_dps, self.max_dps),
            EquipmentStatKind::PhysDps => (self.min_pdps, self.max_pdps),
            EquipmentStatKind::EleDps => (self.min_edps, self.max_edps),
        }
    }

    /// Updates `(min, max)` bounds for an [`EquipmentStatKind`], clamping integer
    /// defence/spirit/block values cleanly to non-negative integers.
    pub fn set_equipment_bounds(
        &mut self,
        kind: EquipmentStatKind,
        min: Option<f64>,
        max: Option<f64>,
    ) {
        let to_u32 = |v: Option<f64>| {
            v.filter(|x| x.is_finite() && *x >= 0.0).map(|x| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    x.round().min(f64::from(u32::MAX)) as u32
                }
            })
        };
        let to_block_u8 = |v: Option<f64>| {
            v.filter(|x| x.is_finite() && *x >= 0.0).map(|x| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    x.round().min(100.0) as u8
                }
            })
        };
        let clean_f64 = |v: Option<f64>| v.filter(|x| x.is_finite() && *x >= 0.0);

        match kind {
            EquipmentStatKind::EnergyShield => {
                self.min_es = to_u32(min);
                self.max_es = to_u32(max);
            }
            EquipmentStatKind::Armour => {
                self.min_armour = to_u32(min);
                self.max_armour = to_u32(max);
            }
            EquipmentStatKind::Evasion => {
                self.min_evasion = to_u32(min);
                self.max_evasion = to_u32(max);
            }
            EquipmentStatKind::Ward => {
                self.min_ward = to_u32(min);
                self.max_ward = to_u32(max);
            }
            EquipmentStatKind::Block => {
                self.min_block = to_block_u8(min);
                self.max_block = to_block_u8(max);
            }
            EquipmentStatKind::Spirit => {
                self.min_spirit = to_u32(min);
                self.max_spirit = to_u32(max);
            }
            EquipmentStatKind::TotalDps => {
                self.min_dps = clean_f64(min);
                self.max_dps = clean_f64(max);
            }
            EquipmentStatKind::PhysDps => {
                self.min_pdps = clean_f64(min);
                self.max_pdps = clean_f64(max);
            }
            EquipmentStatKind::EleDps => {
                self.min_edps = clean_f64(min);
                self.max_edps = clean_f64(max);
            }
        }
    }

    /// Returns `true` when any equipment defence or weapon DPS filter has `min > max`.
    pub fn has_invalid_equipment_range(&self) -> bool {
        EquipmentStatKind::ALL
            .iter()
            .any(|&k| matches!(self.equipment_bounds(k), (Some(lo), Some(hi)) if lo > hi))
    }
}

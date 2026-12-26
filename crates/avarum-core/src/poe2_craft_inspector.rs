//! Pure Path of Exile 2 rare-item craft-state analyzer for Omen of Whittling,
//! Sinistral/Dextral Omens, Fracturing Orbs, Bloodvials, and Forgemarks.
//!
//! Operates strictly on parsed advanced (`Ctrl+Alt+C`) clipboard items, a
//! RePoE-backed [`ModLevelIndex`], and live league currency quotes extracted
//! from [`PriceIndexLookup`]. Performs zero network or database I/O.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item_parser::{AffixSlot, ItemFlag, ItemRarity, ModKind, ParsedItem, rare_affix_cap};
use crate::price_check::{
    PriceIndexEntry, PriceIndexLookup, named_lookup_key, normalize_lookup_name,
};

/// Minimum listings threshold below which a non-CX currency quote is flagged thin.
const MIN_CRAFT_LISTINGS: i64 = 5;
/// Minimum 24h exchange volume (in Divine Orbs) below which an Exchange quote is flagged thin.
const MIN_CRAFT_CX_VOLUME: f64 = 1.0;

/// One stat roll range (`min..=max`) associated with a RePoE modifier definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModLevelStatRange {
    /// Minimum rolled stat value.
    pub min: i64,
    /// Maximum rolled stat value.
    pub max: i64,
}

/// Compact wire representation of one craftable PoE 2 modifier level entry
/// served by `GET /api/v1/poe2/mod-levels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModLevelCatalogEntry {
    /// RePoE internal modifier ID (e.g. `"Strength1"`).
    pub mod_id: String,
    /// RePoE modifier domain (`"item"`, `"desecrated"`, `"misc"`, etc.).
    pub domain: String,
    /// Affix generation slot (`"prefix"` or `"suffix"`).
    pub generation_type: String,
    /// In-game affix display name (e.g. `"of the Brute"`, `"Tyrannical"`).
    pub name: String,
    /// Minimum item level (`required_level`) for this modifier tier.
    pub required_level: u16,
    /// Primary RePoE mod group name (e.g. `"Strength"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group_name: String,
    /// Positive-weight RePoE `spawn_weights` tags for base-class disambiguation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spawn_tags: Vec<String>,
    /// Numeric stat roll ranges for value/range disambiguation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stat_ranges: Vec<ModLevelStatRange>,
}

/// Cached per-game modifier `required_level` catalog returned by
/// `GET /api/v1/{game}/mod-levels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModLevelCatalogResponse {
    /// Game this catalog belongs to (`Game::Poe2`).
    pub game: Game,
    /// Total modifier entries included.
    pub mod_count: usize,
    /// Craftable prefix and suffix modifier definitions.
    #[serde(default)]
    pub entries: Vec<ModLevelCatalogEntry>,
}

/// Pre-indexed O(1) lookup table over [`ModLevelCatalogEntry`] keyed by
/// `(AffixSlot, normalized_name)`.
#[derive(Debug, Clone, Default)]
pub struct ModLevelIndex {
    entries: Vec<ModLevelCatalogEntry>,
    by_slot_name: HashMap<(AffixSlot, String), Vec<usize>>,
}

impl ModLevelIndex {
    /// Builds an indexed lookup table from a wire [`ModLevelCatalogResponse`].
    #[must_use]
    pub fn from_response(resp: &ModLevelCatalogResponse) -> Self {
        Self::from_entries(resp.entries.clone())
    }

    /// Builds an indexed lookup table from owned catalog entries.
    #[must_use]
    pub fn from_entries(entries: Vec<ModLevelCatalogEntry>) -> Self {
        let mut by_slot_name: HashMap<(AffixSlot, String), Vec<usize>> =
            HashMap::with_capacity(entries.len() / 2 + 1);
        for (idx, entry) in entries.iter().enumerate() {
            let slot = match entry.generation_type.as_str() {
                "prefix" => AffixSlot::Prefix,
                "suffix" => AffixSlot::Suffix,
                _ => continue,
            };
            let norm = normalize_lookup_name(&entry.name);
            if norm.is_empty() {
                continue;
            }
            by_slot_name.entry((slot, norm)).or_default().push(idx);
        }
        Self {
            entries,
            by_slot_name,
        }
    }

    /// Returns `true` when no modifier definitions have been indexed yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of indexed modifier definitions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn candidates(&self, slot: AffixSlot, name: &str) -> Vec<&ModLevelCatalogEntry> {
        let norm = normalize_lookup_name(name);
        let Some(indices) = self.by_slot_name.get(&(slot, norm)) else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|&idx| self.entries.get(idx))
            .collect()
    }
}

/// Live league price quote for a single crafting currency, omen, bloodvial, or forgemark.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftPriceQuote {
    /// Canonical item display name.
    pub name: String,
    /// Instant-buy (or reference) price in the league's base currency (`ex` in PoE 2).
    pub base_price: f64,
    /// Optional Currency Exchange market ID for jumping directly to `Exchange`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// `true` when the underlying quote is stale or thinly traded.
    #[serde(default)]
    pub thin: bool,
}

/// Live PoE 2 crafting currency, Omen, Bloodvial, and Forgemark quotes
/// extracted from a league's [`PriceIndexLookup`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CraftCurrencyPrices {
    /// Short display unit of `base_price` (typically `"ex"` for PoE 2).
    pub base_unit: String,
    /// Base-unit price of 1 Divine Orb, when known.
    pub divine_rate: Option<f64>,
    /// Chaos Orb quote.
    pub chaos_orb: Option<CraftPriceQuote>,
    /// Exalted Orb quote.
    pub exalted_orb: Option<CraftPriceQuote>,
    /// Orb of Annulment quote.
    pub orb_of_annulment: Option<CraftPriceQuote>,
    /// Fracturing Orb quote.
    pub fracturing_orb: Option<CraftPriceQuote>,
    /// Omen of Whittling quote.
    pub omen_of_whittling: Option<CraftPriceQuote>,
    /// Omen of Sinistral Erasure quote.
    pub omen_of_sinistral_erasure: Option<CraftPriceQuote>,
    /// Omen of Dextral Erasure quote.
    pub omen_of_dextral_erasure: Option<CraftPriceQuote>,
    /// Omen of Sinistral Annulment quote.
    pub omen_of_sinistral_annulment: Option<CraftPriceQuote>,
    /// Omen of Dextral Annulment quote.
    pub omen_of_dextral_annulment: Option<CraftPriceQuote>,
    /// Omen of Sinistral Exaltation quote.
    pub omen_of_sinistral_exaltation: Option<CraftPriceQuote>,
    /// Omen of Dextral Exaltation quote.
    pub omen_of_dextral_exaltation: Option<CraftPriceQuote>,
    /// Omen of Sinistral Crystallisation quote.
    pub omen_of_sinistral_crystallisation: Option<CraftPriceQuote>,
    /// Omen of Dextral Crystallisation quote.
    pub omen_of_dextral_crystallisation: Option<CraftPriceQuote>,
    /// Bloodvial of Eldra (Ezomyte) quote.
    pub bloodvial_eldra: Option<CraftPriceQuote>,
    /// Bloodvial of Komaki (Karui) quote.
    pub bloodvial_komaki: Option<CraftPriceQuote>,
    /// Bloodvial of Rithva (Maraketh) quote.
    pub bloodvial_rithva: Option<CraftPriceQuote>,
    /// Bloodvial of Sevira (Jewellery) quote.
    pub bloodvial_sevira: Option<CraftPriceQuote>,
    /// Any Forgemark quotes present in the league index, sorted cheapest first.
    pub forgemarks: Vec<CraftPriceQuote>,
}

impl CraftCurrencyPrices {
    /// Extracts all PoE 2 Omen, orb, Bloodvial, and Forgemark quotes from `lookup`.
    #[must_use]
    pub fn from_price_index(lookup: &PriceIndexLookup) -> Self {
        let resp = lookup.response();
        let mut forgemarks: Vec<CraftPriceQuote> = resp
            .entries
            .iter()
            .filter(|e| {
                e.category.eq_ignore_ascii_case("Forgemarks")
                    || e.display_name.to_ascii_lowercase().contains("forgemark")
            })
            .filter_map(quote_from_entry)
            .collect();
        forgemarks.sort_by(|a, b| {
            a.base_price
                .total_cmp(&b.base_price)
                .then_with(|| a.name.cmp(&b.name))
        });

        Self {
            base_unit: resp.base_unit.clone(),
            divine_rate: resp.divine_rate.filter(|r| r.is_finite() && *r > 0.0),
            chaos_orb: find_quote(lookup, &["Chaos Orb"]),
            exalted_orb: find_quote(lookup, &["Exalted Orb"]),
            orb_of_annulment: find_quote(lookup, &["Orb of Annulment"]),
            fracturing_orb: find_quote(lookup, &["Fracturing Orb"]),
            omen_of_whittling: find_quote(lookup, &["Omen of Whittling"]),
            omen_of_sinistral_erasure: find_quote(lookup, &["Omen of Sinistral Erasure"]),
            omen_of_dextral_erasure: find_quote(lookup, &["Omen of Dextral Erasure"]),
            omen_of_sinistral_annulment: find_quote(lookup, &["Omen of Sinistral Annulment"]),
            omen_of_dextral_annulment: find_quote(lookup, &["Omen of Dextral Annulment"]),
            omen_of_sinistral_exaltation: find_quote(lookup, &["Omen of Sinistral Exaltation"]),
            omen_of_dextral_exaltation: find_quote(lookup, &["Omen of Dextral Exaltation"]),
            omen_of_sinistral_crystallisation: find_quote(
                lookup,
                &[
                    "Omen of Sinistral Crystallisation",
                    "Omen of Sinistral Crystallization",
                ],
            ),
            omen_of_dextral_crystallisation: find_quote(
                lookup,
                &[
                    "Omen of Dextral Crystallisation",
                    "Omen of Dextral Crystallization",
                ],
            ),
            bloodvial_eldra: find_quote(lookup, &["Bloodvial of Eldra"]),
            bloodvial_komaki: find_quote(lookup, &["Bloodvial of Komaki"]),
            bloodvial_rithva: find_quote(lookup, &["Bloodvial of Rithva"]),
            bloodvial_sevira: find_quote(lookup, &["Bloodvial of Sevira"]),
            forgemarks,
        }
    }
}

fn quote_from_entry(entry: &PriceIndexEntry) -> Option<CraftPriceQuote> {
    let base_price = entry
        .exchange_buy
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| entry.base_value.filter(|v| v.is_finite() && *v > 0.0))?;
    let cx_thin = entry
        .volume_24h
        .is_some_and(|v| v.is_finite() && v < MIN_CRAFT_CX_VOLUME);
    let listing_thin =
        entry.volume_24h.is_none() && entry.listings.is_some_and(|l| l < MIN_CRAFT_LISTINGS);
    Some(CraftPriceQuote {
        name: entry.display_name.clone(),
        base_price,
        market_id: entry.market_id,
        thin: entry.stale || cx_thin || listing_thin,
    })
}

fn find_quote(lookup: &PriceIndexLookup, names: &[&str]) -> Option<CraftPriceQuote> {
    for name in names {
        let key = named_lookup_key(name);
        if let Some(quote) = lookup.find_by_key(&key).and_then(quote_from_entry) {
            return Some(quote);
        }
    }
    None
}

/// Resolution status of one affix's minimum item level (`required_level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedIlvl {
    /// Deterministically resolved to one exact `required_level`.
    Exact(u16),
    /// Multiple candidate tiers matched with distinct `required_level` bounds.
    Ambiguous {
        /// Lowest candidate `required_level`.
        min: u16,
        /// Highest candidate `required_level`.
        max: u16,
    },
    /// No catalog entry matched (e.g. catalog not loaded yet or unlisted mod).
    Unknown,
}

impl ResolvedIlvl {
    /// Returns the lower bound if resolved (`Exact` or `Ambiguous`).
    #[must_use]
    pub const fn min_level(self) -> Option<u16> {
        match self {
            Self::Exact(v) => Some(v),
            Self::Ambiguous { min, .. } => Some(min),
            Self::Unknown => None,
        }
    }

    /// Returns the upper bound if resolved (`Exact` or `Ambiguous`).
    #[must_use]
    pub const fn max_level(self) -> Option<u16> {
        match self {
            Self::Exact(v) => Some(v),
            Self::Ambiguous { max, .. } => Some(max),
            Self::Unknown => None,
        }
    }
}

/// One grouped explicit, fractured, desecrated, or crafted affix on a PoE 2 rare.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectedAffix {
    /// Prefix or Suffix slot from `Ctrl+Alt+C` header.
    pub slot: AffixSlot,
    /// Modifier kind (`Explicit`, `Fractured`, `Desecrated`, `Crafted`).
    pub kind: ModKind,
    /// Numeric tier reported by `Ctrl+Alt+C` (if present).
    pub tier: Option<u8>,
    /// Affix display name (e.g. `"Tyrannical"`, `"of the Brute"`).
    pub name: String,
    /// Combined human-readable modifier lines belonging to this affix.
    pub lines: Vec<String>,
    /// Resolved `required_level` from [`ModLevelIndex`].
    pub ilvl: ResolvedIlvl,
    /// `true` when this affix is protected from removal (Fractured).
    pub locked: bool,
    /// `true` when `Omen of Whittling` targets (or can target) this affix.
    pub whittling_target: bool,
    /// `true` when slot-restricted Whittling (`Sinistral Erasure` for Prefixes,
    /// `Dextral Erasure` for Suffixes) targets this affix.
    pub slot_whittling_target: bool,
}

/// Deterministic or uncertain outcome of an `Omen of Whittling` removal check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhittlingTarget {
    /// No removable affixes exist in the target pool.
    NoRemovableAffixes,
    /// Exact lowest `required_level` identified across all removable affixes in the pool.
    Deterministic {
        /// Indices into `Poe2CraftReport::affixes` that share `required_level`.
        indices: Vec<usize>,
        /// Lowest `required_level` among removable affixes in the pool.
        required_level: u16,
        /// `true` when 2 or more affixes tie at `required_level` (`1/N` random removal).
        tied: bool,
    },
    /// At least one affix in the pool has an ambiguous or unknown `required_level`
    /// that could undercut or tie the lowest known affix.
    Uncertain {
        /// Indices into `Poe2CraftReport::affixes` that could potentially be targeted.
        candidate_indices: Vec<usize>,
        /// Lowest known `required_level` bound among candidates, if any.
        min_known_level: Option<u16>,
    },
}

/// Readiness / risk classification for a craft action row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CraftActionState {
    /// Deterministic, valid craft step with no ambiguity.
    Ready,
    /// Valid craft step, but hits one of multiple tied lowest-ilvl affixes.
    Tied,
    /// Valid craft step, but exact Whittling target cannot be proven due to unresolved ilvl.
    Uncertain,
    /// Unavailable on the current item state (e.g. `< 4` mods for Fracturing Orb).
    Blocked,
}

/// Identifier grouping craft actions for UI display and sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CraftActionKind {
    /// Omen of Whittling + Chaos Orb.
    Whittling,
    /// Omen of Whittling + Omen of Sinistral Erasure + Chaos Orb.
    WhittlingSinistral,
    /// Omen of Whittling + Omen of Dextral Erasure + Chaos Orb.
    WhittlingDextral,
    /// Omen of Sinistral Annulment + Orb of Annulment.
    SinistralAnnulment,
    /// Omen of Dextral Annulment + Orb of Annulment.
    DextralAnnulment,
    /// Omen of Sinistral Exaltation + Exalted Orb.
    SinistralExaltation,
    /// Omen of Dextral Exaltation + Exalted Orb.
    DextralExaltation,
    /// Fracturing Orb.
    FracturingOrb,
    /// Conqueror Bloodvial (Eldra / Komaki / Rithva / Sevira).
    Bloodvial,
    /// Forgemark craft currency.
    Forgemark,
}

/// One live-priced crafting action evaluated against the current PoE 2 rare item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftActionStep {
    /// Action category.
    pub kind: CraftActionKind,
    /// Short primary label (e.g. `"Whittling"`, `"Sinistral Exaltation"`).
    pub label: String,
    /// Concise effect / target summary (e.g. `"Removes of the Brute (ilvl 1)"`).
    pub effect: String,
    /// Readiness or warning state.
    pub state: CraftActionState,
    /// Total live Exchange cost in base currency (omen(s) + orb), when all components are priced.
    pub total_cost_base: Option<f64>,
    /// Breakdown string (e.g. `"Omen 140 + Chaos 8 ex"`), when priced.
    pub cost_detail: Option<String>,
    /// Primary Exchange `market_id` for deep-linking to `Exchange`.
    pub market_id: Option<i64>,
    /// `true` when any priced component quote is thin or stale.
    pub thin: bool,
}

/// Full craft-state analysis for an editable PoE 2 rare copied with `Ctrl+Alt+C`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Poe2CraftReport {
    /// Item class header (e.g. `"Rings"`, `"Quarterstaves"`).
    pub item_class: String,
    /// Item level, if present on the item.
    pub item_level: Option<u16>,
    /// Maximum prefixes (and maximum suffixes) for this rare class (`3` gear, `2` jewels).
    pub slot_cap: usize,
    /// Current count of prefix affixes.
    pub prefix_count: usize,
    /// Current count of suffix affixes.
    pub suffix_count: usize,
    /// `true` when at least one affix is Fractured.
    pub has_fractured: bool,
    /// `true` when the [`ModLevelIndex`] catalog was empty during inspection.
    pub catalog_missing: bool,
    /// Grouped affixes in item display order.
    pub affixes: Vec<InspectedAffix>,
    /// Overall `Omen of Whittling` removal target.
    pub whittling: WhittlingTarget,
    /// Prefix-only `Whittling + Sinistral Erasure` removal target.
    pub whittling_sinistral: WhittlingTarget,
    /// Suffix-only `Whittling + Dextral Erasure` removal target.
    pub whittling_dextral: WhittlingTarget,
    /// Applicable craft actions with live Exchange pricing.
    pub actions: Vec<CraftActionStep>,
}

/// Top-level inspection outcome for a PoE 2 rare item in the Workbench Mod Lab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Poe2CraftInspection {
    /// Item was copied with plain `Ctrl+C`; advanced mod headers (`Ctrl+Alt+C`)
    /// are required for deterministic `ilvl` matching and Omen targeting.
    NeedsAdvancedCopy,
    /// Item cannot be modified by crafting orbs or omens (`Corrupted`, `Mirrored`, `Unidentified`).
    Unmodifiable {
        /// Concise reason label (`"Corrupted"`, `"Mirrored"`, or `"Unidentified"`).
        reason: &'static str,
    },
    /// Full deterministic craft inspection report.
    Ready(Box<Poe2CraftReport>),
}

/// Inspects a PoE 2 rare item for Omen of Whittling, Sinistral/Dextral Omens,
/// Fracturing Orb, Conqueror Bloodvials, and Forgemarks.
///
/// Returns `None` for non-PoE 2 items, non-Rares, or item classes without standard
/// equipment/jewel prefix/suffix caps (Waystones, Tablets, Relics, Flasks, Charms).
#[must_use]
pub fn inspect_poe2_rare(
    game: Game,
    item: &ParsedItem,
    mod_index: &ModLevelIndex,
    prices: &CraftCurrencyPrices,
) -> Option<Poe2CraftInspection> {
    if game != Game::Poe2 || item.rarity != ItemRarity::Rare {
        return None;
    }
    let slot_cap = rare_affix_cap(item)?;

    if item.has_flag(ItemFlag::Unidentified) {
        return Some(Poe2CraftInspection::Unmodifiable {
            reason: "Unidentified",
        });
    }
    if item.has_flag(ItemFlag::Corrupted) {
        return Some(Poe2CraftInspection::Unmodifiable {
            reason: "Corrupted",
        });
    }
    if item.has_flag(ItemFlag::Mirrored) {
        return Some(Poe2CraftInspection::Unmodifiable { reason: "Mirrored" });
    }
    if item.has_flag(ItemFlag::Sanctified) {
        return Some(Poe2CraftInspection::Unmodifiable {
            reason: "Sanctified",
        });
    }
    if !item.has_advanced_mods {
        return Some(Poe2CraftInspection::NeedsAdvancedCopy);
    }

    let Some(mut affixes) = group_rare_affixes(item, mod_index) else {
        return Some(Poe2CraftInspection::NeedsAdvancedCopy);
    };
    let prefix_count = affixes
        .iter()
        .filter(|a| a.slot == AffixSlot::Prefix)
        .count();
    let suffix_count = affixes
        .iter()
        .filter(|a| a.slot == AffixSlot::Suffix)
        .count();
    let has_fractured = item.has_flag(ItemFlag::Fractured) || affixes.iter().any(|a| a.locked);

    let whittling = compute_whittling_target(&affixes, None);
    let whittling_sinistral = compute_whittling_target(&affixes, Some(AffixSlot::Prefix));
    let whittling_dextral = compute_whittling_target(&affixes, Some(AffixSlot::Suffix));

    mark_whittling_flags(
        &mut affixes,
        &whittling,
        &whittling_sinistral,
        &whittling_dextral,
    );

    let actions = build_craft_actions(
        item,
        slot_cap,
        prefix_count,
        suffix_count,
        has_fractured,
        &affixes,
        &whittling,
        &whittling_sinistral,
        &whittling_dextral,
        prices,
    );

    Some(Poe2CraftInspection::Ready(Box::new(Poe2CraftReport {
        item_class: item.item_class.clone(),
        item_level: item.item_level,
        slot_cap,
        prefix_count,
        suffix_count,
        has_fractured,
        catalog_missing: mod_index.is_empty(),
        affixes,
        whittling,
        whittling_sinistral,
        whittling_dextral,
        actions,
    })))
}

struct GroupedRawAffix {
    slot: AffixSlot,
    kind: ModKind,
    tier: Option<u8>,
    name: String,
    lines: Vec<String>,
    ranges: Vec<(f64, f64)>,
    values: Vec<f64>,
}

fn group_rare_affixes(item: &ParsedItem, mod_index: &ModLevelIndex) -> Option<Vec<InspectedAffix>> {
    let mut grouped: Vec<GroupedRawAffix> = Vec::new();
    let mut prev_group: Option<(AffixSlot, u16)> = None;
    let mut prev_named: Option<(AffixSlot, String)> = None;

    for m in &item.mods {
        if !matches!(
            m.kind,
            ModKind::Explicit | ModKind::Fractured | ModKind::Desecrated | ModKind::Crafted
        ) {
            prev_group = None;
            prev_named = None;
            continue;
        }
        // Fail closed when any counted affix lacks advanced tier or Prefix/Suffix slot metadata.
        let tier = m.tier.as_ref()?;
        let slot = tier.slot?;
        let name = tier
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_owned();

        let same_as_prev = if let Some(grp) = tier.group {
            let matched = prev_group == Some((slot, grp));
            prev_group = Some((slot, grp));
            prev_named = None;
            matched
        } else {
            prev_group = None;
            let matched = !name.is_empty() && prev_named.as_ref() == Some(&(slot, name.clone()));
            prev_named = (!name.is_empty()).then(|| (slot, name.clone()));
            matched
        };

        if same_as_prev && let Some(last) = grouped.last_mut() {
            last.lines.push(m.text.clone());
            last.ranges.extend_from_slice(&tier.ranges);
            last.values.extend_from_slice(&m.values);
            if m.kind == ModKind::Fractured {
                last.kind = ModKind::Fractured;
            } else if m.kind == ModKind::Desecrated && last.kind != ModKind::Fractured {
                last.kind = ModKind::Desecrated;
            }
            continue;
        }

        grouped.push(GroupedRawAffix {
            slot,
            kind: m.kind,
            tier: tier.tier,
            name,
            lines: vec![m.text.clone()],
            ranges: tier.ranges.clone(),
            values: m.values.clone(),
        });
    }

    let class_tags = item_class_spawn_tags(item);
    Some(
        grouped
            .into_iter()
            .map(|g| {
                let ilvl = resolve_affix_ilvl(&g, item.item_level, &class_tags, mod_index);
                let display_name = if g.name.is_empty() {
                    g.lines.first().cloned().unwrap_or_default()
                } else {
                    g.name
                };
                InspectedAffix {
                    slot: g.slot,
                    kind: g.kind,
                    tier: g.tier,
                    name: display_name,
                    lines: g.lines,
                    ilvl,
                    locked: g.kind == ModKind::Fractured,
                    whittling_target: false,
                    slot_whittling_target: false,
                }
            })
            .collect(),
    )
}

fn domain_matches_kind(domain: &str, kind: ModKind) -> bool {
    match kind {
        ModKind::Desecrated => domain == "desecrated",
        ModKind::Crafted => domain == "crafted",
        _ => matches!(domain, "item" | "misc"),
    }
}

fn entry_eligible_for_class(entry: &ModLevelCatalogEntry, class_tags: &[&str]) -> bool {
    if entry.spawn_tags.is_empty() {
        return true;
    }
    for raw in &entry.spawn_tags {
        if let Some(excluded) = raw.strip_prefix('!') {
            if excluded != "default" && class_tags.contains(&excluded) {
                return false;
            }
        } else if class_tags.contains(&raw.as_str()) {
            return true;
        }
    }
    false
}

fn entry_has_specific_class_tag(entry: &ModLevelCatalogEntry, class_tags: &[&str]) -> bool {
    for raw in &entry.spawn_tags {
        if let Some(excluded) = raw.strip_prefix('!') {
            if excluded != "default" && class_tags.contains(&excluded) {
                return false;
            }
        } else if raw != "default" && class_tags.contains(&raw.as_str()) {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_lines)]
fn resolve_affix_ilvl(
    affix: &GroupedRawAffix,
    item_level: Option<u16>,
    class_tags: &[&str],
    mod_index: &ModLevelIndex,
) -> ResolvedIlvl {
    if affix.name.is_empty() || mod_index.is_empty() {
        return ResolvedIlvl::Unknown;
    }

    // 1. Strict domain filter (no cross-domain fallback between desecrated/crafted/item).
    let mut pool: Vec<&ModLevelCatalogEntry> = mod_index
        .candidates(affix.slot, &affix.name)
        .into_iter()
        .filter(|e| domain_matches_kind(&e.domain, affix.kind))
        .collect();
    if pool.is_empty() {
        return ResolvedIlvl::Unknown;
    }

    // 2. Class eligibility respecting RePoE first-match-wins `!tag` exclusions while
    // retaining `"default"` and empty-`spawn_tags` (Essence/Conqueror) candidates.
    let has_specific_class = class_tags.iter().any(|&t| t != "default");
    if has_specific_class {
        let eligible: Vec<&ModLevelCatalogEntry> = pool
            .iter()
            .copied()
            .filter(|e| entry_eligible_for_class(e, class_tags))
            .collect();
        if eligible.is_empty() {
            return ResolvedIlvl::Unknown;
        }
        pool = eligible;
    }

    // 3. Match Ctrl+Alt+C `(min-max)` stat ranges 1-to-1 BEFORE applying `ilvl` or
    // specific-tag tie-breakers so Essence/Conqueror mods aren't pruned prematurely.
    // Prefer unscaled (`x1`) matches first; only fall back to RePoE scaled (`x60`/`x100`)
    // matching when no candidate in `pool` matches unscaled.
    if !affix.ranges.is_empty() {
        let filter_ranges = |allow_scaled: bool| -> Vec<&ModLevelCatalogEntry> {
            let exact_arity: Vec<&ModLevelCatalogEntry> = pool
                .iter()
                .copied()
                .filter(|e| {
                    let variable_stats = e.stat_ranges.iter().filter(|s| s.min != s.max).count();
                    variable_stats == affix.ranges.len()
                        && ranges_match_entry(&affix.ranges, &e.stat_ranges, allow_scaled)
                })
                .collect();
            if !exact_arity.is_empty() {
                return exact_arity;
            }
            pool.iter()
                .copied()
                .filter(|e| ranges_match_entry(&affix.ranges, &e.stat_ranges, allow_scaled))
                .collect()
        };
        let matched = {
            let unscaled = filter_ranges(false);
            if unscaled.is_empty() {
                filter_ranges(true)
            } else {
                unscaled
            }
        };
        if !matched.is_empty() {
            pool = matched;
        }
    }
    if distinct_levels(&pool).len() > 1 && !affix.values.is_empty() {
        let unscaled: Vec<&ModLevelCatalogEntry> = pool
            .iter()
            .copied()
            .filter(|e| values_fit_entry(&affix.values, &e.stat_ranges, false))
            .collect();
        let val_matched = if unscaled.is_empty() {
            pool.iter()
                .copied()
                .filter(|e| values_fit_entry(&affix.values, &e.stat_ranges, true))
                .collect()
        } else {
            unscaled
        };
        if !val_matched.is_empty() {
            pool = val_matched;
        }
    }

    // 4. Tie-breakers when multiple distinct required_levels still remain:
    // prefer natural `required_level <= item_level` and specific class tags over `"default"`/`[]`.
    if distinct_levels(&pool).len() > 1
        && let Some(ilvl) = item_level
    {
        let ilvl_filtered: Vec<&ModLevelCatalogEntry> = pool
            .iter()
            .copied()
            .filter(|e| e.required_level <= ilvl)
            .collect();
        if !ilvl_filtered.is_empty() {
            pool = ilvl_filtered;
        }
    }
    if distinct_levels(&pool).len() > 1 && has_specific_class {
        let specific: Vec<&ModLevelCatalogEntry> = pool
            .iter()
            .copied()
            .filter(|e| entry_has_specific_class_tag(e, class_tags))
            .collect();
        if !specific.is_empty() {
            pool = specific;
        }
    }

    let levels = distinct_levels(&pool);
    match levels.len() {
        0 => ResolvedIlvl::Unknown,
        1 => ResolvedIlvl::Exact(*levels.iter().next().unwrap_or(&0)),
        _ => ResolvedIlvl::Ambiguous {
            min: *levels.iter().next().unwrap_or(&0),
            max: *levels.iter().next_back().unwrap_or(&0),
        },
    }
}

fn distinct_levels(pool: &[&ModLevelCatalogEntry]) -> BTreeSet<u16> {
    pool.iter().map(|e| e.required_level).collect()
}

/// Tolerance in RePoE stat-units accounting for 1-decimal UI display rounding
/// (`+/-0.05 * 60 = 3.0` per minute, `+/-0.05 * 100 = 5.0` for hundredths).
fn repoe_scale_tolerance(scale: f64) -> f64 {
    if (scale - 60.0).abs() < 1e-6 {
        3.5
    } else if (scale - 100.0).abs() < 1e-6 {
        5.0
    } else {
        0.5
    }
}

fn can_try_repoe_scaling(vals: &[f64], s_min: f64, s_max: f64) -> bool {
    let large_repoe_range = s_min.abs() >= 10.0 || s_max.abs() >= 10.0;
    let small_or_fractional = vals
        .iter()
        .all(|&v| (v - v.round()).abs() > 1e-6 || v.abs() <= 50.0);
    large_repoe_range && small_or_fractional
}

fn range_matches_stat((lo, hi): (f64, f64), stat: &ModLevelStatRange, allow_scaled: bool) -> bool {
    let (p_min, p_max) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    #[allow(clippy::cast_precision_loss)]
    let (s_min, s_max) = (stat.min as f64, stat.max as f64);
    let matches_at_scale = |scale: f64| {
        let a = p_min * scale;
        let b = p_max * scale;
        let tol = repoe_scale_tolerance(scale);
        let direct = (a - s_min).abs() <= tol && (b - s_max).abs() <= tol;
        let negated = (a - (-s_max)).abs() <= tol && (b - (-s_min)).abs() <= tol;
        direct || negated
    };
    if matches_at_scale(1.0) {
        return true;
    }
    allow_scaled
        && can_try_repoe_scaling(&[p_min, p_max], s_min, s_max)
        && (matches_at_scale(60.0) || matches_at_scale(100.0))
}

fn match_ranges_backtrack(
    parsed: &[(f64, f64)],
    pos: usize,
    stats: &[ModLevelStatRange],
    used: &mut [bool],
    allow_scaled: bool,
) -> bool {
    if pos == parsed.len() {
        return true;
    }
    for (idx, stat) in stats.iter().enumerate() {
        if !used[idx] && range_matches_stat(parsed[pos], stat, allow_scaled) {
            used[idx] = true;
            if match_ranges_backtrack(parsed, pos + 1, stats, used, allow_scaled) {
                return true;
            }
            used[idx] = false;
        }
    }
    false
}

fn ranges_match_entry(
    parsed: &[(f64, f64)],
    stats: &[ModLevelStatRange],
    allow_scaled: bool,
) -> bool {
    if parsed.is_empty() || stats.len() < parsed.len() {
        return false;
    }
    let mut used = vec![false; stats.len()];
    match_ranges_backtrack(parsed, 0, stats, &mut used, allow_scaled)
}

fn value_fits_stat(value: f64, stat: &ModLevelStatRange, allow_scaled: bool) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let (s_min, s_max) = (stat.min as f64, stat.max as f64);
    let fits_at_scale = |scale: f64| {
        let v = value * scale;
        let tol = repoe_scale_tolerance(scale);
        let direct = v >= s_min - tol && v <= s_max + tol;
        let negated = v >= -s_max - tol && v <= -s_min + tol;
        direct || negated
    };
    if fits_at_scale(1.0) {
        return true;
    }
    allow_scaled
        && can_try_repoe_scaling(&[value], s_min, s_max)
        && (fits_at_scale(60.0) || fits_at_scale(100.0))
}

fn match_values_backtrack(
    values: &[f64],
    pos: usize,
    stats: &[ModLevelStatRange],
    used: &mut [bool],
    allow_scaled: bool,
) -> bool {
    if pos == values.len() {
        return true;
    }
    for (idx, stat) in stats.iter().enumerate() {
        if !used[idx] && value_fits_stat(values[pos], stat, allow_scaled) {
            used[idx] = true;
            if match_values_backtrack(values, pos + 1, stats, used, allow_scaled) {
                return true;
            }
            used[idx] = false;
        }
    }
    false
}

fn values_fit_entry(values: &[f64], stats: &[ModLevelStatRange], allow_scaled: bool) -> bool {
    if values.is_empty() || stats.len() < values.len() {
        return false;
    }
    let mut used = vec![false; stats.len()];
    match_values_backtrack(values, 0, stats, &mut used, allow_scaled)
}

fn item_class_spawn_tags(item: &ParsedItem) -> Vec<&'static str> {
    let mut tags: Vec<&'static str> = match item.item_class.as_str() {
        "Rings" => vec!["ring", "jewellery", "default"],
        "Amulets" => vec!["amulet", "jewellery", "default"],
        "Belts" => vec!["belt", "jewellery", "default"],
        "Body Armours" => vec!["body_armour", "armour", "default"],
        "Helmets" => vec!["helmet", "armour", "default"],
        "Gloves" => vec!["gloves", "armour", "default"],
        "Boots" => vec!["boots", "armour", "default"],
        "Shields" | "Crest Shields" | "Targes" | "Tower Shields" => {
            vec!["shield", "armour", "default"]
        }
        "Bucklers" => vec!["buckler", "shield", "armour", "default"],
        "Foci" => vec!["focus", "armour", "int_armour", "default"],
        "Quivers" => vec!["quiver", "default"],
        "Bows" => vec!["bow", "ranged", "two_hand_weapon", "weapon", "default"],
        "Crossbows" => vec!["crossbow", "ranged", "two_hand_weapon", "weapon", "default"],
        "Wands" => vec![
            "wand",
            "one_hand_weapon",
            "caster_weapon",
            "weapon",
            "default",
        ],
        "Staves" => vec![
            "staff",
            "two_hand_weapon",
            "caster_weapon",
            "weapon",
            "default",
        ],
        "Quarterstaves" => vec![
            "warstaff",
            "quarterstaff",
            "two_hand_weapon",
            "weapon",
            "default",
        ],
        "Sceptres" => vec!["sceptre", "one_hand_weapon", "weapon", "default"],
        "One Hand Maces" => vec!["mace", "one_hand_weapon", "weapon", "default"],
        "Two Hand Maces" => vec![
            "two_hand_mace",
            "mace",
            "two_hand_weapon",
            "weapon",
            "default",
        ],
        "One Hand Swords" => vec!["sword", "one_hand_weapon", "weapon", "default"],
        "Two Hand Swords" => vec![
            "two_hand_sword",
            "sword",
            "two_hand_weapon",
            "weapon",
            "default",
        ],
        "One Hand Axes" => vec!["axe", "one_hand_weapon", "weapon", "default"],
        "Two Hand Axes" => vec![
            "two_hand_axe",
            "axe",
            "two_hand_weapon",
            "weapon",
            "default",
        ],
        "Daggers" => vec!["dagger", "one_hand_weapon", "weapon", "default"],
        "Claws" => vec!["claw", "one_hand_weapon", "weapon", "default"],
        "Spears" => vec!["spear", "one_hand_weapon", "weapon", "default"],
        "Flails" => vec!["flail", "one_hand_weapon", "weapon", "default"],
        "Talismans" => vec!["talisman", "two_hand_weapon", "weapon", "default"],
        other if other.contains("Jewel") => {
            vec!["jewel", "strjewel", "dexjewel", "intjewel", "default"]
        }
        _ => vec!["default"],
    };

    if let Some(def) = item.defences.as_ref() {
        let has_armour = def.armour.is_some_and(|v| v > 0);
        let has_evasion = def.evasion.is_some_and(|v| v > 0);
        let has_shield = def.energy_shield.is_some_and(|v| v > 0);
        match (has_armour, has_evasion, has_shield) {
            (true, false, false) => tags.push("str_armour"),
            (false, true, false) => tags.push("dex_armour"),
            (false, false, true) => tags.push("int_armour"),
            (true, true, false) => tags.push("str_dex_armour"),
            (true, false, true) => tags.push("str_int_armour"),
            (false, true, true) => tags.push("dex_int_armour"),
            (true, true, true) => tags.push("str_dex_int_armour"),
            (false, false, false) => {}
        }
    }
    tags
}

fn compute_whittling_target(
    affixes: &[InspectedAffix],
    slot_filter: Option<AffixSlot>,
) -> WhittlingTarget {
    let pool: Vec<(usize, &InspectedAffix)> = affixes
        .iter()
        .enumerate()
        .filter(|(_, a)| !a.locked && slot_filter.is_none_or(|s| a.slot == s))
        .collect();
    if pool.is_empty() {
        return WhittlingTarget::NoRemovableAffixes;
    }

    let min_upper = pool.iter().filter_map(|(_, a)| a.ilvl.max_level()).min();
    let has_unknown = pool.iter().any(|(_, a)| a.ilvl == ResolvedIlvl::Unknown);

    if has_unknown {
        let candidates: Vec<usize> = pool
            .iter()
            .filter_map(|&(idx, a)| match (a.ilvl.min_level(), min_upper) {
                (Some(lo), Some(hi)) if lo > hi => None,
                _ => Some(idx),
            })
            .collect();
        let min_known = pool.iter().filter_map(|(_, a)| a.ilvl.min_level()).min();
        return WhittlingTarget::Uncertain {
            candidate_indices: candidates,
            min_known_level: min_known,
        };
    }

    let Some(min_upper) = min_upper else {
        return WhittlingTarget::NoRemovableAffixes;
    };

    let contenders: Vec<(usize, &InspectedAffix)> = pool
        .iter()
        .copied()
        .filter(|(_, a)| a.ilvl.min_level().is_some_and(|lo| lo <= min_upper))
        .collect();

    let all_exact_at_min = contenders
        .iter()
        .all(|(_, a)| a.ilvl == ResolvedIlvl::Exact(min_upper));

    // When only one contender has `min_level <= min_upper`, every other affix in
    // the pool has strictly higher required level - so even an `Ambiguous` sole
    // contender is deterministically the lowest-ilvl target.
    if contenders.len() == 1 || (all_exact_at_min && !contenders.is_empty()) {
        let indices: Vec<usize> = contenders.iter().map(|&(idx, _)| idx).collect();
        let tied = indices.len() > 1;
        WhittlingTarget::Deterministic {
            indices,
            required_level: min_upper,
            tied,
        }
    } else {
        let min_known = contenders
            .iter()
            .filter_map(|(_, a)| a.ilvl.min_level())
            .min();
        WhittlingTarget::Uncertain {
            candidate_indices: contenders.iter().map(|&(idx, _)| idx).collect(),
            min_known_level: min_known,
        }
    }
}

fn mark_whittling_flags(
    affixes: &mut [InspectedAffix],
    overall: &WhittlingTarget,
    sinistral: &WhittlingTarget,
    dextral: &WhittlingTarget,
) {
    for &idx in target_indices(overall) {
        if let Some(a) = affixes.get_mut(idx) {
            a.whittling_target = true;
        }
    }
    for &idx in target_indices(sinistral) {
        if let Some(a) = affixes.get_mut(idx) {
            a.slot_whittling_target = true;
        }
    }
    for &idx in target_indices(dextral) {
        if let Some(a) = affixes.get_mut(idx) {
            a.slot_whittling_target = true;
        }
    }
}

fn target_indices(target: &WhittlingTarget) -> &[usize] {
    match target {
        WhittlingTarget::NoRemovableAffixes => &[],
        WhittlingTarget::Deterministic { indices, .. } => indices,
        WhittlingTarget::Uncertain {
            candidate_indices, ..
        } => candidate_indices,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_craft_actions(
    item: &ParsedItem,
    slot_cap: usize,
    prefix_count: usize,
    suffix_count: usize,
    has_fractured: bool,
    affixes: &[InspectedAffix],
    whittling: &WhittlingTarget,
    whittling_sinistral: &WhittlingTarget,
    whittling_dextral: &WhittlingTarget,
    prices: &CraftCurrencyPrices,
) -> Vec<CraftActionStep> {
    let mut actions = Vec::new();
    let removable_prefixes = affixes
        .iter()
        .filter(|a| !a.locked && a.slot == AffixSlot::Prefix)
        .count();
    let removable_suffixes = affixes
        .iter()
        .filter(|a| !a.locked && a.slot == AffixSlot::Suffix)
        .count();

    push_whittling_actions(
        &mut actions,
        removable_prefixes,
        removable_suffixes,
        affixes,
        whittling,
        whittling_sinistral,
        whittling_dextral,
        prices,
    );
    push_slot_omen_actions(
        &mut actions,
        slot_cap,
        prefix_count,
        suffix_count,
        removable_prefixes,
        removable_suffixes,
        affixes,
        prices,
    );
    push_fracture_action(&mut actions, has_fractured, affixes, prices);
    push_bloodvial_and_forgemark_actions(&mut actions, item, prices);
    actions
}

#[allow(clippy::too_many_arguments)]
fn push_whittling_actions(
    actions: &mut Vec<CraftActionStep>,
    removable_prefixes: usize,
    removable_suffixes: usize,
    affixes: &[InspectedAffix],
    whittling: &WhittlingTarget,
    whittling_sinistral: &WhittlingTarget,
    whittling_dextral: &WhittlingTarget,
    prices: &CraftCurrencyPrices,
) {
    let sole_removal_effect = |slot_filter: Option<AffixSlot>| -> String {
        let affix = affixes
            .iter()
            .find(|a| !a.locked && slot_filter.is_none_or(|s| a.slot == s));
        match affix {
            Some(a) => match a.ilvl {
                ResolvedIlvl::Exact(lvl) => format!("Removes {} (ilvl {lvl})", a.name),
                ResolvedIlvl::Ambiguous { min, max } => {
                    format!("Removes {} (ilvl {min}–{max})", a.name)
                }
                ResolvedIlvl::Unknown => format!("Removes {}", a.name),
            },
            None => "Removes sole affix".to_owned(),
        }
    };

    let total_removable = removable_prefixes + removable_suffixes;
    if total_removable > 1 {
        actions.push(build_whittling_action(
            CraftActionKind::Whittling,
            "Whittling",
            whittling,
            affixes,
            &[
                ("Whittling", prices.omen_of_whittling.as_ref()),
                ("Chaos", prices.chaos_orb.as_ref()),
            ],
            &prices.base_unit,
        ));
    } else if total_removable == 1 {
        actions.push(build_priced_action(
            CraftActionKind::Whittling,
            "Chaos Orb",
            sole_removal_effect(None),
            CraftActionState::Ready,
            &[("Chaos", prices.chaos_orb.as_ref())],
            &prices.base_unit,
        ));
    }

    if removable_prefixes > 1 {
        actions.push(build_whittling_action(
            CraftActionKind::WhittlingSinistral,
            "Whittling + Sinistral Erasure",
            whittling_sinistral,
            affixes,
            &[
                ("Whittling", prices.omen_of_whittling.as_ref()),
                ("Sinistral", prices.omen_of_sinistral_erasure.as_ref()),
                ("Chaos", prices.chaos_orb.as_ref()),
            ],
            &prices.base_unit,
        ));
    } else if removable_prefixes == 1 {
        actions.push(build_priced_action(
            CraftActionKind::WhittlingSinistral,
            "Sinistral Erasure",
            sole_removal_effect(Some(AffixSlot::Prefix)),
            CraftActionState::Ready,
            &[
                ("Sinistral", prices.omen_of_sinistral_erasure.as_ref()),
                ("Chaos", prices.chaos_orb.as_ref()),
            ],
            &prices.base_unit,
        ));
    }

    if removable_suffixes > 1 {
        actions.push(build_whittling_action(
            CraftActionKind::WhittlingDextral,
            "Whittling + Dextral Erasure",
            whittling_dextral,
            affixes,
            &[
                ("Whittling", prices.omen_of_whittling.as_ref()),
                ("Dextral", prices.omen_of_dextral_erasure.as_ref()),
                ("Chaos", prices.chaos_orb.as_ref()),
            ],
            &prices.base_unit,
        ));
    } else if removable_suffixes == 1 {
        actions.push(build_priced_action(
            CraftActionKind::WhittlingDextral,
            "Dextral Erasure",
            sole_removal_effect(Some(AffixSlot::Suffix)),
            CraftActionState::Ready,
            &[
                ("Dextral", prices.omen_of_dextral_erasure.as_ref()),
                ("Chaos", prices.chaos_orb.as_ref()),
            ],
            &prices.base_unit,
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn push_slot_omen_actions(
    actions: &mut Vec<CraftActionStep>,
    slot_cap: usize,
    prefix_count: usize,
    suffix_count: usize,
    removable_prefixes: usize,
    removable_suffixes: usize,
    affixes: &[InspectedAffix],
    prices: &CraftCurrencyPrices,
) {
    if removable_prefixes > 0 {
        let effect = if removable_prefixes == 1 {
            let name = affixes
                .iter()
                .find(|a| !a.locked && a.slot == AffixSlot::Prefix)
                .map_or("prefix", |a| a.name.as_str());
            format!("Guaranteed remove {name}")
        } else {
            format!("1/{removable_prefixes} removable prefix")
        };
        actions.push(build_priced_action(
            CraftActionKind::SinistralAnnulment,
            "Sinistral Annulment",
            effect,
            CraftActionState::Ready,
            &[
                (
                    "Sinistral Annul",
                    prices.omen_of_sinistral_annulment.as_ref(),
                ),
                ("Annul", prices.orb_of_annulment.as_ref()),
            ],
            &prices.base_unit,
        ));
    }

    if removable_suffixes > 0 {
        let effect = if removable_suffixes == 1 {
            let name = affixes
                .iter()
                .find(|a| !a.locked && a.slot == AffixSlot::Suffix)
                .map_or("suffix", |a| a.name.as_str());
            format!("Guaranteed remove {name}")
        } else {
            format!("1/{removable_suffixes} removable suffix")
        };
        actions.push(build_priced_action(
            CraftActionKind::DextralAnnulment,
            "Dextral Annulment",
            effect,
            CraftActionState::Ready,
            &[
                ("Dextral Annul", prices.omen_of_dextral_annulment.as_ref()),
                ("Annul", prices.orb_of_annulment.as_ref()),
            ],
            &prices.base_unit,
        ));
    }

    if prefix_count < slot_cap {
        actions.push(build_priced_action(
            CraftActionKind::SinistralExaltation,
            "Sinistral Exaltation",
            format!("Guaranteed prefix (P{}/{slot_cap})", prefix_count + 1),
            CraftActionState::Ready,
            &[
                (
                    "Sinistral Exalt",
                    prices.omen_of_sinistral_exaltation.as_ref(),
                ),
                ("Exalt", prices.exalted_orb.as_ref()),
            ],
            &prices.base_unit,
        ));
    }

    if suffix_count < slot_cap {
        actions.push(build_priced_action(
            CraftActionKind::DextralExaltation,
            "Dextral Exaltation",
            format!("Guaranteed suffix (S{}/{slot_cap})", suffix_count + 1),
            CraftActionState::Ready,
            &[
                ("Dextral Exalt", prices.omen_of_dextral_exaltation.as_ref()),
                ("Exalt", prices.exalted_orb.as_ref()),
            ],
            &prices.base_unit,
        ));
    }
}

fn push_fracture_action(
    actions: &mut Vec<CraftActionStep>,
    has_fractured: bool,
    affixes: &[InspectedAffix],
    prices: &CraftCurrencyPrices,
) {
    if has_fractured {
        return;
    }
    let explicit_count = affixes
        .iter()
        .filter(|a| matches!(a.kind, ModKind::Explicit | ModKind::Desecrated))
        .count();
    let (state, effect) = if explicit_count >= 4 {
        (
            CraftActionState::Ready,
            format!("Locks 1/{explicit_count} explicit mod"),
        )
    } else {
        (
            CraftActionState::Blocked,
            format!("Requires 4+ explicit mods ({explicit_count}/4)"),
        )
    };
    actions.push(build_priced_action(
        CraftActionKind::FracturingOrb,
        "Fracturing Orb",
        effect,
        state,
        &[("Fracturing Orb", prices.fracturing_orb.as_ref())],
        &prices.base_unit,
    ));
}

fn push_bloodvial_and_forgemark_actions(
    actions: &mut Vec<CraftActionStep>,
    item: &ParsedItem,
    prices: &CraftCurrencyPrices,
) {
    if item.item_class.contains("Jewel") {
        return;
    }
    let is_jewellery = matches!(item.item_class.as_str(), "Rings" | "Amulets" | "Belts");
    if is_jewellery {
        if let Some(q) = prices.bloodvial_sevira.as_ref() {
            actions.push(build_priced_action(
                CraftActionKind::Bloodvial,
                "Bloodvial of Sevira",
                "Jewellery Conqueror mod pool".to_owned(),
                CraftActionState::Ready,
                &[("Sevira", Some(q))],
                &prices.base_unit,
            ));
        }
    } else {
        for (label, pool, quote) in [
            (
                "Bloodvial of Eldra",
                "Ezomyte Conqueror pool",
                prices.bloodvial_eldra.as_ref(),
            ),
            (
                "Bloodvial of Komaki",
                "Karui Conqueror pool",
                prices.bloodvial_komaki.as_ref(),
            ),
            (
                "Bloodvial of Rithva",
                "Maraketh Conqueror pool",
                prices.bloodvial_rithva.as_ref(),
            ),
        ] {
            if let Some(q) = quote {
                actions.push(build_priced_action(
                    CraftActionKind::Bloodvial,
                    label,
                    pool.to_owned(),
                    CraftActionState::Ready,
                    &[(label, Some(q))],
                    &prices.base_unit,
                ));
            }
        }
    }

    for fm in prices.forgemarks.iter().take(2) {
        actions.push(build_priced_action(
            CraftActionKind::Forgemark,
            &fm.name,
            "Forgemark craft".to_owned(),
            CraftActionState::Ready,
            &[(fm.name.as_str(), Some(fm))],
            &prices.base_unit,
        ));
    }
}

fn build_whittling_action(
    kind: CraftActionKind,
    label: &str,
    target: &WhittlingTarget,
    affixes: &[InspectedAffix],
    components: &[(&str, Option<&CraftPriceQuote>)],
    base_unit: &str,
) -> CraftActionStep {
    let (state, effect) = match target {
        WhittlingTarget::NoRemovableAffixes => (
            CraftActionState::Blocked,
            "No removable affixes in slot".to_owned(),
        ),
        WhittlingTarget::Deterministic {
            indices,
            required_level,
            tied,
        } => {
            let names: Vec<&str> = indices
                .iter()
                .filter_map(|&idx| affixes.get(idx))
                .map(|a| a.name.as_str())
                .collect();
            if *tied {
                (
                    CraftActionState::Tied,
                    format!(
                        "Tie 1/{} (ilvl {required_level}): {}",
                        names.len(),
                        names.join(" / ")
                    ),
                )
            } else {
                let first_affix = indices.first().and_then(|&idx| affixes.get(idx));
                let first = first_affix.map_or("affix", |a| a.name.as_str());
                let ilvl_desc = match first_affix.map(|a| a.ilvl) {
                    Some(ResolvedIlvl::Ambiguous { min, max }) => format!("{min}–{max}"),
                    _ => required_level.to_string(),
                };
                (
                    CraftActionState::Ready,
                    format!("Removes {first} (ilvl {ilvl_desc})"),
                )
            }
        }
        WhittlingTarget::Uncertain {
            candidate_indices,
            min_known_level,
        } => {
            let suffix = min_known_level.map_or_default(|l| format!(" (lowest known ilvl {l})"));
            (
                CraftActionState::Uncertain,
                format!(
                    "Uncertain target · {} candidates{suffix}",
                    candidate_indices.len()
                ),
            )
        }
    };

    build_priced_action(kind, label, effect, state, components, base_unit)
}

fn build_priced_action(
    kind: CraftActionKind,
    label: &str,
    effect: String,
    state: CraftActionState,
    components: &[(&str, Option<&CraftPriceQuote>)],
    base_unit: &str,
) -> CraftActionStep {
    let all_priced = !components.is_empty() && components.iter().all(|(_, q)| q.is_some());
    let total_cost_base = all_priced.then(|| {
        components
            .iter()
            .filter_map(|(_, q)| q.map(|v| v.base_price))
            .sum::<f64>()
    });
    let thin = components.iter().filter_map(|(_, q)| *q).any(|q| q.thin);
    let market_id = components
        .iter()
        .find_map(|(_, q)| q.and_then(|v| v.market_id));
    let cost_detail = if all_priced && components.len() > 1 {
        let unit = if base_unit.is_empty() {
            "ex"
        } else {
            base_unit
        };
        let parts: Vec<String> = components
            .iter()
            .filter_map(|(short, q)| q.map(|v| format!("{short} {:.1}", v.base_price)))
            .collect();
        Some(format!("{} {unit}", parts.join(" + ")))
    } else {
        None
    };

    CraftActionStep {
        kind,
        label: label.to_owned(),
        effect,
        state,
        total_cost_base,
        cost_detail,
        market_id,
        thin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_parser::parse_item_text;
    use crate::price_check::PriceIndexResponse;

    fn sample_mod_index() -> ModLevelIndex {
        ModLevelIndex::from_entries(vec![
            ModLevelCatalogEntry {
                mod_id: "LifeRingHigh".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Rapturous".to_owned(),
                required_level: 72,
                group_name: "IncreasedLife".to_owned(),
                spawn_tags: vec!["ring".to_owned(), "amulet".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 100, max: 119 }],
            },
            ModLevelCatalogEntry {
                mod_id: "LifeArmourHigh".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Rapturous".to_owned(),
                required_level: 81,
                group_name: "IncreasedLife".to_owned(),
                spawn_tags: vec!["body_armour".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 150, max: 174 }],
            },
            ModLevelCatalogEntry {
                mod_id: "ManaLow".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Beryl".to_owned(),
                required_level: 11,
                group_name: "IncreasedMana".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 20, max: 35 }],
            },
            ModLevelCatalogEntry {
                mod_id: "LightRadiusT1".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of the Sun".to_owned(),
                required_level: 5,
                group_name: "LightRadius".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 10, max: 15 }],
            },
            ModLevelCatalogEntry {
                mod_id: "FireResHigh".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of the Magma".to_owned(),
                required_level: 60,
                group_name: "FireResistance".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 36, max: 40 }],
            },
            ModLevelCatalogEntry {
                mod_id: "StrengthTie".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of the Brute".to_owned(),
                required_level: 11,
                group_name: "Strength".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 5, max: 8 }],
            },
        ])
    }

    fn sample_prices() -> CraftCurrencyPrices {
        let entries = vec![
            ("Chaos Orb", 8.0, 101),
            ("Exalted Orb", 1.0, 102),
            ("Orb of Annulment", 18.0, 103),
            ("Fracturing Orb", 240.0, 104),
            ("Omen of Whittling", 320.0, 201),
            ("Omen of Sinistral Erasure", 110.0, 202),
            ("Omen of Dextral Erasure", 95.0, 203),
            ("Omen of Sinistral Annulment", 80.0, 204),
            ("Omen of Dextral Annulment", 75.0, 205),
            ("Omen of Sinistral Exaltation", 12.0, 206),
            ("Omen of Dextral Exaltation", 14.0, 207),
            ("Bloodvial of Sevira", 45.0, 301),
            ("Bloodvial of Eldra", 55.0, 302),
        ]
        .into_iter()
        .map(|(name, price, mid)| PriceIndexEntry {
            lookup_key: named_lookup_key(name),
            display_name: name.to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(price),
            divine_value: Some(price / 100.0),
            exchange_buy: Some(price),
            exchange_sell: Some(price * 0.95),
            listings: None,
            volume_24h: Some(25.0),
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: Some(mid),
            stale: false,
            profit_hooks: Vec::new(),
        })
        .collect();

        let resp = PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(100.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: None,
            entries,
        };
        CraftCurrencyPrices::from_price_index(&PriceIndexLookup::from_response(resp))
    }

    const ADVANCED_RING: &str = "\
Item Class: Rings
Rarity: Rare
Miracle Loop
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Rapturous\" (Tier: 1) — Life }
+112(100-119) to maximum Life
{ Prefix Modifier \"Beryl\" (Tier: 7) — Mana }
+28(20-35) to maximum Mana
{ Suffix Modifier \"of the Sun\" (Tier: 1) }
12(10-15)% increased Light Radius
{ Suffix Modifier \"of the Magma\" (Tier: 2) — Elemental, Fire, Resistance }
+38(36-40)% to Fire Resistance";

    const PLAIN_RING: &str = "\
Item Class: Rings
Rarity: Rare
Miracle Loop
Ruby Ring
--------
Item Level: 82
--------
+112 to maximum Life
+28 to maximum Mana
12% increased Light Radius
+38% to Fire Resistance";

    #[test]
    fn plain_ctrl_c_returns_needs_advanced_copy() {
        let item = parse_item_text(PLAIN_RING).expect("parse plain ring");
        let res = inspect_poe2_rare(Game::Poe2, &item, &sample_mod_index(), &sample_prices());
        assert_eq!(res, Some(Poe2CraftInspection::NeedsAdvancedCopy));
    }

    #[test]
    fn poe1_or_non_rare_or_waystone_returns_none() {
        let item = parse_item_text(ADVANCED_RING).expect("parse");
        assert_eq!(
            inspect_poe2_rare(Game::Poe1, &item, &sample_mod_index(), &sample_prices()),
            None
        );

        let waystone = parse_item_text(
            "Item Class: Waystones\nRarity: Rare\nDoom Path\nWaystone (Tier 15)\n--------\nWaystone Tier: 15\n--------\n+20% Pack Size",
        )
        .expect("parse waystone");
        assert_eq!(
            inspect_poe2_rare(Game::Poe2, &waystone, &sample_mod_index(), &sample_prices()),
            None
        );
    }

    #[test]
    fn corrupted_and_mirrored_return_unmodifiable() {
        let corrupted = format!("{ADVANCED_RING}\n--------\nCorrupted");
        let item = parse_item_text(&corrupted).expect("parse corrupted");
        assert_eq!(
            inspect_poe2_rare(Game::Poe2, &item, &sample_mod_index(), &sample_prices()),
            Some(Poe2CraftInspection::Unmodifiable {
                reason: "Corrupted"
            })
        );
    }

    #[test]
    fn whittling_targets_lowest_ilvl_even_when_tier_1_and_disambiguates_by_class() {
        let item = parse_item_text(ADVANCED_RING).expect("parse advanced ring");
        let Some(Poe2CraftInspection::Ready(report)) =
            inspect_poe2_rare(Game::Poe2, &item, &sample_mod_index(), &sample_prices())
        else {
            panic!("expected Ready craft report");
        };

        assert_eq!(report.slot_cap, 3);
        assert_eq!(report.prefix_count, 2);
        assert_eq!(report.suffix_count, 2);
        // Rapturous on Ring resolves to ilvl 72 (not Body Armour's ilvl 81)
        assert_eq!(report.affixes[0].ilvl, ResolvedIlvl::Exact(72));
        // Overall Whittling picks "of the Sun" (Tier 1, ilvl 5) over "Beryl" (Tier 7, ilvl 11)
        assert_eq!(
            report.whittling,
            WhittlingTarget::Deterministic {
                indices: vec![2],
                required_level: 5,
                tied: false,
            }
        );
        assert!(report.affixes[2].whittling_target);
        // Sinistral Erasure restricts Whittling to prefixes -> picks "Beryl" (ilvl 11)
        assert_eq!(
            report.whittling_sinistral,
            WhittlingTarget::Deterministic {
                indices: vec![1],
                required_level: 11,
                tied: false,
            }
        );
        // Check pricing on Whittling (320 + 8 = 328 ex) and Bloodvial of Sevira on Ring
        let whittle = report
            .actions
            .iter()
            .find(|a| a.kind == CraftActionKind::Whittling)
            .expect("whittling action");
        assert_eq!(whittle.total_cost_base, Some(328.0));
        assert_eq!(whittle.market_id, Some(201));

        let sevira = report
            .actions
            .iter()
            .find(|a| a.kind == CraftActionKind::Bloodvial)
            .expect("bloodvial action");
        assert_eq!(sevira.label, "Bloodvial of Sevira");
        assert_eq!(sevira.total_cost_base, Some(45.0));

        // 4 explicit mods -> Fracturing Orb is Ready
        let frac = report
            .actions
            .iter()
            .find(|a| a.kind == CraftActionKind::FracturingOrb)
            .expect("fracturing orb action");
        assert_eq!(frac.state, CraftActionState::Ready);
        assert_eq!(frac.effect, "Locks 1/4 explicit mod");
    }

    #[test]
    fn fractured_mod_is_protected_and_exact_ilvl_tie_is_flagged() {
        let tied_ring = "\
Item Class: Rings
Rarity: Rare
Tied Loop
Ruby Ring
--------
Item Level: 82
--------
{ Suffix Modifier \"of the Sun\" (Tier: 1) }
12(10-15)% increased Light Radius (fractured)
{ Prefix Modifier \"Beryl\" (Tier: 7) — Mana }
+28(20-35) to maximum Mana
{ Suffix Modifier \"of the Brute\" (Tier: 8) — Attribute }
+6(5-8) to Strength
--------
Fractured Item";

        let item = parse_item_text(tied_ring).expect("parse tied ring");
        let Some(Poe2CraftInspection::Ready(report)) =
            inspect_poe2_rare(Game::Poe2, &item, &sample_mod_index(), &sample_prices())
        else {
            panic!("expected Ready");
        };

        assert!(report.has_fractured);
        assert!(report.affixes[0].locked);
        // Locked ilvl 5 "of the Sun" is ignored; Beryl (ilvl 11) and of the Brute (ilvl 11) tie!
        assert_eq!(
            report.whittling,
            WhittlingTarget::Deterministic {
                indices: vec![1, 2],
                required_level: 11,
                tied: true,
            }
        );
        let whittle = report
            .actions
            .iter()
            .find(|a| a.kind == CraftActionKind::Whittling)
            .expect("whittling action");
        assert_eq!(whittle.state, CraftActionState::Tied);
        // Fracturing Orb is omitted once an item is already fractured.
        assert!(
            !report
                .actions
                .iter()
                .any(|a| a.kind == CraftActionKind::FracturingOrb)
        );
    }

    #[test]
    fn unknown_mod_marks_whittling_uncertain_instead_of_false_certainty() {
        let unknown_ring = "\
Item Class: Rings
Rarity: Rare
Mystery Loop
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Beryl\" (Tier: 7) — Mana }
+28(20-35) to maximum Mana
{ Suffix Modifier \"of Unlisted Power\" (Tier: 3) }
+10(8-12) to Mystery";

        let item = parse_item_text(unknown_ring).expect("parse unknown ring");
        let Some(Poe2CraftInspection::Ready(report)) =
            inspect_poe2_rare(Game::Poe2, &item, &sample_mod_index(), &sample_prices())
        else {
            panic!("expected Ready");
        };

        assert_eq!(report.affixes[1].ilvl, ResolvedIlvl::Unknown);
        assert!(matches!(
            report.whittling,
            WhittlingTarget::Uncertain {
                min_known_level: Some(11),
                ..
            }
        ));
        // Sinistral Erasure only looks at prefixes (where Beryl is known exact!)
        assert_eq!(
            report.whittling_sinistral,
            WhittlingTarget::Deterministic {
                indices: vec![0],
                required_level: 11,
                tied: false,
            }
        );
    }

    #[test]
    fn implicit_only_or_slotless_advanced_headers_fail_closed_to_needs_advanced_copy() {
        let implicit_only = "\
Item Class: Rings
Rarity: Rare
Partial Loop
Ruby Ring
--------
Item Level: 82
--------
{ Implicit Modifier }
+25(20-30)% to Fire Resistance (implicit)
--------
+112 to maximum Life
+38% to Fire Resistance";
        let item = parse_item_text(implicit_only).expect("parse implicit-only advanced");
        assert!(item.has_advanced_mods);
        assert_eq!(
            inspect_poe2_rare(Game::Poe2, &item, &sample_mod_index(), &sample_prices()),
            Some(Poe2CraftInspection::NeedsAdvancedCopy)
        );
    }

    #[test]
    fn hybrid_multiline_desecrated_negative_ranges_and_1_to_1_arity_match_cleanly() {
        let index = ModLevelIndex::from_entries(vec![
            ModLevelCatalogEntry {
                mod_id: "HybridSingle".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Emperor's".to_owned(),
                required_level: 30,
                group_name: "Phys".to_owned(),
                spawn_tags: vec!["weapon".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 40, max: 49 }],
            },
            ModLevelCatalogEntry {
                mod_id: "HybridDual".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Emperor's".to_owned(),
                required_level: 73,
                group_name: "PhysAcc".to_owned(),
                spawn_tags: vec!["weapon".to_owned()],
                stat_ranges: vec![
                    ModLevelStatRange { min: 40, max: 49 },
                    ModLevelStatRange { min: 100, max: 130 },
                ],
            },
            ModLevelCatalogEntry {
                mod_id: "NegReduced".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of Ease".to_owned(),
                required_level: 22,
                group_name: "ReducedReq".to_owned(),
                spawn_tags: vec!["weapon".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: -25, max: -20 }],
            },
            ModLevelCatalogEntry {
                mod_id: "ItemAbyss".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of the Abyss".to_owned(),
                required_level: 10,
                group_name: "Other".to_owned(),
                spawn_tags: vec!["weapon".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 20, max: 25 }],
            },
        ]);

        let weapon = "\
Item Class: Quarterstaves
Rarity: Rare
Doom Spire
Gothic Quarterstaff
--------
Item Level: 82
--------
{ Prefix Modifier \"Emperor's\" (Tier: 2) }
45(40-49)% increased Physical Damage
+115(100-130) to Accuracy Rating
{ Suffix Modifier \"of Ease\" (Tier: 1) }
22(20-25)% reduced Attribute Requirements
{ Suffix Modifier \"of the Abyss\" (Tier: 1) }
+23(20-25)% to Chaos Resistance (desecrated)";

        let item = parse_item_text(weapon).expect("parse hybrid weapon");
        let Some(Poe2CraftInspection::Ready(report)) =
            inspect_poe2_rare(Game::Poe2, &item, &index, &sample_prices())
        else {
            panic!("expected Ready");
        };

        assert_eq!(report.prefix_count, 1);
        assert_eq!(report.suffix_count, 2);
        // 2-line hybrid resolves to HybridDual (ilvl 73), not HybridSingle (ilvl 30)
        assert_eq!(report.affixes[0].ilvl, ResolvedIlvl::Exact(73));
        assert_eq!(report.affixes[0].lines.len(), 2);
        // Negative RePoE stat range (-25..-20) matches displayed 20-25% reduced
        assert_eq!(report.affixes[1].ilvl, ResolvedIlvl::Exact(22));
        // Strict domain matching: Desecrated "of the Abyss" does NOT fall back to `item` domain ilvl 10
        assert_eq!(report.affixes[2].kind, ModKind::Desecrated);
        assert_eq!(report.affixes[2].ilvl, ResolvedIlvl::Unknown);
        // < 4 explicit mods -> Fracturing Orb is Blocked
        let frac = report
            .actions
            .iter()
            .find(|a| a.kind == CraftActionKind::FracturingOrb)
            .expect("fracturing orb");
        assert_eq!(frac.state, CraftActionState::Blocked);
    }

    #[test]
    fn shields_exclusions_jewels_and_ambiguous_bounds_behave_accurately() {
        let index = ModLevelIndex::from_entries(vec![
            ModLevelCatalogEntry {
                mod_id: "ShieldBlock".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Stalwart".to_owned(),
                required_level: 15,
                group_name: "Block".to_owned(),
                spawn_tags: vec!["shield".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 10, max: 14 }],
            },
            ModLevelCatalogEntry {
                mod_id: "BowExcluded".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Heavy".to_owned(),
                required_level: 12,
                group_name: "Phys".to_owned(),
                spawn_tags: vec!["!bow".to_owned(), "weapon".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 40, max: 49 }],
            },
            ModLevelCatalogEntry {
                mod_id: "AmbLow".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of Mystery".to_owned(),
                required_level: 40,
                group_name: "G1".to_owned(),
                spawn_tags: vec!["shield".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 10, max: 20 }],
            },
            ModLevelCatalogEntry {
                mod_id: "AmbHigh".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of Mystery".to_owned(),
                required_level: 65,
                group_name: "G2".to_owned(),
                spawn_tags: vec!["shield".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 10, max: 20 }],
            },
        ]);

        // Tower Shield: Ambiguous (40..65) is strictly above Exact(15), so Whittling is still Deterministic!
        let shield = "\
Item Class: Tower Shields
Rarity: Rare
Iron Wall
Braced Tower Shield
--------
Item Level: 80
--------
{ Prefix Modifier \"Stalwart\" (Tier: 4) }
+12(10-14)% to Block chance
{ Suffix Modifier \"of Mystery\" (Tier: 2) }
+15(10-20) to Mystery";
        let item = parse_item_text(shield).expect("parse tower shield");
        let Some(Poe2CraftInspection::Ready(report)) =
            inspect_poe2_rare(Game::Poe2, &item, &index, &sample_prices())
        else {
            panic!("expected Ready");
        };
        assert_eq!(report.affixes[0].ilvl, ResolvedIlvl::Exact(15));
        assert_eq!(
            report.affixes[1].ilvl,
            ResolvedIlvl::Ambiguous { min: 40, max: 65 }
        );
        assert_eq!(
            report.whittling,
            WhittlingTarget::Deterministic {
                indices: vec![0],
                required_level: 15,
                tied: false,
            }
        );

        // Bow excluded by `!bow` resolves to Unknown (not ilvl 12)
        let bow = "\
Item Class: Bows
Rarity: Rare
Wind Song
Dualstring Bow
--------
Item Level: 80
--------
{ Prefix Modifier \"Heavy\" (Tier: 5) }
44(40-49)% increased Physical Damage";
        let bow_item = parse_item_text(bow).expect("parse bow");
        let Some(Poe2CraftInspection::Ready(bow_report)) =
            inspect_poe2_rare(Game::Poe2, &bow_item, &index, &sample_prices())
        else {
            panic!("expected Ready");
        };
        assert_eq!(bow_report.affixes[0].ilvl, ResolvedIlvl::Unknown);
    }

    #[test]
    fn jewel_uses_two_affix_cap_and_omits_bloodvials() {
        let jewel = "\
Item Class: Jewels
Rarity: Rare
Mind Shard
Ruby
--------
Item Level: 80
--------
{ Prefix Modifier \"Beryl\" (Tier: 1) }
+10(8-12) to Mana";
        let jewel_item = parse_item_text(jewel).expect("parse jewel");
        let Some(Poe2CraftInspection::Ready(jewel_report)) = inspect_poe2_rare(
            Game::Poe2,
            &jewel_item,
            &sample_mod_index(),
            &sample_prices(),
        ) else {
            panic!("expected Ready");
        };
        assert_eq!(jewel_report.slot_cap, 2);
        assert!(
            !jewel_report
                .actions
                .iter()
                .any(|a| a.kind == CraftActionKind::Bloodvial)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn sole_removable_skips_whittling_single_ambiguous_is_deterministic_and_scaled_repoe_matches() {
        let index = ModLevelIndex::from_entries(vec![
            ModLevelCatalogEntry {
                mod_id: "RegenScaled".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "of the Newt".to_owned(),
                required_level: 10,
                group_name: "Regen".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                // 1.5..2.0 Life/sec stored as 90..120 per minute in RePoE
                stat_ranges: vec![ModLevelStatRange { min: 90, max: 120 }],
            },
            ModLevelCatalogEntry {
                mod_id: "CritScaledA".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of Precision".to_owned(),
                required_level: 12,
                group_name: "Crit1".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                // 0.5..0.8% stored as 50..80 (x100) in RePoE
                stat_ranges: vec![ModLevelStatRange { min: 50, max: 80 }],
            },
            ModLevelCatalogEntry {
                mod_id: "CritScaledB".to_owned(),
                domain: "item".to_owned(),
                generation_type: "suffix".to_owned(),
                name: "of Precision".to_owned(),
                required_level: 18,
                group_name: "Crit2".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 50, max: 80 }],
            },
            ModLevelCatalogEntry {
                mod_id: "HighLife".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Rapturous".to_owned(),
                required_level: 72,
                group_name: "Life".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 100, max: 119 }],
            },
        ]);

        // Ring with 1 prefix (Rapturous ilvl 72) and 1 ambiguous suffix (of Precision ilvl 12..18).
        // RePoE x100 scaling matches 0.5..0.8% -> Ambiguous(12..18).
        // Single contender (max 18 < 72) is Deterministic, not Uncertain!
        // Only 1 removable prefix and 1 removable suffix -> Sinistral/Dextral do NOT charge Omen of Whittling.
        let ring = "\
Item Class: Rings
Rarity: Rare
Scaled Loop
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Rapturous\" (Tier: 1) }
+112(100-119) to maximum Life
{ Suffix Modifier \"of Precision\" (Tier: 3) }
+0.7(0.5-0.8)% to Critical Hit Chance";
        let item = parse_item_text(ring).unwrap();
        let Some(Poe2CraftInspection::Ready(report)) =
            inspect_poe2_rare(Game::Poe2, &item, &index, &sample_prices())
        else {
            panic!("expected Ready");
        };
        assert_eq!(
            report.affixes[1].ilvl,
            ResolvedIlvl::Ambiguous { min: 12, max: 18 }
        );
        assert_eq!(
            report.whittling,
            WhittlingTarget::Deterministic {
                indices: vec![1],
                required_level: 18,
                tied: false,
            }
        );
        let sinistral = report
            .actions
            .iter()
            .find(|a| a.kind == CraftActionKind::WhittlingSinistral)
            .expect("sinistral erasure");
        // Only Sinistral Erasure (110) + Chaos (8) = 118, NOT + Whittling (320)!
        assert_eq!(sinistral.total_cost_base, Some(118.0));

        // Verify x60 per-minute scaling directly (including non-multiple-of-6 1-decimal rounding).
        assert!(range_matches_stat(
            (1.5, 2.0),
            &ModLevelStatRange { min: 90, max: 120 },
            true,
        ));
        assert!(range_matches_stat(
            (1.7, 2.5),
            &ModLevelStatRange { min: 100, max: 150 },
            true,
        ));
        assert!(value_fits_stat(
            1.8,
            &ModLevelStatRange { min: 90, max: 120 },
            true,
        ));

        // Unscaled exact match (`2` in `[1, 3]`) must beat scaled coincidence (`2 * 60 = 120` in `[100, 150]`).
        let disambig_idx = ModLevelIndex::from_entries(vec![
            ModLevelCatalogEntry {
                mod_id: "SmallInt".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Twin".to_owned(),
                required_level: 20,
                group_name: "G1".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 1, max: 3 }],
            },
            ModLevelCatalogEntry {
                mod_id: "LargeScaled".to_owned(),
                domain: "item".to_owned(),
                generation_type: "prefix".to_owned(),
                name: "Twin".to_owned(),
                required_level: 70,
                group_name: "G2".to_owned(),
                spawn_tags: vec!["ring".to_owned()],
                stat_ranges: vec![ModLevelStatRange { min: 100, max: 150 }],
            },
        ]);
        let int_ring = parse_item_text(
            "Item Class: Rings\nRarity: Rare\nInt Loop\nRuby Ring\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Twin\" (Tier: 1) }\n+2(1-3) to Level of Skills\n{ Suffix Modifier \"of Unlisted\" (Tier: 1) }\n+5(4-6) to Mystery",
        )
        .unwrap();
        let Some(Poe2CraftInspection::Ready(int_report)) =
            inspect_poe2_rare(Game::Poe2, &int_ring, &disambig_idx, &sample_prices())
        else {
            panic!("expected Ready");
        };
        assert_eq!(int_report.affixes[0].ilvl, ResolvedIlvl::Exact(20));
        // Sole removable suffix with Unknown ilvl still gets Ready Dextral Erasure (no Whittling needed).
        let dextral = int_report
            .actions
            .iter()
            .find(|a| a.kind == CraftActionKind::WhittlingDextral)
            .expect("dextral erasure");
        assert_eq!(dextral.state, CraftActionState::Ready);
        assert_eq!(dextral.effect, "Removes of Unlisted");
    }
}

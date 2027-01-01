//! Pure unidentified-unique disambiguation and identify-vs-sell-unid EV engine.
//!
//! Operates strictly over a [`ParsedItem`], [`StatIndex`], and
//! [`PriceIndexLookup`] with zero network or database I/O so both the floating
//! price-check overlay and the in-app Price Check Workbench share identical
//! candidate ranking, ilvl pool bounds, and profit-now EV math.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item_parser::{Influence, ItemFlag, ItemRarity, ParsedItem};
use crate::price_check::{PriceIndexEntry, PriceIndexLookup, normalize_lookup_name};
use crate::trade_query::{ActiveFilters, StatIndex, default_price_currency_for_game};

/// Minimum poe.ninja listing count before an outcome price is treated as thin.
const THIN_LISTING_THRESHOLD: i64 = 5;

/// Relative deadband (`+/-5%`) around `unid_price` classified as [`IdVerdict::Even`].
const EVEN_VERDICT_RATIO: f64 = 0.05;

/// Share of total expected value coming from thin listings (`>= 25%`) that flags
/// an [`UnidIdMode::ExactEv`] assessment as thin (matching `Avarum` EV rules).
const THIN_EV_SHARE_THRESHOLD: f64 = 0.25;

/// Wiki-verified PoE 1 `Voices` (Simulacrum) passive-count drop weights.
const VOICES_WEIGHTS: [(u8, &str, f64); 4] = [
    (1, "1 passive", 5.0 / 1000.0),
    (3, "3 passives", 25.0 / 1000.0),
    (5, "5 passives", 300.0 / 1000.0),
    (7, "7 passives", 670.0 / 1000.0),
];

/// The 7 Uber Pinnacle-exclusive hidden Ascendancy notables (1 per base class)
/// dropped by Uber Searing Exarch (`Forbidden Flame`, `ilvl 87`) and Uber Eater
/// of Worlds (`Forbidden Flesh`, `ilvl 87`).
const UBER_FORBIDDEN_NOTABLES: [&str; 7] = [
    "Indomitable Resolve",
    "Fury of Nature",
    "Nine Lives",
    "Fatal Flourish",
    "Searing Purity",
    "Harness the Void",
    "Unleashed Potential",
];

/// Regular Sirus (`ilvl < 87`) `Thread of Hope` ring radius outcomes (uniform `1/4`).
const THREAD_OF_HOPE_REGULAR_RINGS: [&str; 4] =
    ["Small Ring", "Medium Ring", "Large Ring", "Very Large Ring"];

/// Regular Elder (single Elder influence) `Impresence` elemental variants (uniform `1/5`).
const IMPRESENCE_REGULAR_ELEMENTS: [&str; 5] = ["Fire", "Cold", "Lightning", "Physical", "Chaos"];

/// High-variance PoE 1 uniques whose rolled mod combinations create 10x-1000x
/// spreads collapsed into a single floor/average line on `poe.ninja`.
const POE1_UNMODELED_MOD_POOL_UNIQUES: [&str; 13] = [
    "watcher's eye",
    "sublime vision",
    "megalomaniac",
    "aul's uprising",
    "precursor's emblem",
    "ventor's gamble",
    "eyes of the greatwolf",
    "forbidden shako",
    "paradoxica",
    "the adorned",
    "bound by destiny",
    "that which was taken",
    "split personality",
];

/// High-variance PoE 2 uniques whose rolled mod combinations are collapsed into
/// a single floor/average line on `poe.ninja`.
const POE2_UNMODELED_MOD_POOL_UNIQUES: [&str; 10] = [
    "against the darkness",
    "prism of belief",
    "megalomaniac",
    "controlled metamorphosis",
    "from nothing",
    "heroic tragedy",
    "heart of the well",
    "the adorned",
    "morior invictus",
    "sekhema's resolve",
];

/// PoE 1 uniques that inherently always drop `Corrupted`, where `poe.ninja`
/// omits `"corrupted": true` and indexes them with `corrupted == false`.
const POE1_INHERENTLY_CORRUPTED_UNIQUES: [&str; 11] = [
    "voices",
    "forbidden flame",
    "forbidden flesh",
    "impossible escape",
    "megalomaniac",
    "the adorned",
    "eyes of the greatwolf",
    "shadowstitch",
    "hands of the high templar",
    "string of servitude",
    "blood of corruption",
];

fn is_inherently_corrupted_unique(game: Game, norm_name: &str) -> bool {
    game == Game::Poe1 && POE1_INHERENTLY_CORRUPTED_UNIQUES.contains(&norm_name)
}

fn entry_matches_link_and_base(entry: &PriceIndexEntry, links: u8, norm_base: &str) -> bool {
    if links >= 5 {
        if entry.links != Some(links) {
            return false;
        }
    } else if entry.links.unwrap_or(0) >= 5 {
        return false;
    }
    norm_base.is_empty()
        || entry
            .base_type
            .as_deref()
            .is_none_or(|bt| normalize_lookup_name(bt) == norm_base)
}

fn select_corrupted_entries<'a>(
    entries: &[&'a PriceIndexEntry],
    allow_uncorrupted_fallback: bool,
    corrupted: bool,
) -> Vec<&'a PriceIndexEntry> {
    let exact: Vec<&'a PriceIndexEntry> = entries
        .iter()
        .copied()
        .filter(|e| e.corrupted == corrupted)
        .collect();
    if !exact.is_empty() || !corrupted || !allow_uncorrupted_fallback {
        return exact;
    }
    entries.iter().copied().filter(|e| !e.corrupted).collect()
}

fn lookup_unique_corrupted_aware<'a>(
    idx: &'a PriceIndexLookup,
    game: Game,
    name: &str,
    norm_name: &str,
    base_type: &str,
    links: u8,
    corrupted: bool,
) -> Option<&'a PriceIndexEntry> {
    let direct = idx
        .lookup_unique_by_name(name, base_type, links, corrupted)
        .filter(|e| e.corrupted == corrupted);
    if direct.is_some() {
        return direct;
    }
    if corrupted && is_inherently_corrupted_unique(game, norm_name) {
        return idx
            .lookup_unique_by_name(name, base_type, links, false)
            .filter(|e| !e.corrupted);
    }
    None
}

/// One candidate unique item that shares the hovered unidentified item's base type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnidUniqueCandidate {
    /// Canonical unique item display name (e.g. `"Watcher's Eye"`).
    pub name: String,
    /// Shared item base type (e.g. `"Prismatic Jewel"`).
    pub base_type: String,
    /// Cached icon filename served at `/icons/<file>` for 2D-art matching, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Representative identified reference price in base currency (floor/standard variant).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identified_base_value: Option<f64>,
    /// Highest variant price in base currency when multi-variant (e.g. `Voices` 1-passive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identified_max_value: Option<f64>,
    /// Stash listing count of the representative entry, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// `true` when this unique has a verified exact ID-EV model in `avarum-core`.
    #[serde(default)]
    pub has_exact_ev: bool,
}

/// Actionable verdict comparing identifying an unidentified unique vs selling it unid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdVerdict {
    /// Identifying yields strictly higher expected/reference value (`> +5%`).
    Identify,
    /// Selling unidentified yields strictly higher value (`< -5%`).
    SellUnid,
    /// Within `+/-5%` of break-even (or negligible spread).
    Even,
}

impl IdVerdict {
    /// Short directional label for compact overlay strips.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Identify => "ID",
            Self::SellUnid => "Sell Unid",
            Self::Even => "~Even",
        }
    }
}

/// One rolled outcome inside an [`UnidIdMode::ExactEv`] pool breakdown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdOutcomeRow {
    /// Outcome label (e.g. `"1 passive"`, `"Nine Lives"`, `"Massive Ring"`).
    pub label: String,
    /// Cached icon filename served at `/icons/<file>` for this outcome, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Probability weight in `0.0..=1.0`.
    pub probability: f64,
    /// Priced value in base currency (`None` if missing from `PriceIndex`, valued at `0.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_base: Option<f64>,
    /// Listing count on `poe.ninja`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// `true` when this outcome is unpriced or has fewer than 5 listings.
    #[serde(default)]
    pub thin: bool,
}

/// Valuation model used to evaluate whether identifying a unique is worthwhile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UnidIdMode {
    /// Verified outcome pool with known drop weights and priced variants.
    ExactEv {
        /// Short pool context label (e.g. `"Simulacrum"`, `"Uber (iLvl 87)"`, `"Regular (4 rings)"`).
        pool_label: String,
        /// Mathematical expected value `sum(p_i * v_i)` in base currency.
        expected_value_base: f64,
        /// `expected_value_base - unid_price_base` when live unid price is known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        net_profit_base: Option<f64>,
        /// `(expected_value_base - unid_price_base) / unid_price_base` when unid price > 0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roi: Option<f64>,
        /// Probability `0.0..=1.0` of rolling an outcome worth at least `unid_price_base`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        beat_unid_chance: Option<f64>,
        /// Cheapest priced outcome in base currency.
        floor_base: f64,
        /// Most valuable priced outcome in base currency.
        jackpot_base: f64,
        /// Number of pool outcomes with a finite positive price.
        priced_outcomes: usize,
        /// Total outcomes in the drop pool.
        total_outcomes: usize,
        /// `true` when `>= 25%` of EV comes from thin listings (`< 5`) or outcomes are missing.
        thin: bool,
        /// Outcomes sorted highest value first (for compact expandable breakdown).
        outcomes: Vec<IdOutcomeRow>,
    },
    /// Standard unique without a hidden discrete variant pool: direct Unid vs ID'd comparison.
    StandardSpread {
        /// Identified `PriceIndex` value in base currency.
        identified_base: f64,
        /// Listing count of the identified reference entry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identified_listings: Option<i64>,
        /// `identified_base - unid_price_base` when live unid price is known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        net_profit_base: Option<f64>,
        /// Relative gain `(identified_base - unid_price_base) / unid_price_base`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roi: Option<f64>,
        /// `true` when identified listings are thin (`< 5`).
        thin: bool,
    },
    /// High-variance mod-combo unique where `poe.ninja` only reports a floor/average line.
    UnmodeledModPool {
        /// Short pool tag (e.g. `"3-mod (iLvl 86)"`, `"Mod gamble"`).
        pool_label: String,
        /// Identified floor/average price from `PriceIndex`, if available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        floor_base: Option<f64>,
        /// Listing count of the identified floor entry, if available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        floor_listings: Option<i64>,
    },
}

/// Complete identify-vs-sell-unid evaluation for one resolved unidentified unique.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnidIdAssessment {
    /// Resolved unique display name.
    pub unique_name: String,
    /// Live unidentified market price in base currency (from GGG Trade median), if fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unid_price_base: Option<f64>,
    /// Directional verdict (`None` while unid price is unknown or for unmodeled mod pools).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<IdVerdict>,
    /// Valuation mode and supporting figures.
    pub mode: UnidIdMode,
}

/// Returns `true` when `unique_name` in `game` has a high-variance random mod
/// pool whose per-mod-combination EV is not modeled by `poe.ninja`.
pub fn is_unmodeled_mod_pool_unique(game: Game, unique_name: &str) -> bool {
    let norm = normalize_lookup_name(unique_name);
    match game {
        Game::Poe1 => POE1_UNMODELED_MOD_POOL_UNIQUES.contains(&norm.as_str()),
        Game::Poe2 => POE2_UNMODELED_MOD_POOL_UNIQUES.contains(&norm.as_str()),
    }
}

/// Returns `true` when `unique_name` in `game` belongs to a discrete outcome pool
/// supported by [`UnidIdMode::ExactEv`].
pub fn has_exact_id_ev_model(game: Game, unique_name: &str) -> bool {
    if game != Game::Poe1 {
        return false;
    }
    matches!(
        normalize_lookup_name(unique_name).as_str(),
        "voices"
            | "forbidden flame"
            | "forbidden flesh"
            | "thread of hope"
            | "impresence"
            | "impossible escape"
            | "the light of meaning"
    )
}

/// Returns `(min_ilvl, max_ilvl)` Trade filter bounds for ilvl-gated unidentified
/// uniques (e.g. PoE 1 Watcher's Eye 85 vs 86, Forbidden Flame/Flesh `< 87` vs `>= 87`,
/// Thread of Hope `< 87` vs `>= 87`), or `(None, None)` for non-ilvl-gated uniques.
pub fn ilvl_bounds_for_unid_unique(
    game: Game,
    unique_name: &str,
    item_level: Option<u16>,
) -> (Option<u16>, Option<u16>) {
    let Some(ilvl) = item_level else {
        return (None, None);
    };
    if game != Game::Poe1 {
        return (None, None);
    }
    match normalize_lookup_name(unique_name).as_str() {
        "watcher's eye" => {
            if ilvl >= 86 {
                (Some(86), None)
            } else if ilvl == 85 {
                (Some(85), Some(85))
            } else {
                (None, Some(85))
            }
        }
        "forbidden flame" | "forbidden flesh" | "thread of hope" => {
            if ilvl >= 87 {
                (Some(87), None)
            } else {
                (None, Some(86))
            }
        }
        _ => (None, None),
    }
}

/// Resolves all candidate unique items that share an unidentified unique's
/// `base_type`, sorted highest value first so chase uniques appear at the front.
///
/// Merges static GGG Trade catalog uniques (`stat_index`) with league-priced
/// `PriceIndexLookup` uniques and PoE 1 `ForbiddenJewel` pools (`Forbidden Flame`
/// on `Crimson Jewel`, `Forbidden Flesh` on `Cobalt Jewel`).
pub fn resolve_unid_unique_candidates(
    item: &ParsedItem,
    game: Game,
    stat_index: &StatIndex,
    price_index: Option<&PriceIndexLookup>,
) -> Vec<UnidUniqueCandidate> {
    if item.rarity != ItemRarity::Unique
        || !item.has_flag(ItemFlag::Unidentified)
        || item.base_type.trim().is_empty()
    {
        return Vec::new();
    }

    let base_type = item.base_type.trim();
    let norm_base = normalize_lookup_name(base_type);
    let links = item.max_links();
    let corrupted = item.has_flag(ItemFlag::Corrupted);

    let mut names_by_norm: HashMap<String, String> = HashMap::new();
    for uname in stat_index.uniques_for_base(base_type) {
        let key = normalize_lookup_name(uname);
        if !key.is_empty() {
            names_by_norm.entry(key).or_insert_with(|| uname.clone());
        }
    }

    if let Some(idx) = price_index {
        for entry in idx.uniques_for_base(base_type) {
            let key = normalize_lookup_name(&entry.display_name);
            if !key.is_empty() {
                names_by_norm
                    .entry(key)
                    .or_insert_with(|| entry.display_name.clone());
            }
        }
        // `ForbiddenJewel` rows store `"Forbidden Flame"` / `"Forbidden Flesh"` in
        // `base_type` rather than `"Crimson Jewel"` / `"Cobalt Jewel"`.
        if game == Game::Poe1 {
            if norm_base == "crimson jewel"
                && !idx.forbidden_jewel_entries("Forbidden Flame").is_empty()
            {
                names_by_norm
                    .entry("forbidden flame".to_owned())
                    .or_insert_with(|| "Forbidden Flame".to_owned());
            } else if norm_base == "cobalt jewel"
                && !idx.forbidden_jewel_entries("Forbidden Flesh").is_empty()
            {
                names_by_norm
                    .entry("forbidden flesh".to_owned())
                    .or_insert_with(|| "Forbidden Flesh".to_owned());
            }
        }
    }

    let mut candidates: Vec<UnidUniqueCandidate> = names_by_norm
        .into_values()
        .map(|name| {
            let (icon_file, identified_base_value, identified_max_value, listings) =
                summarize_candidate_price(game, &name, base_type, links, corrupted, price_index);
            UnidUniqueCandidate {
                has_exact_ev: has_exact_id_ev_model(game, &name),
                name,
                base_type: base_type.to_owned(),
                icon_file,
                identified_base_value,
                identified_max_value,
                listings,
            }
        })
        .collect();

    candidates.sort_by(|a, b| {
        let a_price = a.identified_max_value.or(a.identified_base_value);
        let b_price = b.identified_max_value.or(b.identified_base_value);
        match (a_price, b_price) {
            (Some(av), Some(bv)) => bv.total_cmp(&av),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| b.listings.unwrap_or(0).cmp(&a.listings.unwrap_or(0)))
        .then_with(|| a.name.cmp(&b.name))
    });

    candidates
}

/// Applies initial smart unidentified-unique resolution to `filters` for both
/// the floating overlay and Price Check Workbench.
///
/// Auto-resolves and enables `auto_search` strictly when the GGG Trade unique
/// catalog (`stat_index.has_unique_catalog()`) is loaded and names exactly one
/// candidate on `item.base_type`. When the catalog is absent or multiple uniques
/// share the base, clears any derived `selected_unique_name` / `ilvl` bounds,
/// disables `auto_search`, and sets the game's default listing currency.
pub fn apply_unid_unique_smart_defaults(
    item: &ParsedItem,
    game: Game,
    stat_index: &StatIndex,
    price_index: Option<&PriceIndexLookup>,
    filters: &mut ActiveFilters,
) {
    if item.rarity != ItemRarity::Unique || !item.has_flag(ItemFlag::Unidentified) {
        return;
    }
    let candidates = resolve_unid_unique_candidates(item, game, stat_index, price_index);
    if stat_index.has_unique_catalog()
        && stat_index.uniques_for_base(&item.base_type).len() == 1
        && let [only] = candidates.as_slice()
    {
        apply_unid_unique_selection(item, game, &only.name, filters, price_index);
        filters.auto_search = true;
    } else {
        filters.selected_unique_name = None;
        filters.min_ilvl = None;
        filters.max_ilvl = None;
        filters.auto_search = false;
        filters.price_currency = default_price_currency_for_game(game).map(str::to_owned);
    }
}

/// Applies an explicit (or auto-resolved) unique name selection to `filters`,
/// updating `selected_unique_name`, ilvl pool bounds, and the game's default
/// listing currency (`"chaos_divine"` in PoE 1, `None` / Any in PoE 2).
pub fn apply_unid_unique_selection(
    item: &ParsedItem,
    game: Game,
    unique_name: &str,
    filters: &mut ActiveFilters,
    _price_index: Option<&PriceIndexLookup>,
) {
    let trimmed = unique_name.trim();
    if trimmed.is_empty() {
        return;
    }
    filters.selected_unique_name = Some(trimmed.to_owned());
    let (min_ilvl, max_ilvl) = ilvl_bounds_for_unid_unique(game, trimmed, item.item_level);
    filters.min_ilvl = min_ilvl;
    filters.max_ilvl = max_ilvl;
    filters.price_currency = default_price_currency_for_game(game).map(str::to_owned);
}

/// Evaluates whether identifying `unique_name` is expected to beat selling it
/// unidentified (`unid_price_base`), returning `None` when neither an EV model
/// nor an identified reference price is available.
#[allow(clippy::too_many_lines)]
pub fn evaluate_unid_unique_id(
    game: Game,
    unique_name: &str,
    item: &ParsedItem,
    unid_price_base: Option<f64>,
    price_index: Option<&PriceIndexLookup>,
) -> Option<UnidIdAssessment> {
    let trimmed = unique_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean_unid = unid_price_base.filter(|v| v.is_finite() && *v > 0.0);
    let norm = normalize_lookup_name(trimmed);

    if game == Game::Poe1
        && let Some(idx) = price_index
        && let Some(assessment) = evaluate_poe1_exact_ev(trimmed, &norm, item, clean_unid, idx)
    {
        return Some(assessment);
    }

    let is_corrupted = item.has_flag(ItemFlag::Corrupted);
    let allow_uncorrupted_fallback = is_inherently_corrupted_unique(game, &norm);
    if is_unmodeled_mod_pool_unique(game, trimmed) || has_exact_id_ev_model(game, trimmed) {
        let (floor_base, floor_listings) = price_index.map_or((None, None), |idx| {
            let direct = lookup_unique_corrupted_aware(
                idx,
                game,
                trimmed,
                &norm,
                &item.base_type,
                item.max_links(),
                is_corrupted,
            );
            if let Some(e) = direct {
                return (
                    e.base_value.filter(|v| v.is_finite() && *v > 0.0),
                    e.listings,
                );
            }
            if game == Game::Poe1 && matches!(norm.as_str(), "forbidden flame" | "forbidden flesh")
            {
                let mut min_v: Option<f64> = None;
                let mut listings_for_min: Option<i64> = None;
                let rows = select_corrupted_entries(
                    &idx.forbidden_jewel_entries(trimmed),
                    true,
                    is_corrupted,
                );
                for row in rows {
                    if let Some(v) = row.base_value.filter(|v| v.is_finite() && *v > 0.0)
                        && min_v.is_none_or(|cur| v < cur)
                    {
                        min_v = Some(v);
                        listings_for_min = row.listings;
                    }
                }
                return (min_v, listings_for_min);
            }
            (None, None)
        });
        let pool_label = unmodeled_pool_label(game, &norm, item);
        return Some(UnidIdAssessment {
            unique_name: trimmed.to_owned(),
            unid_price_base: clean_unid,
            verdict: None,
            mode: UnidIdMode::UnmodeledModPool {
                pool_label,
                floor_base,
                floor_listings,
            },
        });
    }

    // Reject unmodeled multi-variant uniques (e.g. Mageblood 2/3/4 Flasks, Vessel of Vinktar,
    // Replica Dragonfang's Flight, Tombfist) from StandardSpread so an unid price is never
    // compared against a single arbitrary variant.
    if let Some(idx) = price_index {
        let norm_base = normalize_lookup_name(&item.base_type);
        let links = item.max_links();
        let mut distinct_variants = std::collections::BTreeSet::new();
        let mut floor_base: Option<f64> = None;
        let mut floor_listings: Option<i64> = None;
        let variants = select_corrupted_entries(
            &idx.unique_variants(trimmed),
            allow_uncorrupted_fallback,
            is_corrupted,
        );
        for v in variants {
            if !entry_matches_link_and_base(v, links, &norm_base) {
                continue;
            }
            if let Some(var) = v
                .variant
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                distinct_variants.insert(normalize_lookup_name(var));
                if let Some(val) = v.base_value.filter(|x| x.is_finite() && *x > 0.0)
                    && floor_base.is_none_or(|cur| val < cur)
                {
                    floor_base = Some(val);
                    floor_listings = v.listings;
                }
            }
        }
        if distinct_variants.len() >= 2 {
            return Some(UnidIdAssessment {
                unique_name: trimmed.to_owned(),
                unid_price_base: clean_unid,
                verdict: None,
                mode: UnidIdMode::UnmodeledModPool {
                    pool_label: format!("Multi-variant ({} variants)", distinct_variants.len()),
                    floor_base,
                    floor_listings,
                },
            });
        }
    }

    let entry = price_index.and_then(|idx| {
        lookup_unique_corrupted_aware(
            idx,
            game,
            trimmed,
            &norm,
            &item.base_type,
            item.max_links(),
            is_corrupted,
        )
    })?;
    let identified_base = entry.base_value.filter(|v| v.is_finite() && *v > 0.0)?;
    let thin = is_thin(entry.listings);
    let (net_profit_base, roi, verdict) = match clean_unid {
        Some(unid) => {
            let net = identified_base - unid;
            let r = net / unid;
            (Some(net), Some(r), Some(classify_verdict(net, unid)))
        }
        None => (None, None, None),
    };

    Some(UnidIdAssessment {
        unique_name: trimmed.to_owned(),
        unid_price_base: clean_unid,
        verdict,
        mode: UnidIdMode::StandardSpread {
            identified_base,
            identified_listings: entry.listings,
            net_profit_base,
            roi,
            thin,
        },
    })
}

fn summarize_candidate_price(
    game: Game,
    name: &str,
    base_type: &str,
    links: u8,
    corrupted: bool,
    price_index: Option<&PriceIndexLookup>,
) -> (Option<String>, Option<f64>, Option<f64>, Option<i64>) {
    let Some(idx) = price_index else {
        return (None, None, None, None);
    };
    let norm = normalize_lookup_name(name);
    let allow_uncorrupted_fallback = is_inherently_corrupted_unique(game, &norm);
    if game == Game::Poe1 && matches!(norm.as_str(), "forbidden flame" | "forbidden flesh") {
        let all_rows = idx.forbidden_jewel_entries(name);
        let rows = select_corrupted_entries(&all_rows, true, corrupted);
        let icon = rows
            .iter()
            .find_map(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
            .or_else(|| {
                all_rows
                    .iter()
                    .find_map(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
            })
            .or_else(|| idx.lookup_icon_by_name(name))
            .map(str::to_owned);
        let mut min_v: Option<f64> = None;
        let mut max_liquid: Option<f64> = None;
        let mut max_any: Option<f64> = None;
        let mut total_listings = 0i64;
        for row in rows {
            if let Some(v) = row.base_value.filter(|v| v.is_finite() && *v > 0.0) {
                min_v = Some(min_v.map_or(v, |cur| cur.min(v)));
                max_any = Some(max_any.map_or(v, |cur| cur.max(v)));
                if !is_thin(row.listings) {
                    max_liquid = Some(max_liquid.map_or(v, |cur| cur.max(v)));
                }
            }
            total_listings += row.listings.unwrap_or(0);
        }
        return (
            icon,
            min_v,
            max_liquid.or(max_any),
            (total_listings > 0).then_some(total_listings),
        );
    }

    let direct = lookup_unique_corrupted_aware(idx, game, name, &norm, base_type, links, corrupted);
    let all_variants = idx.unique_variants(name);
    let variants = select_corrupted_entries(&all_variants, allow_uncorrupted_fallback, corrupted);
    let icon = direct
        .and_then(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
        .or_else(|| {
            all_variants
                .iter()
                .find_map(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
        })
        .or_else(|| idx.lookup_icon_by_name(name))
        .map(str::to_owned);
    let norm_base = normalize_lookup_name(base_type);

    let mut max_v: Option<f64> = direct
        .and_then(|e| e.base_value)
        .filter(|v| v.is_finite() && *v > 0.0);
    let mut base_v = max_v;
    let mut best_listings = direct.and_then(|e| e.listings);

    for v in variants {
        if !entry_matches_link_and_base(v, links, &norm_base) {
            continue;
        }
        if let Some(val) = v.base_value.filter(|x| x.is_finite() && *x > 0.0) {
            base_v = Some(base_v.map_or(val, |cur| cur.min(val)));
            max_v = Some(max_v.map_or(val, |cur| cur.max(val)));
            if best_listings.is_none() {
                best_listings = v.listings;
            }
        }
    }

    (icon, base_v, max_v, best_listings)
}

fn evaluate_poe1_exact_ev(
    unique_name: &str,
    norm_name: &str,
    item: &ParsedItem,
    unid_price_base: Option<f64>,
    price_index: &PriceIndexLookup,
) -> Option<UnidIdAssessment> {
    match norm_name {
        "voices" => eval_voices(unique_name, item, unid_price_base, price_index),
        "forbidden flame" | "forbidden flesh" => {
            eval_forbidden_jewel(unique_name, item, unid_price_base, price_index)
        }
        "thread of hope" => eval_thread_of_hope(unique_name, item, unid_price_base, price_index),
        "impresence" => eval_impresence(unique_name, item, unid_price_base, price_index),
        "impossible escape" => {
            eval_uniform_variants(unique_name, "Keystones", item, unid_price_base, price_index)
        }
        "the light of meaning" => {
            eval_uniform_variants(unique_name, "Variants", item, unid_price_base, price_index)
        }
        _ => None,
    }
}

fn non_empty_icon(icon: Option<&str>) -> Option<String> {
    icon.filter(|s| !s.is_empty()).map(str::to_owned)
}

fn outcome_icon_with_fallback(
    entry: Option<&PriceIndexEntry>,
    fallback: Option<&str>,
) -> Option<String> {
    entry
        .and_then(|e| non_empty_icon(e.icon_file.as_deref()))
        .or_else(|| non_empty_icon(fallback))
}

fn unique_fallback_icon(
    price_index: &PriceIndexLookup,
    unique_name: &str,
    entries: &[&PriceIndexEntry],
) -> Option<String> {
    price_index
        .lookup_icon_by_name(unique_name)
        .or_else(|| {
            entries
                .iter()
                .find_map(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
        })
        .map(str::to_owned)
}

fn eval_voices(
    unique_name: &str,
    item: &ParsedItem,
    unid_price_base: Option<f64>,
    price_index: &PriceIndexLookup,
) -> Option<UnidIdAssessment> {
    let variants = price_index.unique_variants("Voices");
    if variants.is_empty() {
        return None;
    }

    let corrupted = item.has_flag(ItemFlag::Corrupted);
    let fallback_icon = unique_fallback_icon(price_index, unique_name, &variants);
    let mut outcomes = Vec::with_capacity(VOICES_WEIGHTS.len());
    for (passives, label, prob) in VOICES_WEIGHTS {
        let matched = variants
            .iter()
            .copied()
            .filter(|e| e.corrupted == corrupted)
            .find(|e| variant_matches_passives(e.variant.as_deref(), passives))
            .or_else(|| {
                // Voices always drops Corrupted, but poe.ninja omits `corrupted: true`.
                corrupted.then(|| {
                    variants
                        .iter()
                        .copied()
                        .filter(|e| !e.corrupted)
                        .find(|e| variant_matches_passives(e.variant.as_deref(), passives))
                })?
            });
        let value = matched
            .and_then(|e| e.base_value)
            .filter(|v| v.is_finite() && *v > 0.0);
        let listings = matched.and_then(|e| e.listings);
        outcomes.push(IdOutcomeRow {
            label: label.to_owned(),
            icon_file: outcome_icon_with_fallback(matched, fallback_icon.as_deref()),
            probability: prob,
            value_base: value,
            listings,
            thin: value.is_none() || is_thin(listings),
        });
    }

    build_exact_ev_assessment(unique_name, "Simulacrum", unid_price_base, outcomes, true)
}

#[allow(clippy::too_many_lines)]
fn eval_forbidden_jewel(
    unique_name: &str,
    item: &ParsedItem,
    unid_price_base: Option<f64>,
    price_index: &PriceIndexLookup,
) -> Option<UnidIdAssessment> {
    let entries = price_index.forbidden_jewel_entries(unique_name);
    if entries.is_empty() {
        return None;
    }

    let corrupted = item.has_flag(ItemFlag::Corrupted);
    let Some(ilvl) = item.item_level else {
        let floor = select_corrupted_entries(&entries, true, corrupted)
            .into_iter()
            .filter_map(|e| e.base_value.filter(|v| v.is_finite() && *v > 0.0))
            .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |c| c.min(v))));
        return Some(UnidIdAssessment {
            unique_name: unique_name.to_owned(),
            unid_price_base,
            verdict: None,
            mode: UnidIdMode::UnmodeledModPool {
                pool_label: "Needs iLvl (85 vs 87)".to_owned(),
                floor_base: floor,
                floor_listings: None,
            },
        });
    };

    // Extract `(notable_name, entry)` defensively across both poe.ninja layouts:
    // layout A: `display_name = "<Notable>"`, `base_type = "Forbidden Flame"`
    // layout B: `display_name = "Forbidden Flame"`, `variant = "<Notable>"`
    // Forbidden jewels always drop Corrupted, while poe.ninja often stores `corrupted == false`.
    let mut by_notable: HashMap<String, (String, &PriceIndexEntry)> = HashMap::new();
    for entry in &entries {
        if !corrupted && entry.corrupted {
            continue;
        }
        let Some(notable) = extract_forbidden_notable_name(entry) else {
            continue;
        };
        let key = normalize_lookup_name(notable);
        if key.is_empty() {
            continue;
        }
        by_notable
            .entry(key)
            .and_modify(|cur| {
                let entry_exact = entry.corrupted == corrupted;
                let cur_exact = cur.1.corrupted == corrupted;
                if (entry_exact && !cur_exact)
                    || (entry_exact == cur_exact
                        && entry.listings.unwrap_or(0) > cur.1.listings.unwrap_or(0))
                {
                    *cur = (notable.to_owned(), entry);
                }
            })
            .or_insert((notable.to_owned(), entry));
    }

    let fallback_icon = unique_fallback_icon(price_index, unique_name, &entries);

    if ilvl >= 87 {
        let prob = 1.0 / f64::from(u8::try_from(UBER_FORBIDDEN_NOTABLES.len()).unwrap_or(7));
        let outcomes: Vec<IdOutcomeRow> = UBER_FORBIDDEN_NOTABLES
            .iter()
            .map(|&notable| {
                let key = normalize_lookup_name(notable);
                let hit = by_notable.get(&key).map(|(_, e)| *e);
                let value = hit
                    .and_then(|e| e.base_value)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let listings = hit.and_then(|e| e.listings);
                IdOutcomeRow {
                    label: notable.to_owned(),
                    icon_file: outcome_icon_with_fallback(hit, fallback_icon.as_deref()),
                    probability: prob,
                    value_base: value,
                    listings,
                    thin: value.is_none() || is_thin(listings),
                }
            })
            .collect();
        return build_exact_ev_assessment(
            unique_name,
            "Uber (7 hidden)",
            unid_price_base,
            outcomes,
            true,
        );
    }

    let regular: Vec<(String, &PriceIndexEntry)> = by_notable
        .into_iter()
        .filter(|(k, _)| !is_uber_forbidden_notable(k))
        .map(|(_, pair)| pair)
        .collect();
    if regular.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let prob = 1.0 / (regular.len() as f64);
    let pool_label = format!("Regular ({} indexed notables)", regular.len());
    let outcomes: Vec<IdOutcomeRow> = regular
        .into_iter()
        .map(|(label, entry)| {
            let value = entry.base_value.filter(|v| v.is_finite() && *v > 0.0);
            IdOutcomeRow {
                label,
                icon_file: outcome_icon_with_fallback(Some(entry), fallback_icon.as_deref()),
                probability: prob,
                value_base: value,
                listings: entry.listings,
                thin: value.is_none() || is_thin(entry.listings),
            }
        })
        .collect();
    // Regular Forbidden Jewels discover notables dynamically from poe.ninja, so
    // unlisted low-value notables are absent (survivorship bias); never emit an
    // actionable ID verdict as if the pool were complete.
    build_exact_ev_assessment(unique_name, &pool_label, unid_price_base, outcomes, false)
}

fn eval_thread_of_hope(
    unique_name: &str,
    item: &ParsedItem,
    unid_price_base: Option<f64>,
    price_index: &PriceIndexLookup,
) -> Option<UnidIdAssessment> {
    let variants = price_index.unique_variants("Thread of Hope");
    if variants.is_empty() {
        return None;
    }
    let corrupted = item.has_flag(ItemFlag::Corrupted);
    let Some(ilvl) = item.item_level else {
        let floor = variants
            .iter()
            .filter(|e| e.corrupted == corrupted)
            .filter_map(|e| e.base_value.filter(|v| v.is_finite() && *v > 0.0))
            .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |c| c.min(v))));
        return Some(UnidIdAssessment {
            unique_name: unique_name.to_owned(),
            unid_price_base,
            verdict: None,
            mode: UnidIdMode::UnmodeledModPool {
                pool_label: "Needs iLvl (86 vs 87)".to_owned(),
                floor_base: floor,
                floor_listings: None,
            },
        });
    };

    let find_ring = |ring_label: &str| -> Option<&PriceIndexEntry> {
        let wanted = normalize_lookup_name(ring_label);
        let short = wanted.strip_suffix(" ring").unwrap_or(&wanted);
        let matches_ring = |e: &PriceIndexEntry| {
            e.variant.as_deref().is_some_and(|v| {
                let nv = normalize_lookup_name(v);
                nv == wanted || nv == short
            })
        };
        variants
            .iter()
            .copied()
            .filter(|e| e.corrupted == corrupted)
            .find(|e| matches_ring(e))
    };

    let fallback_icon = unique_fallback_icon(price_index, unique_name, &variants);

    if ilvl >= 87 {
        let massive = find_ring("Massive Ring")?;
        let value = massive.base_value.filter(|v| v.is_finite() && *v > 0.0);
        let outcomes = vec![IdOutcomeRow {
            label: "Massive Ring".to_owned(),
            icon_file: outcome_icon_with_fallback(Some(massive), fallback_icon.as_deref()),
            probability: 1.0,
            value_base: value,
            listings: massive.listings,
            thin: value.is_none() || is_thin(massive.listings),
        }];
        return build_exact_ev_assessment(
            unique_name,
            "Uber (Massive)",
            unid_price_base,
            outcomes,
            true,
        );
    }

    let prob = 1.0 / f64::from(u8::try_from(THREAD_OF_HOPE_REGULAR_RINGS.len()).unwrap_or(4));
    let outcomes: Vec<IdOutcomeRow> = THREAD_OF_HOPE_REGULAR_RINGS
        .iter()
        .map(|&ring| {
            let hit = find_ring(ring);
            let value = hit
                .and_then(|e| e.base_value)
                .filter(|v| v.is_finite() && *v > 0.0);
            let listings = hit.and_then(|e| e.listings);
            IdOutcomeRow {
                label: ring.to_owned(),
                icon_file: outcome_icon_with_fallback(hit, fallback_icon.as_deref()),
                probability: prob,
                value_base: value,
                listings,
                thin: value.is_none() || is_thin(listings),
            }
        })
        .collect();
    build_exact_ev_assessment(
        unique_name,
        "Regular (4 rings)",
        unid_price_base,
        outcomes,
        true,
    )
}

fn eval_impresence(
    unique_name: &str,
    item: &ParsedItem,
    unid_price_base: Option<f64>,
    price_index: &PriceIndexLookup,
) -> Option<UnidIdAssessment> {
    // Only single Elder-influenced Impresence has a clean 5-element regular Elder pool.
    // Dual Shaper+Elder drops from Uber Elder with dual-curse variants that poe.ninja
    // does not split cleanly.
    let is_regular_elder = item.influences.len() == 1 && item.influences[0] == Influence::Elder;
    if !is_regular_elder {
        return None;
    }
    let variants = price_index.unique_variants("Impresence");
    if variants.is_empty() {
        return None;
    }

    let corrupted = item.has_flag(ItemFlag::Corrupted);
    let fallback_icon = unique_fallback_icon(price_index, unique_name, &variants);
    let prob = 1.0 / f64::from(u8::try_from(IMPRESENCE_REGULAR_ELEMENTS.len()).unwrap_or(5));
    let outcomes: Vec<IdOutcomeRow> = IMPRESENCE_REGULAR_ELEMENTS
        .iter()
        .map(|&elem| {
            let wanted = normalize_lookup_name(elem);
            let matches_elem = |e: &PriceIndexEntry| {
                e.variant
                    .as_deref()
                    .is_some_and(|v| normalize_lookup_name(v) == wanted)
            };
            let hit = variants
                .iter()
                .copied()
                .filter(|e| e.corrupted == corrupted)
                .find(|e| matches_elem(e));
            let value = hit
                .and_then(|e| e.base_value)
                .filter(|v| v.is_finite() && *v > 0.0);
            let listings = hit.and_then(|e| e.listings);
            IdOutcomeRow {
                label: elem.to_owned(),
                icon_file: outcome_icon_with_fallback(hit, fallback_icon.as_deref()),
                probability: prob,
                value_base: value,
                listings,
                thin: value.is_none() || is_thin(listings),
            }
        })
        .collect();
    build_exact_ev_assessment(
        unique_name,
        "Elder (5 elements)",
        unid_price_base,
        outcomes,
        true,
    )
}

fn eval_uniform_variants(
    unique_name: &str,
    kind_noun: &str,
    item: &ParsedItem,
    unid_price_base: Option<f64>,
    price_index: &PriceIndexLookup,
) -> Option<UnidIdAssessment> {
    let variants = price_index.unique_variants(unique_name);
    let corrupted = item.has_flag(ItemFlag::Corrupted);
    let allow_uncorrupted_fallback = corrupted
        && is_inherently_corrupted_unique(Game::Poe1, &normalize_lookup_name(unique_name));

    let mut by_variant: HashMap<String, (String, &PriceIndexEntry)> = HashMap::new();
    for entry in &variants {
        if entry.corrupted != corrupted && !allow_uncorrupted_fallback {
            continue;
        }
        let Some(var) = entry
            .variant
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let key = normalize_lookup_name(var);
        by_variant
            .entry(key)
            .and_modify(|cur| {
                let entry_exact = entry.corrupted == corrupted;
                let cur_exact = cur.1.corrupted == corrupted;
                if (entry_exact && !cur_exact)
                    || (entry_exact == cur_exact
                        && entry.listings.unwrap_or(0) > cur.1.listings.unwrap_or(0))
                {
                    *cur = (var.to_owned(), entry);
                }
            })
            .or_insert((var.to_owned(), entry));
    }

    if by_variant.len() < 2 {
        return None;
    }

    #[allow(clippy::cast_precision_loss)]
    let prob = 1.0 / (by_variant.len() as f64);
    let pool_label = format!("{kind_noun} ({} indexed)", by_variant.len());
    let fallback_icon = unique_fallback_icon(price_index, unique_name, &variants);
    let outcomes: Vec<IdOutcomeRow> = by_variant
        .into_values()
        .map(|(label, entry)| {
            let value = entry.base_value.filter(|v| v.is_finite() && *v > 0.0);
            IdOutcomeRow {
                label,
                icon_file: outcome_icon_with_fallback(Some(entry), fallback_icon.as_deref()),
                probability: prob,
                value_base: value,
                listings: entry.listings,
                thin: value.is_none() || is_thin(entry.listings),
            }
        })
        .collect();

    // Dynamically discovered variant pools omit unlisted low-value outcomes
    // from poe.ninja (survivorship bias); never emit an actionable verdict.
    build_exact_ev_assessment(unique_name, &pool_label, unid_price_base, outcomes, false)
}

fn build_exact_ev_assessment(
    unique_name: &str,
    pool_label: &str,
    unid_price_base: Option<f64>,
    mut outcomes: Vec<IdOutcomeRow>,
    known_complete_pool: bool,
) -> Option<UnidIdAssessment> {
    if outcomes.is_empty() {
        return None;
    }
    let total_outcomes = outcomes.len();
    let mut priced_outcomes = 0usize;
    let mut ev = 0.0_f64;
    let mut thin_ev = 0.0_f64;
    let mut floor_base = f64::INFINITY;
    let mut jackpot_base = 0.0_f64;
    let mut beat_prob = 0.0_f64;

    for row in &outcomes {
        if let Some(val) = row.value_base.filter(|v| v.is_finite() && *v > 0.0) {
            priced_outcomes += 1;
            let contrib = row.probability * val;
            ev += contrib;
            if row.thin {
                thin_ev += contrib;
            }
            floor_base = floor_base.min(val);
            jackpot_base = jackpot_base.max(val);
            if let Some(unid) = unid_price_base
                && val >= unid
            {
                beat_prob += row.probability;
            }
        }
    }

    if priced_outcomes == 0 || !ev.is_finite() {
        return None;
    }
    if !floor_base.is_finite() {
        floor_base = 0.0;
    }

    let complete_pool = known_complete_pool && priced_outcomes == total_outcomes;
    let thin = !complete_pool || (ev > 0.0 && (thin_ev / ev) >= THIN_EV_SHARE_THRESHOLD);

    outcomes.sort_by(|a, b| {
        match (a.value_base, b.value_base) {
            (Some(av), Some(bv)) => bv.total_cmp(&av),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| a.label.cmp(&b.label))
    });

    let (net_profit_base, roi, beat_unid_chance, verdict) = match unid_price_base {
        Some(unid) if complete_pool => {
            let net = ev - unid;
            let r = net / unid;
            (
                Some(net),
                Some(r),
                Some(beat_prob.clamp(0.0, 1.0)),
                Some(classify_verdict(net, unid)),
            )
        }
        Some(_) => (None, None, Some(beat_prob.clamp(0.0, 1.0)), None),
        None => (None, None, None, None),
    };

    Some(UnidIdAssessment {
        unique_name: unique_name.to_owned(),
        unid_price_base,
        verdict,
        mode: UnidIdMode::ExactEv {
            pool_label: pool_label.to_owned(),
            expected_value_base: ev,
            net_profit_base,
            roi,
            beat_unid_chance,
            floor_base,
            jackpot_base,
            priced_outcomes,
            total_outcomes,
            thin,
            outcomes,
        },
    })
}

fn unmodeled_pool_label(game: Game, norm_name: &str, item: &ParsedItem) -> String {
    if game == Game::Poe1 {
        match norm_name {
            "watcher's eye" => {
                return match item.item_level {
                    Some(lvl) if lvl >= 86 => "3-mod (iLvl 86)".to_owned(),
                    Some(85) => "2-mod (iLvl 85)".to_owned(),
                    _ => "Mod gamble".to_owned(),
                };
            }
            "impresence" if item.influences.len() > 1 => {
                return "Uber (dual-curse)".to_owned();
            }
            "thread of hope" if item.item_level.is_some_and(|l| l >= 87) => {
                return "Uber (Massive)".to_owned();
            }
            other if has_exact_id_ev_model(game, other) => {
                return "Incomplete pool".to_owned();
            }
            _ => {}
        }
    }
    "Mod gamble".to_owned()
}

fn classify_verdict(net_profit_base: f64, unid_price_base: f64) -> IdVerdict {
    if !unid_price_base.is_finite() || unid_price_base <= 0.0 || !net_profit_base.is_finite() {
        return IdVerdict::Even;
    }
    let ratio = net_profit_base / unid_price_base;
    if ratio > EVEN_VERDICT_RATIO {
        IdVerdict::Identify
    } else if ratio < -EVEN_VERDICT_RATIO {
        IdVerdict::SellUnid
    } else {
        IdVerdict::Even
    }
}

const fn is_thin(listings: Option<i64>) -> bool {
    match listings {
        Some(n) => n < THIN_LISTING_THRESHOLD,
        None => true,
    }
}

fn is_uber_forbidden_notable(norm_notable: &str) -> bool {
    UBER_FORBIDDEN_NOTABLES
        .iter()
        .any(|&u| normalize_lookup_name(u) == norm_notable)
}

fn extract_forbidden_notable_name(entry: &PriceIndexEntry) -> Option<&str> {
    let norm_display = normalize_lookup_name(&entry.display_name);
    if matches!(norm_display.as_str(), "forbidden flame" | "forbidden flesh") {
        entry
            .variant
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        let trimmed = entry.display_name.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

fn variant_matches_passives(variant: Option<&str>, expected: u8) -> bool {
    let Some(raw) = variant else {
        return false;
    };
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let Some(idx) = lower.find(" passive") else {
        return false;
    };
    trimmed[..idx].trim().parse::<u8>().ok() == Some(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_parser::parse_item_text;
    use crate::price_check::{
        PriceIndexResponse, TradeCatalogResponse, TradeItemEntry, unique_base_lookup_key,
    };

    #[allow(clippy::too_many_arguments)]
    fn make_entry(
        lookup_key: String,
        display_name: &str,
        base_type: Option<&str>,
        variant: Option<&str>,
        category: &str,
        base_value: f64,
        listings: i64,
        corrupted: bool,
    ) -> PriceIndexEntry {
        PriceIndexEntry {
            lookup_key,
            display_name: display_name.to_owned(),
            base_type: base_type.map(str::to_owned),
            variant: variant.map(str::to_owned),
            category: category.to_owned(),
            links: None,
            corrupted,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: Some(format!("{}.png", normalize_lookup_name(display_name))),
            base_value: Some(base_value),
            divine_value: Some(base_value / 150.0),
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(listings),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }
    }

    fn make_lookup(game: Game, entries: Vec<PriceIndexEntry>) -> PriceIndexLookup {
        PriceIndexLookup::from_response(PriceIndexResponse {
            game,
            league: "Mirage".to_owned(),
            base_unit: match game {
                Game::Poe1 => "c".to_owned(),
                Game::Poe2 => "ex".to_owned(),
            },
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            entries,
        })
    }

    fn make_catalog(game: Game, uniques: &[(&str, &str)]) -> StatIndex {
        let items = uniques
            .iter()
            .map(|&(name, base)| TradeItemEntry {
                base_type: base.to_owned(),
                name: Some(name.to_owned()),
                category: "Jewels".to_owned(),
                unique: true,
                disc: None,
            })
            .collect();
        StatIndex::from_catalog(&TradeCatalogResponse {
            game,
            updated_at: Some(1_700_000_000),
            stats: Vec::new(),
            items,
            currencies: Vec::new(),
        })
    }

    #[test]
    fn resolves_single_and_multi_unique_bases_sorted_by_value() {
        let stat_idx = make_catalog(
            Game::Poe1,
            &[
                ("Mageblood", "Heavy Belt"),
                ("Dyadian Dawn", "Heavy Belt"),
                ("Bisco's Leash", "Heavy Belt"),
                ("Voices", "Large Cluster Jewel"),
            ],
        );
        let price_idx = make_lookup(
            Game::Poe1,
            vec![
                make_entry(
                    unique_base_lookup_key("Dyadian Dawn", "Heavy Belt", 0, false),
                    "Dyadian Dawn",
                    Some("Heavy Belt"),
                    None,
                    "UniqueAccessory",
                    15.0,
                    80,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Mageblood", "Heavy Belt", 0, false),
                    "Mageblood",
                    Some("Heavy Belt"),
                    None,
                    "UniqueAccessory",
                    30_000.0,
                    40,
                    false,
                ),
            ],
        );

        let belt = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nHeavy Belt\n--------\nItem Level: 85\n--------\nUnidentified",
        )
        .unwrap();
        let cands = resolve_unid_unique_candidates(&belt, Game::Poe1, &stat_idx, Some(&price_idx));
        assert_eq!(cands.len(), 3);
        assert_eq!(cands[0].name, "Mageblood");
        assert_eq!(cands[1].name, "Dyadian Dawn");
        assert_eq!(cands[2].name, "Bisco's Leash");
        assert_eq!(cands[0].icon_file.as_deref(), Some("mageblood.png"));

        let voices = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nUnidentified",
        )
        .unwrap();
        let single =
            resolve_unid_unique_candidates(&voices, Game::Poe1, &stat_idx, Some(&price_idx));
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].name, "Voices");
        assert!(single[0].has_exact_ev);
    }

    #[test]
    fn evaluates_voices_exact_ev_and_beat_chance() {
        let price_idx = make_lookup(
            Game::Poe1,
            vec![
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("1 passive"),
                    "UniqueJewel",
                    90_000.0,
                    12,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("3 passives"),
                    "UniqueJewel",
                    12_000.0,
                    30,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("5 passives"),
                    "UniqueJewel",
                    100.0,
                    200,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("7 passives"),
                    "UniqueJewel",
                    10.0,
                    500,
                    false,
                ),
            ],
        );
        let item = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nUnidentified",
        )
        .unwrap();

        // EV = 0.005*90000 + 0.025*12000 + 0.30*100 + 0.67*10 = 450 + 300 + 30 + 6.7 = 786.7c
        let ev_sell =
            evaluate_unid_unique_id(Game::Poe1, "Voices", &item, Some(1000.0), Some(&price_idx))
                .unwrap();
        assert_eq!(ev_sell.verdict, Some(IdVerdict::SellUnid));
        match ev_sell.mode {
            UnidIdMode::ExactEv {
                expected_value_base,
                net_profit_base,
                beat_unid_chance,
                thin,
                ..
            } => {
                assert!((expected_value_base - 786.7).abs() < 1e-6);
                assert!((net_profit_base.unwrap() - (-213.3)).abs() < 1e-6);
                // 1p (0.005) + 3p (0.025) = 0.030 beat 1000c
                assert!((beat_unid_chance.unwrap() - 0.030).abs() < 1e-6);
                assert!(!thin);
            }
            other => panic!("expected ExactEv, got {other:?}"),
        }

        // At unid = 500c, EV 786.7c -> Identify!
        let ev_id =
            evaluate_unid_unique_id(Game::Poe1, "Voices", &item, Some(500.0), Some(&price_idx))
                .unwrap();
        assert_eq!(ev_id.verdict, Some(IdVerdict::Identify));
    }

    #[test]
    fn evaluates_forbidden_flame_uber_vs_regular_pools_by_ilvl() {
        let mut entries: Vec<PriceIndexEntry> = UBER_FORBIDDEN_NOTABLES
            .iter()
            .enumerate()
            .map(|(i, &name)| {
                make_entry(
                    unique_base_lookup_key(name, "Forbidden Flame", 0, true),
                    name,
                    Some("Forbidden Flame"),
                    Some("Witch"),
                    "ForbiddenJewel",
                    if i == 0 { 7000.0 } else { 700.0 },
                    10,
                    true,
                )
            })
            .collect();
        entries.push(make_entry(
            unique_base_lookup_key("Vile Bastion", "Forbidden Flame", 0, true),
            "Vile Bastion",
            Some("Forbidden Flame"),
            Some("Witch"),
            "ForbiddenJewel",
            200.0,
            25,
            true,
        ));
        entries.push(make_entry(
            unique_base_lookup_key("Bane of Legends", "Forbidden Flame", 0, true),
            "Bane of Legends",
            Some("Forbidden Flame"),
            Some("Duelist"),
            "ForbiddenJewel",
            600.0,
            25,
            true,
        ));
        let price_idx = make_lookup(Game::Poe1, entries);

        let uber_item = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCrimson Jewel\n--------\nItem Level: 87\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let uber_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Forbidden Flame",
            &uber_item,
            Some(1000.0),
            Some(&price_idx),
        )
        .unwrap();
        // Uber EV = (7000 + 6*700) / 7 = 1600c > 1000c -> Identify
        assert_eq!(uber_eval.verdict, Some(IdVerdict::Identify));
        match uber_eval.mode {
            UnidIdMode::ExactEv {
                expected_value_base,
                total_outcomes,
                ..
            } => {
                assert_eq!(total_outcomes, 7);
                assert!((expected_value_base - 1600.0).abs() < 1e-6);
            }
            other => panic!("expected Uber ExactEv, got {other:?}"),
        }

        let reg_item = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCrimson Jewel\n--------\nItem Level: 85\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let reg_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Forbidden Flame",
            &reg_item,
            Some(500.0),
            Some(&price_idx),
        )
        .unwrap();
        // Regular Forbidden Flame discovers notables dynamically from poe.ninja, so
        // survivorship bias withholds an actionable verdict while still reporting EV = 400c.
        assert_eq!(reg_eval.verdict, None);
        assert!(matches!(
            reg_eval.mode,
            UnidIdMode::ExactEv {
                expected_value_base,
                thin: true,
                ..
            } if (expected_value_base - 400.0).abs() < 1e-6
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn evaluates_thread_of_hope_uber_vs_regular_and_unmodeled_watchers_eye() {
        let price_idx = make_lookup(
            Game::Poe1,
            vec![
                make_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Massive Ring"),
                    "UniqueJewel",
                    1500.0,
                    30,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Very Large Ring"),
                    "UniqueJewel",
                    400.0,
                    50,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Large Ring"),
                    "UniqueJewel",
                    120.0,
                    50,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Medium Ring"),
                    "UniqueJewel",
                    40.0,
                    50,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Small Ring"),
                    "UniqueJewel",
                    40.0,
                    50,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Watcher's Eye", "Prismatic Jewel", 0, false),
                    "Watcher's Eye",
                    Some("Prismatic Jewel"),
                    None,
                    "UniqueJewel",
                    35.0,
                    400,
                    false,
                ),
            ],
        );

        let uber_toh = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCrimson Jewel\n--------\nItem Level: 87\n--------\nUnidentified",
        )
        .unwrap();
        let uber_res = evaluate_unid_unique_id(
            Game::Poe1,
            "Thread of Hope",
            &uber_toh,
            Some(1200.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(uber_res.verdict, Some(IdVerdict::Identify));

        let reg_toh = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCrimson Jewel\n--------\nItem Level: 86\n--------\nUnidentified",
        )
        .unwrap();
        let reg_res = evaluate_unid_unique_id(
            Game::Poe1,
            "Thread of Hope",
            &reg_toh,
            Some(200.0),
            Some(&price_idx),
        )
        .unwrap();
        // (400 + 120 + 40 + 40) / 4 = 150c < 200c -> SellUnid
        assert_eq!(reg_res.verdict, Some(IdVerdict::SellUnid));

        let we_86 = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 86\n--------\nUnidentified",
        )
        .unwrap();
        let we_res = evaluate_unid_unique_id(
            Game::Poe1,
            "Watcher's Eye",
            &we_86,
            Some(900.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(we_res.verdict, None);
        assert!(matches!(
            we_res.mode,
            UnidIdMode::UnmodeledModPool {
                ref pool_label,
                floor_base: Some(35.0),
                ..
            } if pool_label == "3-mod (iLvl 86)"
        ));
    }

    #[test]
    fn evaluates_poe2_standard_and_unmodeled_uniques() {
        let price_idx = make_lookup(
            Game::Poe2,
            vec![
                make_entry(
                    unique_base_lookup_key("Astramentis", "Stellar Amulet", 0, false),
                    "Astramentis",
                    Some("Stellar Amulet"),
                    None,
                    "UniqueAccessories",
                    20_000.0,
                    20,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Against the Darkness", "Time-Lost Diamond", 0, false),
                    "Against the Darkness",
                    Some("Time-Lost Diamond"),
                    None,
                    "UniqueJewels",
                    300.0,
                    120,
                    false,
                ),
            ],
        );

        let astra = parse_item_text(
            "Item Class: Amulets\nRarity: Unique\nStellar Amulet\n--------\nItem Level: 82\n--------\nUnidentified",
        )
        .unwrap();
        let astra_eval = evaluate_unid_unique_id(
            Game::Poe2,
            "Astramentis",
            &astra,
            Some(24_000.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(astra_eval.verdict, Some(IdVerdict::SellUnid));

        let atd = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nTime-Lost Diamond\n--------\nItem Level: 82\n--------\nUnidentified",
        )
        .unwrap();
        let atd_eval = evaluate_unid_unique_id(
            Game::Poe2,
            "Against the Darkness",
            &atd,
            Some(900.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(atd_eval.verdict, None);
        assert!(matches!(
            atd_eval.mode,
            UnidIdMode::UnmodeledModPool {
                floor_base: Some(300.0),
                ..
            }
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn evaluates_impresence_impossible_escape_thin_guard_and_alt_forbidden_layout() {
        let price_idx = make_lookup(
            Game::Poe1,
            vec![
                make_entry(
                    unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
                    "Impresence",
                    Some("Onyx Amulet"),
                    Some("Fire"),
                    "UniqueAccessory",
                    100.0,
                    20,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
                    "Impresence",
                    Some("Onyx Amulet"),
                    Some("Cold"),
                    "UniqueAccessory",
                    100.0,
                    20,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
                    "Impresence",
                    Some("Onyx Amulet"),
                    Some("Lightning"),
                    "UniqueAccessory",
                    100.0,
                    20,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
                    "Impresence",
                    Some("Onyx Amulet"),
                    Some("Physical"),
                    "UniqueAccessory",
                    300.0,
                    20,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
                    "Impresence",
                    Some("Onyx Amulet"),
                    Some("Chaos"),
                    "UniqueAccessory",
                    400.0,
                    20,
                    false,
                ),
                // Impossible Escape with a thin jackpot dominating >25% of EV.
                make_entry(
                    unique_base_lookup_key("Impossible Escape", "Viridian Jewel", 0, true),
                    "Impossible Escape",
                    Some("Viridian Jewel"),
                    Some("Necromantic Aegis"),
                    "UniqueJewel",
                    5000.0,
                    2, // thin (<5)
                    true,
                ),
                make_entry(
                    unique_base_lookup_key("Impossible Escape", "Viridian Jewel", 0, true),
                    "Impossible Escape",
                    Some("Viridian Jewel"),
                    Some("Iron Reflexes"),
                    "UniqueJewel",
                    100.0,
                    40,
                    true,
                ),
                // Alternate poe.ninja ForbiddenJewel layout: display_name = "Forbidden Flesh", variant = notable.
                make_entry(
                    unique_base_lookup_key("Forbidden Flesh", "Cobalt Jewel", 0, true),
                    "Forbidden Flesh",
                    Some("Cobalt Jewel"),
                    Some("Nine Lives"),
                    "ForbiddenJewel",
                    7000.0,
                    15,
                    true,
                ),
            ],
        );

        // Single Elder Impresence -> ExactEv (100+100+100+300+400)/5 = 200c
        let elder_imp = parse_item_text(
            "Item Class: Amulets\nRarity: Unique\nOnyx Amulet\n--------\nItem Level: 85\n--------\nElder Item\n--------\nUnidentified",
        )
        .unwrap();
        let imp_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Impresence",
            &elder_imp,
            Some(150.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(imp_eval.verdict, Some(IdVerdict::Identify));
        assert!(matches!(
            imp_eval.mode,
            UnidIdMode::ExactEv {
                expected_value_base,
                total_outcomes: 5,
                thin: false,
                ..
            } if (expected_value_base - 200.0).abs() < 1e-6
        ));

        // Dual Shaper+Elder Impresence (Uber) falls back to UnmodeledModPool (never a fake StandardSpread verdict).
        let uber_imp = parse_item_text(
            "Item Class: Amulets\nRarity: Unique\nOnyx Amulet\n--------\nItem Level: 86\n--------\nShaper Item\nElder Item\n--------\nUnidentified",
        )
        .unwrap();
        let uber_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Impresence",
            &uber_imp,
            Some(150.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(uber_eval.verdict, None);
        assert!(matches!(
            uber_eval.mode,
            UnidIdMode::UnmodeledModPool { ref pool_label, .. } if pool_label == "Uber (dual-curse)"
        ));

        // Corrupted The Light of Meaning / Impossible Escape with mixed corrupted + uncorrupted rows keeps the full pool.
        let mixed_idx = make_lookup(
            Game::Poe1,
            vec![
                make_entry(
                    unique_base_lookup_key("The Light of Meaning", "Prismatic Jewel", 0, true),
                    "The Light of Meaning",
                    Some("Prismatic Jewel"),
                    Some("Chaos Resistance"),
                    "UniqueJewel",
                    900.0,
                    12,
                    true,
                ),
                make_entry(
                    unique_base_lookup_key("The Light of Meaning", "Prismatic Jewel", 0, false),
                    "The Light of Meaning",
                    Some("Prismatic Jewel"),
                    Some("Energy Shield"),
                    "UniqueJewel",
                    300.0,
                    40,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Small Ring"),
                    "UniqueJewel",
                    40.0,
                    50,
                    false,
                ),
                // Thin Forbidden Flame outlier listed first must NOT beat liquid max.
                make_entry(
                    unique_base_lookup_key("Thin Outlier", "Forbidden Flame", 0, true),
                    "Thin Outlier",
                    Some("Forbidden Flame"),
                    Some("Witch"),
                    "ForbiddenJewel",
                    99_000.0,
                    1,
                    true,
                ),
                make_entry(
                    unique_base_lookup_key("Liquid Hit", "Forbidden Flame", 0, true),
                    "Liquid Hit",
                    Some("Forbidden Flame"),
                    Some("Witch"),
                    "ForbiddenJewel",
                    1_200.0,
                    25,
                    true,
                ),
                // Corrupted Voices prefers corrupted variants when present.
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, true),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("7 passives"),
                    "UniqueJewel",
                    5.0,
                    80,
                    true,
                ),
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("7 passives"),
                    "UniqueJewel",
                    20.0,
                    80,
                    false,
                ),
            ],
        );
        // Corrupted The Light of Meaning must NOT mix uncorrupted rows into its pool;
        // with only 1 corrupted variant indexed, it falls back cleanly to UnmodeledModPool.
        let corr_lom = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 85\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let lom_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "The Light of Meaning",
            &corr_lom,
            Some(500.0),
            Some(&mixed_idx),
        )
        .unwrap();
        assert_eq!(lom_eval.verdict, None);
        assert!(matches!(lom_eval.mode, UnidIdMode::UnmodeledModPool { .. }));

        // Uber Thread of Hope with missing Massive Ring never falls through to 40c Small Ring StandardSpread.
        let uber_toh_missing = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCrimson Jewel\n--------\nItem Level: 87\n--------\nUnidentified",
        )
        .unwrap();
        let toh_missing_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Thread of Hope",
            &uber_toh_missing,
            Some(1000.0),
            Some(&mixed_idx),
        )
        .unwrap();
        assert_eq!(toh_missing_eval.verdict, None);
        assert!(matches!(
            toh_missing_eval.mode,
            UnidIdMode::UnmodeledModPool { .. }
        ));

        // Forbidden Flame candidate summary prefers liquid max (1200) over thin-first outlier (99000).
        let crimson = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCrimson Jewel\n--------\nItem Level: 85\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let cands = resolve_unid_unique_candidates(
            &crimson,
            Game::Poe1,
            &StatIndex::default(),
            Some(&mixed_idx),
        );
        let flame = cands.iter().find(|c| c.name == "Forbidden Flame").unwrap();
        assert_eq!(flame.identified_max_value, Some(1_200.0));

        // Corrupted Voices picks corrupted 7-passive price (5c) over uncorrupted (20c).
        let corr_voices = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let corr_v_eval =
            evaluate_unid_unique_id(Game::Poe1, "Voices", &corr_voices, None, Some(&mixed_idx))
                .unwrap();
        assert!(matches!(
            corr_v_eval.mode,
            UnidIdMode::ExactEv { floor_base, .. } if (floor_base - 5.0).abs() < 1e-6
        ));

        // Impossible Escape thin jackpot flags thin = true.
        let ie_item = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nViridian Jewel\n--------\nItem Level: 87\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let ie_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Impossible Escape",
            &ie_item,
            Some(1000.0),
            Some(&price_idx),
        )
        .unwrap();
        assert!(matches!(
            ie_eval.mode,
            UnidIdMode::ExactEv { thin: true, .. }
        ));

        // Alternate ForbiddenJewel layout resolves Uber Forbidden Flesh cleanly (1/7 priced -> thin, verdict withheld).
        let ff_uber = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCobalt Jewel\n--------\nItem Level: 87\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let ff_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Forbidden Flesh",
            &ff_uber,
            Some(800.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(ff_eval.verdict, None);
        assert!(matches!(
            ff_eval.mode,
            UnidIdMode::ExactEv {
                expected_value_base,
                net_profit_base: None,
                roi: None,
                priced_outcomes: 1,
                total_outcomes: 7,
                thin: true,
                ..
            } if (expected_value_base - 1000.0).abs() < 1e-6
        ));

        // Uncorrupted Light of Meaning rejects corrupted-only variants (only 1 uncorrupted variant -> falls back to UnmodeledModPool).
        let uncorr_lom = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 85\n--------\nUnidentified",
        )
        .unwrap();
        let uncorr_lom_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "The Light of Meaning",
            &uncorr_lom,
            Some(500.0),
            Some(&mixed_idx),
        )
        .unwrap();
        assert_eq!(uncorr_lom_eval.verdict, None);
        assert!(matches!(
            uncorr_lom_eval.mode,
            UnidIdMode::UnmodeledModPool { .. }
        ));

        // Uncorrupted Voices rejects corrupted-only rows (never pulls corrupted 7p 5c when only corrupted exists).
        let corr_only_voices_idx = make_lookup(
            Game::Poe1,
            vec![make_entry(
                unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, true),
                "Voices",
                Some("Large Cluster Jewel"),
                Some("7 passives"),
                "UniqueJewel",
                5.0,
                50,
                true,
            )],
        );
        let uncorr_voices = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nUnidentified",
        )
        .unwrap();
        let uncorr_v_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Voices",
            &uncorr_voices,
            Some(100.0),
            Some(&corr_only_voices_idx),
        )
        .unwrap();
        assert_eq!(uncorr_v_eval.verdict, None);
        assert!(matches!(
            uncorr_v_eval.mode,
            UnidIdMode::UnmodeledModPool { .. }
        ));

        // Missing-iLvl Forbidden Jewel with empty ForbiddenJewel entries falls back to UnmodeledModPool with generic pool label (not "Needs iLvl").
        let empty_idx = make_lookup(Game::Poe1, vec![]);
        let no_ilvl_ff = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nCrimson Jewel\n--------\nUnidentified",
        )
        .unwrap();
        let no_ilvl_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Forbidden Flame",
            &no_ilvl_ff,
            Some(500.0),
            Some(&empty_idx),
        )
        .unwrap();
        assert!(matches!(
            no_ilvl_eval.mode,
            UnidIdMode::UnmodeledModPool { ref pool_label, .. } if pool_label == "Incomplete pool"
        ));

        // Stale loaded catalog missing a base must NOT auto-resolve from price_index alone.
        let stale_cat = TradeCatalogResponse {
            game: Game::Poe1,
            updated_at: Some(1_700_000_000),
            stats: Vec::new(),
            items: vec![TradeItemEntry {
                base_type: "Unrelated Base".to_owned(),
                name: Some("Other Unique".to_owned()),
                category: "Jewels".to_owned(),
                unique: true,
                disc: None,
            }],
            currencies: Vec::new(),
        };
        let stale_stat_idx = StatIndex::from_catalog(&stale_cat);
        let mut stale_filters = crate::trade_query::build_smart_filters(
            &uncorr_voices,
            &stale_stat_idx,
            Game::Poe1,
            80,
        );
        apply_unid_unique_smart_defaults(
            &uncorr_voices,
            Game::Poe1,
            &stale_stat_idx,
            Some(&mixed_idx),
            &mut stale_filters,
        );
        assert_eq!(stale_filters.selected_unique_name, None);
        assert!(!stale_filters.auto_search);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn guards_corrupted_fallback_multivariant_spread_and_link_buckets() {
        let price_idx = make_lookup(
            Game::Poe1,
            vec![
                // Uncorrupted Mageblood 2/3/4 Flasks variants (must NOT emit StandardSpread).
                make_entry(
                    unique_base_lookup_key("Mageblood", "Heavy Belt", 0, false),
                    "Mageblood",
                    Some("Heavy Belt"),
                    Some("2 flasks"),
                    "UniqueAccessory",
                    12_000.0,
                    15,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Mageblood", "Heavy Belt", 0, false),
                    "Mageblood",
                    Some("Heavy Belt"),
                    Some("4 flasks"),
                    "UniqueAccessory",
                    30_000.0,
                    80,
                    false,
                ),
                // Uncorrupted-only single-variant unique (corrupted unid must NOT compare against it).
                make_entry(
                    unique_base_lookup_key("Headhunter", "Leather Belt", 0, false),
                    "Headhunter",
                    Some("Leather Belt"),
                    None,
                    "UniqueAccessory",
                    8_000.0,
                    50,
                    false,
                ),
                // 5L vs 6L body armour link buckets with explicit `links` metadata.
                {
                    let mut e = make_entry(
                        unique_base_lookup_key(
                            "Shavronne's Wrappings",
                            "Occultist's Vestment",
                            5,
                            false,
                        ),
                        "Shavronne's Wrappings",
                        Some("Occultist's Vestment"),
                        None,
                        "UniqueArmour",
                        90.0,
                        100,
                        false,
                    );
                    e.links = Some(5);
                    e
                },
                {
                    let mut e = make_entry(
                        unique_base_lookup_key(
                            "Shavronne's Wrappings",
                            "Occultist's Vestment",
                            6,
                            false,
                        ),
                        "Shavronne's Wrappings",
                        Some("Occultist's Vestment"),
                        Some("Variant A"),
                        "UniqueArmour",
                        600.0,
                        30,
                        false,
                    );
                    e.links = Some(6);
                    e
                },
                {
                    let mut e = make_entry(
                        unique_base_lookup_key(
                            "Shavronne's Wrappings",
                            "Occultist's Vestment",
                            6,
                            false,
                        ),
                        "Shavronne's Wrappings",
                        Some("Occultist's Vestment"),
                        Some("Variant B"),
                        "UniqueArmour",
                        900.0,
                        25,
                        false,
                    );
                    e.links = Some(6);
                    e
                },
                // Inherently corrupted PoE 1 uniques indexed with `corrupted: false` on poe.ninja.
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("1 passive"),
                    "UniqueJewel",
                    90_000.0,
                    12,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("3 passives"),
                    "UniqueJewel",
                    12_000.0,
                    30,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("5 passives"),
                    "UniqueJewel",
                    100.0,
                    200,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("7 passives"),
                    "UniqueJewel",
                    10.0,
                    500,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Impossible Escape", "Viridian Jewel", 0, false),
                    "Impossible Escape",
                    Some("Viridian Jewel"),
                    Some("Necromantic Aegis"),
                    "UniqueJewel",
                    800.0,
                    20,
                    false,
                ),
                make_entry(
                    unique_base_lookup_key("Impossible Escape", "Viridian Jewel", 0, false),
                    "Impossible Escape",
                    Some("Viridian Jewel"),
                    Some("Iron Reflexes"),
                    "UniqueJewel",
                    200.0,
                    40,
                    false,
                ),
            ],
        );

        let mageblood = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nHeavy Belt\n--------\nItem Level: 85\n--------\nUnidentified",
        )
        .unwrap();
        let mb_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Mageblood",
            &mageblood,
            Some(20_000.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(mb_eval.verdict, None);
        assert!(matches!(
            mb_eval.mode,
            UnidIdMode::UnmodeledModPool {
                floor_base: Some(12_000.0),
                ..
            }
        ));

        let corr_hh = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nLeather Belt\n--------\nItem Level: 85\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        assert!(
            evaluate_unid_unique_id(
                Game::Poe1,
                "Headhunter",
                &corr_hh,
                Some(4_000.0),
                Some(&price_idx),
            )
            .is_none()
        );

        // 6L candidate summary must not mix 5L 90c price into 6L candidate range.
        let six_l = parse_item_text(
            "Item Class: Body Armours\nRarity: Unique\nOccultist's Vestment\n--------\nSockets: B-B-B-B-B-B \n--------\nItem Level: 84\n--------\nUnidentified",
        )
        .unwrap();
        let cands = resolve_unid_unique_candidates(
            &six_l,
            Game::Poe1,
            &StatIndex::default(),
            Some(&price_idx),
        );
        let shav = cands
            .iter()
            .find(|c| c.name == "Shavronne's Wrappings")
            .unwrap();
        assert_eq!(shav.identified_base_value, Some(600.0));
        assert_eq!(shav.identified_max_value, Some(900.0));

        // Inherently corrupted PoE 1 uniques (Voices, Impossible Escape) match poe.ninja rows
        // even when poe.ninja omits `corrupted: true`.
        let corr_voices = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let voices_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Voices",
            &corr_voices,
            Some(500.0),
            Some(&price_idx),
        )
        .unwrap();
        assert_eq!(voices_eval.verdict, Some(IdVerdict::Identify));
        assert!(matches!(
            voices_eval.mode,
            UnidIdMode::ExactEv {
                priced_outcomes: 4,
                total_outcomes: 4,
                ..
            }
        ));

        let corr_ie = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nViridian Jewel\n--------\nItem Level: 87\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let ie_eval = evaluate_unid_unique_id(
            Game::Poe1,
            "Impossible Escape",
            &corr_ie,
            Some(400.0),
            Some(&price_idx),
        )
        .unwrap();
        assert!(matches!(
            ie_eval.mode,
            UnidIdMode::ExactEv {
                priced_outcomes: 2,
                total_outcomes: 2,
                expected_value_base,
                ..
            } if (expected_value_base - 500.0).abs() < 1e-6
        ));
    }

    #[test]
    fn exact_ev_outcomes_populate_variant_and_fallback_icon_files() {
        let mut voices_1p = make_entry(
            unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
            "Voices",
            Some("Large Cluster Jewel"),
            Some("1 passive"),
            "UniqueJewel",
            50_000.0,
            10,
            false,
        );
        voices_1p.icon_file = Some("voices_art.png".to_owned());
        let mut voices_3p = make_entry(
            unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
            "Voices",
            Some("Large Cluster Jewel"),
            Some("3 passives"),
            "UniqueJewel",
            8_000.0,
            25,
            false,
        );
        voices_3p.icon_file = None;
        let mut imp_fire = make_entry(
            unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
            "Impresence",
            Some("Onyx Amulet"),
            Some("Fire"),
            "UniqueAccessory",
            120.0,
            40,
            false,
        );
        imp_fire.icon_file = Some("impresence_fire.png".to_owned());
        let mut imp_cold = make_entry(
            unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
            "Impresence",
            Some("Onyx Amulet"),
            Some("Cold"),
            "UniqueAccessory",
            90.0,
            30,
            false,
        );
        imp_cold.icon_file = Some("impresence_cold.png".to_owned());

        let idx = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![voices_1p, voices_3p, imp_fire, imp_cold],
        });

        let voices_item = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nCorrupted\n--------\nUnidentified",
        )
        .unwrap();
        let eval =
            evaluate_unid_unique_id(Game::Poe1, "Voices", &voices_item, None, Some(&idx)).unwrap();
        let UnidIdMode::ExactEv { outcomes, .. } = eval.mode else {
            panic!("expected ExactEv");
        };
        assert!(
            outcomes
                .iter()
                .all(|o| o.icon_file.as_deref() == Some("voices_art.png")),
            "unpriced/missing-icon Voices outcomes should inherit canonical unique art"
        );

        let elder_imp = parse_item_text(
            "Item Class: Amulets\nRarity: Unique\nOnyx Amulet\n--------\nItem Level: 85\n--------\nElder Item\n--------\nUnidentified",
        )
        .unwrap();
        let imp_eval =
            evaluate_unid_unique_id(Game::Poe1, "Impresence", &elder_imp, None, Some(&idx))
                .unwrap();
        let UnidIdMode::ExactEv { outcomes, .. } = imp_eval.mode else {
            panic!("expected ExactEv");
        };
        let fire = outcomes.iter().find(|o| o.label == "Fire").unwrap();
        let cold = outcomes.iter().find(|o| o.label == "Cold").unwrap();
        let chaos = outcomes.iter().find(|o| o.label == "Chaos").unwrap();
        assert_eq!(fire.icon_file.as_deref(), Some("impresence_fire.png"));
        assert_eq!(cold.icon_file.as_deref(), Some("impresence_cold.png"));
        assert_eq!(chaos.icon_file.as_deref(), Some("impresence_fire.png"));
    }
}

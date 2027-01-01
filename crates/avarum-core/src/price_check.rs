//! Shared wire types and pure lookup helpers for instant price checking and
//! static GGG trade metadata catalogs.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::item_parser::{Influence, ItemFlag, ItemRarity, ModKind, ParsedItem};
use crate::{CoreError, Game};

/// Static GGG trade metadata endpoint category fetched directly by `avarum-desktop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TradeCatalogKind {
    /// Modifier stat templates (`/api/trade[2]/data/stats`).
    Stats,
    /// Item base types and unique listings (`/api/trade[2]/data/items`).
    Items,
    /// Currency and icon slugs (`/api/trade[2]/data/static`).
    Static,
}

impl TradeCatalogKind {
    /// All three static catalog kinds in canonical fetch order.
    pub const ALL: [Self; 3] = [Self::Stats, Self::Items, Self::Static];

    /// Returns the canonical endpoint path segment and database slug.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stats => "stats",
            Self::Items => "items",
            Self::Static => "static",
        }
    }
}

impl fmt::Display for TradeCatalogKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TradeCatalogKind {
    type Err = CoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "stats" => Ok(Self::Stats),
            "items" => Ok(Self::Items),
            "static" => Ok(Self::Static),
            other => Err(CoreError::UnknownTradeCatalogKind(other.to_owned())),
        }
    }
}

/// One selectable option inside an option-typed GGG trade stat (for example,
/// Cluster Jewel notables or Forbidden Flame/Flesh ascendancy passives).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeStatOption {
    /// Numeric option ID expected in GGG trade query JSON.
    pub id: i64,
    /// Human-readable option text.
    pub text: String,
}

/// One normalized modifier stat entry from GGG `/api/trade[2]/data/stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeStatEntry {
    /// GGG stat identifier (e.g. `"explicit.stat_3299347043"`).
    pub id: String,
    /// Template text with `#` numeric placeholders.
    pub text: String,
    /// Stat group type (`"explicit"`, `"implicit"`, `"crafted"`, `"fractured"`,
    /// `"enchant"`, `"pseudo"`, `"rune"`, `"desecrated"`, etc.).
    pub stat_type: String,
    /// Optional enumerated option values (non-empty for option-based stats).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<TradeStatOption>,
}

/// Group of stat entries returned under one category in `/data/stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeStatGroup {
    /// Category label (e.g. `"Explicit"`, `"Implicit"`, `"Pseudo"`).
    pub label: String,
    /// Normalized stat entries in this category.
    pub entries: Vec<TradeStatEntry>,
}

/// One item base/unique entry from GGG `/api/trade[2]/data/items`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeItemEntry {
    /// Item base type (e.g. `"Heavy Belt"`, `"Hubris Circlet"`).
    pub base_type: String,
    /// Optional unique proper name (e.g. `"Mageblood"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Trade category label (e.g. `"Accessories"`, `"Armour"`, `"Weapons"`).
    pub category: String,
    /// Whether this entry represents a unique item.
    #[serde(default)]
    pub unique: bool,
    /// Optional GGG trade item discriminator (e.g. `"alt_x"`, `"alt_y"`, `"trarthan"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disc: Option<String>,
}

/// One currency / bulk-trade slug from GGG `/api/trade[2]/data/static`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeCurrencyEntry {
    /// GGG short trade tag (e.g. `"divine"`, `"chaos"`, `"exalted"`).
    pub id: String,
    /// Human-readable currency display name (e.g. `"Divine Orb"`).
    pub text: String,
}

/// Compiled static GGG trade catalog cached locally by `avarum-desktop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeCatalogResponse {
    /// Game this catalog applies to.
    pub game: Game,
    /// Most recent complete refresh timestamp across the three static endpoints (Unix seconds).
    pub updated_at: Option<i64>,
    /// Stat groups for mod-line matching and trade query generation.
    pub stats: Vec<TradeStatGroup>,
    /// Known base items and uniques.
    pub items: Vec<TradeItemEntry>,
    /// Currency slugs for normalizing live trade listing prices.
    pub currencies: Vec<TradeCurrencyEntry>,
}

/// Compact `Avarum` crafting or flipping opportunity attached to an item in
/// [`PriceIndexResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfitHook {
    /// Target tool slug (`"best_crafts"`, `"gems"`, `"links"`, `"cards"`, `"conversions"`, `"reforge"`).
    pub tool: String,
    /// Concise step or strategy label (e.g. `"Vaal 21/20"`, `"6L Bench"`).
    pub label: String,
    /// Expected immediate profit in the game's base pricing currency (chaos in PoE 1, exalted/chaos in PoE 2).
    pub profit_base: f64,
    /// Optional return on investment ratio (e.g. `0.24` = `+24%`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roi: Option<f64>,
    /// Optional exchange market ID (`cx_markets.id`) for deep-linking straight to a chart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(b: &bool) -> bool {
    !*b
}

/// One instant-valuation entry in [`PriceIndexResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceIndexEntry {
    /// Canonical lowercase lookup key (`"<kind>:<name>[...]"`) for fast matching.
    pub lookup_key: String,
    /// Human-readable item display name.
    pub display_name: String,
    /// Optional base item type name (populated for uniques, cluster jewels, bases).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_type: Option<String>,
    /// Optional poe.ninja variant label (e.g. `"4 Flasks"`, `"8 passives"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// High-level category (`"Currency"`, `"UniqueArmour"`, `"SkillGem"`, etc.).
    pub category: String,
    /// Optional linked socket count (`5` or `6` for linked unique variants).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<u8>,
    /// Whether this priced variant is corrupted.
    #[serde(default, skip_serializing_if = "is_false")]
    pub corrupted: bool,
    /// Optional gem level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gem_level: Option<u8>,
    /// Optional gem quality percentage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gem_quality: Option<u8>,
    /// Optional item level bucket (`levelRequired` for crafting bases and cluster jewels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_level: Option<u8>,
    /// Cached icon filename served at `/icons/<file>`, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Primary reference price normalized to the game's base unit (chaos in PoE 1, chaos/exalt in PoE 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_value: Option<f64>,
    /// Primary reference price normalized to Divine Orbs (when divine rate is known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_value: Option<f64>,
    /// Currency Exchange instant-buy price (`ask`) in base currency, if traded on Exchange.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange_buy: Option<f64>,
    /// Currency Exchange instant-sell price (`bid`) in base currency, if traded on Exchange.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange_sell: Option<f64>,
    /// Stash listing count (from poe.ninja).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// 24-hour Currency Exchange volume in Divine Orbs (or ninja exchange volume).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_24h: Option<f64>,
    /// Signed 24-hour relative change ratio (e.g. `0.05` = `+5%`), when hourly history exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_24h: Option<f64>,
    /// Up to 24 compact sampled 48h hourly mid-prices in base currency for inline SVG sparklines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sparkline_48h: Vec<f64>,
    /// Currency Exchange market ID (`cx_markets.id`) for jumping straight to `Exchange`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// `true` when the underlying exchange or poe.ninja snapshot is older than 2 hours.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stale: bool,
    /// Up to 2 top positive-profit `Avarum` crafting/flipping hooks for this item.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profit_hooks: Vec<ProfitHook>,
}

/// Compact per-league instant valuation index served by
/// `GET /api/v1/{game}/leagues/{league}/price-index`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceIndexResponse {
    /// Game this index belongs to.
    pub game: Game,
    /// League name.
    pub league: String,
    /// Short display unit of `base_value` (`"c"` for PoE 1 Chaos, `"ex"` or `"c"` for PoE 2).
    pub base_unit: String,
    /// Base-unit price of 1 Divine Orb, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// Base-unit price of 1 Exalted Orb (PoE 2), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exalted_rate: Option<f64>,
    /// Newest Currency Exchange hour timestamp included in this index (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange_updated_at: Option<i64>,
    /// Newest poe.ninja fetch timestamp included in this index (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninja_updated_at: Option<i64>,
    /// All indexed items for this league.
    #[serde(default)]
    pub entries: Vec<PriceIndexEntry>,
}

/// Returns `true` when `raw` is a `poe.ninja` Atlas generation tag (e.g. `"Gen-23"`)
/// rather than a real map tier or unique variant label.
pub fn is_atlas_gen_variant(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() > 4 && trimmed.as_bytes()[..4].eq_ignore_ascii_case(b"gen-")
}

fn is_effective_unvarianted(variant: Option<&str>) -> bool {
    variant.is_none_or(|v| v.trim().is_empty() || is_atlas_gen_variant(v))
}

/// Normalizes a display name into a lowercase canonical lookup segment.
pub fn normalize_lookup_name(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalizes an imbued support gem name for lookup matching by collapsing
/// whitespace, lowercasing, and stripping an optional trailing `" support"`
/// suffix so `"Returning Projectiles"` matches `"Returning Projectiles Support"`
/// and vice versa.
pub fn normalize_imbued_support_name(raw: &str) -> String {
    let mut norm = normalize_lookup_name(raw);
    if let Some(stripped) = norm.strip_suffix(" support")
        && !stripped.is_empty()
    {
        norm.truncate(stripped.len());
    }
    norm
}

/// Builds a canonical lookup key for a skill gem variant.
pub fn gem_lookup_key(name: &str, level: u8, quality: u8, corrupted: bool) -> String {
    format!(
        "gem:{}:{level}:{quality}:{}",
        normalize_lookup_name(name),
        if corrupted { "c" } else { "u" }
    )
}

/// Builds a canonical lookup key for an imbued gem (`ImbuedGem` overview),
/// namespaced separately from [`gem_lookup_key`] so plain skill gem lookups
/// never collide with imbued gem entries.
///
/// Includes normalized `base_type`, `variant`, `details_id` (when non-empty and
/// distinct from `name`), `gem_level`, `gem_quality`, and corruption state so
/// distinct imbued gem rows never collide even when sharing `(name, base_type, variant)`.
pub fn imbued_gem_lookup_key(
    name: &str,
    base_type: Option<&str>,
    variant: Option<&str>,
    details_id: &str,
    gem_level: Option<u8>,
    gem_quality: Option<u8>,
    corrupted: bool,
) -> String {
    let norm_name = normalize_lookup_name(name);
    let mut parts = vec!["imbued_gem".to_owned(), norm_name.clone()];
    if let Some(b) = base_type
        .map(normalize_lookup_name)
        .filter(|s| !s.is_empty())
    {
        parts.push(b);
    }
    if let Some(v) = variant.map(normalize_lookup_name).filter(|s| !s.is_empty()) {
        parts.push(v);
    }
    let norm_details = normalize_lookup_name(details_id);
    if !norm_details.is_empty() && norm_details != norm_name {
        parts.push(norm_details);
    }
    if let Some(lvl) = gem_level {
        parts.push(format!("l{lvl}"));
    }
    if let Some(qual) = gem_quality {
        parts.push(format!("q{qual}"));
    }
    parts.push(if corrupted { "c" } else { "u" }.to_owned());
    parts.join(":")
}

const fn unique_link_bucket(links: u8) -> u8 {
    if links >= 6 {
        6
    } else if links == 5 {
        5
    } else {
        0
    }
}

/// Builds a canonical lookup key for a unique item variant.
pub fn unique_lookup_key(name: &str, links: u8, corrupted: bool) -> String {
    let bucket = unique_link_bucket(links);
    format!(
        "unique:{}:{bucket}:{}",
        normalize_lookup_name(name),
        if corrupted { "c" } else { "u" }
    )
}

/// Builds a canonical lookup key for a unique item variant scoped to its
/// `base_type`, disambiguating multi-base uniques (e.g. PoE 2 `Temporalis`
/// and `Alkem Eira`, or PoE 1 `Grand Spectrum`).
pub fn unique_base_lookup_key(name: &str, base_type: &str, links: u8, corrupted: bool) -> String {
    let bucket = unique_link_bucket(links);
    format!(
        "unique:{}:{}:{bucket}:{}",
        normalize_lookup_name(name),
        normalize_lookup_name(base_type),
        if corrupted { "c" } else { "u" }
    )
}

/// Builds a canonical lookup key for a `Viscera` overview item, disambiguating
/// distinct base/variant/`details_id` combinations so rolled viscera lines never
/// collide under a single `item:<name>` key.
pub fn viscera_lookup_key(
    name: &str,
    base_type: Option<&str>,
    variant: Option<&str>,
    details_id: &str,
) -> String {
    let norm_name = normalize_lookup_name(name);
    let mut parts = vec!["viscera".to_owned(), norm_name.clone()];
    if let Some(b) = base_type
        .map(normalize_lookup_name)
        .filter(|s| !s.is_empty() && *s != norm_name)
    {
        parts.push(b);
    }
    if let Some(v) = variant.map(normalize_lookup_name).filter(|s| !s.is_empty()) {
        parts.push(v);
    }
    let norm_details = normalize_lookup_name(details_id);
    if !norm_details.is_empty() && norm_details != norm_name {
        parts.push(norm_details);
    }
    parts.join(":")
}

/// Builds a canonical lookup key for a PoE 2 Precursor Tablet
/// (`PrecursorTablets`), preserving rarity/variant distinctions (e.g. `Normal`,
/// `Magic`, `Rare`) so tablet variants never collide under `item:<tablet>`.
pub fn tablet_lookup_key(name: &str, variant: Option<&str>, corrupted: bool) -> String {
    let norm_name = normalize_lookup_name(name);
    let norm_variant = variant.map(normalize_lookup_name).filter(|s| !s.is_empty());
    match (norm_variant, corrupted) {
        (Some(v), true) => format!("tablet:{norm_name}:{v}:c"),
        (Some(v), false) => format!("tablet:{norm_name}:{v}"),
        (None, true) => format!("tablet:{norm_name}:c"),
        (None, false) => format!("tablet:{norm_name}"),
    }
}

/// Builds a canonical lookup key for a named commodity, card, map, beast, or base.
pub fn named_lookup_key(name: &str) -> String {
    format!("item:{}", normalize_lookup_name(name))
}

/// Returns the canonical PoE 1 single Atlas influence label when `raw` matches
/// exactly one of the 6 Atlas influences (`Shaper`, `Elder`, `Crusader`,
/// `Redeemer`, `Hunter`, `Warlord`), rejecting dual influences, Eldritch
/// influences, `Synthesised`, `Fractured`, and blank strings.
pub fn canonical_atlas_influence(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "shaper" => Some("Shaper"),
        "elder" => Some("Elder"),
        "crusader" => Some("Crusader"),
        "redeemer" => Some("Redeemer"),
        "hunter" => Some("Hunter"),
        "warlord" => Some("Warlord"),
        _ => None,
    }
}

/// Builds a canonical lookup key for a PoE 1 crafting base (`BaseType` overview),
/// namespaced under `base:` so crafting bases never collide with `item:`, `gem:`,
/// `unique:`, `imbued_gem:`, or `cluster:` entries.
pub fn base_type_lookup_key(base_type: &str, item_level: u8, influence: Option<&str>) -> String {
    let norm_base = normalize_lookup_name(base_type);
    let norm_inf = influence
        .map(normalize_lookup_name)
        .filter(|s| !s.is_empty());
    match norm_inf {
        Some(inf) => format!("base:{norm_base}:{item_level}:{inf}"),
        None => format!("base:{norm_base}:{item_level}:plain"),
    }
}

/// Normalizes a PoE 1 Cluster Jewel enchantment label by lowercasing, collapsing
/// whitespace, and stripping any leading `"added small passive skills grant:"`
/// prefix so both clipboard enchant mods and `poe.ninja` `ClusterJewel` rows
/// produce identical canonical text.
pub fn normalize_cluster_enchant(raw: &str) -> String {
    let norm = normalize_lookup_name(raw);
    norm.strip_prefix("added small passive skills grant:")
        .map_or(norm.as_str(), str::trim)
        .to_owned()
}

/// Builds a canonical lookup key for a PoE 1 Cluster Jewel (`ClusterJewel`
/// overview), namespaced under `cluster:` so keyed cluster jewel entries never
/// collide with `item:`, `base:`, `gem:`, `unique:`, or `imbued_gem:`.
pub fn cluster_jewel_lookup_key(
    base_type: &str,
    enchant: &str,
    passives: u8,
    item_level: u8,
) -> String {
    format!(
        "cluster:{}:{}:{passives}:{item_level}",
        normalize_lookup_name(base_type),
        normalize_cluster_enchant(enchant),
    )
}

/// Extracts the normalized Cluster Jewel enchantment label from a parsed
/// clipboard item's [`ModKind::Enchant`] modifiers, stripping the
/// `"Added Small Passive Skills grant: "` prefix case-insensitively.
pub fn extract_parsed_cluster_enchant(item: &ParsedItem) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let mut collecting = false;

    for m in &item.mods {
        if m.kind != ModKind::Enchant {
            if collecting {
                break;
            }
            continue;
        }
        let trimmed = m.text.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(prefix_len) = lower
            .starts_with("added small passive skills grant:")
            .then_some("added small passive skills grant:".len())
        {
            let rest = trimmed[prefix_len..].trim();
            if !rest.is_empty() {
                parts.push(rest);
            }
            collecting = true;
            continue;
        }
        if collecting {
            if lower.starts_with("adds ") || lower.contains("added passive skill") {
                break;
            }
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }

    if parts.is_empty() {
        return None;
    }
    let norm = normalize_cluster_enchant(&parts.join(" "));
    (!norm.is_empty()).then_some(norm)
}

fn parse_base_type_key(entry: &PriceIndexEntry) -> Option<(&str, u8, Option<&str>)> {
    let rest = entry.lookup_key.strip_prefix("base:")?;
    let (rest, inf_part) = rest.rsplit_once(':')?;
    let (norm_base, ilvl_str) = rest.rsplit_once(':')?;
    if norm_base.is_empty() || inf_part.is_empty() {
        return None;
    }
    let ilvl = ilvl_str.parse::<u8>().ok()?;
    let inf = if inf_part == "plain" {
        None
    } else {
        Some(inf_part)
    };
    Some((norm_base, ilvl, inf))
}

fn parse_cluster_jewel_key(entry: &PriceIndexEntry) -> Option<(&str, &str, u8, u8)> {
    let rest = entry.lookup_key.strip_prefix("cluster:")?;
    let (rest, ilvl_str) = rest.rsplit_once(':')?;
    let (rest, passives_str) = rest.rsplit_once(':')?;
    let (norm_base, norm_enchant) = rest.split_once(':')?;
    if norm_base.is_empty() || norm_enchant.is_empty() {
        return None;
    }
    let ilvl = ilvl_str.parse::<u8>().ok()?;
    let passives = passives_str.parse::<u8>().ok()?;
    Some((norm_base, norm_enchant, passives, ilvl))
}

fn ilvl_bucket_rank(
    ilvl: u8,
    entry: &PriceIndexEntry,
    idx: usize,
) -> (u8, i64, std::cmp::Reverse<usize>) {
    (ilvl, entry.listings.unwrap_or(0), std::cmp::Reverse(idx))
}

type BaseTypeLookupMap = HashMap<(String, Option<String>), Vec<(u8, usize)>>;
type ClusterJewelLookupMap = HashMap<(String, String, u8), Vec<(u8, usize)>>;

/// Pre-indexed wrapper around [`PriceIndexResponse`] providing O(1) item and
/// currency lookups without scanning `entries` linearly on every capture or render.
#[derive(Debug, Clone)]
pub struct PriceIndexLookup {
    response: Arc<PriceIndexResponse>,
    by_key: HashMap<String, Vec<usize>>,
    gems_by_name: HashMap<(String, bool), Vec<usize>>,
    imbued_gems_by_pair: HashMap<(String, String), Vec<usize>>,
    bases_by_key: BaseTypeLookupMap,
    clusters_by_key: ClusterJewelLookupMap,
    uniques_by_base: HashMap<String, Vec<usize>>,
    unique_variants_by_name: HashMap<String, Vec<usize>>,
    forbidden_jewels: HashMap<String, Vec<usize>>,
}

fn classify_forbidden_jewel_kind(entry: &PriceIndexEntry) -> Option<&'static str> {
    if !entry.category.eq_ignore_ascii_case("ForbiddenJewel") {
        return None;
    }
    for field in [
        entry.base_type.as_deref(),
        entry.variant.as_deref(),
        Some(entry.display_name.as_str()),
    ] {
        let Some(raw) = field else { continue };
        let norm = normalize_lookup_name(raw);
        if norm == "forbidden flame" {
            return Some("forbidden flame");
        }
        if norm == "forbidden flesh" {
            return Some("forbidden flesh");
        }
    }
    None
}

impl PriceIndexLookup {
    /// Builds an indexed lookup table over `response`.
    pub fn new(response: Arc<PriceIndexResponse>) -> Self {
        let mut by_key: HashMap<String, Vec<usize>> =
            HashMap::with_capacity(response.entries.len());
        let mut gems_by_name: HashMap<(String, bool), Vec<usize>> = HashMap::new();
        let mut imbued_gems_by_pair: HashMap<(String, String), Vec<usize>> = HashMap::new();
        let mut bases_by_key: BaseTypeLookupMap = HashMap::new();
        let mut clusters_by_key: ClusterJewelLookupMap = HashMap::new();
        let mut uniques_by_base: HashMap<String, Vec<usize>> = HashMap::new();
        let mut unique_variants_by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut forbidden_jewels: HashMap<String, Vec<usize>> = HashMap::new();

        for (idx, entry) in response.entries.iter().enumerate() {
            by_key
                .entry(entry.lookup_key.clone())
                .or_default()
                .push(idx);
            if entry.gem_level.is_some() && entry.lookup_key.starts_with("gem:") {
                gems_by_name
                    .entry((normalize_lookup_name(&entry.display_name), entry.corrupted))
                    .or_default()
                    .push(idx);
            } else if entry.lookup_key.starts_with("imbued_gem:")
                && let Some(variant) = entry.variant.as_deref()
            {
                let norm_support = normalize_imbued_support_name(variant);
                if !norm_support.is_empty() {
                    imbued_gems_by_pair
                        .entry((normalize_lookup_name(&entry.display_name), norm_support))
                        .or_default()
                        .push(idx);
                }
            } else if let Some((norm_base, ilvl, norm_inf)) = parse_base_type_key(entry) {
                bases_by_key
                    .entry((norm_base.to_owned(), norm_inf.map(str::to_owned)))
                    .or_default()
                    .push((ilvl, idx));
            } else if let Some((norm_base, norm_enchant, passives, ilvl)) =
                parse_cluster_jewel_key(entry)
            {
                clusters_by_key
                    .entry((norm_base.to_owned(), norm_enchant.to_owned(), passives))
                    .or_default()
                    .push((ilvl, idx));
            } else if let Some(kind) = classify_forbidden_jewel_kind(entry) {
                forbidden_jewels
                    .entry(kind.to_owned())
                    .or_default()
                    .push(idx);
            } else if entry.lookup_key.starts_with("unique:") {
                let norm_name = normalize_lookup_name(&entry.display_name);
                if !norm_name.is_empty() {
                    unique_variants_by_name
                        .entry(norm_name)
                        .or_default()
                        .push(idx);
                }
                if let Some(base) = entry.base_type.as_deref() {
                    let norm_base = normalize_lookup_name(base);
                    if !norm_base.is_empty() {
                        uniques_by_base.entry(norm_base).or_default().push(idx);
                    }
                }
            }
        }

        Self {
            response,
            by_key,
            gems_by_name,
            imbued_gems_by_pair,
            bases_by_key,
            clusters_by_key,
            uniques_by_base,
            unique_variants_by_name,
            forbidden_jewels,
        }
    }

    /// Wraps an owned [`PriceIndexResponse`] in an indexed lookup table.
    pub fn from_response(response: PriceIndexResponse) -> Self {
        Self::new(Arc::new(response))
    }

    /// Returns a reference to the underlying [`PriceIndexResponse`].
    pub fn response(&self) -> &PriceIndexResponse {
        &self.response
    }

    /// Returns the first entry matching `lookup_key` in O(1), if any.
    pub fn find_by_key(&self, key: &str) -> Option<&PriceIndexEntry> {
        let idx = *self.by_key.get(key)?.first()?;
        self.response.entries.get(idx)
    }

    /// Returns the entry matching `lookup_key` and exact `variant` (case-insensitive
    /// when `Some`, or strictly `entry.variant.is_none()` when `None`), without
    /// falling back across distinct variants.
    pub fn find_by_key_variant(
        &self,
        key: &str,
        variant: Option<&str>,
    ) -> Option<&PriceIndexEntry> {
        let wanted = variant.map(normalize_lookup_name).filter(|s| !s.is_empty());
        let indices = self.by_key.get(key)?;
        indices
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .find(|entry| {
                let entry_var = entry
                    .variant
                    .as_deref()
                    .map(normalize_lookup_name)
                    .filter(|s| !s.is_empty());
                entry_var == wanted
            })
    }

    /// Finds the best instant [`PriceIndexEntry`] match for `item`, matching
    /// [`lookup_parsed_item`] semantics in O(1) average time.
    pub fn lookup(&self, item: &ParsedItem) -> Option<&PriceIndexEntry> {
        lookup_with_access(self, item)
    }

    /// Looks up a unique item by explicit `name`, `base_type`, `links`, and
    /// `corrupted` state using the same tiered fallback as [`Self::lookup`].
    pub fn lookup_unique_by_name(
        &self,
        name: &str,
        base_type: &str,
        links: u8,
        corrupted: bool,
    ) -> Option<&PriceIndexEntry> {
        lookup_unique_fields(self, name, base_type, links, corrupted)
    }

    /// Returns all indexed non-Forbidden unique entries matching `base_type` in O(1).
    pub fn uniques_for_base(&self, base_type: &str) -> Vec<&PriceIndexEntry> {
        let norm = normalize_lookup_name(base_type);
        let Some(indices) = self.uniques_by_base.get(&norm) else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .collect()
    }

    /// Returns all indexed variant rows for `unique_name` (excluding `ForbiddenJewel`
    /// notable rows, which are exposed via [`Self::forbidden_jewel_entries`]).
    pub fn unique_variants(&self, unique_name: &str) -> Vec<&PriceIndexEntry> {
        let norm = normalize_lookup_name(unique_name);
        let Some(indices) = self.unique_variants_by_name.get(&norm) else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .collect()
    }

    /// Returns all `ForbiddenJewel` notable entries belonging to `jewel_name`
    /// (`"Forbidden Flame"` or `"Forbidden Flesh"`).
    pub fn forbidden_jewel_entries(&self, jewel_name: &str) -> Vec<&PriceIndexEntry> {
        let norm = normalize_lookup_name(jewel_name);
        let Some(indices) = self.forbidden_jewels.get(&norm) else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .collect()
    }

    /// Resolves a cached `icon_file` for a named item (unique, Forbidden jewel,
    /// currency, fragment, or invitation) without falling back to generic base types.
    pub fn lookup_icon_by_name(&self, name: &str) -> Option<&str> {
        let norm = normalize_lookup_name(name);
        if norm.is_empty() {
            return None;
        }
        if let Some(indices) = self.unique_variants_by_name.get(&norm) {
            let best = indices
                .iter()
                .filter_map(|&idx| self.response.entries.get(idx))
                .filter(|e| e.icon_file.as_deref().is_some_and(|s| !s.is_empty()))
                .max_by_key(|e| {
                    (
                        u8::from(e.variant.is_none()),
                        u8::from(!e.corrupted),
                        e.listings.unwrap_or(0),
                    )
                });
            if let Some(file) = best.and_then(|e| e.icon_file.as_deref()) {
                return Some(file);
            }
        }
        if let Some(indices) = self.forbidden_jewels.get(&norm)
            && let Some(file) = indices
                .iter()
                .filter_map(|&idx| self.response.entries.get(idx))
                .find_map(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
        {
            return Some(file);
        }
        let named_key = named_lookup_key(name);
        if let Some(indices) = self.by_key.get(&named_key)
            && let Some(file) = indices
                .iter()
                .filter_map(|&idx| self.response.entries.get(idx))
                .find_map(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
        {
            return Some(file);
        }
        None
    }

    /// Resolves a generic base-item `icon_file` for `base_type` (e.g. `"Heavy Belt"`,
    /// `"Large Cluster Jewel"`), used as a pre-selection header graphic before an
    /// unidentified unique is picked.
    pub fn base_type_icon(&self, base_type: &str) -> Option<&str> {
        let norm = normalize_lookup_name(base_type);
        if norm.is_empty() {
            return None;
        }
        let best_from_rows = |rows: &[(u8, usize)]| {
            rows.iter()
                .filter_map(|&(ilvl, idx)| {
                    let entry = self.response.entries.get(idx)?;
                    entry
                        .icon_file
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(|file| (ilvl_bucket_rank(ilvl, entry, idx), file))
                })
                .max_by_key(|(rank, _)| *rank)
                .map(|(_, file)| file)
        };
        if let Some(rows) = self.bases_by_key.get(&(norm.clone(), None))
            && let Some(file) = best_from_rows(rows)
        {
            return Some(file);
        }
        if let Some((_, file)) = self
            .bases_by_key
            .iter()
            .filter(|((base, inf), _)| *base == norm && inf.is_some())
            .flat_map(|(_, rows)| rows.iter())
            .filter_map(|&(ilvl, idx)| {
                let entry = self.response.entries.get(idx)?;
                entry
                    .icon_file
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|file| (ilvl_bucket_rank(ilvl, entry, idx), file))
            })
            .max_by_key(|(rank, _)| *rank)
        {
            return Some(file);
        }
        if let Some((_, file)) = self
            .clusters_by_key
            .iter()
            .filter(|((base, _, _), _)| *base == norm)
            .flat_map(|(_, rows)| rows.iter())
            .filter_map(|&(ilvl, idx)| {
                let entry = self.response.entries.get(idx)?;
                entry
                    .icon_file
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|file| (ilvl_bucket_rank(ilvl, entry, idx), file))
            })
            .max_by_key(|(rank, _)| *rank)
        {
            return Some(file);
        }
        let named_key = named_lookup_key(base_type);
        self.by_key.get(&named_key).and_then(|indices| {
            indices
                .iter()
                .filter_map(|&idx| self.response.entries.get(idx))
                .find_map(|e| e.icon_file.as_deref().filter(|s| !s.is_empty()))
        })
    }
}

trait PriceIndexAccess {
    fn find_first_by_key(&self, key: &str) -> Option<&PriceIndexEntry>;
    fn find_by_key_where(
        &self,
        key: &str,
        predicate: impl FnMut(&PriceIndexEntry) -> bool,
    ) -> Option<&PriceIndexEntry>;
    fn entries_for_key(&self, key: &str) -> Vec<&PriceIndexEntry>;
    fn forbidden_jewel_candidates(&self, norm_jewel_kind: &str) -> Vec<&PriceIndexEntry>;
    fn best_gem_fallback(
        &self,
        norm_name: &str,
        level: u8,
        quality: u8,
        corrupted: bool,
    ) -> Option<&PriceIndexEntry>;
    fn best_imbued_gem(
        &self,
        norm_name: &str,
        norm_support: &str,
        level: u8,
        quality: u8,
        corrupted: bool,
    ) -> Option<&PriceIndexEntry>;
    fn best_base_type_match(
        &self,
        norm_base: &str,
        norm_influence: Option<&str>,
        item_level: u8,
    ) -> Option<&PriceIndexEntry>;
    fn best_cluster_jewel_match(
        &self,
        norm_base: &str,
        norm_enchant: &str,
        passives: u8,
        item_level: u8,
    ) -> Option<&PriceIndexEntry>;
}

/// Computes a deterministic preference rank for an `imbued_gem:` candidate row
/// matching `(gem_name, normalized_support)`:
/// 1. Exact `(gem_level, gem_quality, corrupted)`.
/// 2. Exact `(gem_level, corrupted)` with quality `<= item.quality`.
/// 3. Levelled with matching `corrupted` and `(level, quality) <= item`'s.
/// 4. Unlevelled (`gem_level == None`) with matching `corrupted`.
/// 5. Unlevelled (`gem_level == None`) with any `corrupted` (poe.ninja's
///    `ImbuedGem` overview omits gem level/corruption on most rows).
///
/// Levelled rows with a higher level, higher quality, or mismatched corruption
/// return `None` so lower-level gems are never overvalued at higher-level prices.
type ImbuedGemRank = (u8, u8, u8, u8, i64);

fn imbued_gem_rank(
    entry: &PriceIndexEntry,
    level: u8,
    quality: u8,
    corrupted: bool,
) -> Option<ImbuedGemRank> {
    let same_corrupted = u8::from(entry.corrupted == corrupted);
    let listings = entry.listings.unwrap_or(0);
    match entry.gem_level {
        Some(el) => {
            let eq = entry.gem_quality.unwrap_or(0);
            if entry.corrupted != corrupted || el > level || eq > quality {
                return None;
            }
            if el == level && entry.gem_quality == Some(quality) {
                Some((5, el, eq, same_corrupted, listings))
            } else if el == level {
                Some((4, el, eq, same_corrupted, listings))
            } else {
                Some((3, el, eq, same_corrupted, listings))
            }
        }
        None => {
            if entry.corrupted == corrupted {
                Some((2, 0, 0, same_corrupted, listings))
            } else {
                Some((1, 0, 0, same_corrupted, listings))
            }
        }
    }
}

fn select_best_imbued_gem<'a>(
    candidates: impl Iterator<Item = &'a PriceIndexEntry>,
    level: u8,
    quality: u8,
    corrupted: bool,
) -> Option<&'a PriceIndexEntry> {
    let mut best: Option<(ImbuedGemRank, &'a PriceIndexEntry)> = None;
    for entry in candidates {
        let Some(rank) = imbued_gem_rank(entry, level, quality, corrupted) else {
            continue;
        };
        let is_better = match best {
            None => true,
            Some((best_rank, best_entry)) => {
                rank > best_rank || (rank == best_rank && entry.lookup_key < best_entry.lookup_key)
            }
        };
        if is_better {
            best = Some((rank, entry));
        }
    }
    best.map(|(_, entry)| entry)
}

impl PriceIndexAccess for PriceIndexResponse {
    fn find_first_by_key(&self, key: &str) -> Option<&PriceIndexEntry> {
        self.entries.iter().find(|e| e.lookup_key == key)
    }

    fn find_by_key_where(
        &self,
        key: &str,
        mut predicate: impl FnMut(&PriceIndexEntry) -> bool,
    ) -> Option<&PriceIndexEntry> {
        self.entries
            .iter()
            .find(|e| e.lookup_key == key && predicate(e))
    }

    fn entries_for_key(&self, key: &str) -> Vec<&PriceIndexEntry> {
        self.entries
            .iter()
            .filter(|e| e.lookup_key == key)
            .collect()
    }

    fn forbidden_jewel_candidates(&self, norm_jewel_kind: &str) -> Vec<&PriceIndexEntry> {
        self.entries
            .iter()
            .filter(|e| classify_forbidden_jewel_kind(e) == Some(norm_jewel_kind))
            .collect()
    }

    fn best_gem_fallback(
        &self,
        norm_name: &str,
        level: u8,
        quality: u8,
        corrupted: bool,
    ) -> Option<&PriceIndexEntry> {
        self.entries
            .iter()
            .filter(|e| {
                e.gem_level.is_some()
                    && e.lookup_key.starts_with("gem:")
                    && e.corrupted == corrupted
                    && normalize_lookup_name(&e.display_name) == norm_name
                    && e.gem_level.unwrap_or(0) <= level
                    && e.gem_quality.unwrap_or(0) <= quality
            })
            .max_by_key(|e| (e.gem_level.unwrap_or(0), e.gem_quality.unwrap_or(0)))
    }

    fn best_imbued_gem(
        &self,
        norm_name: &str,
        norm_support: &str,
        level: u8,
        quality: u8,
        corrupted: bool,
    ) -> Option<&PriceIndexEntry> {
        let candidates = self.entries.iter().filter(|e| {
            e.lookup_key.starts_with("imbued_gem:")
                && normalize_lookup_name(&e.display_name) == norm_name
                && e.variant
                    .as_deref()
                    .is_some_and(|v| normalize_imbued_support_name(v) == norm_support)
        });
        select_best_imbued_gem(candidates, level, quality, corrupted)
    }

    fn best_base_type_match(
        &self,
        norm_base: &str,
        norm_influence: Option<&str>,
        item_level: u8,
    ) -> Option<&PriceIndexEntry> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let (b, ilvl, inf) = parse_base_type_key(entry)?;
                (b == norm_base && inf == norm_influence && ilvl <= item_level)
                    .then_some((ilvl, idx, entry))
            })
            .max_by_key(|&(ilvl, idx, entry)| ilvl_bucket_rank(ilvl, entry, idx))
            .map(|(_, _, entry)| entry)
    }

    fn best_cluster_jewel_match(
        &self,
        norm_base: &str,
        norm_enchant: &str,
        passives: u8,
        item_level: u8,
    ) -> Option<&PriceIndexEntry> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let (b, ench, p, ilvl) = parse_cluster_jewel_key(entry)?;
                (b == norm_base && ench == norm_enchant && p == passives && ilvl <= item_level)
                    .then_some((ilvl, idx, entry))
            })
            .max_by_key(|&(ilvl, idx, entry)| ilvl_bucket_rank(ilvl, entry, idx))
            .map(|(_, _, entry)| entry)
    }
}

impl PriceIndexAccess for PriceIndexLookup {
    fn find_first_by_key(&self, key: &str) -> Option<&PriceIndexEntry> {
        self.find_by_key(key)
    }

    fn find_by_key_where(
        &self,
        key: &str,
        mut predicate: impl FnMut(&PriceIndexEntry) -> bool,
    ) -> Option<&PriceIndexEntry> {
        self.by_key
            .get(key)?
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .find(|e| predicate(e))
    }

    fn entries_for_key(&self, key: &str) -> Vec<&PriceIndexEntry> {
        let Some(indices) = self.by_key.get(key) else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .collect()
    }

    fn forbidden_jewel_candidates(&self, norm_jewel_kind: &str) -> Vec<&PriceIndexEntry> {
        let Some(indices) = self.forbidden_jewels.get(norm_jewel_kind) else {
            return Vec::new();
        };
        indices
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .collect()
    }

    fn best_gem_fallback(
        &self,
        norm_name: &str,
        level: u8,
        quality: u8,
        corrupted: bool,
    ) -> Option<&PriceIndexEntry> {
        self.gems_by_name
            .get(&(norm_name.to_owned(), corrupted))?
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx))
            .filter(|e| e.gem_level.unwrap_or(0) <= level && e.gem_quality.unwrap_or(0) <= quality)
            .max_by_key(|e| (e.gem_level.unwrap_or(0), e.gem_quality.unwrap_or(0)))
    }

    fn best_imbued_gem(
        &self,
        norm_name: &str,
        norm_support: &str,
        level: u8,
        quality: u8,
        corrupted: bool,
    ) -> Option<&PriceIndexEntry> {
        let indices = self
            .imbued_gems_by_pair
            .get(&(norm_name.to_owned(), norm_support.to_owned()))?;
        let candidates = indices
            .iter()
            .filter_map(|&idx| self.response.entries.get(idx));
        select_best_imbued_gem(candidates, level, quality, corrupted)
    }

    fn best_base_type_match(
        &self,
        norm_base: &str,
        norm_influence: Option<&str>,
        item_level: u8,
    ) -> Option<&PriceIndexEntry> {
        self.bases_by_key
            .get(&(norm_base.to_owned(), norm_influence.map(str::to_owned)))?
            .iter()
            .filter_map(|&(ilvl, idx)| {
                (ilvl <= item_level)
                    .then(|| self.response.entries.get(idx).map(|e| (ilvl, idx, e)))?
            })
            .max_by_key(|&(ilvl, idx, entry)| ilvl_bucket_rank(ilvl, entry, idx))
            .map(|(_, _, entry)| entry)
    }

    fn best_cluster_jewel_match(
        &self,
        norm_base: &str,
        norm_enchant: &str,
        passives: u8,
        item_level: u8,
    ) -> Option<&PriceIndexEntry> {
        self.clusters_by_key
            .get(&(norm_base.to_owned(), norm_enchant.to_owned(), passives))?
            .iter()
            .filter_map(|&(ilvl, idx)| {
                (ilvl <= item_level)
                    .then(|| self.response.entries.get(idx).map(|e| (ilvl, idx, e)))?
            })
            .max_by_key(|&(ilvl, idx, entry)| ilvl_bucket_rank(ilvl, entry, idx))
            .map(|(_, _, entry)| entry)
    }
}

fn named_lookup_candidates(item: &ParsedItem) -> Vec<String> {
    let mut candidates = Vec::with_capacity(4);
    if let Some(gem) = item.gem.as_ref()
        && gem.is_uncut
    {
        // Never fall back to an unlevelled `"Uncut <Kind> Gem"` entry so
        // low-level uncut gems never misprice at another level's price.
        candidates.push(named_lookup_key(&format!(
            "{} (Level {})",
            item.name, gem.level
        )));
        return candidates;
    }
    if item.has_flag(ItemFlag::BlightRavaged) {
        // Never fall back to regular map base price for Blight-ravaged maps.
        candidates.push(named_lookup_key(&format!(
            "Blight-ravaged {}",
            item.base_type
        )));
        return candidates;
    }
    if item.has_flag(ItemFlag::Blighted) {
        // Never fall back to regular map base price for Blighted maps.
        candidates.push(named_lookup_key(&format!("Blighted {}", item.base_type)));
        return candidates;
    }
    if item.has_flag(ItemFlag::Exceptional) {
        // Never fall back to plain non-exceptional base price for Exceptional items.
        candidates.push(named_lookup_key(&format!("Exceptional {}", item.base_type)));
        return candidates;
    }
    candidates.push(named_lookup_key(&item.name));
    if item.base_type != item.name {
        candidates.push(named_lookup_key(&item.base_type));
    }
    candidates
}

/// Finds the best instant [`PriceIndexEntry`] match for a parsed clipboard item.
///
/// Matching is deterministic and strictly layered:
/// - Skill gems match exact `(name, level, quality, corrupted)` first, then
///   relax quality (20 -> 0) and finally fall back to nearest level at matching
///   corruption state.
/// - Uniques match exact `(name, links_bucket, corrupted)` first, then relax
///   corruption state (if uncorrupted price exists and item is corrupted), and
///   fall back to unlinked uncorrupted when checking a 0-4L unique.
/// - Blighted / Blight-ravaged maps compose `"Blighted <base>"` / `"Blight-ravaged <base>"`.
/// - Currencies, divination cards, fragments, beasts, uncut gems, and other
///   named items match by normalized display name.
pub fn lookup_parsed_item<'a>(
    index: &'a PriceIndexResponse,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    lookup_with_access(index, item)
}

fn lookup_with_access<'a, A: PriceIndexAccess>(
    index: &'a A,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    match item.rarity {
        ItemRarity::Gem => lookup_gem(index, item),
        ItemRarity::Unique => lookup_unique(index, item),
        ItemRarity::Currency | ItemRarity::DivinationCard => lookup_named(index, item),
        ItemRarity::Normal => {
            if is_precursor_tablet(item) {
                lookup_tablet(index, item)
            } else if item.cluster_passives.is_some() {
                lookup_cluster_jewel(index, item)
            } else if item.map.is_some() {
                lookup_named(index, item)
            } else if !item.influences.is_empty() && !item.is_commodity() {
                lookup_crafting_base(index, item)
            } else {
                lookup_named(index, item).or_else(|| lookup_crafting_base(index, item))
            }
        }
        ItemRarity::Magic => {
            if is_precursor_tablet(item) {
                lookup_tablet(index, item)
            } else if item.cluster_passives.is_some() {
                lookup_cluster_jewel(index, item)
            } else if item.map.is_some() || item.item_class == "Captured Beasts" {
                lookup_named(index, item)
            } else {
                lookup_crafting_base(index, item)
            }
        }
        ItemRarity::Rare => {
            if is_precursor_tablet(item) {
                lookup_tablet(index, item)
            } else if item.cluster_passives.is_some() {
                lookup_cluster_jewel(index, item)
            } else if item.map.is_some() || item.item_class == "Captured Beasts" {
                // Maps/Waystones/Captured Beasts can still carry an instant base reference.
                lookup_named(index, item)
            } else {
                // Rare gear is NEVER priced as a blank crafting base.
                None
            }
        }
        ItemRarity::Quest => None,
    }
}

fn lookup_cluster_jewel<'a, A: PriceIndexAccess>(
    index: &'a A,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    if item.has_flag(ItemFlag::Corrupted)
        || item.has_flag(ItemFlag::Synthesised)
        || item.has_flag(ItemFlag::Fractured)
        || item.has_flag(ItemFlag::Mirrored)
    {
        return None;
    }
    if let (Some(passives), Some(ilvl_u16), Some(norm_enchant)) = (
        item.cluster_passives,
        item.item_level,
        extract_parsed_cluster_enchant(item),
    ) {
        if !item.has_clean_base_type() {
            return None;
        }
        let ilvl = u8::try_from(ilvl_u16).unwrap_or(u8::MAX);
        let norm_base = normalize_lookup_name(&item.base_type);
        return index.best_cluster_jewel_match(&norm_base, &norm_enchant, passives, ilvl);
    }
    if !item.has_clean_base_type() {
        return None;
    }
    lookup_named(index, item)
}

fn lookup_crafting_base<'a, A: PriceIndexAccess>(
    index: &'a A,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    if !matches!(item.rarity, ItemRarity::Normal | ItemRarity::Magic)
        || !item.has_clean_base_type()
        || item.has_flag(ItemFlag::Synthesised)
        || item.has_flag(ItemFlag::Fractured)
        || item.has_flag(ItemFlag::Corrupted)
        || item.has_flag(ItemFlag::Mirrored)
        || item.has_flag(ItemFlag::Sanctified)
        || item.has_flag(ItemFlag::Exceptional)
        || is_precursor_tablet(item)
        || item.map.is_some()
        || item.cluster_passives.is_some()
        || item.is_commodity()
        || item.influences.len() > 1
    {
        return None;
    }

    let norm_influence = match item.influences.as_slice() {
        [] => None,
        [inf] => match inf {
            Influence::Shaper => Some("shaper"),
            Influence::Elder => Some("elder"),
            Influence::Crusader => Some("crusader"),
            Influence::Redeemer => Some("redeemer"),
            Influence::Hunter => Some("hunter"),
            Influence::Warlord => Some("warlord"),
            Influence::SearingExarch | Influence::EaterOfWorlds => return None,
        },
        _ => return None,
    };

    let ilvl = u8::try_from(item.item_level?).unwrap_or(u8::MAX);
    let norm_base = normalize_lookup_name(&item.base_type);
    if norm_base.is_empty() {
        return None;
    }
    index.best_base_type_match(&norm_base, norm_influence, ilvl)
}

fn is_precursor_tablet(item: &ParsedItem) -> bool {
    matches!(
        item.item_class.as_str(),
        "Precursor Tablets" | "Tablets" | "Tablet"
    )
}

fn lookup_tablet<'a, A: PriceIndexAccess>(
    index: &'a A,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    let rarity_variant = match item.rarity {
        ItemRarity::Normal => Some("normal"),
        ItemRarity::Magic => Some("magic"),
        ItemRarity::Rare => Some("rare"),
        _ => None,
    };
    let corrupted = item.has_flag(ItemFlag::Corrupted);
    let mut names = Vec::with_capacity(2);
    names.push(item.base_type.as_str());
    if item.name != item.base_type {
        names.push(item.name.as_str());
    }

    if let Some(rarity) = rarity_variant {
        for &name in &names {
            let exact = tablet_lookup_key(name, Some(rarity), corrupted);
            if let Some(hit) = index.find_first_by_key(&exact) {
                return Some(hit);
            }
            if corrupted {
                let uncorrupted = tablet_lookup_key(name, Some(rarity), false);
                if let Some(hit) = index.find_first_by_key(&uncorrupted) {
                    return Some(hit);
                }
            }
        }
    }

    // Restrict unvarianted tablet & named-commodity fallbacks to Normal rarity so
    // Magic/Rare tablets never accidentally resolve to Normal-priced entries.
    if item.rarity == ItemRarity::Normal {
        for &name in &names {
            let unvarianted = tablet_lookup_key(name, None, corrupted);
            if let Some(hit) = index.find_first_by_key(&unvarianted) {
                return Some(hit);
            }
            if corrupted {
                let unvarianted_u = tablet_lookup_key(name, None, false);
                if let Some(hit) = index.find_first_by_key(&unvarianted_u) {
                    return Some(hit);
                }
            }
        }
        return lookup_named(index, item);
    }
    None
}

fn lookup_gem<'a, A: PriceIndexAccess>(
    index: &'a A,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    let Some(gem) = item.gem.as_ref() else {
        return lookup_named(index, item);
    };
    let corrupted = item.has_flag(ItemFlag::Corrupted);
    if let Some(support) = gem.imbued_support.as_deref() {
        let norm_name = normalize_lookup_name(&item.name);
        let norm_support = normalize_imbued_support_name(support);
        if norm_support.is_empty() {
            return None;
        }
        // Strictly isolated from `gem:` and `item:` namespaces: never fall back
        // to plain SkillGem or named commodity pricing for an imbued gem.
        return index.best_imbued_gem(&norm_name, &norm_support, gem.level, gem.quality, corrupted);
    }

    let exact = gem_lookup_key(&item.name, gem.level, gem.quality, corrupted);
    if let Some(hit) = index.find_first_by_key(&exact) {
        return Some(hit);
    }

    // Relax quality to nearest standard bucket (20 or 0) at same level & corruption.
    let norm_name = normalize_lookup_name(&item.name);
    let target_q = if gem.quality >= 20 { 20 } else { 0 };
    let relaxed_q = gem_lookup_key(&item.name, gem.level, target_q, corrupted);
    if let Some(hit) = index.find_first_by_key(&relaxed_q) {
        return Some(hit);
    }

    // Fall back to same gem name + corruption with closest level/quality at or below the item's.
    if let Some(hit) = index.best_gem_fallback(&norm_name, gem.level, gem.quality, corrupted) {
        return Some(hit);
    }

    // Fall back to named exchange lookup (e.g. PoE 2 Lineage Support Gems indexed as `item:<name>`).
    if !item.has_clean_base_type() {
        return None;
    }
    lookup_named(index, item)
}

/// Selects a single unambiguous unique candidate for `norm_base` and optional
/// `expected_variant`, treating legacy Atlas `"Gen-*"` tags as unvarianted.
///
/// Refuses to return a mismatched base type, refuses to substitute a different
/// variant when `expected_variant` is `Some`, and returns `None` when
/// `expected_variant` is `None`, no unvarianted row exists, and two or more
/// distinct variants share the key.
fn select_unique_candidate<'a>(
    candidates: &[&'a PriceIndexEntry],
    norm_base: &str,
    expected_variant: Option<&str>,
    strict_base: bool,
) -> Option<&'a PriceIndexEntry> {
    let base_filtered: Vec<&'a PriceIndexEntry> = candidates
        .iter()
        .copied()
        .filter(|e| {
            if norm_base.is_empty() {
                return true;
            }
            match e.base_type.as_deref() {
                Some(bt) => normalize_lookup_name(bt) == norm_base,
                None => !strict_base,
            }
        })
        .collect();
    if base_filtered.is_empty() {
        return None;
    }

    if let Some(wanted) = expected_variant {
        if let Some(exact) = base_filtered
            .iter()
            .copied()
            .find(|e| entry_matches_variant(e, wanted))
        {
            return Some(exact);
        }
        // Only fall back to an unvarianted (or legacy Atlas `"Gen-*"`) entry when
        // no distinct non-empty variant rows exist for this key.
        let has_any_variant = base_filtered
            .iter()
            .any(|e| !is_effective_unvarianted(e.variant.as_deref()));
        if !has_any_variant {
            return base_filtered.first().copied();
        }
        return None;
    }

    if let Some(unvarianted) = base_filtered
        .iter()
        .copied()
        .find(|e| is_effective_unvarianted(e.variant.as_deref()))
    {
        return Some(unvarianted);
    }

    let mut distinct_variants: Vec<String> = Vec::new();
    for entry in &base_filtered {
        if let Some(v) = entry
            .variant
            .as_deref()
            .filter(|raw| !is_atlas_gen_variant(raw))
            .map(normalize_lookup_name)
            .filter(|s| !s.is_empty())
            && !distinct_variants.contains(&v)
        {
            distinct_variants.push(v);
        }
    }
    if distinct_variants.len() == 1 {
        base_filtered.first().copied()
    } else {
        None
    }
}

fn find_unique_for_tier<'a, A: PriceIndexAccess>(
    index: &'a A,
    name: &str,
    base_type: &str,
    norm_base: &str,
    links: u8,
    corrupted: bool,
    expected_variant: Option<&str>,
) -> Option<&'a PriceIndexEntry> {
    if !norm_base.is_empty() {
        let base_key = unique_base_lookup_key(name, base_type, links, corrupted);
        let base_entries = index.entries_for_key(&base_key);
        if !base_entries.is_empty() {
            return select_unique_candidate(&base_entries, norm_base, expected_variant, true);
        }
    }
    let key = unique_lookup_key(name, links, corrupted);
    let entries = index.entries_for_key(&key);
    if entries.is_empty() {
        return None;
    }
    select_unique_candidate(&entries, norm_base, expected_variant, false)
}

fn lookup_unique_fields<'a, A: PriceIndexAccess>(
    index: &'a A,
    name: &str,
    base_type: &str,
    links: u8,
    corrupted: bool,
) -> Option<&'a PriceIndexEntry> {
    lookup_unique_fields_with_variant(index, name, base_type, links, corrupted, None)
}

fn lookup_unique_fields_with_variant<'a, A: PriceIndexAccess>(
    index: &'a A,
    name: &str,
    base_type: &str,
    links: u8,
    corrupted: bool,
    expected_variant: Option<&str>,
) -> Option<&'a PriceIndexEntry> {
    let norm_base = normalize_lookup_name(base_type);

    if let Some(hit) = find_unique_for_tier(
        index,
        name,
        base_type,
        &norm_base,
        links,
        corrupted,
        expected_variant,
    ) {
        return Some(hit);
    }

    // If corrupted variant isn't separately listed on poe.ninja, fall back to uncorrupted same-links.
    if corrupted
        && let Some(hit) = find_unique_for_tier(
            index,
            name,
            base_type,
            &norm_base,
            links,
            false,
            expected_variant,
        )
    {
        return Some(hit);
    }

    // Fall back to unlinked uncorrupted entry only for 0-4L uniques (never price a missing 5L/6L as 0L).
    if links < 5 && (links > 0 || !corrupted) {
        return find_unique_for_tier(
            index,
            name,
            base_type,
            &norm_base,
            0,
            false,
            expected_variant,
        );
    }
    None
}

fn extract_forbidden_jewel_notable(item: &ParsedItem) -> Option<String> {
    for m in &item.mods {
        let lower = normalize_lookup_name(&m.text);
        if let Some(rest) = lower.strip_prefix("allocates ")
            && let Some(idx) = rest.find(" if you have the matching modifier on forbidden ")
        {
            let notable = rest[..idx].trim();
            if !notable.is_empty() {
                return Some(notable.to_owned());
            }
        }
    }
    None
}

/// Extracts a deterministic `poe.ninja` variant label from a parsed unique's
/// properties or modifiers (`UniqueMap` tier, `Voices` passives, `Mageblood`
/// flasks, `Thread of Hope` ring size, single-curse Elder `Impresence` element,
/// and 1/2 Abyssal Socket uniques).
fn extract_unique_variant(item: &ParsedItem) -> Option<String> {
    if let Some(tier) = item
        .map
        .as_ref()
        .and_then(|m| m.map_tier)
        .filter(|&t| t > 0)
    {
        return Some(format!("t{tier}"));
    }
    let norm_name = normalize_lookup_name(&item.name);
    if norm_name == "voices" {
        for m in &item.mods {
            let lower = normalize_lookup_name(&m.text);
            if let Some(rest) = lower.strip_prefix("adds ")
                && let Some(idx) = rest.find(" small passive skill")
                && let Ok(n) = rest[..idx].trim().parse::<u8>()
                && n > 0
            {
                return Some(if n == 1 {
                    "1 passive".to_owned()
                } else {
                    format!("{n} passives")
                });
            }
        }
    } else if norm_name == "mageblood" {
        for m in &item.mods {
            let lower = normalize_lookup_name(&m.text);
            if let Some(rest) = lower.strip_prefix("leftmost ")
                && let Some(idx) = rest.find(" magic utility flask")
                && let Ok(n) = rest[..idx].trim().parse::<u8>()
                && n > 0
            {
                return Some(format!("{n} flasks"));
            }
        }
    } else if norm_name == "thread of hope" {
        for m in &item.mods {
            let lower = normalize_lookup_name(&m.text);
            if let Some(rest) = lower.strip_prefix("only affects passives in ")
                && let Some(end) = rest.find(" ring")
            {
                let size = rest[..end].trim();
                if !size.is_empty() {
                    return Some(format!("{size} ring"));
                }
            }
        }
    } else if norm_name == "impresence" {
        if item.influences.len() > 1 || item.influences.contains(&Influence::Shaper) {
            return None;
        }
        let mut matched: Option<&'static str> = None;
        for m in &item.mods {
            let lower = normalize_lookup_name(&m.text);
            if !lower.contains("has no reservation if cast as an aura") {
                continue;
            }
            let elem = if lower.contains("vulnerability") {
                Some("physical")
            } else if lower.contains("flammability") {
                Some("fire")
            } else if lower.contains("frostbite") {
                Some("cold")
            } else if lower.contains("conductivity") {
                Some("lightning")
            } else if lower.contains("despair") {
                Some("chaos")
            } else {
                None
            };
            if let Some(e) = elem {
                if matched.is_some_and(|prev| prev != e) {
                    return None;
                }
                matched = Some(e);
            }
        }
        return matched.map(str::to_owned);
    } else {
        for m in &item.mods {
            let lower = normalize_lookup_name(&m.text);
            if let Some(rest) = lower.strip_prefix("has ")
                && let Some(idx) = rest.find(" abyssal socket")
                && let Ok(n) = rest[..idx].trim().parse::<u8>()
                && n > 0
            {
                return Some(if n == 1 {
                    "1 jewel".to_owned()
                } else {
                    format!("{n} jewels")
                });
            }
        }
    }
    None
}

fn lookup_unique<'a, A: PriceIndexAccess>(
    index: &'a A,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    if item.has_flag(ItemFlag::Unidentified) {
        return None;
    }
    let norm_name = normalize_lookup_name(&item.name);
    if norm_name == "forbidden flame" || norm_name == "forbidden flesh" {
        let notable = extract_forbidden_jewel_notable(item)?;
        let corrupted = item.has_flag(ItemFlag::Corrupted);
        let candidates = index.forbidden_jewel_candidates(&norm_name);
        let matching: Vec<&PriceIndexEntry> = candidates
            .into_iter()
            .filter(|e| {
                normalize_lookup_name(&e.display_name) == notable
                    || e.variant
                        .as_deref()
                        .is_some_and(|v| normalize_lookup_name(v) == notable)
            })
            .collect();
        return matching
            .iter()
            .copied()
            .find(|e| e.corrupted == corrupted)
            .or_else(|| {
                corrupted
                    .then(|| matching.iter().copied().find(|e| !e.corrupted))
                    .flatten()
            });
    }
    let expected_variant = extract_unique_variant(item);
    lookup_unique_fields_with_variant(
        index,
        &item.name,
        &item.base_type,
        item.max_links(),
        item.has_flag(ItemFlag::Corrupted),
        expected_variant.as_deref(),
    )
}

fn lookup_named<'a, A: PriceIndexAccess>(
    index: &'a A,
    item: &ParsedItem,
) -> Option<&'a PriceIndexEntry> {
    let candidates = named_lookup_candidates(item);
    let map_tier_tag = item
        .map
        .as_ref()
        .and_then(|m| m.map_tier)
        .map(|tier| format!("t{tier}"));
    let cluster_passives = item.cluster_passives;

    for key in candidates {
        let Some(first) = index.find_first_by_key(&key) else {
            continue;
        };

        if let Some(ref tier_tag) = map_tier_tag {
            if let Some(exact) =
                index.find_by_key_where(&key, |e| entry_matches_variant(e, tier_tag))
            {
                return Some(exact);
            }
            if let Some(unvarianted) =
                index.find_by_key_where(&key, |e| is_effective_unvarianted(e.variant.as_deref()))
            {
                return Some(unvarianted);
            }
            continue;
        }

        if let Some(passives) = cluster_passives {
            if let Some(exact) =
                index.find_by_key_where(&key, |e| entry_matches_passive_count(e, passives))
            {
                return Some(exact);
            }
            if let Some(unvarianted) = index.find_by_key_where(&key, |e| e.variant.is_none()) {
                return Some(unvarianted);
            }
            continue;
        }

        return Some(first);
    }
    None
}

fn entry_matches_variant(entry: &PriceIndexEntry, lower_variant: &str) -> bool {
    entry
        .variant
        .as_deref()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(lower_variant))
}

fn entry_matches_passive_count(entry: &PriceIndexEntry, passives: u8) -> bool {
    entry
        .variant
        .as_deref()
        .is_some_and(|v| contains_passive_count(v, passives))
        || contains_passive_count(&entry.display_name, passives)
}

fn contains_passive_count(text: &str, passives: u8) -> bool {
    let lower = text.to_ascii_lowercase();
    let needle = format!("{passives} passive");
    let mut start = 0;
    while let Some(rel) = lower[start..].find(&needle) {
        let idx = start + rel;
        let before_is_digit = idx > 0
            && lower[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit());
        if !before_is_digit {
            return true;
        }
        start = idx + 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_parser::parse_item_text;

    #[allow(clippy::too_many_lines)]
    fn sample_index() -> PriceIndexResponse {
        PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(140.0),
            exalted_rate: None,
            exchange_updated_at: Some(1_734_100_800),
            ninja_updated_at: Some(1_734_100_900),
            entries: vec![
                PriceIndexEntry {
                    lookup_key: named_lookup_key("Divine Orb"),
                    display_name: "Divine Orb".to_owned(),
                    base_type: None,
                    variant: None,
                    category: "Currency".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: Some("div.png".to_owned()),
                    base_value: Some(140.0),
                    divine_value: Some(1.0),
                    exchange_buy: Some(142.0),
                    exchange_sell: Some(139.0),
                    listings: Some(900),
                    volume_24h: Some(5000.0),
                    change_24h: Some(0.02),
                    sparkline_48h: vec![138.0, 139.0, 140.0],
                    market_id: Some(7),
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                PriceIndexEntry {
                    lookup_key: gem_lookup_key("Vaal Grace", 21, 20, true),
                    display_name: "Vaal Grace".to_owned(),
                    base_type: None,
                    variant: Some("21/20c".to_owned()),
                    category: "SkillGem".to_owned(),
                    links: None,
                    corrupted: true,
                    gem_level: Some(21),
                    gem_quality: Some(20),
                    item_level: None,
                    icon_file: None,
                    base_value: Some(420.0),
                    divine_value: Some(3.0),
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(14),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                PriceIndexEntry {
                    lookup_key: unique_lookup_key("Shavronne's Wrappings", 6, false),
                    display_name: "Shavronne's Wrappings".to_owned(),
                    base_type: Some("Occultist's Vestment".to_owned()),
                    variant: None,
                    category: "UniqueArmour".to_owned(),
                    links: Some(6),
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(280.0),
                    divine_value: Some(2.0),
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(22),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                PriceIndexEntry {
                    lookup_key: named_lookup_key("Blighted Crimson Temple Map"),
                    display_name: "Blighted Crimson Temple Map".to_owned(),
                    base_type: Some("Crimson Temple Map".to_owned()),
                    variant: None,
                    category: "BlightedMap".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(18.0),
                    divine_value: Some(0.13),
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(40),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn trade_catalog_kind_round_trips() {
        for kind in TradeCatalogKind::ALL {
            assert_eq!(kind.as_str().parse::<TradeCatalogKind>().unwrap(), kind);
        }
        assert!("bogus".parse::<TradeCatalogKind>().is_err());
    }

    #[test]
    fn lookup_matches_currency_gem_linked_unique_and_blighted_map() {
        let index = sample_index();

        let div = parse_item_text(
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 5/20",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &div).unwrap().display_name,
            "Divine Orb"
        );

        let gem = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nGrace\n--------\nLevel: 21 (Max)\nQuality: +20%\n--------\nVaal Grace\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &gem).unwrap().base_value,
            Some(420.0)
        );

        let shavs = parse_item_text(
            "Item Class: Body Armours\nRarity: Unique\nShavronne's Wrappings\nOccultist's Vestment\n--------\nSockets: B-B-B-G-R-B\n--------\nItem Level: 84",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &shavs).unwrap().links, Some(6));

        let blighted = parse_item_text(
            "Item Class: Maps\nRarity: Rare\nDoom Reach\nBlighted Crimson Temple Map\n--------\nMap Tier: 16",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &blighted).unwrap().base_value,
            Some(18.0)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn lookup_fallback_guards_gem_quality_linked_uniques_and_poe2_uncut_gems() {
        let mut index = sample_index();
        // Add a 20% quality gem only (no 0% quality entry) and an unlinked Shavronne's.
        index.entries.push(PriceIndexEntry {
            lookup_key: gem_lookup_key("Greater Ancestral Call Support", 1, 20, false),
            display_name: "Greater Ancestral Call Support".to_owned(),
            base_type: None,
            variant: Some("1/20".to_owned()),
            category: "SkillGem".to_owned(),
            links: None,
            corrupted: false,
            gem_level: Some(1),
            gem_quality: Some(20),
            item_level: None,
            icon_file: None,
            base_value: Some(14_000.0),
            divine_value: Some(100.0),
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(10),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        });
        index.entries.push(PriceIndexEntry {
            lookup_key: unique_lookup_key("Mageblood", 0, false),
            display_name: "Mageblood".to_owned(),
            base_type: Some("Heavy Belt".to_owned()),
            variant: None,
            category: "UniqueAccessory".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(28_000.0),
            divine_value: Some(200.0),
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(50),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        });
        index.entries.push(PriceIndexEntry {
            lookup_key: named_lookup_key("Uncut Skill Gem (Level 19)"),
            display_name: "Uncut Skill Gem (Level 19)".to_owned(),
            base_type: None,
            variant: None,
            category: "UncutGems".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(45.0),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: None,
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        });

        // A 1/0 gem must NEVER value at a 1/20 gem's price.
        let zero_q_gem = parse_item_text(
            "Item Class: Support Gems\nRarity: Gem\nGreater Ancestral Call Support\n--------\nLevel: 1",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &zero_q_gem), None);

        // Missing 5L/6L unique must NOT fall back to 0L price.
        let five_l_shavs = parse_item_text(
            "Item Class: Body Armours\nRarity: Unique\nShavronne's Wrappings\nOccultist's Vestment\n--------\nSockets: B-B-B-G-R B\n--------\nItem Level: 84",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &five_l_shavs), None);

        // Unidentified unique returns None.
        let unid = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nHeavy Belt\n--------\nUnidentified",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &unid), None);

        // Corrupted unlinked unique relaxes to uncorrupted unlinked when corrupted isn't listed.
        let corrupted_mb = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nMageblood\nHeavy Belt\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &corrupted_mb)
                .unwrap()
                .base_value,
            Some(28_000.0)
        );

        // PoE 2 Uncut Skill Gem matches level-suffixed entry.
        let uncut = parse_item_text(
            "Item Class: Uncut Skill Gems\nRarity: Currency\nUncut Skill Gem\n--------\nLevel: 19",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &uncut).unwrap().base_value,
            Some(45.0)
        );

        // Non-map Rare returns None.
        let rare_helm = parse_item_text(
            "Item Class: Helmets\nRarity: Rare\nSorrow Bite\nHubris Circlet\n--------\nItem Level: 86",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &rare_helm), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn lookup_matches_beasts_cluster_jewels_lineage_gems_and_map_tiers() {
        let mut index = sample_index();
        index.entries.extend([
            PriceIndexEntry {
                lookup_key: named_lookup_key("Craicic Chimeral"),
                display_name: "Craicic Chimeral".to_owned(),
                base_type: None,
                variant: None,
                category: "Beast".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(210.0),
                divine_value: Some(1.5),
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(12),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
            PriceIndexEntry {
                lookup_key: named_lookup_key("Large Cluster Jewel"),
                display_name: "Large Cluster Jewel".to_owned(),
                base_type: Some("Large Cluster Jewel".to_owned()),
                variant: Some("12 passives".to_owned()),
                category: "ClusterJewel".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(10.0),
                divine_value: None,
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(80),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
            PriceIndexEntry {
                lookup_key: named_lookup_key("Large Cluster Jewel"),
                display_name: "Large Cluster Jewel".to_owned(),
                base_type: Some("Large Cluster Jewel".to_owned()),
                variant: Some("8 passives".to_owned()),
                category: "ClusterJewel".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(120.0),
                divine_value: None,
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(25),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
            PriceIndexEntry {
                lookup_key: named_lookup_key("Dialla's Desire"),
                display_name: "Dialla's Desire".to_owned(),
                base_type: None,
                variant: None,
                category: "Exchange".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(320.0),
                divine_value: Some(2.0),
                exchange_buy: Some(325.0),
                exchange_sell: Some(315.0),
                listings: Some(50),
                volume_24h: Some(15.0),
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: Some(99),
                stale: false,
                profit_hooks: Vec::new(),
            },
            PriceIndexEntry {
                lookup_key: named_lookup_key("Crimson Temple Map"),
                display_name: "Crimson Temple Map".to_owned(),
                base_type: None,
                variant: Some("T11".to_owned()),
                category: "Map".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(2.0),
                divine_value: None,
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(300),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
            PriceIndexEntry {
                lookup_key: named_lookup_key("Crimson Temple Map"),
                display_name: "Crimson Temple Map".to_owned(),
                base_type: None,
                variant: Some("T16".to_owned()),
                category: "Map".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(9.0),
                divine_value: None,
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(150),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
        ]);

        let beast = parse_item_text(
            "Item Class: Captured Beasts\nRarity: Rare\nCraicic Chimeral\n--------\nGenus: Amphibians\nFamily: The Deep\n--------\nItem Level: 83",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &beast).unwrap().base_value,
            Some(210.0)
        );

        let cluster = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nMiracle\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 8 Passive Skills (enchant)",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &cluster).unwrap().base_value,
            Some(120.0)
        );

        let lineage_gem = parse_item_text(
            "Item Class: Support Gems\nRarity: Gem\nDialla's Desire\n--------\nLevel: 1",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &lineage_gem).unwrap().base_value,
            Some(320.0)
        );

        let t16_map = parse_item_text(
            "Item Class: Maps\nRarity: Normal\nCrimson Temple Map\n--------\nMap Tier: 16",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &t16_map).unwrap().base_value,
            Some(9.0)
        );

        // Missing map tier (T15 when only T11/T16 exist) must NOT return a wrong tier's price.
        let t15_map = parse_item_text(
            "Item Class: Maps\nRarity: Normal\nCrimson Temple Map\n--------\nMap Tier: 15",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &t15_map), None);

        // Missing passive count (2 passives when only 8/12 passives exist) must NOT substring-match "12 passives".
        let two_passive = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nMiracle\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 2 Passive Skills (enchant)",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &two_passive), None);

        // `PriceIndexLookup` must match `lookup_parsed_item` identically across every case.
        let indexed = PriceIndexLookup::from_response(index.clone());
        for item in [
            &beast,
            &cluster,
            &lineage_gem,
            &t16_map,
            &t15_map,
            &two_passive,
        ] {
            assert_eq!(indexed.lookup(item), lookup_parsed_item(&index, item));
        }
        assert_eq!(
            indexed
                .find_by_key(&named_lookup_key("Divine Orb"))
                .and_then(|e| e.base_value),
            Some(140.0)
        );
    }

    #[test]
    fn indexed_lookup_matches_linear_lookup_for_gems_and_uniques() {
        let mut index = sample_index();
        index.entries.push(PriceIndexEntry {
            lookup_key: gem_lookup_key("Vaal Grace", 20, 0, true),
            display_name: "Vaal Grace".to_owned(),
            base_type: None,
            variant: Some("20/0c".to_owned()),
            category: "SkillGem".to_owned(),
            links: None,
            corrupted: true,
            gem_level: Some(20),
            gem_quality: Some(0),
            item_level: None,
            icon_file: None,
            base_value: Some(15.0),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(10),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        });
        let indexed = PriceIndexLookup::from_response(index.clone());

        let items = [
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 5/20",
            "Item Class: Skill Gems\nRarity: Gem\nGrace\n--------\nLevel: 21 (Max)\nQuality: +20%\n--------\nVaal Grace\n--------\nCorrupted",
            "Item Class: Skill Gems\nRarity: Gem\nGrace\n--------\nLevel: 21 (Max)\nQuality: +14%\n--------\nVaal Grace\n--------\nCorrupted",
            "Item Class: Body Armours\nRarity: Unique\nShavronne's Wrappings\nOccultist's Vestment\n--------\nSockets: B-B-B-G-R-B\n--------\nItem Level: 84",
            "Item Class: Body Armours\nRarity: Unique\nShavronne's Wrappings\nOccultist's Vestment\n--------\nSockets: B-B-B-G-R-B\n--------\nCorrupted",
            "Item Class: Maps\nRarity: Rare\nDoom Reach\nBlighted Crimson Temple Map\n--------\nMap Tier: 16",
            "Item Class: Helmets\nRarity: Rare\nSorrow Bite\nHubris Circlet\n--------\nItem Level: 86",
        ];
        for raw in items {
            let parsed = parse_item_text(raw).unwrap();
            assert_eq!(indexed.lookup(&parsed), lookup_parsed_item(&index, &parsed));
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn lookup_isolates_imbued_gems_disambiguates_tablets_and_matches_multi_base_uniques() {
        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Covens".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: Some(1_734_100_900),
            entries: vec![
                // ImbuedGem with gem_level = None AND one with gem_level = Some(1): neither may match lookup_gem.
                PriceIndexEntry {
                    lookup_key: imbued_gem_lookup_key(
                        "Arc",
                        None,
                        Some("Awakened Spell Echo Support"),
                        "arc-awakened-spell-echo",
                        None,
                        None,
                        false,
                    ),
                    display_name: "Arc".to_owned(),
                    base_type: None,
                    variant: Some("Awakened Spell Echo Support".to_owned()),
                    category: "ImbuedGem".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(317_003.0),
                    divine_value: Some(2113.35),
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(2),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                PriceIndexEntry {
                    lookup_key: imbued_gem_lookup_key(
                        "Arc",
                        None,
                        Some("Empower Support"),
                        "arc-empower",
                        Some(1),
                        Some(0),
                        false,
                    ),
                    display_name: "Arc".to_owned(),
                    base_type: None,
                    variant: Some("Empower Support".to_owned()),
                    category: "ImbuedGem".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: Some(1),
                    gem_quality: Some(0),
                    item_level: None,
                    icon_file: None,
                    base_value: Some(90_000.0),
                    divine_value: Some(600.0),
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(3),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                // Precursor Tablets split by rarity variant.
                PriceIndexEntry {
                    lookup_key: tablet_lookup_key("Breach Precursor Tablet", Some("Normal"), false),
                    display_name: "Breach Precursor Tablet".to_owned(),
                    base_type: None,
                    variant: Some("Normal".to_owned()),
                    category: "PrecursorTablets".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(15.0),
                    divine_value: None,
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(100),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                PriceIndexEntry {
                    lookup_key: tablet_lookup_key("Breach Precursor Tablet", Some("Magic"), false),
                    display_name: "Breach Precursor Tablet".to_owned(),
                    base_type: None,
                    variant: Some("Magic".to_owned()),
                    category: "PrecursorTablets".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(40.0),
                    divine_value: None,
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(80),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                PriceIndexEntry {
                    lookup_key: tablet_lookup_key("Breach Precursor Tablet", Some("Rare"), false),
                    display_name: "Breach Precursor Tablet".to_owned(),
                    base_type: None,
                    variant: Some("Rare".to_owned()),
                    category: "PrecursorTablets".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(250.0),
                    divine_value: None,
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(25),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                // Multi-base PoE 2 unique Alkem Eira.
                PriceIndexEntry {
                    lookup_key: unique_base_lookup_key(
                        "Alkem Eira",
                        "Blazon Crest Shield",
                        0,
                        false,
                    ),
                    display_name: "Alkem Eira".to_owned(),
                    base_type: Some("Blazon Crest Shield".to_owned()),
                    variant: None,
                    category: "UniqueArmours".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(12.0),
                    divine_value: None,
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(50),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                PriceIndexEntry {
                    lookup_key: unique_base_lookup_key(
                        "Alkem Eira",
                        "Runeforged Blazon Crest Shield",
                        0,
                        false,
                    ),
                    display_name: "Alkem Eira".to_owned(),
                    base_type: Some("Runeforged Blazon Crest Shield".to_owned()),
                    variant: None,
                    category: "UniqueArmours".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: None,
                    gem_quality: None,
                    item_level: None,
                    icon_file: None,
                    base_value: Some(450.0),
                    divine_value: None,
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(8),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        // Plain level 1 / 0q Arc must NEVER match ImbuedGem entries (even fallback!).
        let plain_arc =
            parse_item_text("Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 1")
                .unwrap();
        assert_eq!(lookup_parsed_item(&index, &plain_arc), None);
        assert_eq!(indexed.lookup(&plain_arc), None);

        // Normal, Magic, and Rare Precursor Tablets each resolve to their own variant.
        let normal_tab = parse_item_text(
            "Item Class: Precursor Tablets\nRarity: Normal\nBreach Precursor Tablet\n--------\nItem Level: 80",
        )
        .unwrap();
        let mut magic_tab = parse_item_text(
            "Item Class: Precursor Tablets\nRarity: Magic\nBountiful Breach Precursor Tablet of the Breach\n--------\nItem Level: 80",
        )
        .unwrap();
        // Clean base_type as resolved by Magic affix stripping.
        magic_tab.base_type = "Breach Precursor Tablet".to_owned();
        let rare_tab = parse_item_text(
            "Item Class: Precursor Tablets\nRarity: Rare\nDread Tablet\nBreach Precursor Tablet\n--------\nItem Level: 80",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &normal_tab).unwrap().base_value,
            Some(15.0)
        );
        assert_eq!(
            lookup_parsed_item(&index, &magic_tab).unwrap().base_value,
            Some(40.0)
        );
        assert_eq!(
            lookup_parsed_item(&index, &rare_tab).unwrap().base_value,
            Some(250.0)
        );
        assert_eq!(
            indexed.lookup(&normal_tab),
            lookup_parsed_item(&index, &normal_tab)
        );
        assert_eq!(
            indexed.lookup(&magic_tab),
            lookup_parsed_item(&index, &magic_tab)
        );
        assert_eq!(
            indexed.lookup(&rare_tab),
            lookup_parsed_item(&index, &rare_tab)
        );

        // Magic/Rare tablets must NOT fall back to unvarianted tablet or `item:` entries.
        let mut unvar_only = index.clone();
        unvar_only.entries = vec![PriceIndexEntry {
            lookup_key: tablet_lookup_key("Breach Precursor Tablet", None, false),
            display_name: "Breach Precursor Tablet".to_owned(),
            base_type: None,
            variant: None,
            category: "PrecursorTablets".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(15.0),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(100),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }];
        assert_eq!(
            lookup_parsed_item(&unvar_only, &normal_tab)
                .unwrap()
                .base_value,
            Some(15.0)
        );
        assert_eq!(lookup_parsed_item(&unvar_only, &magic_tab), None);
        assert_eq!(lookup_parsed_item(&unvar_only, &rare_tab), None);

        // Multi-base Alkem Eira resolves to the exact base type and returns None for unindexed base.
        let alkem_runeforged = parse_item_text(
            "Item Class: Shields\nRarity: Unique\nAlkem Eira\nRuneforged Blazon Crest Shield\n--------\nItem Level: 80",
        )
        .unwrap();
        let alkem_missing = parse_item_text(
            "Item Class: Shields\nRarity: Unique\nAlkem Eira\nAdvanced Blazon Crest Shield\n--------\nItem Level: 80",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &alkem_runeforged)
                .unwrap()
                .base_value,
            Some(450.0)
        );
        assert_eq!(lookup_parsed_item(&index, &alkem_missing), None);
        assert_eq!(
            indexed.lookup(&alkem_runeforged),
            lookup_parsed_item(&index, &alkem_runeforged)
        );
        assert_eq!(indexed.lookup(&alkem_missing), None);

        // Viscera & ImbuedGem keys include details_id (and gem level/quality) unconditionally
        // so rows sharing `(name, base_type, variant)` never collide.
        let v1 = viscera_lookup_key("Coven Queen's Crown", None, Some("Tier 1"), "cqc-1");
        let v2 = viscera_lookup_key("Coven Queen's Crown", None, Some("Tier 1"), "cqc-2");
        assert_ne!(v1, v2);
        assert!(v1.starts_with("viscera:"));
        assert_ne!(v1, named_lookup_key("Coven Queen's Crown"));

        let ig1 = imbued_gem_lookup_key(
            "Arc",
            None,
            Some("20/20"),
            "arc-echo",
            Some(20),
            Some(20),
            false,
        );
        let ig2 = imbued_gem_lookup_key(
            "Arc",
            None,
            Some("20/20"),
            "arc-fire",
            Some(20),
            Some(20),
            false,
        );
        let ig3 = imbued_gem_lookup_key(
            "Arc",
            None,
            Some("20/20"),
            "arc-echo",
            Some(21),
            Some(20),
            false,
        );
        assert_ne!(ig1, ig2);
        assert_ne!(ig1, ig3);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn lookup_resolves_imbued_gems_with_suffix_normalization_and_strict_isolation() {
        let mk_imbued = |name: &str,
                         support: &str,
                         details_id: &str,
                         level: Option<u8>,
                         quality: Option<u8>,
                         corrupted: bool,
                         base_value: f64,
                         listings: i64| PriceIndexEntry {
            lookup_key: imbued_gem_lookup_key(
                name,
                None,
                Some(support),
                details_id,
                level,
                quality,
                corrupted,
            ),
            display_name: name.to_owned(),
            base_type: None,
            variant: Some(support.to_owned()),
            category: "ImbuedGem".to_owned(),
            links: None,
            corrupted,
            gem_level: level,
            gem_quality: quality,
            item_level: None,
            icon_file: None,
            base_value: Some(base_value),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(listings),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: Some(1_734_100_900),
            entries: vec![
                // Plain SkillGem Arc 20/20 (15c) + 1/0 (1c)
                PriceIndexEntry {
                    lookup_key: gem_lookup_key("Arc", 20, 20, false),
                    display_name: "Arc".to_owned(),
                    base_type: None,
                    variant: Some("20/20".to_owned()),
                    category: "SkillGem".to_owned(),
                    links: None,
                    corrupted: false,
                    gem_level: Some(20),
                    gem_quality: Some(20),
                    item_level: None,
                    icon_file: None,
                    base_value: Some(15.0),
                    divine_value: None,
                    exchange_buy: None,
                    exchange_sell: None,
                    listings: Some(200),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: None,
                    stale: false,
                    profit_hooks: Vec::new(),
                },
                // Imbued Arc + Awakened Spell Echo Support (unlevelled)
                mk_imbued(
                    "Arc",
                    "Awakened Spell Echo Support",
                    "arc-awakened-spell-echo",
                    None,
                    None,
                    false,
                    317_003.0,
                    2,
                ),
                // Imbued Arc + Returning Projectiles Support (unlevelled)
                mk_imbued(
                    "Arc",
                    "Returning Projectiles Support",
                    "arc-returning-projectiles",
                    None,
                    None,
                    false,
                    4_500.0,
                    18,
                ),
                // Imbued Arc + Empower Support: both unlevelled (best listings) and exact 21/20c
                mk_imbued(
                    "Arc",
                    "Empower Support",
                    "arc-empower-low",
                    None,
                    None,
                    false,
                    80_000.0,
                    2,
                ),
                mk_imbued(
                    "Arc",
                    "Empower Support",
                    "arc-empower-high",
                    None,
                    None,
                    false,
                    90_000.0,
                    14,
                ),
                mk_imbued(
                    "Arc",
                    "Empower Support",
                    "arc-empower-21-20c",
                    Some(21),
                    Some(20),
                    true,
                    150_000.0,
                    4,
                ),
                // Imbued Vaal Arc + Empower (no "Support" suffix in index)
                mk_imbued(
                    "Vaal Arc",
                    "Empower",
                    "vaal-arc-empower",
                    None,
                    None,
                    true,
                    210_000.0,
                    3,
                ),
                // Imbued transfigured gem
                mk_imbued(
                    "Arc of Surging",
                    "Added Lightning Damage Support",
                    "arc-of-surging-added-lightning",
                    None,
                    None,
                    false,
                    12_500.0,
                    7,
                ),
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        assert_eq!(
            normalize_imbued_support_name("Returning Projectiles Support"),
            "returning projectiles"
        );
        assert_eq!(
            normalize_imbued_support_name("Returning Projectiles"),
            "returning projectiles"
        );
        assert_eq!(normalize_imbued_support_name("Empower Support"), "empower");
        assert_eq!(normalize_imbued_support_name("Support"), "support");

        // Enchant clipboard without "Support" matches index variant WITH "Support".
        let arc_ret_proj = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20 (Max)\nQuality: +20%\n--------\nSupported by Level 1 Returning Projectiles (enchant)\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &arc_ret_proj)
                .unwrap()
                .base_value,
            Some(4_500.0)
        );
        assert_eq!(
            indexed.lookup(&arc_ret_proj),
            lookup_parsed_item(&index, &arc_ret_proj)
        );

        // Property clipboard WITH "Support" matches index variant WITH "Support".
        let arc_spell_echo = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20\nQuality: +20%\nImbued Support: Awakened Spell Echo Support (Level 1)",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &arc_spell_echo)
                .unwrap()
                .base_value,
            Some(317_003.0)
        );
        assert_eq!(
            indexed.lookup(&arc_spell_echo),
            lookup_parsed_item(&index, &arc_spell_echo)
        );

        // Exact 21/20c imbued Empower beats unlevelled imbued Empower; uncorrupted 20/20 picks best-listings unlevelled (90,000c over 80,000c).
        let exact_empower = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 21 (Max)\nQuality: +20%\n--------\nImbued: Empower\n--------\nCorrupted",
        )
        .unwrap();
        let unlevelled_empower = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20\nQuality: +20%\n--------\nImbued: Empower",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &exact_empower)
                .unwrap()
                .base_value,
            Some(150_000.0)
        );
        assert_eq!(
            lookup_parsed_item(&index, &unlevelled_empower)
                .unwrap()
                .base_value,
            Some(90_000.0)
        );
        assert_eq!(
            indexed.lookup(&exact_empower),
            lookup_parsed_item(&index, &exact_empower)
        );
        assert_eq!(
            indexed.lookup(&unlevelled_empower),
            lookup_parsed_item(&index, &unlevelled_empower)
        );

        // Vaal imbued gem: clipboard WITH "Support" matches index variant WITHOUT "Support".
        let vaal_arc_empower = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 21 (Max)\nQuality: +20%\n--------\nSupported by Level 1 Empower Support (enchant)\n--------\nVaal Arc\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &vaal_arc_empower)
                .unwrap()
                .base_value,
            Some(210_000.0)
        );
        assert_eq!(
            indexed.lookup(&vaal_arc_empower),
            lookup_parsed_item(&index, &vaal_arc_empower)
        );

        // Transfigured imbued gem resolves accurately.
        let transfig = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc of Surging\n--------\nLevel: 20\n--------\nImbued Support by Level 1 Added Lightning Damage",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &transfig).unwrap().base_value,
            Some(12_500.0)
        );
        assert_eq!(
            indexed.lookup(&transfig),
            lookup_parsed_item(&index, &transfig)
        );

        // Missing imbued support MUST return None - NEVER fall back to plain SkillGem Arc (15c)!
        let arc_unlisted = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20\nQuality: +20%\n--------\nSupported by Level 1 Brutality (enchant)",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &arc_unlisted), None);
        assert_eq!(indexed.lookup(&arc_unlisted), None);

        // Plain Arc 20/20 still resolves to plain SkillGem (15c), NEVER any ImbuedGem!
        let plain_arc = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20\nQuality: +20%",
        )
        .unwrap();
        let plain_hit = lookup_parsed_item(&index, &plain_arc).expect("plain skill gem");
        assert_eq!(plain_hit.category, "SkillGem");
        assert_eq!(plain_hit.base_value, Some(15.0));
        assert_eq!(indexed.lookup(&plain_arc), Some(plain_hit));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn imbued_gem_ranking_respects_all_tiers_tiebreakers_and_never_overvalues() {
        let mk_imbued = |name: &str,
                         support: &str,
                         details_id: &str,
                         level: Option<u8>,
                         quality: Option<u8>,
                         corrupted: bool,
                         base_value: f64,
                         listings: i64| PriceIndexEntry {
            lookup_key: imbued_gem_lookup_key(
                name,
                None,
                Some(support),
                details_id,
                level,
                quality,
                corrupted,
            ),
            display_name: name.to_owned(),
            base_type: None,
            variant: Some(support.to_owned()),
            category: "ImbuedGem".to_owned(),
            links: None,
            corrupted,
            gem_level: level,
            gem_quality: quality,
            item_level: None,
            icon_file: None,
            base_value: Some(base_value),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(listings),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: Some(1_734_100_900),
            entries: vec![
                // Tier 4 vs Tier 3 vs Tier 2/1 on "Spark" + "Spell Echo Support"
                mk_imbued(
                    "Spark",
                    "Spell Echo Support",
                    "spark-echo-20-10c",
                    Some(20),
                    Some(10),
                    true,
                    2_000.0,
                    5,
                ),
                mk_imbued(
                    "Spark",
                    "Spell Echo Support",
                    "spark-echo-19-20c",
                    Some(19),
                    Some(20),
                    true,
                    1_200.0,
                    25,
                ),
                mk_imbued(
                    "Spark",
                    "Spell Echo Support",
                    "spark-echo-unlevelled-c",
                    None,
                    None,
                    true,
                    900.0,
                    40,
                ),
                mk_imbued(
                    "Spark",
                    "Spell Echo Support",
                    "spark-echo-unlevelled-u",
                    None,
                    None,
                    false,
                    800.0,
                    100,
                ),
                // Only a high-level 21/20c row exists for "Fireball" + "Empower Support":
                // lower-level or uncorrupted gems must NOT overvalue against it.
                mk_imbued(
                    "Fireball",
                    "Empower Support",
                    "fireball-empower-21-20c",
                    Some(21),
                    Some(20),
                    true,
                    50_000.0,
                    10,
                ),
                // Deterministic tie-break on equal rank & listings: smaller lookup_key wins.
                mk_imbued(
                    "Ice Nova",
                    "Concentrated Effect Support",
                    "ice-nova-conc-b",
                    None,
                    None,
                    false,
                    700.0,
                    12,
                ),
                mk_imbued(
                    "Ice Nova",
                    "Concentrated Effect Support",
                    "ice-nova-conc-a",
                    None,
                    None,
                    false,
                    650.0,
                    12,
                ),
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        // Tier 4: 20/20c prefers 20/10c (same level, q <= 20) over 19/20c and unlevelled.
        let spark_20_20c = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20 (Max)\nQuality: +20%\n--------\nImbued: Spell Echo\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&spark_20_20c).unwrap().base_value,
            Some(2_000.0)
        );
        assert_eq!(
            indexed.lookup(&spark_20_20c),
            lookup_parsed_item(&index, &spark_20_20c)
        );

        // Tier 3: 21/20c prefers levelled 20/10c (tier 3, highest level <= 21) over 19/20c and unlevelled.
        let spark_21_20c = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 21 (Max)\nQuality: +20%\n--------\nImbued: Spell Echo\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&spark_21_20c).unwrap().base_value,
            Some(2_000.0)
        );
        assert_eq!(
            indexed.lookup(&spark_21_20c),
            lookup_parsed_item(&index, &spark_21_20c)
        );

        // Tier 2 vs Tier 1: 18/0c falls back to unlevelled corrupted (tier 2, 900c) over unlevelled uncorrupted (tier 1, 800c).
        let spark_18_0c = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 18\n--------\nImbued: Spell Echo\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&spark_18_0c).unwrap().base_value,
            Some(900.0)
        );
        assert_eq!(
            indexed.lookup(&spark_18_0c),
            lookup_parsed_item(&index, &spark_18_0c)
        );

        // Higher-level or mismatched-corruption levelled row is rejected (returns None, never 50,000c).
        let fireball_20_20c = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nFireball\n--------\nLevel: 20 (Max)\nQuality: +20%\n--------\nImbued: Empower\n--------\nCorrupted",
        )
        .unwrap();
        let fireball_uncorrupted = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nFireball\n--------\nLevel: 21 (Max)\nQuality: +20%\n--------\nImbued: Empower",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&fireball_20_20c), None);
        assert_eq!(lookup_parsed_item(&index, &fireball_20_20c), None);
        assert_eq!(indexed.lookup(&fireball_uncorrupted), None);
        assert_eq!(lookup_parsed_item(&index, &fireball_uncorrupted), None);

        // Deterministic tie-breaker on equal rank & listings: smaller lookup_key ("ice-nova-conc-a") wins.
        let ice_nova = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nIce Nova\n--------\nLevel: 20\n--------\nImbued: Concentrated Effect\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&ice_nova).unwrap().base_value, Some(650.0));
        assert_eq!(
            indexed.lookup(&ice_nova),
            lookup_parsed_item(&index, &ice_nova)
        );

        // Mixed section with both an untagged `Imbued Support:` line and a tagged enchant parses cleanly,
        // and bare `Imbued Support: Level 20` is rejected.
        let mixed = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20 (Max)\nQuality: +20%\n--------\nImbued Support: Spell Echo Support\n10% increased Area of Effect (enchant)\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            mixed.gem.as_ref().and_then(|g| g.imbued_support.as_deref()),
            Some("Spell Echo Support")
        );
        let bare_level = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20 (Max)\n--------\nImbued Support: Level 20",
        )
        .unwrap();
        assert_eq!(
            bare_level
                .gem
                .as_ref()
                .and_then(|g| g.imbued_support.as_deref()),
            None
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_test_entry(
        lookup_key: String,
        display_name: &str,
        base_type: Option<&str>,
        variant: Option<&str>,
        category: &str,
        item_level: Option<u8>,
        base_value: f64,
        listings: i64,
    ) -> PriceIndexEntry {
        PriceIndexEntry {
            lookup_key,
            display_name: display_name.to_owned(),
            base_type: base_type.map(str::to_owned),
            variant: variant.map(str::to_owned),
            category: category.to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level,
            icon_file: None,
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

    #[test]
    #[allow(clippy::too_many_lines)]
    fn lookup_matches_basetype_for_normal_magic_only_with_ilvl_buckets_and_strict_guards() {
        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: Some(1_734_100_900),
            entries: vec![
                mk_test_entry(
                    base_type_lookup_key("Opal Ring", 84, Some("Shaper")),
                    "Opal Ring",
                    Some("Opal Ring"),
                    Some("Shaper"),
                    "BaseType",
                    Some(84),
                    80.0,
                    25,
                ),
                mk_test_entry(
                    base_type_lookup_key("Opal Ring", 86, Some("Shaper")),
                    "Opal Ring",
                    Some("Opal Ring"),
                    Some("Shaper"),
                    "BaseType",
                    Some(86),
                    180.0,
                    14,
                ),
                mk_test_entry(
                    base_type_lookup_key("Stygian Vise", 84, None),
                    "Stygian Vise",
                    Some("Stygian Vise"),
                    None,
                    "BaseType",
                    Some(84),
                    12.0,
                    90,
                ),
                mk_test_entry(
                    base_type_lookup_key("Stygian Vise", 86, None),
                    "Stygian Vise",
                    Some("Stygian Vise"),
                    None,
                    "BaseType",
                    Some(86),
                    45.0,
                    62,
                ),
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        // Normal Shaper Opal Ring iLvl 86 hits 86 bucket; iLvl 85 hits 84 bucket; iLvl 83 returns None.
        let normal_shaper_86 = parse_item_text(
            "Item Class: Rings\nRarity: Normal\nOpal Ring\n--------\nItem Level: 86\n--------\nShaper Item",
        )
        .unwrap();
        let normal_shaper_85 = parse_item_text(
            "Item Class: Rings\nRarity: Normal\nOpal Ring\n--------\nItem Level: 85\n--------\nShaper Item",
        )
        .unwrap();
        let normal_shaper_83 = parse_item_text(
            "Item Class: Rings\nRarity: Normal\nOpal Ring\n--------\nItem Level: 83\n--------\nShaper Item",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &normal_shaper_86)
                .unwrap()
                .base_value,
            Some(180.0)
        );
        assert_eq!(
            lookup_parsed_item(&index, &normal_shaper_85)
                .unwrap()
                .base_value,
            Some(80.0)
        );
        assert_eq!(lookup_parsed_item(&index, &normal_shaper_83), None);

        // Plain Normal Stygian Vise iLvl 87 matches highest bucket <= 87 (86).
        let plain_vise_87 = parse_item_text(
            "Item Class: Belts\nRarity: Normal\nStygian Vise\n--------\nItem Level: 87",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &plain_vise_87)
                .unwrap()
                .base_value,
            Some(45.0)
        );

        // Clean Magic Shaper Opal Ring iLvl 86 matches; unstripped Magic returns None.
        let mut magic_shaper_clean = parse_item_text(
            "Item Class: Rings\nRarity: Magic\nGlowing Opal Ring of the Lynx\n--------\nItem Level: 86\n--------\nShaper Item",
        )
        .unwrap();
        let magic_shaper_dirty = magic_shaper_clean.clone();
        magic_shaper_clean.base_type = "Opal Ring".to_owned();
        assert_eq!(lookup_parsed_item(&index, &magic_shaper_dirty), None);
        assert_eq!(
            lookup_parsed_item(&index, &magic_shaper_clean)
                .unwrap()
                .base_value,
            Some(180.0)
        );

        // Rare gear NEVER matches a BaseType floor even with exact base, iLvl, and influence!
        let rare_shaper_86 = parse_item_text(
            "Item Class: Rings\nRarity: Rare\nGale Band\nOpal Ring\n--------\nItem Level: 86\n--------\nShaper Item",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &rare_shaper_86), None);

        // Dual-influence, Eldritch, Synthesised, Fractured, and Corrupted bases NEVER match.
        let dual_inf = parse_item_text(
            "Item Class: Rings\nRarity: Normal\nOpal Ring\n--------\nItem Level: 86\n--------\nShaper Item\nElder Item",
        )
        .unwrap();
        let eldritch = parse_item_text(
            "Item Class: Belts\nRarity: Normal\nStygian Vise\n--------\nItem Level: 86\n--------\nSearing Exarch Item",
        )
        .unwrap();
        let synth = parse_item_text(
            "Item Class: Belts\nRarity: Normal\nSynthesised Stygian Vise\n--------\nItem Level: 86\n--------\nSynthesised Item",
        )
        .unwrap();
        let fractured = parse_item_text(
            "Item Class: Belts\nRarity: Magic\nStygian Vise\n--------\nItem Level: 86\n--------\n+40 to maximum Life (fractured)\n--------\nFractured Item",
        )
        .unwrap();
        let corrupted = parse_item_text(
            "Item Class: Belts\nRarity: Normal\nStygian Vise\n--------\nItem Level: 86\n--------\nCorrupted",
        )
        .unwrap();

        for rejected in [
            &rare_shaper_86,
            &dual_inf,
            &eldritch,
            &synth,
            &fractured,
            &corrupted,
        ] {
            assert_eq!(lookup_parsed_item(&index, rejected), None);
            assert_eq!(indexed.lookup(rejected), None);
        }

        // Strict parity between linear `lookup_parsed_item` and O(1) `PriceIndexLookup::lookup`.
        for item in [
            &normal_shaper_86,
            &normal_shaper_85,
            &normal_shaper_83,
            &plain_vise_87,
            &magic_shaper_dirty,
            &magic_shaper_clean,
        ] {
            assert_eq!(indexed.lookup(item), lookup_parsed_item(&index, item));
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn lookup_matches_keyed_cluster_jewels_across_rarities_and_ilvl_buckets() {
        assert_eq!(
            normalize_cluster_enchant("Added Small Passive Skills grant: 12% increased Bow Damage"),
            normalize_cluster_enchant("12% increased Bow Damage")
        );
        assert_eq!(
            cluster_jewel_lookup_key(
                "Large Cluster Jewel",
                "Added Small Passive Skills grant: 12% increased Cold Damage",
                8,
                84,
            ),
            cluster_jewel_lookup_key("Large Cluster Jewel", "12% increased Cold Damage", 8, 84)
        );
        assert_ne!(
            base_type_lookup_key("Opal Ring", 86, Some("Shaper")),
            named_lookup_key("Opal Ring")
        );

        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: Some(1_734_100_900),
            entries: vec![
                mk_test_entry(
                    cluster_jewel_lookup_key(
                        "Large Cluster Jewel",
                        "12% increased Cold Damage",
                        8,
                        75,
                    ),
                    "12% increased Cold Damage",
                    Some("Large Cluster Jewel"),
                    Some("8 passives"),
                    "ClusterJewel",
                    Some(75),
                    35.0,
                    30,
                ),
                mk_test_entry(
                    cluster_jewel_lookup_key(
                        "Large Cluster Jewel",
                        "Added Small Passive Skills grant: 12% increased Cold Damage",
                        8,
                        84,
                    ),
                    "Added Small Passive Skills grant: 12% increased Cold Damage",
                    Some("Large Cluster Jewel"),
                    Some("8 passives"),
                    "ClusterJewel",
                    Some(84),
                    190.0,
                    18,
                ),
                mk_test_entry(
                    cluster_jewel_lookup_key(
                        "Large Cluster Jewel",
                        "12% increased Cold Damage",
                        12,
                        84,
                    ),
                    "12% increased Cold Damage",
                    Some("Large Cluster Jewel"),
                    Some("12 passives"),
                    "ClusterJewel",
                    Some(84),
                    420.0,
                    9,
                ),
                // Unbucketed fallback entry must NEVER bypass ilvl bucketing when enchant+ilvl exist.
                mk_test_entry(
                    named_lookup_key("Large Cluster Jewel"),
                    "Large Cluster Jewel",
                    Some("Large Cluster Jewel"),
                    Some("8 passives"),
                    "ClusterJewel",
                    None,
                    999.0,
                    50,
                ),
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        // Real Rare Cluster Jewel fixture (iLvl 84, 8 passives, 12% increased Cold Damage).
        let fixture = include_str!("../../../fixtures/clipboard/poe1/cluster_jewel.txt");
        let rare_84 = parse_item_text(fixture).unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &rare_84).unwrap().base_value,
            Some(190.0)
        );
        assert_eq!(
            indexed.lookup(&rare_84),
            lookup_parsed_item(&index, &rare_84)
        );

        // Normal iLvl 80 hits 75 bucket (NEVER 84 bucket!).
        let normal_80 = parse_item_text(
            "Item Class: Jewels\nRarity: Normal\nLarge Cluster Jewel\n--------\nItem Level: 80\n--------\nAdds 8 Passive Skills (enchant)\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)",
        )
        .unwrap();
        assert_eq!(
            lookup_parsed_item(&index, &normal_80).unwrap().base_value,
            Some(35.0)
        );

        // Magic iLvl 85 with 12 passives matches the 12-passive iLvl 84 bucket.
        let mut magic_85 = parse_item_text(
            "Item Class: Jewels\nRarity: Magic\nShimmering Large Cluster Jewel of the Cloud\n--------\nItem Level: 85\n--------\nAdds 12 Passive Skills (enchant)\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)",
        )
        .unwrap();
        magic_85.base_type = "Large Cluster Jewel".to_owned();
        assert_eq!(
            lookup_parsed_item(&index, &magic_85).unwrap().base_value,
            Some(420.0)
        );

        // iLvl 68 (below all indexed buckets) returns None - NEVER prices at iLvl 75!
        let low_ilvl = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nMiracle Glisten\nLarge Cluster Jewel\n--------\nItem Level: 68\n--------\nAdds 8 Passive Skills (enchant)\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &low_ilvl), None);

        // Wrong passive count (9 passives) returns None.
        let wrong_passives = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nMiracle Glisten\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 9 Passive Skills (enchant)\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)",
        )
        .unwrap();
        assert_eq!(lookup_parsed_item(&index, &wrong_passives), None);

        // Corrupted, Synthesised, Fractured, and Mirrored Cluster Jewels must NEVER match uncorrupted buckets.
        let corrupted_cj = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nMiracle Glisten\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 8 Passive Skills (enchant)\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)\n--------\nCorrupted",
        )
        .unwrap();
        let fractured_cj = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nMiracle Glisten\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 8 Passive Skills (enchant)\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)\n--------\n+10 to Strength (fractured)\n--------\nFractured Item",
        )
        .unwrap();
        let mirrored_cj = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nMiracle Glisten\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 8 Passive Skills (enchant)\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)\n--------\nMirrored",
        )
        .unwrap();
        for rejected in [&corrupted_cj, &fractured_cj, &mirrored_cj] {
            assert_eq!(lookup_parsed_item(&index, rejected), None);
            assert_eq!(indexed.lookup(rejected), None);
        }

        for item in [&rare_84, &normal_80, &magic_85, &low_ilvl, &wrong_passives] {
            assert_eq!(indexed.lookup(item), lookup_parsed_item(&index, item));
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn multi_variant_uniques_and_forbidden_jewels_match_exact_variant_or_return_none() {
        let mk_entry = |lookup_key: String,
                        display_name: &str,
                        base_type: Option<&str>,
                        variant: Option<&str>,
                        category: &str,
                        corrupted: bool,
                        listings: i64,
                        base_value: f64| PriceIndexEntry {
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
            icon_file: None,
            base_value: Some(base_value),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(listings),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![
                // Voices: 7 passives has most listings (first), 1 passive is 2500 div.
                mk_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("7 passives"),
                    "UniqueJewel",
                    false,
                    500,
                    1.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Voices", "Large Cluster Jewel", 0, false),
                    "Voices",
                    Some("Large Cluster Jewel"),
                    Some("1 passive"),
                    "UniqueJewel",
                    false,
                    5,
                    375_000.0,
                ),
                // Mageblood: 4 Flasks has most listings, 2 Flasks is cheaper.
                mk_entry(
                    unique_base_lookup_key("Mageblood", "Heavy Belt", 0, false),
                    "Mageblood",
                    Some("Heavy Belt"),
                    Some("4 Flasks"),
                    "UniqueAccessory",
                    false,
                    200,
                    25_000.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Mageblood", "Heavy Belt", 0, false),
                    "Mageblood",
                    Some("Heavy Belt"),
                    Some("2 Flasks"),
                    "UniqueAccessory",
                    false,
                    40,
                    12_000.0,
                ),
                // Watcher's Eye: unresolvable multi-variant unique -> must return None.
                mk_entry(
                    unique_base_lookup_key("Watcher's Eye", "Prismatic Jewel", 0, false),
                    "Watcher's Eye",
                    Some("Prismatic Jewel"),
                    Some("2 mods"),
                    "UniqueJewel",
                    false,
                    300,
                    200.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Watcher's Eye", "Prismatic Jewel", 0, false),
                    "Watcher's Eye",
                    Some("Prismatic Jewel"),
                    Some("3 mods"),
                    "UniqueJewel",
                    false,
                    50,
                    1_200.0,
                ),
                // Forbidden Flame (Shape 1: display_name = notable, base_type = Forbidden Flame).
                mk_entry(
                    unique_base_lookup_key("Overwhelm", "Forbidden Flame", 0, true),
                    "Overwhelm",
                    Some("Forbidden Flame"),
                    None,
                    "ForbiddenJewel",
                    true,
                    15,
                    3_500.0,
                ),
                // Forbidden Flesh (Shape 2: display_name = Forbidden Flesh, variant = notable).
                mk_entry(
                    unique_base_lookup_key("Forbidden Flesh", "Cobalt Jewel", 0, true),
                    "Forbidden Flesh",
                    Some("Cobalt Jewel"),
                    Some("Junk Notable"),
                    "ForbiddenJewel",
                    true,
                    100,
                    10.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Forbidden Flesh", "Cobalt Jewel", 0, true),
                    "Forbidden Flesh",
                    Some("Cobalt Jewel"),
                    Some("Profane Bloom"),
                    "ForbiddenJewel",
                    true,
                    12,
                    9_000.0,
                ),
                // Grand Spectrum without base in key must not match a different base.
                mk_entry(
                    unique_lookup_key("Grand Spectrum", 0, false),
                    "Grand Spectrum",
                    Some("Crimson Jewel"),
                    None,
                    "UniqueJewel",
                    false,
                    30,
                    450.0,
                ),
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        let voices_1p = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nVoices\nLarge Cluster Jewel\n--------\nAdds 3 Jewel Socket Passive Skills\nAdds 1 Small Passive Skill which grants nothing",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&voices_1p).and_then(|e| e.base_value),
            Some(375_000.0)
        );
        assert_eq!(
            indexed.lookup(&voices_1p),
            lookup_parsed_item(&index, &voices_1p)
        );

        let voices_3p_missing = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nVoices\nLarge Cluster Jewel\n--------\nAdds 3 Small Passive Skills which grants nothing",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&voices_3p_missing), None);
        assert_eq!(lookup_parsed_item(&index, &voices_3p_missing), None);

        let mb_2f = parse_item_text(
            "Item Class: Belts\nRarity: Unique\nMageblood\nHeavy Belt\n--------\nMagic Utility Flasks cannot be Used\nLeftmost 2 Magic Utility Flasks constantly have their Flask Effects",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&mb_2f).and_then(|e| e.base_value),
            Some(12_000.0)
        );
        assert_eq!(indexed.lookup(&mb_2f), lookup_parsed_item(&index, &mb_2f));

        let watchers_eye = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nWatcher's Eye\nPrismatic Jewel\n--------\n+5% to maximum Life",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&watchers_eye), None);
        assert_eq!(lookup_parsed_item(&index, &watchers_eye), None);

        let ff_flame = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nForbidden Flame\nCrimson Jewel\n--------\nAllocates Overwhelm if you have the matching modifier on Forbidden Flesh\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&ff_flame).and_then(|e| e.base_value),
            Some(3_500.0)
        );
        assert_eq!(
            indexed.lookup(&ff_flame),
            lookup_parsed_item(&index, &ff_flame)
        );

        let ff_flesh = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nForbidden Flesh\nCobalt Jewel\n--------\nAllocates Profane Bloom if you have the matching modifier on Forbidden Flame\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&ff_flesh).and_then(|e| e.base_value),
            Some(9_000.0)
        );
        assert_eq!(
            indexed.lookup(&ff_flesh),
            lookup_parsed_item(&index, &ff_flesh)
        );

        let gs_cobalt = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nGrand Spectrum\nCobalt Jewel\n--------\n+25 to maximum Mana per Grand Spectrum",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&gs_cobalt), None);
        assert_eq!(lookup_parsed_item(&index, &gs_cobalt), None);
    }

    #[test]
    fn blighted_maps_and_poe2_uncut_gems_never_fall_back_to_wrong_base_and_gen_maps_match() {
        let mut index = sample_index();
        index.entries.push(PriceIndexEntry {
            lookup_key: named_lookup_key("Crimson Temple Map"),
            display_name: "Crimson Temple Map".to_owned(),
            base_type: Some("Crimson Temple Map".to_owned()),
            variant: Some("Gen-23".to_owned()),
            category: "Map".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(2.0),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(200),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        });
        index.entries.push(PriceIndexEntry {
            lookup_key: named_lookup_key("Uncut Skill Gem"),
            display_name: "Uncut Skill Gem".to_owned(),
            base_type: None,
            variant: None,
            category: "UncutGems".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(400.0),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(50),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        });
        let indexed = PriceIndexLookup::from_response(index.clone());

        // Regular map still matches a legacy Gen-23 variant row.
        let reg_map = parse_item_text(
            "Item Class: Maps\nRarity: Normal\nCrimson Temple Map\n--------\nMap Tier: 16",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&reg_map).and_then(|e| e.base_value),
            Some(2.0)
        );

        // Blight-ravaged map missing from index must NOT fall back to regular 2c Crimson Temple Map.
        let ravaged = parse_item_text(
            "Item Class: Maps\nRarity: Rare\nDoom Reach\nBlight-ravaged Crimson Temple Map\n--------\nMap Tier: 16",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&ravaged), None);
        assert_eq!(lookup_parsed_item(&index, &ravaged), None);

        // Missing Level 7 Uncut Skill Gem must NOT fall back to unlevelled 400-unit entry.
        let uncut_7 = parse_item_text(
            "Item Class: Uncut Skill Gems\nRarity: Currency\nUncut Skill Gem\n--------\nLevel: 7",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&uncut_7), None);
        assert_eq!(lookup_parsed_item(&index, &uncut_7), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn unique_variant_extractors_utf8_gen_guard_and_influenced_normal_base_precedence() {
        // Multi-byte UTF-8 around byte index 4 must never panic.
        assert!(!is_atlas_gen_variant("αβγδε"));
        assert!(!is_atlas_gen_variant("gen-"));
        assert!(is_atlas_gen_variant("Gen-23"));

        let mk_entry = |lookup_key: String,
                        display_name: &str,
                        base_type: Option<&str>,
                        variant: Option<&str>,
                        category: &str,
                        base_value: f64| PriceIndexEntry {
            lookup_key,
            display_name: display_name.to_owned(),
            base_type: base_type.map(str::to_owned),
            variant: variant.map(str::to_owned),
            category: category.to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(base_value),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(25),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![
                mk_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Small Ring"),
                    "UniqueJewel",
                    5.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Thread of Hope", "Crimson Jewel", 0, false),
                    "Thread of Hope",
                    Some("Crimson Jewel"),
                    Some("Massive Ring"),
                    "UniqueJewel",
                    1_200.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
                    "Impresence",
                    Some("Onyx Amulet"),
                    Some("Fire"),
                    "UniqueAccessory",
                    20.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Impresence", "Onyx Amulet", 0, false),
                    "Impresence",
                    Some("Onyx Amulet"),
                    Some("Chaos"),
                    "UniqueAccessory",
                    180.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Tombfist", "Steelscale Gauntlets", 0, false),
                    "Tombfist",
                    Some("Steelscale Gauntlets"),
                    Some("1 Jewel"),
                    "UniqueArmour",
                    3.0,
                ),
                mk_entry(
                    unique_base_lookup_key("Tombfist", "Steelscale Gauntlets", 0, false),
                    "Tombfist",
                    Some("Steelscale Gauntlets"),
                    Some("2 Jewels"),
                    "UniqueArmour",
                    85.0,
                ),
                mk_entry(
                    unique_base_lookup_key("The Putrid Cloister", "Museum Map", 0, false),
                    "The Putrid Cloister",
                    Some("Museum Map"),
                    Some("Gen-23"),
                    "UniqueMap",
                    45.0,
                ),
                mk_entry(
                    named_lookup_key("Opal Ring"),
                    "Opal Ring",
                    None,
                    None,
                    "Item",
                    10.0,
                ),
                mk_entry(
                    base_type_lookup_key("Opal Ring", 86, Some("Shaper")),
                    "Opal Ring",
                    Some("Opal Ring"),
                    Some("Shaper"),
                    "BaseType",
                    120.0,
                ),
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        let toh_massive = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nThread of Hope\nCrimson Jewel\n--------\nOnly affects Passives in Massive Ring",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&toh_massive).and_then(|e| e.base_value),
            Some(1_200.0)
        );

        let imp_chaos = parse_item_text(
            "Item Class: Amulets\nRarity: Unique\nImpresence\nOnyx Amulet\n--------\nDespair has no Reservation if Cast as an Aura\n--------\nElder Item",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&imp_chaos).and_then(|e| e.base_value),
            Some(180.0)
        );

        // Dual-influenced / dual-curse Uber Elder Impresence must return None.
        let imp_uber = parse_item_text(
            "Item Class: Amulets\nRarity: Unique\nImpresence\nOnyx Amulet\n--------\nFlammability has no Reservation if Cast as an Aura\nDespair has no Reservation if Cast as an Aura\n--------\nShaper Item\nElder Item",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&imp_uber), None);

        let tombfist_2s = parse_item_text(
            "Item Class: Gloves\nRarity: Unique\nTombfist\nSteelscale Gauntlets\n--------\nHas 2 Abyssal Sockets",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&tombfist_2s).and_then(|e| e.base_value),
            Some(85.0)
        );

        // UniqueMap with legacy Gen-23 variant still resolves for a tiered unique map.
        let umap = parse_item_text(
            "Item Class: Maps\nRarity: Unique\nThe Putrid Cloister\nMuseum Map\n--------\nMap Tier: 16",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&umap).and_then(|e| e.base_value), Some(45.0));

        // Normal Shaper Opal Ring matches base_type (120c), not plain item:opal ring (10c).
        let shaper_opal = parse_item_text(
            "Item Class: Rings\nRarity: Normal\nOpal Ring\n--------\nItem Level: 86\n--------\nShaper Item",
        )
        .unwrap();
        assert_eq!(
            indexed.lookup(&shaper_opal).and_then(|e| e.base_value),
            Some(120.0)
        );

        // Normal dual-influenced Opal Ring is rejected by lookup_crafting_base and must NOT fall back to plain 10c.
        let dual_opal = parse_item_text(
            "Item Class: Rings\nRarity: Normal\nOpal Ring\n--------\nItem Level: 86\n--------\nShaper Item\nElder Item",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&dual_opal), None);
        assert_eq!(lookup_parsed_item(&index, &dual_opal), None);
    }

    #[test]
    fn exceptional_bases_never_match_plain_base_prices_in_price_index() {
        let mk_entry = |lookup_key: String,
                        display_name: &str,
                        base_type: Option<&str>,
                        category: &str,
                        base_value: f64| PriceIndexEntry {
            lookup_key,
            display_name: display_name.to_owned(),
            base_type: base_type.map(str::to_owned),
            variant: None,
            category: category.to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: Some(82),
            icon_file: None,
            base_value: Some(base_value),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(25),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };
        let index = PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(120.0),
            exalted_rate: None,
            exchange_updated_at: Some(1_734_500_000),
            ninja_updated_at: Some(1_734_500_000),
            entries: vec![
                mk_entry(
                    named_lookup_key("Holy Longsword"),
                    "Holy Longsword",
                    None,
                    "Item",
                    2.0,
                ),
                mk_entry(
                    base_type_lookup_key("Holy Longsword", 82, None),
                    "Holy Longsword",
                    Some("Holy Longsword"),
                    "BaseType",
                    5.0,
                ),
            ],
        };
        let indexed = PriceIndexLookup::from_response(index.clone());

        let normal_plain = parse_item_text(
            "Item Class: Two Hand Swords\nRarity: Normal\nHoly Longsword\n--------\nItem Level: 82",
        )
        .unwrap();
        assert!(indexed.lookup(&normal_plain).is_some());

        let normal_exceptional = parse_item_text(
            "Item Class: Two Hand Swords\nRarity: Normal\nExceptional Holy Longsword\n--------\nSockets: S S S \n--------\nItem Level: 82",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&normal_exceptional), None);
        assert_eq!(lookup_parsed_item(&index, &normal_exceptional), None);

        let magic_exceptional = parse_item_text(
            "\
Item Class: Two Hand Swords
Rarity: Magic
Heavy Exceptional Holy Longsword
--------
Item Level: 82
--------
{ Prefix Modifier \"Heavy\" (Tier: 8) — Damage, Physical }
45% increased Physical Damage",
        )
        .unwrap();
        assert_eq!(indexed.lookup(&magic_exceptional), None);
        assert_eq!(lookup_parsed_item(&index, &magic_exceptional), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn icon_lookup_helpers_resolve_unique_forbidden_named_and_base_type_icons() {
        let mk = |lookup_key: String,
                  display_name: &str,
                  base_type: Option<&str>,
                  variant: Option<&str>,
                  category: &str,
                  corrupted: bool,
                  listings: i64,
                  icon_file: &str| PriceIndexEntry {
            lookup_key,
            display_name: display_name.to_owned(),
            base_type: base_type.map(str::to_owned),
            variant: variant.map(str::to_owned),
            category: category.to_owned(),
            links: None,
            corrupted,
            gem_level: None,
            gem_quality: None,
            item_level: Some(85),
            icon_file: Some(icon_file.to_owned()),
            base_value: Some(100.0),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(listings),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        };

        let entries = vec![
            mk(
                unique_base_lookup_key("Mageblood", "Heavy Belt", 0, true),
                "Mageblood",
                Some("Heavy Belt"),
                Some("4 Flasks"),
                "UniqueAccessory",
                true,
                15,
                "mageblood_corr.png",
            ),
            mk(
                unique_base_lookup_key("Mageblood", "Heavy Belt", 0, false),
                "Mageblood",
                Some("Heavy Belt"),
                None,
                "UniqueAccessory",
                false,
                400,
                "mageblood.png",
            ),
            mk(
                "forbidden:nine lives".to_owned(),
                "Nine Lives",
                Some("Forbidden Flesh"),
                None,
                "ForbiddenJewel",
                false,
                12,
                "forbidden_flesh.png",
            ),
            mk(
                named_lookup_key("Screaming Invitation"),
                "Screaming Invitation",
                None,
                None,
                "Fragment",
                false,
                90,
                "screaming.png",
            ),
            mk(
                base_type_lookup_key("Heavy Belt", 85, None),
                "Heavy Belt",
                Some("Heavy Belt"),
                None,
                "BaseType",
                false,
                50,
                "heavy_belt_base.png",
            ),
            mk(
                base_type_lookup_key("Opal Ring", 86, Some("Elder")),
                "Opal Ring",
                Some("Opal Ring"),
                Some("Elder"),
                "BaseType",
                false,
                25,
                "opal_ring_base.png",
            ),
            mk(
                "cluster:large cluster jewel:bow damage:8:84".to_owned(),
                "Large Cluster Jewel",
                Some("Large Cluster Jewel"),
                None,
                "ClusterJewel",
                false,
                30,
                "large_cluster_base.png",
            ),
        ];
        let lookup = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: Some(1_734_500_000),
            ninja_updated_at: Some(1_734_500_000),
            entries,
        });

        assert_eq!(
            lookup.lookup_icon_by_name("Mageblood"),
            Some("mageblood.png")
        );
        assert_eq!(
            lookup.lookup_icon_by_name("Forbidden Flesh"),
            Some("forbidden_flesh.png")
        );
        assert_eq!(
            lookup.lookup_icon_by_name("Screaming Invitation"),
            Some("screaming.png")
        );
        assert_eq!(lookup.lookup_icon_by_name("Heavy Belt"), None);
        assert_eq!(
            lookup.base_type_icon("Heavy Belt"),
            Some("heavy_belt_base.png")
        );
        assert_eq!(
            lookup.base_type_icon("Opal Ring"),
            Some("opal_ring_base.png")
        );
        assert_eq!(
            lookup.base_type_icon("Large Cluster Jewel"),
            Some("large_cluster_base.png")
        );
    }
}

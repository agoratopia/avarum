//! Pure Path of Exile 1 & 2 stash, Menagerie, Map/Waystone, Precursor Tablet,
//! and Sekhema Relic search-box regex builder.
//!
//! Zero network or database I/O. Enforces Path of Exile's 250-character search
//! box limit ([`MAX_SEARCH_REGEX_LEN`]), supports `!` negation (`!"..."`), `|`
//! alternation, and `"..."` phrase quoting, and packs minimum-length
//! unambiguous discriminating substrings with zero false positives against
//! excluded items in the same category universe.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::map_danger::{DangerModConfig, DangerModPreset};
use crate::price_check::{PriceIndexEntry, PriceIndexResponse, normalize_lookup_name};

/// Hard character limit enforced by Path of Exile 1 and 2 stash, Menagerie,
/// vendor, and map-device search boxes.
pub const MAX_SEARCH_REGEX_LEN: usize = 250;

/// Minimum discriminating substring length when an item name is at least this
/// long, avoiding 1-2 letter tokens that match generic PoE tooltip boilerplate.
pub const MIN_SUBSTRING_LEN: usize = 3;

/// Maximum substring length indexed in the O(1) excluded-substring hash set.
const FAST_SUB_MAX: usize = 8;

/// Common PoE tooltip boilerplate and generic English words avoided when clean
/// non-boilerplate discriminating tokens exist.
const TOOLTIP_NOISE: &[&str] = &[
    "item class",
    "rarity",
    "normal",
    "magic",
    "rare",
    "unique",
    "currency",
    "divination card",
    "stack size",
    "item level",
    "requires",
    "level",
    "quality",
    "corrupted",
    "unidentified",
    "right click",
    "shift click",
    "captured",
    "monster",
    "genus",
    "group",
    "family",
    "sockets",
    "the ",
    " of ",
    " of",
    "of ",
    "fire",
    "cold",
    "life",
    "mana",
    "ring",
    "orb",
    "gem",
    "map",
    "ward",
    "gain",
    "deal",
    "hits",
    "take",
    "more",
    "less",
    "adds",
    "with",
    "from",
    "your",
    "when",
    "that",
    "have",
    "this",
    "each",
    "for",
    "the",
    "and",
    "all",
    "max",
    "min",
    "per",
    "area",
    "item",
    "skill",
    "speed",
    "power",
    "chaos",
    "armour",
    "armor",
    "evasion",
    "shield",
    "damage",
    "attack",
    "chance",
    "effect",
    "global",
    "energy",
    "socket",
    "charge",
    "target",
    "nearby",
    "active",
    "spirit",
    "honour",
    "resist",
    "strike",
    "minion",
    "curses",
    "poison",
    "ignite",
    "freeze",
    "bleed",
    "shock",
    "focus",
    "flask",
    "charm",
    "jewel",
    "staff",
    "sword",
    "boots",
    "gloves",
    "helmet",
    "amulet",
    "quiver",
    "dagger",
    "mace",
    "claw",
    "wand",
    "bow",
    "axe",
];

/// Currency unit for Live Value Regex threshold filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThresholdUnit {
    /// Chaos Orb (`c`).
    Chaos,
    /// Divine Orb (`div`).
    Divine,
    /// Exalted Orb (`ex`, PoE 2).
    Exalted,
}

impl ThresholdUnit {
    /// Available threshold units for `game` in display order.
    #[must_use]
    pub const fn available_for(game: Game) -> &'static [Self] {
        match game {
            Game::Poe1 => &[Self::Chaos, Self::Divine],
            Game::Poe2 => &[Self::Exalted, Self::Chaos, Self::Divine],
        }
    }

    /// Default threshold unit for `game`.
    #[must_use]
    pub const fn default_for(game: Game) -> Self {
        match game {
            Game::Poe1 => Self::Chaos,
            Game::Poe2 => Self::Exalted,
        }
    }

    /// Short display tag used alongside prices and inputs (`"c"`, `"div"`, `"ex"`).
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Chaos => "c",
            Self::Divine => "div",
            Self::Exalted => "ex",
        }
    }

    /// Human-readable full currency name.
    #[must_use]
    pub const fn full_label(self) -> &'static str {
        match self {
            Self::Chaos => "Chaos",
            Self::Divine => "Divine",
            Self::Exalted => "Exalted",
        }
    }

    /// Quick-select numeric threshold presets for this currency unit.
    #[must_use]
    pub const fn quick_presets(self) -> &'static [f64] {
        match self {
            Self::Chaos | Self::Exalted => &[5.0, 10.0, 25.0, 50.0, 100.0],
            Self::Divine => &[0.5, 1.0, 2.0, 5.0, 10.0],
        }
    }
}

/// Discovered item category derived from a [`PriceIndexResponse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexCategory {
    /// Stable canonical category slug (e.g. `"beasts"`, `"divination_cards"`, `"uniques"`).
    pub id: String,
    /// Human-readable category label for selectors.
    pub label: String,
    /// Number of distinct priced item names in this category.
    pub item_count: usize,
}

/// One candidate item entering the unambiguous substring regex packer.
#[derive(Debug, Clone, PartialEq)]
pub struct PackCandidate {
    /// Display name as shown on the item tooltip in Path of Exile.
    pub name: String,
    /// Optional base item type (checked for false-positive avoidance on excluded items).
    pub base_type: Option<String>,
    /// Priority value in the active threshold unit (higher values pack first on overflow).
    pub value: f64,
}

/// One item or rule represented in a [`RegexBuildResult`].
#[derive(Debug, Clone, PartialEq)]
pub struct RegexEntry {
    /// Display name of the item or rolling filter rule.
    pub name: String,
    /// Optional numeric price in the active threshold unit.
    pub value: Option<f64>,
    /// Regex token covering this item or rule (empty only when no token was computed).
    pub token: String,
    /// `true` when this rule is a negative (`!`) exclusion rather than a positive match.
    pub negated: bool,
}

/// Structured output of a PoE search regex builder operation.
#[derive(Debug, Clone, PartialEq)]
pub struct RegexBuildResult {
    /// Generated PoE search regex, guaranteed `<= MAX_SEARCH_REGEX_LEN` characters.
    pub regex: String,
    /// Character count (`regex.chars().count()`), always `<= MAX_SEARCH_REGEX_LEN`.
    pub char_count: usize,
    /// Items or rules matched by `regex`.
    pub matched: Vec<RegexEntry>,
    /// Number of items in the category universe below threshold (or excluded).
    pub excluded_count: usize,
    /// Target items or rules that could not fit within `MAX_SEARCH_REGEX_LEN`.
    pub overflow: Vec<RegexEntry>,
    /// `true` when one or more target items/rules could not fit within the character limit.
    pub overflowed: bool,
}

impl RegexBuildResult {
    /// Returns an empty build result for the given excluded universe size.
    #[must_use]
    pub const fn empty(excluded_count: usize) -> Self {
        Self {
            regex: String::new(),
            char_count: 0,
            matched: Vec::new(),
            excluded_count,
            overflow: Vec::new(),
            overflowed: false,
        }
    }
}

/// Optional positive numeric roll thresholds for PoE 1 Maps and PoE 2 Waystones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapRollFilters {
    /// Minimum `Item Quantity: +N%` (PoE 1 Maps & PoE 2 Waystones).
    pub min_quantity: Option<u32>,
    /// Minimum `Item Rarity: +N%` (PoE 1 Maps & PoE 2 Waystones).
    pub min_rarity: Option<u32>,
    /// Minimum `Monster Pack Size: +N%` (PoE 1 Maps & PoE 2 Waystones).
    pub min_pack_size: Option<u32>,
    /// Minimum `More Scarabs: +N%` (PoE 1 Maps).
    pub min_scarabs: Option<u32>,
    /// Minimum `More Currency: +N%` (PoE 1 Maps).
    pub min_currency: Option<u32>,
    /// Minimum `Waystone Drop Chance: +N%` (PoE 2 Waystones).
    pub min_waystone_drop: Option<u32>,
}

impl MapRollFilters {
    /// Returns `true` when no positive numeric filters are active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.min_quantity.unwrap_or(0) == 0
            && self.min_rarity.unwrap_or(0) == 0
            && self.min_pack_size.unwrap_or(0) == 0
            && self.min_scarabs.unwrap_or(0) == 0
            && self.min_currency.unwrap_or(0) == 0
            && self.min_waystone_drop.unwrap_or(0) == 0
    }
}

/// Escapes regex metacharacters in a literal substring for PoE search syntax.
///
/// Double quotes (`"`) are replaced with `.` so they never break PoE's `"..."`
/// phrase delimiter.
#[must_use]
pub fn escape_poe_regex_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => out.push('.'),
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Generates a compact PoE-compatible regex matching any non-negative integer
/// `>= min` (assuming standard PoE formatting without leading zeros).
///
/// For example:
/// - `min = 80` -> `([89]\d|[1-9]\d\d+)`
/// - `min = 85` -> `(8[5-9]|9\d|[1-9]\d\d+)`
/// - `min = 100` -> `[1-9]\d\d+`
#[must_use]
pub fn min_number_regex(min: u32) -> String {
    if min == 0 {
        return r"\d+".to_owned();
    }
    let digits: Vec<u8> = min.to_string().bytes().map(|b| b - b'0').collect();
    let k = digits.len();

    // Exact power of 10 (1, 10, 100, 1000, ...): any >= k-digit positive integer matches.
    if digits[0] == 1 && digits[1..].iter().all(|&d| d == 0) {
        return longer_digits_pattern(k);
    }

    let last_nonzero = digits
        .iter()
        .rposition(|&d| d != 0)
        .unwrap_or(k.saturating_sub(1));

    let mut branches: Vec<String> = Vec::new();
    for i in (0..=last_nonzero).rev() {
        let lo = if i == last_nonzero {
            digits[i]
        } else {
            digits[i] + 1
        };
        if lo > 9 {
            continue;
        }
        let mut branch = String::new();
        for &prefix_d in &digits[..i] {
            branch.push(char::from(b'0' + prefix_d));
        }
        push_digit_range(&mut branch, lo, 9);
        for _ in (i + 1)..k {
            branch.push_str(r"\d");
        }
        branches.push(branch);
    }

    // Any integer with strictly more than `k` digits is >= min.
    branches.push(longer_digits_pattern(k + 1));

    if branches.len() == 1 {
        branches.into_iter().next().unwrap_or_default()
    } else {
        format!("({})", branches.join("|"))
    }
}

fn longer_digits_pattern(min_digits: usize) -> String {
    match min_digits {
        0 | 1 => r"[1-9]\d*".to_owned(),
        2 => r"[1-9]\d+".to_owned(),
        n => {
            let mut s = String::from("[1-9]");
            for _ in 0..(n - 2) {
                s.push_str(r"\d");
            }
            s.push_str(r"\d+");
            s
        }
    }
}

fn push_digit_range(buf: &mut String, lo: u8, hi: u8) {
    if lo == hi {
        buf.push(char::from(b'0' + lo));
    } else if lo + 1 == hi {
        buf.push('[');
        buf.push(char::from(b'0' + lo));
        buf.push(char::from(b'0' + hi));
        buf.push(']');
    } else {
        buf.push('[');
        buf.push(char::from(b'0' + lo));
        buf.push('-');
        buf.push(char::from(b'0' + hi));
        buf.push(']');
    }
}

/// Returns the compact PoE search-box exclusion token for a built-in
/// [`DangerModPreset`] under `game`.
#[must_use]
pub const fn danger_preset_regex_token(preset: DangerModPreset, game: Game) -> &'static str {
    match preset {
        DangerModPreset::ElementalReflect => "ref.*ele",
        DangerModPreset::PhysicalReflect => "ref.*phy",
        DangerModPreset::NoRegen => "t reg",
        DangerModPreset::NoLeech => "leech",
        DangerModPreset::LessRecovery => "s rec",
        DangerModPreset::MinusMaxRes => match game {
            Game::Poe1 => "yers.*-.*max",
            Game::Poe2 => "max.*player",
        },
        DangerModPreset::ElePenetration => "penetr",
        DangerModPreset::TemporalChains => "temporal",
        DangerModPreset::LessFlaskCharges => "flask ch",
        DangerModPreset::AvoidAilments => "oid ele",
        DangerModPreset::LessCooldownRecovery => "coold",
        DangerModPreset::LessBlock => "(less|red).*block",
        DangerModPreset::StealCharges => "steal",
        DangerModPreset::BurningGround => "ning gr",
    }
}

/// Formats a list of positive regex alternation tokens as a single PoE search
/// term, quoting with `"..."` whenever any token contains whitespace or starts
/// with `!`.
#[must_use]
pub fn format_positive_alternation(tokens: &[String]) -> String {
    if tokens.is_empty() {
        return String::new();
    }
    let joined = tokens.join("|");
    if joined.chars().any(char::is_whitespace) || joined.starts_with('!') {
        format!("\"{joined}\"")
    } else {
        joined
    }
}

/// Formats a list of negated regex alternation tokens as a PoE `!"..."` clause.
#[must_use]
pub fn format_negated_alternation(tokens: &[String]) -> String {
    if tokens.is_empty() {
        return String::new();
    }
    format!("!\"{}\"", tokens.join("|"))
}

/// Classifies a [`PriceIndexEntry`] into a canonical `(id, label)` regex
/// category, normalizing both poe.ninja overview categories and RePoE
/// `item_class` labels used on Currency Exchange entries.
#[must_use]
pub fn classify_entry_category(entry: &PriceIndexEntry, game: Game) -> (String, String) {
    let cat = entry.category.trim();
    let name = entry.display_name.trim();

    if cat == "Beast" {
        return ("beasts".to_owned(), "Beasts".to_owned());
    }
    if cat == "DivinationCard" {
        return ("divination_cards".to_owned(), "Divination Cards".to_owned());
    }
    if matches!(
        cat,
        "UniqueWeapon"
            | "UniqueArmour"
            | "UniqueAccessory"
            | "UniqueFlask"
            | "UniqueJewel"
            | "UniqueTincture"
            | "UniqueRelic"
            | "ForbiddenJewel"
            | "ShrineBelt"
            | "UniqueMap"
            | "UniqueWeapons"
            | "UniqueArmours"
            | "UniqueAccessories"
            | "UniqueFlasks"
            | "UniqueCharms"
            | "UniqueJewels"
            | "UniqueSanctumRelics"
            | "UniqueTablets"
    ) {
        return ("uniques".to_owned(), "Uniques".to_owned());
    }
    if cat == "Scarab" || (cat == "MapFragment" && name.contains("Scarab")) {
        return ("scarabs".to_owned(), "Scarabs".to_owned());
    }
    if matches!(cat, "Essence" | "Essences")
        || (cat == "StackableCurrency"
            && (name.contains("Essence of ")
                || name.ends_with(" Essence")
                || name == "Remnant of Corruption"))
    {
        return ("essences".to_owned(), "Essences".to_owned());
    }
    if cat == "Fossil" || (cat == "StackableCurrency" && name.ends_with(" Fossil")) {
        return ("fossils".to_owned(), "Fossils".to_owned());
    }
    if matches!(cat, "Resonator" | "DelveStackableSocketableCurrency")
        || (cat == "StackableCurrency" && name.ends_with(" Resonator"))
    {
        return ("resonators".to_owned(), "Resonators".to_owned());
    }
    if cat == "Oil" || (cat == "StackableCurrency" && name.ends_with(" Oil")) {
        return ("oils".to_owned(), "Oils".to_owned());
    }
    if cat == "DeliriumOrb" || (cat == "StackableCurrency" && name.ends_with("Delirium Orb")) {
        return ("delirium_orbs".to_owned(), "Delirium Orbs".to_owned());
    }
    if cat == "Tattoo" || (cat == "StackableCurrency" && name.starts_with("Tattoo of ")) {
        return ("tattoos".to_owned(), "Tattoos".to_owned());
    }
    if matches!(cat, "Omen" | "Ritual")
        || (cat == "StackableCurrency" && name.starts_with("Omen of "))
    {
        return ("omens".to_owned(), "Omens".to_owned());
    }
    if matches!(
        cat,
        "SkillGem" | "ImbuedGem" | "UncutGems" | "LineageSupportGems"
    ) {
        return ("gems".to_owned(), "Gems".to_owned());
    }
    if cat == "Runes" || (game == Game::Poe2 && name.ends_with(" Rune")) {
        return ("runes".to_owned(), "Runes".to_owned());
    }
    if cat == "SoulCores" || (game == Game::Poe2 && name.starts_with("Soul Core of ")) {
        return ("soul_cores".to_owned(), "Soul Cores".to_owned());
    }
    if matches!(cat, "PrecursorTablets" | "Tablet" | "Tablets") {
        return (
            "precursor_tablets".to_owned(),
            "Precursor Tablets".to_owned(),
        );
    }
    if matches!(
        cat,
        "Map" | "BlightedMap" | "BlightRavagedMap" | "ValdoMap" | "Invitation"
    ) {
        return ("maps".to_owned(), "Maps".to_owned());
    }
    if cat == "ClusterJewel" {
        return ("cluster_jewels".to_owned(), "Cluster Jewels".to_owned());
    }
    if matches!(cat, "Fragment" | "Fragments" | "MapFragment") {
        return ("fragments".to_owned(), "Fragments".to_owned());
    }
    if matches!(cat, "Currency" | "StackableCurrency" | "Exchange") || cat.is_empty() {
        return ("currency".to_owned(), "Currency".to_owned());
    }

    (to_snake_slug(cat), humanize_camel(cat))
}

fn category_sort_rank(id: &str) -> usize {
    const ORDER: &[&str] = &[
        "beasts",
        "divination_cards",
        "uniques",
        "scarabs",
        "essences",
        "fossils",
        "gems",
        "currency",
        "fragments",
        "maps",
        "runes",
        "soul_cores",
        "precursor_tablets",
        "cluster_jewels",
        "oils",
        "delirium_orbs",
        "tattoos",
        "omens",
        "resonators",
    ];
    ORDER
        .iter()
        .position(|&known| known == id)
        .unwrap_or(ORDER.len())
}

fn to_snake_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_lower = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && prev_lower && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
            prev_lower = false;
        }
    }
    out.trim_matches('_').to_owned()
}

fn humanize_camel(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_lower = false;
    for ch in raw.chars() {
        if ch == '_' || ch == '-' {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    out.trim().to_owned()
}

/// Lists all item categories present in `index` that contain at least one
/// priced item, ordered with primary stash/Menagerie tabs first.
#[must_use]
pub fn list_value_categories(index: &PriceIndexResponse) -> Vec<RegexCategory> {
    let mut grouped: BTreeMap<String, (String, HashSet<String>)> = BTreeMap::new();
    for entry in &index.entries {
        if entry.base_value.is_none_or(|v| !v.is_finite() || v <= 0.0)
            && entry
                .divine_value
                .is_none_or(|v| !v.is_finite() || v <= 0.0)
        {
            continue;
        }
        let norm_name = normalize_lookup_name(&entry.display_name);
        if norm_name.is_empty() {
            continue;
        }
        let (id, label) = classify_entry_category(entry, index.game);
        let bucket = grouped.entry(id).or_insert_with(|| (label, HashSet::new()));
        bucket.1.insert(norm_name);
    }

    let mut categories: Vec<RegexCategory> = grouped
        .into_iter()
        .map(|(id, (label, names))| RegexCategory {
            id,
            label,
            item_count: names.len(),
        })
        .collect();

    categories.sort_by(|a, b| {
        category_sort_rank(&a.id)
            .cmp(&category_sort_rank(&b.id))
            .then_with(|| a.label.cmp(&b.label))
    });
    categories
}

/// Resolves an entry's price in `unit`, converting via `index.base_unit`,
/// `index.divine_rate`, `index.exalted_rate`, or direct currency entries.
fn resolve_unit_rates(index: &PriceIndexResponse) -> (Option<f64>, Option<f64>, Option<f64>) {
    let find_item_base = |key: &str| {
        index
            .entries
            .iter()
            .find(|e| e.lookup_key == key)
            .and_then(|e| e.base_value)
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    let divine_in_base = index
        .divine_rate
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| find_item_base("item:divine orb"));
    let exalted_in_base = if index.base_unit.eq_ignore_ascii_case("ex") {
        Some(1.0)
    } else {
        index
            .exalted_rate
            .filter(|v| v.is_finite() && *v > 0.0)
            .or_else(|| find_item_base("item:exalted orb"))
    };
    let chaos_in_base = if index.base_unit.eq_ignore_ascii_case("c") {
        Some(1.0)
    } else {
        find_item_base("item:chaos orb")
    };
    (chaos_in_base, exalted_in_base, divine_in_base)
}

fn entry_price_with_rates(
    entry: &PriceIndexEntry,
    unit: ThresholdUnit,
    chaos_in_base: Option<f64>,
    exalted_in_base: Option<f64>,
    divine_in_base: Option<f64>,
) -> Option<f64> {
    let base = entry.base_value.filter(|v| v.is_finite() && *v > 0.0);
    let div = entry.divine_value.filter(|v| v.is_finite() && *v > 0.0);
    match unit {
        ThresholdUnit::Divine => div.or_else(|| Some(base? / divine_in_base?)),
        ThresholdUnit::Chaos => {
            let rate = chaos_in_base?;
            base.map(|b| b / rate)
                .or_else(|| Some((div? * divine_in_base?) / rate))
        }
        ThresholdUnit::Exalted => {
            let rate = exalted_in_base?;
            base.map(|b| b / rate)
                .or_else(|| Some((div? * divine_in_base?) / rate))
        }
    }
}

/// Returns a canonical variant preference rank for deduplicating multi-variant
/// items (such as 0L vs 6L Uniques or level 1 vs 21/20 corrupted Gems) so drop
/// value is never inflated by 6-link or corrupted-21 outliers.
fn canonical_variant_rank(entry: &PriceIndexEntry) -> (u8, u8, u8, u8) {
    let linked_tier = u8::from(entry.links.unwrap_or(0) >= 5);
    let corrupted_tier = u8::from(entry.corrupted);
    let gem_level_tier = entry.gem_level.map_or(0, |lvl| u8::from(lvl >= 20));
    let gem_qual_tier = entry.gem_quality.map_or(0, |q| u8::from(q >= 20));
    (linked_tier, corrupted_tier, gem_level_tier, gem_qual_tier)
}

/// Generates a Live Value Regex matching items in `category_id` from `index`
/// priced at or above `min_threshold` in `unit`, strictly packed within
/// [`MAX_SEARCH_REGEX_LEN`] with zero false positives against below-threshold
/// items in the same category.
#[must_use]
pub fn build_value_regex(
    index: &PriceIndexResponse,
    category_id: &str,
    min_threshold: f64,
    unit: ThresholdUnit,
) -> RegexBuildResult {
    if !min_threshold.is_finite() {
        return RegexBuildResult::empty(0);
    }
    let threshold = min_threshold.max(0.0);
    let (chaos_in_base, exalted_in_base, divine_in_base) = resolve_unit_rates(index);

    // Group category entries by normalized display_name, keeping canonical drop
    // variants (unlinked, uncorrupted, unlevelled) so 6L/21-20 outliers don't
    // misclassify cheap base items, while taking max price among equal-tier
    // multi-base entries (e.g. Grand Spectrum).
    let mut grouped: HashMap<String, Vec<(&PriceIndexEntry, f64)>> = HashMap::new();
    for entry in &index.entries {
        let (id, _) = classify_entry_category(entry, index.game);
        if id != category_id {
            continue;
        }
        let norm = normalize_lookup_name(&entry.display_name);
        if norm.is_empty() {
            continue;
        }
        let Some(price) =
            entry_price_with_rates(entry, unit, chaos_in_base, exalted_in_base, divine_in_base)
        else {
            continue;
        };
        grouped.entry(norm).or_default().push((entry, price));
    }

    let mut included = Vec::new();
    let mut excluded = Vec::new();
    for mut variants in grouped.into_values() {
        let best_rank = variants
            .iter()
            .map(|(e, _)| canonical_variant_rank(e))
            .min()
            .unwrap_or((0, 0, 0, 0));
        variants.retain(|(e, _)| canonical_variant_rank(e) == best_rank);
        let Some((best_entry, best_price)) = variants.into_iter().max_by(|a, b| {
            a.1.total_cmp(&b.1)
                .then_with(|| a.0.display_name.cmp(&b.0.display_name))
        }) else {
            continue;
        };
        let candidate = PackCandidate {
            name: best_entry.display_name.clone(),
            base_type: best_entry.base_type.clone(),
            value: best_price,
        };
        if best_price >= threshold {
            included.push(candidate);
        } else {
            excluded.push(candidate);
        }
    }

    pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN)
}

/// Inclusion status of a candidate item in a multi-category Value Regex build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValueItemStatus {
    /// Priced at or above the active threshold and included in the regex.
    Included,
    /// Priced below the active threshold and excluded from matching.
    BelowThreshold,
    /// Explicitly pinned into the regex by the user.
    Pinned,
    /// Explicitly excluded by the user (takes precedence over threshold and pins).
    ManuallyExcluded,
}

/// One `<= MAX_SEARCH_REGEX_LEN` search-box regex chunk from a multi-chunk build.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueRegexChunk {
    /// Zero-based sequential chunk index (`0`, `1`, ...).
    pub index: usize,
    /// Generated PoE search regex, guaranteed `<= MAX_SEARCH_REGEX_LEN` characters.
    pub regex: String,
    /// Character count (`regex.chars().count()`), always `<= MAX_SEARCH_REGEX_LEN`.
    pub char_count: usize,
    /// Items matched by this chunk in descending value order.
    pub matched: Vec<RegexEntry>,
}

/// Per-item status and chunk assignment returned by [`build_multi_category_value_regex`].
#[derive(Debug, Clone, PartialEq)]
pub struct ValueRegexItem {
    /// Display name as shown on the item tooltip in Path of Exile.
    pub name: String,
    /// Normalized lowercase lookup name used for pin/exclude override sets.
    pub normalized_name: String,
    /// Canonical category slug (e.g. `"uniques"`, `"divination_cards"`).
    pub category_id: String,
    /// Human-readable category label (e.g. `"Uniques"`, `"Divination Cards"`).
    pub category_label: String,
    /// Canonical item price in the active [`ThresholdUnit`].
    pub value: f64,
    /// Assigned regex token if packed into a chunk.
    pub token: Option<String>,
    /// Zero-based [`ValueRegexChunk::index`] if packed into a chunk.
    pub chunk_index: Option<usize>,
    /// Effective inclusion status after threshold and pin/exclude overrides.
    pub status: ValueItemStatus,
}

/// Inputs to [`build_multi_category_value_regex`].
#[derive(Debug, Clone, PartialEq)]
pub struct ValueRegexRequest<'a> {
    /// Canonical category slugs to combine into the search universe.
    pub category_ids: &'a [String],
    /// Minimum price in `unit` required for automatic inclusion.
    pub min_threshold: f64,
    /// Currency unit for `min_threshold` and item values.
    pub unit: ThresholdUnit,
    /// Normalized (case-insensitive) item names forced into the regex even when below threshold.
    pub pinned_names: &'a HashSet<String>,
    /// Normalized (case-insensitive) item names forced out of the regex (takes precedence over threshold and pins).
    pub excluded_names: &'a HashSet<String>,
}

/// Structured output of [`build_multi_category_value_regex`].
#[derive(Debug, Clone, PartialEq)]
pub struct ValueRegexResult {
    /// Sequential `<= MAX_SEARCH_REGEX_LEN` regex chunks covering all packable included items.
    pub chunks: Vec<ValueRegexChunk>,
    /// Deduplicated items across all selected categories, sorted by descending value then name.
    pub items: Vec<ValueRegexItem>,
    /// Count of items included in the regex (both threshold-matched and pinned).
    pub total_included: usize,
    /// Count of items below threshold and not pinned.
    pub total_below: usize,
    /// Count of items explicitly pinned by the user (subset of `total_included`).
    pub total_pinned: usize,
    /// Count of items explicitly excluded by the user.
    pub total_manually_excluded: usize,
    /// `true` when items required more than one 250-character chunk (`chunks.len() > 1`).
    pub overflowed: bool,
}

impl ValueRegexResult {
    /// Returns an empty multi-category value regex result.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            chunks: Vec::new(),
            items: Vec::new(),
            total_included: 0,
            total_below: 0,
            total_pinned: 0,
            total_manually_excluded: 0,
            overflowed: false,
        }
    }
}

struct DeduplicatedCategoryEntry {
    name: String,
    normalized_name: String,
    base_type: Option<String>,
    category_id: String,
    category_label: String,
    value: f64,
}

fn collect_multi_category_entries(
    index: &PriceIndexResponse,
    category_ids: &[String],
    unit: ThresholdUnit,
) -> Vec<DeduplicatedCategoryEntry> {
    if category_ids.is_empty() {
        return Vec::new();
    }
    let selected: HashSet<&str> = category_ids.iter().map(String::as_str).collect();
    let (chaos_in_base, exalted_in_base, divine_in_base) = resolve_unit_rates(index);

    let mut grouped: HashMap<String, Vec<(&PriceIndexEntry, f64, String, String)>> = HashMap::new();
    for entry in &index.entries {
        let (cat_id, cat_label) = classify_entry_category(entry, index.game);
        if !selected.contains(cat_id.as_str()) {
            continue;
        }
        let norm = normalize_lookup_name(&entry.display_name);
        if norm.is_empty() {
            continue;
        }
        let Some(price) =
            entry_price_with_rates(entry, unit, chaos_in_base, exalted_in_base, divine_in_base)
        else {
            continue;
        };
        grouped
            .entry(norm)
            .or_default()
            .push((entry, price, cat_id, cat_label));
    }

    let mut out = Vec::with_capacity(grouped.len());
    for (norm, mut variants) in grouped {
        let best_rank = variants
            .iter()
            .map(|(e, _, _, _)| canonical_variant_rank(e))
            .min()
            .unwrap_or((0, 0, 0, 0));
        variants.retain(|(e, _, _, _)| canonical_variant_rank(e) == best_rank);
        let Some((best_entry, best_price, cat_id, cat_label)) =
            variants.into_iter().max_by(|a, b| {
                a.1.total_cmp(&b.1)
                    .then_with(|| a.0.display_name.cmp(&b.0.display_name))
                    .then_with(|| b.2.cmp(&a.2))
            })
        else {
            continue;
        };
        out.push(DeduplicatedCategoryEntry {
            name: best_entry.display_name.clone(),
            normalized_name: norm,
            base_type: best_entry.base_type.clone(),
            category_id: cat_id,
            category_label: cat_label,
            value: best_price,
        });
    }

    out.sort_by(|a, b| {
        b.value
            .total_cmp(&a.value)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

fn normalize_name_set(names: &HashSet<String>) -> HashSet<String> {
    names
        .iter()
        .map(|name| normalize_lookup_name(name))
        .filter(|norm| !norm.is_empty())
        .collect()
}

fn partition_entries_for_threshold(
    entries: &[DeduplicatedCategoryEntry],
    threshold: f64,
    norm_pinned: &HashSet<String>,
    norm_excluded: &HashSet<String>,
) -> (Vec<PackCandidate>, Vec<PackCandidate>, Vec<ValueItemStatus>) {
    let mut included = Vec::new();
    let mut excluded = Vec::new();
    let mut statuses = Vec::with_capacity(entries.len());

    for entry in entries {
        let status = if norm_excluded.contains(&entry.normalized_name) {
            ValueItemStatus::ManuallyExcluded
        } else if norm_pinned.contains(&entry.normalized_name) {
            ValueItemStatus::Pinned
        } else if entry.value >= threshold {
            ValueItemStatus::Included
        } else {
            ValueItemStatus::BelowThreshold
        };
        statuses.push(status);

        let candidate = PackCandidate {
            name: entry.name.clone(),
            base_type: entry.base_type.clone(),
            value: entry.value,
        };
        match status {
            ValueItemStatus::Included | ValueItemStatus::Pinned => included.push(candidate),
            ValueItemStatus::BelowThreshold | ValueItemStatus::ManuallyExcluded => {
                excluded.push(candidate);
            }
        }
    }

    (included, excluded, statuses)
}

fn fits_in_single_chunk(
    entries: &[DeduplicatedCategoryEntry],
    threshold: f64,
    norm_pinned: &HashSet<String>,
    norm_excluded: &HashSet<String>,
) -> bool {
    let (included, excluded, _) =
        partition_entries_for_threshold(entries, threshold, norm_pinned, norm_excluded);
    if included.is_empty() {
        return true;
    }
    let first = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
    if !first.overflowed || first.matched.is_empty() {
        return true;
    }
    // Check whether any remaining overflow item is actually packable into a second chunk.
    let matched_keys: HashSet<String> = first
        .matched
        .iter()
        .map(|entry| entry.name.trim().to_lowercase())
        .collect();
    let remaining: Vec<PackCandidate> = included
        .into_iter()
        .filter(|cand| !matched_keys.contains(&cand.name.trim().to_lowercase()))
        .collect();
    let second = pack_unambiguous_regex(&remaining, &excluded, MAX_SEARCH_REGEX_LEN);
    second.matched.is_empty()
}

/// Builds a multi-category Live Value Regex with per-item pin/exclude overrides
/// and sequential `<= MAX_SEARCH_REGEX_LEN` chunk packing.
///
/// Override precedence (highest to lowest):
/// 1. `excluded_names` forces [`ValueItemStatus::ManuallyExcluded`], overriding
///    both `min_threshold` and `pinned_names`.
/// 2. `pinned_names` forces [`ValueItemStatus::Pinned`], overriding
///    [`ValueItemStatus::BelowThreshold`].
/// 3. Items priced at or above `min_threshold` become [`ValueItemStatus::Included`].
/// 4. All remaining items become [`ValueItemStatus::BelowThreshold`].
///
/// Excluded haystacks include every non-included item across all selected
/// categories (`BelowThreshold` and `ManuallyExcluded`) so generated tokens
/// never collide with items the user does not want highlighted.
#[must_use]
pub fn build_multi_category_value_regex(
    index: &PriceIndexResponse,
    req: &ValueRegexRequest<'_>,
) -> ValueRegexResult {
    if req.category_ids.is_empty() || !req.min_threshold.is_finite() {
        return ValueRegexResult::empty();
    }
    let threshold = req.min_threshold.max(0.0);
    let entries = collect_multi_category_entries(index, req.category_ids, req.unit);
    if entries.is_empty() {
        return ValueRegexResult::empty();
    }

    let norm_pinned = normalize_name_set(req.pinned_names);
    let norm_excluded = normalize_name_set(req.excluded_names);
    let (mut remaining, excluded, statuses) =
        partition_entries_for_threshold(&entries, threshold, &norm_pinned, &norm_excluded);

    let mut chunks = Vec::new();
    let mut assignments: HashMap<String, (String, usize)> = HashMap::new();

    while !remaining.is_empty() {
        let packed = pack_unambiguous_regex(&remaining, &excluded, MAX_SEARCH_REGEX_LEN);
        if packed.matched.is_empty() {
            break;
        }
        let chunk_index = chunks.len();
        let mut packed_keys = HashSet::with_capacity(packed.matched.len());
        for entry in &packed.matched {
            let key = entry.name.trim().to_lowercase();
            assignments.insert(key.clone(), (entry.token.clone(), chunk_index));
            packed_keys.insert(key);
        }
        remaining.retain(|cand| !packed_keys.contains(&cand.name.trim().to_lowercase()));
        chunks.push(ValueRegexChunk {
            index: chunk_index,
            regex: packed.regex,
            char_count: packed.char_count,
            matched: packed.matched,
        });
    }

    let mut total_included = 0usize;
    let mut total_below = 0usize;
    let mut total_pinned = 0usize;
    let mut total_manually_excluded = 0usize;
    let mut items = Vec::with_capacity(entries.len());

    for (entry, status) in entries.into_iter().zip(statuses) {
        match status {
            ValueItemStatus::Included => total_included += 1,
            ValueItemStatus::Pinned => {
                total_included += 1;
                total_pinned += 1;
            }
            ValueItemStatus::BelowThreshold => total_below += 1,
            ValueItemStatus::ManuallyExcluded => total_manually_excluded += 1,
        }
        let key = entry.name.trim().to_lowercase();
        let (token, chunk_index) = match status {
            ValueItemStatus::Included | ValueItemStatus::Pinned => match assignments.get(&key) {
                Some((tok, idx)) => (Some(tok.clone()), Some(*idx)),
                None => (None, None),
            },
            ValueItemStatus::BelowThreshold | ValueItemStatus::ManuallyExcluded => (None, None),
        };
        items.push(ValueRegexItem {
            name: entry.name,
            normalized_name: entry.normalized_name,
            category_id: entry.category_id,
            category_label: entry.category_label,
            value: entry.value,
            token,
            chunk_index,
            status,
        });
    }

    let overflowed = chunks.len() > 1;
    ValueRegexResult {
        chunks,
        items,
        total_included,
        total_below,
        total_pinned,
        total_manually_excluded,
        overflowed,
    }
}

fn compute_fit_threshold_from(
    entries: &[DeduplicatedCategoryEntry],
    unit: ThresholdUnit,
    min_floor: f64,
    norm_pinned: &HashSet<String>,
    norm_excluded: &HashSet<String>,
) -> Option<f64> {
    const STANDARD_BASE_STEPS: &[f64] = &[
        5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 40.0, 50.0, 75.0, 100.0, 150.0, 200.0, 250.0, 300.0,
        400.0, 500.0, 750.0, 1000.0, 1500.0, 2000.0, 5000.0,
    ];
    const STANDARD_DIVINE_STEPS: &[f64] = &[
        0.5, 1.0, 2.0, 3.0, 5.0, 10.0, 15.0, 20.0, 25.0, 50.0, 100.0, 250.0,
    ];

    if entries.is_empty() {
        return Some(min_floor);
    }

    let steps = match unit {
        ThresholdUnit::Chaos | ThresholdUnit::Exalted => STANDARD_BASE_STEPS,
        ThresholdUnit::Divine => STANDARD_DIVINE_STEPS,
    };
    let max_value = entries.first().map_or(0.0, |e| e.value);

    let mut last_tested_step: Option<f64> = None;
    for &step in steps {
        if step < min_floor || step > max_value {
            continue;
        }
        last_tested_step = Some(step);
        if fits_in_single_chunk(entries, step, norm_pinned, norm_excluded) {
            return Some(step);
        }
    }

    // Fallback to exact item cutoffs when all items sit below the first step,
    // between the last matching step and max_value, or above the highest step.
    let mut cutoffs: Vec<f64> = entries
        .iter()
        .map(|e| e.value)
        .filter(|&v| match last_tested_step {
            Some(tested) => v > tested,
            None => v >= min_floor,
        })
        .collect();
    cutoffs.sort_by(f64::total_cmp);
    cutoffs.dedup_by(|a, b| (*a - *b).abs() <= f64::EPSILON);

    if cutoffs.is_empty() {
        let candidate = max_value.max(min_floor);
        return fits_in_single_chunk(entries, candidate, norm_pinned, norm_excluded)
            .then_some(candidate);
    }

    // Binary search for the lowest exact item cutoff that fits in <= 1 chunk.
    let mut lo = 0usize;
    let mut hi = cutoffs.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if fits_in_single_chunk(entries, cutoffs[mid], norm_pinned, norm_excluded) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    if lo < cutoffs.len() {
        return Some(cutoffs[lo]);
    }

    None
}

/// Computes the lowest clean threshold (`>= 0.0`) whose
/// [`build_multi_category_value_regex`] fits cleanly in a single 250-character
/// chunk (`chunks.len() <= 1`), returning `None` when no threshold can fit in
/// a single chunk (for example when pinned items or tied top-value items alone
/// exceed 250 characters). Returns `Some(0.0)` when no priced entries match.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn compute_fit_threshold(
    index: &PriceIndexResponse,
    category_ids: &[String],
    unit: ThresholdUnit,
    pinned_names: &HashSet<String>,
    excluded_names: &HashSet<String>,
) -> Option<f64> {
    let entries = collect_multi_category_entries(index, category_ids, unit);
    if entries.is_empty() {
        return Some(0.0);
    }
    let norm_pinned = normalize_name_set(pinned_names);
    let norm_excluded = normalize_name_set(excluded_names);
    compute_fit_threshold_from(&entries, unit, 0.0, &norm_pinned, &norm_excluded)
}

/// Computes a smart default threshold for `category_ids` in `unit`.
///
/// Starts from the base floor (`10.0` for Chaos/Exalted, `0.5` for Divine). If
/// that floor fits in a single 250-character chunk, returns the base floor;
/// otherwise delegates to [`compute_fit_threshold`] for the lowest clean step
/// that fits in a single chunk (falling back to the highest item price when
/// even the top-value tie overflows 250 characters).
#[must_use]
pub fn smart_default_threshold(
    index: &PriceIndexResponse,
    category_ids: &[String],
    unit: ThresholdUnit,
) -> f64 {
    let base_floor = match unit {
        ThresholdUnit::Chaos | ThresholdUnit::Exalted => 10.0,
        ThresholdUnit::Divine => 0.5,
    };
    let entries = collect_multi_category_entries(index, category_ids, unit);
    if entries.is_empty() {
        return base_floor;
    }
    let empty = HashSet::new();
    if fits_in_single_chunk(&entries, base_floor, &empty, &empty) {
        return base_floor;
    }
    let fallback = entries
        .first()
        .map_or(base_floor, |e| e.value.max(base_floor));
    compute_fit_threshold_from(&entries, unit, base_floor, &empty, &empty).unwrap_or(fallback)
}

/// Returns the default Dump Tab category slugs for `game` filtered to those
/// present in `available`, falling back to the first up to 4 available
/// categories when none of the preferred slugs are present.
#[must_use]
pub fn dump_tab_categories(game: Game, available: &[RegexCategory]) -> Vec<String> {
    const POE1_PREFERRED: &[&str] = &["uniques", "divination_cards", "scarabs", "essences"];
    const POE2_PREFERRED: &[&str] = &["uniques", "precursor_tablets", "runes", "omens"];

    let preferred = match game {
        Game::Poe1 => POE1_PREFERRED,
        Game::Poe2 => POE2_PREFERRED,
    };
    let available_ids: HashSet<&str> = available.iter().map(|c| c.id.as_str()).collect();
    let matched: Vec<String> = preferred
        .iter()
        .filter(|&&slug| available_ids.contains(slug))
        .map(|&slug| slug.to_owned())
        .collect();
    if !matched.is_empty() {
        return matched;
    }
    available.iter().take(4).map(|c| c.id.clone()).collect()
}

#[derive(Debug, Clone)]
struct CandidateToken {
    /// Escaped PoE regex token (possibly anchored with `^...$`).
    token: String,
    /// Candidate quality tier (`0` = best readable word-aligned token, `3` = last resort).
    tier: u8,
    /// Whether this token contains whitespace (forcing outer quotes).
    has_space: bool,
    /// Character length of `token`.
    char_len: usize,
    /// Indices into `sorted_included` covered by this token.
    covers: Vec<usize>,
}

fn is_noise_word(word: &str) -> bool {
    TOOLTIP_NOISE
        .iter()
        .any(|&noise| noise == word || noise.contains(word))
}

fn is_tooltip_noise(lower: &str) -> bool {
    let trimmed = lower.trim();
    if trimmed.is_empty() {
        return true;
    }
    if TOOLTIP_NOISE
        .iter()
        .any(|&noise| noise == lower || noise == trimmed || noise.contains(trimmed))
    {
        return true;
    }
    let mut words = trimmed.split_whitespace();
    if words.next().is_some() && words.next().is_some() {
        return trimmed
            .split_whitespace()
            .all(|w| w.chars().count() <= 2 || is_noise_word(w));
    }
    false
}

fn collect_char_substrings<'a>(
    s: &'a str,
    min_len: usize,
    max_len: usize,
    out: &mut HashSet<&'a str>,
) {
    let starts: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    let n = starts.len();
    for i in 0..n {
        let max_j = (i + max_len).min(n);
        for j in (i + min_len)..=max_j {
            let end_byte = if j == n { s.len() } else { starts[j] };
            out.insert(&s[starts[i]..end_byte]);
        }
    }
}

/// Packs `included` items into a minimum-length unambiguous PoE search regex
/// strictly within `max_len` characters (clamped to [`MAX_SEARCH_REGEX_LEN`]),
/// ensuring zero false positives against `excluded` item names and base types.
///
/// Uses global greedy set-cover when all items fit within `max_len`, and
/// switches to value-prioritized greedy packing when overflow occurs so the
/// highest-value items are always packed first.
#[must_use]
pub fn pack_unambiguous_regex(
    included: &[PackCandidate],
    excluded: &[PackCandidate],
    max_len: usize,
) -> RegexBuildResult {
    let limit = max_len.min(MAX_SEARCH_REGEX_LEN);
    if included.is_empty() || limit == 0 {
        return RegexBuildResult::empty(excluded.len());
    }

    let targets = dedupe_and_sort_targets(included);
    let target_lowers: Vec<String> = targets.iter().map(|t| t.name.to_lowercase()).collect();
    let (excluded_lowers, excluded_exact_names) =
        build_excluded_haystacks(excluded, &target_lowers);
    let candidates =
        collect_safe_candidates(&target_lowers, &excluded_lowers, &excluded_exact_names);

    // Pass 1: Global greedy set cover - optimal compact regex when all targets fit.
    let global = run_global_set_cover(&targets, &candidates, limit);
    if global.covered_count == targets.len() {
        return finalize_pack_result(
            &targets,
            &global.chosen_tokens,
            &global.item_token,
            excluded.len(),
        );
    }

    // Pass 2: Overflow - pack strictly in descending value priority so highest-value
    // items always make the 250-character cut first.
    let prioritized = run_value_prioritized_pack(&targets, &candidates, limit);
    finalize_pack_result(
        &targets,
        &prioritized.chosen_tokens,
        &prioritized.item_token,
        excluded.len(),
    )
}

fn dedupe_and_sort_targets(included: &[PackCandidate]) -> Vec<PackCandidate> {
    let mut by_name: HashMap<String, PackCandidate> = HashMap::with_capacity(included.len());
    for item in included {
        let trimmed = item.name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        let entry = by_name.entry(key).or_insert_with(|| PackCandidate {
            name: trimmed.to_owned(),
            base_type: item.base_type.clone(),
            value: item.value,
        });
        if item.value > entry.value {
            entry.value = item.value;
            trimmed.clone_into(&mut entry.name);
            entry.base_type.clone_from(&item.base_type);
        }
    }

    let mut targets: Vec<PackCandidate> = by_name.into_values().collect();
    targets.sort_by(|a, b| {
        b.value
            .total_cmp(&a.value)
            .then_with(|| a.name.cmp(&b.name))
    });
    targets
}

fn build_excluded_haystacks(
    excluded: &[PackCandidate],
    target_lowers: &[String],
) -> (Vec<String>, HashSet<String>) {
    let target_name_set: HashSet<&str> = target_lowers.iter().map(String::as_str).collect();
    let mut excluded_lowers: Vec<String> = Vec::with_capacity(excluded.len() * 2);
    let mut excluded_exact_names: HashSet<String> = HashSet::with_capacity(excluded.len());
    for ex in excluded {
        let n = ex.name.trim().to_lowercase();
        if !n.is_empty() {
            excluded_exact_names.insert(n.clone());
            excluded_lowers.push(n);
        }
        if let Some(bt) = ex.base_type.as_deref() {
            let b = bt.trim().to_lowercase();
            if !b.is_empty() && !target_name_set.contains(b.as_str()) {
                excluded_lowers.push(b);
            }
        }
    }
    excluded_lowers.sort();
    excluded_lowers.dedup();
    (excluded_lowers, excluded_exact_names)
}

#[derive(Debug, Clone)]
struct RawCandidate {
    plain_lower: Option<String>,
    tier: u8,
}

fn upsert_candidate(
    token_map: &mut HashMap<String, RawCandidate>,
    token: String,
    plain_lower: Option<String>,
    tier: u8,
) {
    token_map
        .entry(token)
        .and_modify(|existing| {
            if tier < existing.tier {
                existing.tier = tier;
            }
        })
        .or_insert(RawCandidate { plain_lower, tier });
}

fn collect_word_spans(s: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace() {
            if let Some(st) = start.take() {
                spans.push((st, idx));
            }
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(st) = start {
        spans.push((st, s.len()));
    }
    spans
}

fn collect_word_candidates<F>(
    name_lower: &str,
    clen: usize,
    is_safe_plain: &F,
    token_map: &mut HashMap<String, RawCandidate>,
) -> bool
where
    F: Fn(&str) -> bool,
{
    let mut found_single_word = false;

    // Short full names (<= 6 chars) that are safe and non-noisy earn Tier 0 directly.
    if clen <= 6 && !is_tooltip_noise(name_lower) && is_safe_plain(name_lower) {
        upsert_candidate(
            token_map,
            escape_poe_regex_literal(name_lower),
            Some(name_lower.to_owned()),
            0,
        );
        found_single_word = true;
    }

    let spans = collect_word_spans(name_lower);
    for &(ws, we) in &spans {
        let word = &name_lower[ws..we];
        let mut wends: Vec<usize> = word.char_indices().map(|(i, _)| i).collect();
        let wlen = wends.len();
        if wlen < 4 {
            continue;
        }
        wends.push(word.len());
        for (plen, &end_b) in wends.iter().enumerate().skip(4) {
            let prefix = &word[..end_b];
            // Avoid intermediate word prefixes ending on punctuation like `kaom'`.
            if plen < wlen && !prefix.chars().last().is_some_and(char::is_alphanumeric) {
                continue;
            }
            if is_safe_plain(prefix) && !is_tooltip_noise(prefix) {
                let tier = u8::from(plen < 5);
                upsert_candidate(
                    token_map,
                    escape_poe_regex_literal(prefix),
                    Some(prefix.to_owned()),
                    tier,
                );
                found_single_word = true;
                if tier == 0 {
                    break;
                }
            }
        }
    }

    if found_single_word {
        return true;
    }

    // Clean 2-word word-boundary phrases when single words/prefixes were insufficient.
    let mut found_phrase = false;
    for pair in spans.windows(2) {
        let phrase = &name_lower[pair[0].0..pair[1].1];
        if is_safe_plain(phrase) && !is_tooltip_noise(phrase) {
            upsert_candidate(
                token_map,
                escape_poe_regex_literal(phrase),
                Some(phrase.to_owned()),
                0,
            );
            found_phrase = true;
        }
    }
    found_phrase
}

fn collect_substring_fallback<F>(
    name_lower: &str,
    min_l: usize,
    max_extra_cap: usize,
    require_non_noisy: bool,
    tier: u8,
    is_safe_plain: &F,
    token_map: &mut HashMap<String, RawCandidate>,
) -> bool
where
    F: Fn(&str) -> bool,
{
    let starts: Vec<usize> = name_lower.char_indices().map(|(i, _)| i).collect();
    let clen = starts.len();
    if clen < min_l {
        return false;
    }
    let mut first_safe_len: Option<usize> = None;
    for len in min_l..=clen {
        for i in 0..=(clen - len) {
            let end_b = if i + len == clen {
                name_lower.len()
            } else {
                starts[i + len]
            };
            let sub = &name_lower[starts[i]..end_b];
            if sub.trim().is_empty() || !is_safe_plain(sub) {
                continue;
            }
            if require_non_noisy
                && (sub.starts_with(char::is_whitespace)
                    || sub.ends_with(char::is_whitespace)
                    || is_tooltip_noise(sub))
            {
                continue;
            }
            upsert_candidate(
                token_map,
                escape_poe_regex_literal(sub),
                Some(sub.to_owned()),
                tier,
            );
            if first_safe_len.is_none() {
                first_safe_len = Some(len);
            }
        }
        if let Some(base_l) = first_safe_len
            && len >= (base_l + 1).min(max_extra_cap)
        {
            break;
        }
    }
    first_safe_len.is_some()
}

/// Enumerates unambiguous discriminating tokens for each target name that match
/// zero excluded names or base types, ranking readable word-aligned tokens
/// (Tier 0-1) ahead of mid-word `>= 4`-char substrings (Tier 2) and last-resort
/// 3-char or noisy fragments (Tier 3).
fn collect_safe_candidates(
    target_lowers: &[String],
    excluded_lowers: &[String],
    excluded_exact_names: &HashSet<String>,
) -> Vec<CandidateToken> {
    let mut excluded_subs: HashSet<&str> = HashSet::new();
    for ex in excluded_lowers {
        collect_char_substrings(ex, 1, FAST_SUB_MAX, &mut excluded_subs);
    }

    let is_safe_plain = |sub: &str| -> bool {
        if sub.is_empty() {
            return false;
        }
        if sub.contains('"') {
            let escaped = escape_poe_regex_literal(sub);
            return !excluded_lowers
                .iter()
                .any(|ex| regex_pattern_matches(&escaped, ex));
        }
        let clen = sub.chars().count();
        if clen <= FAST_SUB_MAX {
            !excluded_subs.contains(sub)
        } else {
            !excluded_lowers.iter().any(|ex| ex.contains(sub))
        }
    };

    let mut token_map: HashMap<String, RawCandidate> = HashMap::new();
    for name_lower in target_lowers {
        if excluded_exact_names.contains(name_lower) {
            continue;
        }
        let clen = name_lower.chars().count();
        let min_l = MIN_SUBSTRING_LEN.min(clen).max(1);

        let mut has_tier_0_to_2 =
            collect_word_candidates(name_lower, clen, &is_safe_plain, &mut token_map);

        if !has_tier_0_to_2 {
            let anchored = format!("^{}$", escape_poe_regex_literal(name_lower));
            if !excluded_lowers
                .iter()
                .any(|ex| regex_pattern_matches(&anchored, ex))
            {
                upsert_candidate(&mut token_map, anchored, None, 1);
                has_tier_0_to_2 = true;
            }
            if collect_substring_fallback(name_lower, 4, 6, true, 2, &is_safe_plain, &mut token_map)
            {
                has_tier_0_to_2 = true;
            }
        }

        if !has_tier_0_to_2 {
            collect_substring_fallback(
                name_lower,
                min_l,
                5,
                false,
                3,
                &is_safe_plain,
                &mut token_map,
            );
        }
    }

    build_coverage_index(token_map, target_lowers)
}

/// Maps each deduplicated candidate token to the sorted target indices it covers,
/// its quality tier, whitespace flag, and character length for deterministic packing.
fn build_coverage_index(
    token_map: HashMap<String, RawCandidate>,
    target_lowers: &[String],
) -> Vec<CandidateToken> {
    let mut candidates: Vec<CandidateToken> = Vec::with_capacity(token_map.len());
    for (token, raw) in token_map {
        let mut covers = Vec::new();
        for (idx, t_lower) in target_lowers.iter().enumerate() {
            let matched = match &raw.plain_lower {
                Some(plain) if !plain.contains('"') => t_lower.contains(plain.as_str()),
                _ => regex_pattern_matches(&token, t_lower),
            };
            if matched {
                covers.push(idx);
            }
        }
        if covers.is_empty() {
            continue;
        }
        let has_space = token.chars().any(char::is_whitespace);
        let char_len = token.chars().count();
        candidates.push(CandidateToken {
            token,
            tier: raw.tier,
            has_space,
            char_len,
            covers,
        });
    }
    candidates.sort_by(|a, b| a.token.cmp(&b.token));
    candidates
}

struct PackOutcome {
    chosen_tokens: Vec<String>,
    item_token: Vec<Option<String>>,
    covered_count: usize,
}

/// O(1) incremental character-length tracker mirroring [`format_positive_alternation`]
/// without heap allocation inside inner greedy loops.
#[derive(Debug, Clone, Copy, Default)]
struct PackLengthTracker {
    token_count: usize,
    raw_char_len: usize,
    any_space: bool,
    first_starts_with_bang: bool,
}

impl PackLengthTracker {
    /// Returns the formatted character length if `cand` were appended, or `None`
    /// if it would exceed `limit`.
    fn try_len_with(&self, cand: &CandidateToken, limit: usize) -> Option<usize> {
        let new_raw = if self.token_count == 0 {
            cand.char_len
        } else {
            self.raw_char_len + 1 + cand.char_len
        };
        let needs_quotes = self.any_space
            || cand.has_space
            || if self.token_count == 0 {
                cand.token.starts_with('!')
            } else {
                self.first_starts_with_bang
            };
        let formatted_len = if needs_quotes { new_raw + 2 } else { new_raw };
        (formatted_len <= limit).then_some(formatted_len)
    }

    /// Commits `cand` to the running length tracker.
    fn push(&mut self, cand: &CandidateToken) {
        if self.token_count == 0 {
            self.raw_char_len = cand.char_len;
            self.first_starts_with_bang = cand.token.starts_with('!');
        } else {
            self.raw_char_len += 1 + cand.char_len;
        }
        self.token_count += 1;
        self.any_space |= cand.has_space;
    }
}

/// Runs global greedy set-cover over all targets, preferring higher-quality
/// word-aligned tiers first and then maximizing newly covered items per added character.
fn run_global_set_cover(
    targets: &[PackCandidate],
    candidates: &[CandidateToken],
    limit: usize,
) -> PackOutcome {
    let n = targets.len();
    let mut item_token: Vec<Option<String>> = vec![None; n];
    let mut chosen_tokens: Vec<String> = Vec::new();
    let mut tracker = PackLengthTracker::default();
    let mut covered_count = 0usize;
    let mut cur_len = 0usize;

    while covered_count < n {
        let mut best_idx: Option<usize> = None;
        let mut best_new_len = 0usize;
        let mut best_score = (u8::MAX, 0.0f64, false, 0.0f64);

        for (ci, cand) in candidates.iter().enumerate() {
            let mut newly_covered = 0usize;
            let mut newly_value = 0.0f64;
            for &ti in &cand.covers {
                if item_token[ti].is_none() {
                    newly_covered += 1;
                    newly_value += targets[ti].value;
                }
            }
            if newly_covered == 0 {
                continue;
            }
            let Some(next_len) = tracker.try_len_with(cand, limit) else {
                continue;
            };
            let added = next_len.saturating_sub(cur_len).max(1);
            #[allow(clippy::cast_precision_loss)]
            let density = newly_covered as f64 / added as f64;
            let score = (cand.tier, density, !cand.has_space, newly_value);

            let better = best_idx.is_none_or(|bi| {
                best_score
                    .0
                    .cmp(&score.0)
                    .then_with(|| score.1.total_cmp(&best_score.1))
                    .then_with(|| score.2.cmp(&best_score.2))
                    .then_with(|| score.3.total_cmp(&best_score.3))
                    .then_with(|| candidates[bi].char_len.cmp(&cand.char_len))
                    .then_with(|| candidates[bi].token.cmp(&cand.token))
                    .is_gt()
            });
            if better {
                best_idx = Some(ci);
                best_new_len = next_len;
                best_score = score;
            }
        }

        let Some(pick) = best_idx else {
            break;
        };
        let cand = &candidates[pick];
        chosen_tokens.push(cand.token.clone());
        tracker.push(cand);
        cur_len = best_new_len;
        for &ti in &cand.covers {
            if item_token[ti].is_none() {
                item_token[ti] = Some(cand.token.clone());
                covered_count += 1;
            }
        }
    }

    PackOutcome {
        chosen_tokens,
        item_token,
        covered_count,
    }
}

/// Overflow fallback packer: iterates targets in descending value order so the
/// most valuable items are packed before cheaper items when the 250-char budget
/// cannot fit every target.
fn run_value_prioritized_pack(
    targets: &[PackCandidate],
    candidates: &[CandidateToken],
    limit: usize,
) -> PackOutcome {
    let n = targets.len();
    let mut item_token: Vec<Option<String>> = vec![None; n];
    let mut chosen_tokens: Vec<String> = Vec::new();
    let mut tracker = PackLengthTracker::default();
    let mut covered_count = 0usize;
    let mut cur_len = 0usize;

    // Pre-index candidates by target index for fast lookup per target.
    let mut by_target: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (ci, cand) in candidates.iter().enumerate() {
        for &ti in &cand.covers {
            by_target[ti].push(ci);
        }
    }

    for u in 0..n {
        if item_token[u].is_some() {
            continue;
        }
        let mut best_idx: Option<usize> = None;
        let mut best_new_len = 0usize;
        let mut best_score = (u8::MAX, 0.0f64, false, 0.0f64);

        for &ci in &by_target[u] {
            let cand = &candidates[ci];
            let Some(next_len) = tracker.try_len_with(cand, limit) else {
                continue;
            };
            let mut newly_covered = 0usize;
            let mut newly_value = 0.0f64;
            for &ti in &cand.covers {
                if item_token[ti].is_none() {
                    newly_covered += 1;
                    newly_value += targets[ti].value;
                }
            }
            let added = next_len.saturating_sub(cur_len).max(1);
            #[allow(clippy::cast_precision_loss)]
            let density = newly_covered as f64 / added as f64;
            let score = (cand.tier, density, !cand.has_space, newly_value);

            let better = best_idx.is_none_or(|bi| {
                best_score
                    .0
                    .cmp(&score.0)
                    .then_with(|| score.1.total_cmp(&best_score.1))
                    .then_with(|| score.2.cmp(&best_score.2))
                    .then_with(|| score.3.total_cmp(&best_score.3))
                    .then_with(|| candidates[bi].char_len.cmp(&cand.char_len))
                    .then_with(|| candidates[bi].token.cmp(&cand.token))
                    .is_gt()
            });
            if better {
                best_idx = Some(ci);
                best_new_len = next_len;
                best_score = score;
            }
        }

        if let Some(pick) = best_idx {
            let cand = &candidates[pick];
            chosen_tokens.push(cand.token.clone());
            tracker.push(cand);
            cur_len = best_new_len;
            for &ti in &cand.covers {
                if item_token[ti].is_none() {
                    item_token[ti] = Some(cand.token.clone());
                    covered_count += 1;
                }
            }
        }
    }

    PackOutcome {
        chosen_tokens,
        item_token,
        covered_count,
    }
}

fn finalize_pack_result(
    targets: &[PackCandidate],
    chosen_tokens: &[String],
    item_token: &[Option<String>],
    excluded_count: usize,
) -> RegexBuildResult {
    let regex = format_positive_alternation(chosen_tokens);
    let char_count = regex.chars().count();
    let mut matched = Vec::new();
    let mut overflow = Vec::new();
    for (idx, item) in targets.iter().enumerate() {
        if let Some(tok) = &item_token[idx] {
            matched.push(RegexEntry {
                name: item.name.clone(),
                value: Some(item.value),
                token: tok.clone(),
                negated: false,
            });
        } else {
            overflow.push(RegexEntry {
                name: item.name.clone(),
                value: Some(item.value),
                token: String::new(),
                negated: false,
            });
        }
    }
    let overflowed = !overflow.is_empty();
    RegexBuildResult {
        regex,
        char_count,
        matched,
        excluded_count,
        overflow,
        overflowed,
    }
}

fn compose_map_regex(neg_tokens: &[String], pos_clauses: &[String]) -> String {
    let mut parts = Vec::with_capacity(pos_clauses.len() + 1);
    if !neg_tokens.is_empty() {
        parts.push(format_negated_alternation(neg_tokens));
    }
    parts.extend(pos_clauses.iter().cloned());
    parts.join(" ")
}

fn desired_map_roll_clauses(game: Game, filters: MapRollFilters) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if game == Game::Poe2
        && let Some(min) = filters.min_waystone_drop.filter(|&v| v > 0)
    {
        out.push((
            format!("Waystone Drop ≥ {min}%"),
            format!("\"drop c.*\\+{}%\"", min_number_regex(min)),
        ));
    }
    if let Some(min) = filters.min_quantity.filter(|&v| v > 0) {
        out.push((
            format!("Item Quantity ≥ {min}%"),
            format!("\"m q.*\\+{}%\"", min_number_regex(min)),
        ));
    }
    if let Some(min) = filters.min_rarity.filter(|&v| v > 0) {
        out.push((
            format!("Item Rarity ≥ {min}%"),
            format!("\"m r.*\\+{}%\"", min_number_regex(min)),
        ));
    }
    if let Some(min) = filters.min_pack_size.filter(|&v| v > 0) {
        out.push((
            format!("Pack Size ≥ {min}%"),
            format!("\"k s.*\\+{}%\"", min_number_regex(min)),
        ));
    }
    if game == Game::Poe1 {
        if let Some(min) = filters.min_scarabs.filter(|&v| v > 0) {
            out.push((
                format!("More Scarabs ≥ {min}%"),
                format!("\"scarab.*\\+{}%\"", min_number_regex(min)),
            ));
        }
        if let Some(min) = filters.min_currency.filter(|&v| v > 0) {
            out.push((
                format!("More Currency ≥ {min}%"),
                format!("\"curr.*\\+{}%\"", min_number_regex(min)),
            ));
        }
    }
    out
}

fn push_map_neg_rule(
    label: String,
    tok: String,
    seen_neg: &mut HashSet<String>,
    neg_tokens: &mut Vec<String>,
    pos_clauses: &[String],
    matched: &mut Vec<RegexEntry>,
    overflow: &mut Vec<RegexEntry>,
) {
    if !seen_neg.insert(tok.clone()) {
        return;
    }
    let mut trial = neg_tokens.clone();
    trial.push(tok.clone());
    if compose_map_regex(&trial, pos_clauses).chars().count() <= MAX_SEARCH_REGEX_LEN {
        *neg_tokens = trial;
        matched.push(RegexEntry {
            name: label,
            value: None,
            token: tok,
            negated: true,
        });
    } else {
        overflow.push(RegexEntry {
            name: label,
            value: None,
            token: tok,
            negated: true,
        });
    }
}

/// Builds a PoE 1 Map or PoE 2 Waystone rolling search regex combining `!`
/// exclusions synced from [`DangerModConfig`] with optional positive numeric
/// roll filters ([`MapRollFilters`]), strictly bounded to
/// [`MAX_SEARCH_REGEX_LEN`] with overflow reporting.
#[must_use]
pub fn build_map_rolling_regex(
    game: Game,
    danger: &DangerModConfig,
    filters: MapRollFilters,
) -> RegexBuildResult {
    let mut neg_tokens: Vec<String> = Vec::new();
    let mut pos_clauses: Vec<String> = Vec::new();
    let mut seen_neg: HashSet<String> = HashSet::new();
    let mut matched: Vec<RegexEntry> = Vec::new();
    let mut overflow: Vec<RegexEntry> = Vec::new();

    for preset in DangerModPreset::ALL {
        if preset.applies_to(game) && danger.is_enabled(preset) {
            push_map_neg_rule(
                preset.label().to_owned(),
                danger_preset_regex_token(preset, game).to_owned(),
                &mut seen_neg,
                &mut neg_tokens,
                &pos_clauses,
                &mut matched,
                &mut overflow,
            );
        }
    }

    for (label, clause) in desired_map_roll_clauses(game, filters) {
        let mut trial = pos_clauses.clone();
        trial.push(clause.clone());
        if compose_map_regex(&neg_tokens, &trial).chars().count() <= MAX_SEARCH_REGEX_LEN {
            pos_clauses = trial;
            matched.push(RegexEntry {
                name: label,
                value: None,
                token: clause,
                negated: false,
            });
        } else {
            overflow.push(RegexEntry {
                name: label,
                value: None,
                token: clause,
                negated: false,
            });
        }
    }

    for phrase in &danger.custom_phrases {
        let trimmed = phrase.trim();
        if !trimmed.is_empty() {
            push_map_neg_rule(
                trimmed.to_owned(),
                escape_poe_regex_literal(&trimmed.to_lowercase()),
                &mut seen_neg,
                &mut neg_tokens,
                &pos_clauses,
                &mut matched,
                &mut overflow,
            );
        }
    }

    let regex = compose_map_regex(&neg_tokens, &pos_clauses);
    let char_count = regex.chars().count();
    let overflowed = !overflow.is_empty();
    RegexBuildResult {
        regex,
        char_count,
        matched,
        excluded_count: 0,
        overflow,
        overflowed,
    }
}

// PoE 2 Precursor Tablet & Trial of the Sekhemas Relic rolling regex modes

/// How multiple selected positive modifier presets combine in rolling regexes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetMatchMode {
    /// Require every selected positive modifier (`AND`, space-separated clauses).
    #[default]
    All,
    /// Match any selected positive modifier (`OR`, `|` alternation).
    Any,
}

impl PresetMatchMode {
    /// Concise segmented-control label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Any => "Any",
        }
    }
}

/// PoE 2 Precursor Tablet base/mechanic type filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabletTypePreset {
    /// Breach Precursor Tablet.
    Breach,
    /// Delirium Precursor Tablet.
    Delirium,
    /// Ritual Precursor Tablet.
    Ritual,
    /// Expedition Precursor Tablet.
    Expedition,
    /// Overseer Precursor Tablet (Map Bosses).
    Overseer,
    /// Standard Irradiated Precursor Tablet (`Precursor Tablet`).
    Irradiated,
}

impl TabletTypePreset {
    /// All PoE 2 Precursor Tablet base types in canonical display order.
    pub const ALL: [Self; 6] = [
        Self::Breach,
        Self::Delirium,
        Self::Ritual,
        Self::Expedition,
        Self::Overseer,
        Self::Irradiated,
    ];

    /// Concise UI chip label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Breach => "Breach",
            Self::Delirium => "Delirium",
            Self::Ritual => "Ritual",
            Self::Expedition => "Expedition",
            Self::Overseer => "Overseer",
            Self::Irradiated => "Irradiated",
        }
    }

    /// Terse tooltip naming the matched PoE 2 base item name.
    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::Breach => "Breach Precursor Tablet",
            Self::Delirium => "Delirium Precursor Tablet",
            Self::Ritual => "Ritual Precursor Tablet",
            Self::Expedition => "Expedition Precursor Tablet",
            Self::Overseer => "Overseer Precursor Tablet",
            Self::Irradiated => "Precursor Tablet (Irradiated)",
        }
    }

    /// Shortest unambiguous PoE 2 search-box token for this tablet base type.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Breach => "breach p",
            Self::Delirium => "delirium p",
            Self::Ritual => "ritual p",
            Self::Expedition => "expedition p",
            Self::Overseer => "overseer",
            Self::Irradiated => "irradiat",
        }
    }
}

/// Curated PoE 2 Precursor Tablet high-value positive modifier presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabletModPreset {
    /// `increased Quantity of Items found in your Maps`.
    ItemQuantity,
    /// `increased Rarity of Items found in your Maps`.
    ItemRarity,
    /// `increased number of Rare Monsters in your Maps`.
    RareMonsters,
    /// `increased Pack Size in your Maps`.
    PackSize,
    /// `Rare Monsters in your Maps have #% chance to have an additional Modifier`.
    RareModifiers,
    /// `increased Experience gain in your Maps`.
    Experience,
    /// `increased Waystones found in your Maps`.
    WaystoneDrop,
    /// `Maps contain an additional Shrine`.
    AdditionalShrine,
    /// `Maps contain an additional Strongbox`.
    AdditionalStrongbox,
    /// `Maps contain an additional Essence`.
    AdditionalEssence,
    /// `chance to contain an additional Breach`.
    AdditionalBreach,
    /// `increased Quantity of Breach Splinters dropped`.
    BreachSplinters,
    /// `increased Monster density in Breaches`.
    BreachDensity,
    /// `Breaches in your Maps open and close #% slower`.
    SlowerBreach,
    /// `increased Simulacrum Splinter stack size`.
    DeliriumSplinters,
    /// `Delirium ... additional Reward`.
    DeliriumReward,
    /// `Delirium Fog in your Maps dissipates #% slower`.
    DeliriumFog,
    /// `Deferring Favours at Ritual Altars costs #% less Tribute`.
    RitualDeferral,
    /// `Rerolling Favours at Ritual Altars ...` / additional reroll.
    RitualReroll,
    /// `increased Tribute gained from Monsters in Ritual Altars`.
    RitualTribute,
    /// `increased Quantity of Expedition Logbooks dropped`.
    ExpeditionLogbooks,
    /// `increased Quantity of Artifacts dropped by Monsters`.
    ExpeditionArtifacts,
    /// `increased Explosive Placement Range` / `Explosive Radius`.
    ExpeditionExplosive,
    /// `Map Bosses drop ...` / `dropped by Map Bosses`.
    BossDrops,
}

impl TabletModPreset {
    /// All curated PoE 2 Precursor Tablet positive presets in display order.
    pub const ALL: [Self; 24] = [
        Self::ItemQuantity,
        Self::ItemRarity,
        Self::RareMonsters,
        Self::PackSize,
        Self::RareModifiers,
        Self::Experience,
        Self::WaystoneDrop,
        Self::AdditionalShrine,
        Self::AdditionalStrongbox,
        Self::AdditionalEssence,
        Self::AdditionalBreach,
        Self::BreachSplinters,
        Self::BreachDensity,
        Self::SlowerBreach,
        Self::DeliriumSplinters,
        Self::DeliriumReward,
        Self::DeliriumFog,
        Self::RitualDeferral,
        Self::RitualReroll,
        Self::RitualTribute,
        Self::ExpeditionLogbooks,
        Self::ExpeditionArtifacts,
        Self::ExpeditionExplosive,
        Self::BossDrops,
    ];

    /// Concise UI chip label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ItemQuantity => "Item Quant",
            Self::ItemRarity => "Item Rarity",
            Self::RareMonsters => "Rare Mobs",
            Self::PackSize => "Pack Size",
            Self::RareModifiers => "Extra Rare Mod",
            Self::Experience => "Experience",
            Self::WaystoneDrop => "Waystones",
            Self::AdditionalShrine => "+Shrine",
            Self::AdditionalStrongbox => "+Strongbox",
            Self::AdditionalEssence => "+Essence",
            Self::AdditionalBreach => "+Breach",
            Self::BreachSplinters => "Breach Splinters",
            Self::BreachDensity => "Breach Density",
            Self::SlowerBreach => "Slower Breach",
            Self::DeliriumSplinters => "Simulacrum Splinters",
            Self::DeliriumReward => "+Deli Reward",
            Self::DeliriumFog => "Slower Deli Fog",
            Self::RitualDeferral => "Ritual Defer",
            Self::RitualReroll => "Ritual Reroll",
            Self::RitualTribute => "Ritual Tribute",
            Self::ExpeditionLogbooks => "Logbooks",
            Self::ExpeditionArtifacts => "Artifacts",
            Self::ExpeditionExplosive => "Explosive Range",
            Self::BossDrops => "Boss Drops",
        }
    }

    /// Terse tooltip naming the exact PoE 2 modifier line matched.
    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::ItemQuantity => "#% increased Quantity of Items found in your Maps",
            Self::ItemRarity => "#% increased Rarity of Items found in your Maps",
            Self::RareMonsters => "#% increased number of Rare Monsters in your Maps",
            Self::PackSize => "#% increased Pack Size in your Maps",
            Self::RareModifiers => {
                "Rare Monsters in your Maps have #% chance to have an additional Modifier"
            }
            Self::Experience => "#% increased Experience gain in your Maps",
            Self::WaystoneDrop => "#% increased Waystones found in your Maps",
            Self::AdditionalShrine => "Maps contain an additional Shrine",
            Self::AdditionalStrongbox => "Maps contain an additional Strongbox",
            Self::AdditionalEssence => "Maps contain an additional Essence",
            Self::AdditionalBreach => "Maps have #% chance to contain an additional Breach",
            Self::BreachSplinters => "#% increased Quantity of Breach Splinters dropped",
            Self::BreachDensity => "#% increased Monster density in Breaches",
            Self::SlowerBreach => "Breaches in your Maps open and close #% slower",
            Self::DeliriumSplinters => "#% increased Simulacrum Splinter stack size",
            Self::DeliriumReward => "Delirium Encounters generate an additional Reward",
            Self::DeliriumFog => "Delirium Fog in your Maps dissipates #% slower",
            Self::RitualDeferral => "Deferring Favours at Ritual Altars costs #% less Tribute",
            Self::RitualReroll => "Rerolling Favours at Ritual Altars / additional reroll",
            Self::RitualTribute => "#% increased Tribute gained from Monsters in Ritual Altars",
            Self::ExpeditionLogbooks => "#% increased Quantity of Expedition Logbooks dropped",
            Self::ExpeditionArtifacts => "#% increased Quantity of Artifacts dropped by Monsters",
            Self::ExpeditionExplosive => "increased Explosive Placement Range / Radius",
            Self::BossDrops => "Map Bosses drop increased Waystones / Item Rarity",
        }
    }

    /// Shortest unambiguous PoE 2 search-box token for this modifier.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::ItemQuantity => "tity of i",
            Self::ItemRarity => "rity of i",
            Self::RareMonsters => "of rare m",
            Self::PackSize => "pack size",
            Self::RareModifiers => "onal mod",
            Self::Experience => "ience ga",
            Self::WaystoneDrop => "tones fou",
            Self::AdditionalShrine => "onal shr",
            Self::AdditionalStrongbox => "onal str",
            Self::AdditionalEssence => "onal ess",
            Self::AdditionalBreach => "nal brea",
            Self::BreachSplinters => "ch spli",
            Self::BreachDensity => "density",
            Self::SlowerBreach => "and close",
            Self::DeliriumSplinters => "crum spl",
            Self::DeliriumReward => "nal rew",
            Self::DeliriumFog => "ates.*slow",
            Self::RitualDeferral => "deferring",
            Self::RitualReroll => "reroll",
            Self::RitualTribute => "tribute g",
            Self::ExpeditionLogbooks => "logbooks",
            Self::ExpeditionArtifacts => "artifacts",
            Self::ExpeditionExplosive => "explosive",
            Self::BossDrops => "boss.*drop|by map b",
        }
    }

    /// Returns any [`TabletExcludePreset`] variants that directly contradict
    /// requiring this positive modifier.
    #[must_use]
    pub const fn conflicting_excludes(self) -> &'static [TabletExcludePreset] {
        match self {
            Self::Experience => &[TabletExcludePreset::Experience],
            Self::AdditionalStrongbox => &[TabletExcludePreset::Strongbox],
            Self::SlowerBreach => &[TabletExcludePreset::BreachSpeed],
            _ => &[],
        }
    }
}

/// Logical UI display groups covering every [`TabletModPreset`] variant exactly once.
pub const TABLET_MOD_GROUPS: &[(&str, &[TabletModPreset])] = &[
    (
        "Map Juice",
        &[
            TabletModPreset::ItemQuantity,
            TabletModPreset::ItemRarity,
            TabletModPreset::RareMonsters,
            TabletModPreset::PackSize,
            TabletModPreset::RareModifiers,
            TabletModPreset::Experience,
            TabletModPreset::WaystoneDrop,
        ],
    ),
    (
        "Extras",
        &[
            TabletModPreset::AdditionalShrine,
            TabletModPreset::AdditionalStrongbox,
            TabletModPreset::AdditionalEssence,
            TabletModPreset::BossDrops,
        ],
    ),
    (
        "Breach",
        &[
            TabletModPreset::AdditionalBreach,
            TabletModPreset::BreachSplinters,
            TabletModPreset::BreachDensity,
            TabletModPreset::SlowerBreach,
        ],
    ),
    (
        "Delirium",
        &[
            TabletModPreset::DeliriumSplinters,
            TabletModPreset::DeliriumReward,
            TabletModPreset::DeliriumFog,
        ],
    ),
    (
        "Ritual",
        &[
            TabletModPreset::RitualDeferral,
            TabletModPreset::RitualReroll,
            TabletModPreset::RitualTribute,
        ],
    ),
    (
        "Expedition",
        &[
            TabletModPreset::ExpeditionLogbooks,
            TabletModPreset::ExpeditionArtifacts,
            TabletModPreset::ExpeditionExplosive,
        ],
    ),
];

/// Curated PoE 2 Precursor Tablet negative exclusion presets (`!`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabletExcludePreset {
    /// Exclude already-corrupted tablets when rolling.
    Corrupted,
    /// Exclude Magic Chests modifier.
    MagicChests,
    /// Exclude Shrine Duration modifier.
    ShrineDuration,
    /// Exclude Gold found modifier.
    Gold,
    /// Exclude Experience gain modifier.
    Experience,
    /// Exclude Strongbox modifiers.
    Strongbox,
    /// Exclude Breach open/close speed modifier.
    BreachSpeed,
}

impl TabletExcludePreset {
    /// All Precursor Tablet exclusion presets in display order.
    pub const ALL: [Self; 7] = [
        Self::Corrupted,
        Self::MagicChests,
        Self::ShrineDuration,
        Self::Gold,
        Self::Experience,
        Self::Strongbox,
        Self::BreachSpeed,
    ];

    /// Concise UI chip label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Corrupted => "Corrupted",
            Self::MagicChests => "Magic Chests",
            Self::ShrineDuration => "Shrine Duration",
            Self::Gold => "Gold",
            Self::Experience => "Experience",
            Self::Strongbox => "Strongbox",
            Self::BreachSpeed => "Breach Speed",
        }
    }

    /// Terse tooltip naming the excluded modifier text.
    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::Corrupted => "Exclude Corrupted tablets",
            Self::MagicChests => "Exclude Magic Chests modifiers",
            Self::ShrineDuration => "Exclude Shrine Duration modifiers",
            Self::Gold => "Exclude increased Gold found modifiers",
            Self::Experience => "Exclude increased Experience gain modifiers",
            Self::Strongbox => "Exclude Strongbox modifiers",
            Self::BreachSpeed => "Exclude Breach open and close speed modifiers",
        }
    }

    /// Shortest unambiguous exclusion token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Corrupted => "corrupted",
            Self::MagicChests => "magic che",
            Self::ShrineDuration => "shrine du",
            Self::Gold => "gold fou",
            Self::Experience => "ience ga",
            Self::Strongbox => "strongbox",
            Self::BreachSpeed => "open and",
        }
    }

    /// Returns any [`TabletModPreset`] variants that directly contradict
    /// excluding this modifier.
    #[must_use]
    pub const fn conflicting_requires(self) -> &'static [TabletModPreset] {
        match self {
            Self::Experience => &[TabletModPreset::Experience],
            Self::Strongbox => &[TabletModPreset::AdditionalStrongbox],
            Self::BreachSpeed => &[TabletModPreset::SlowerBreach],
            _ => &[],
        }
    }
}

/// Filter inputs for PoE 2 Precursor Tablet rolling & stash-sorting regexes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabletRollFilters {
    /// Optional minimum `N uses remaining`.
    pub min_uses: Option<u32>,
    /// Optional minimum `N% increased Quantity of Items found in your Maps`.
    pub min_quantity: Option<u32>,
    /// Optional minimum `N% increased Rarity of Items found in your Maps`.
    pub min_rarity: Option<u32>,
    /// Optional minimum `N% increased number of Rare Monsters in your Maps`.
    pub min_rare_monsters: Option<u32>,
    /// Optional minimum `N% increased Pack Size in your Maps`.
    pub min_pack_size: Option<u32>,
    /// Optional minimum `N% increased Magic Monsters in your Maps`.
    pub min_magic_monsters: Option<u32>,
    /// Optional tablet base type filter (matches any selected type; empty = all types).
    pub tablet_types: Vec<TabletTypePreset>,
    /// Selected positive modifier presets.
    pub positive_presets: Vec<TabletModPreset>,
    /// Whether `positive_presets` require all (`All`) or any (`Any`) selected modifier.
    pub match_mode: PresetMatchMode,
    /// Selected negative exclusion presets (`!`).
    pub exclude_presets: Vec<TabletExcludePreset>,
    /// User-entered custom negative exclusion phrases (`!`).
    pub custom_excludes: Vec<String>,
}

impl TabletRollFilters {
    /// Returns `true` when no tablet filters, presets, or exclusions are active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.min_uses.unwrap_or(0) == 0
            && self.min_quantity.unwrap_or(0) == 0
            && self.min_rarity.unwrap_or(0) == 0
            && self.min_rare_monsters.unwrap_or(0) == 0
            && self.min_pack_size.unwrap_or(0) == 0
            && self.min_magic_monsters.unwrap_or(0) == 0
            && self.tablet_types.is_empty()
            && self.positive_presets.is_empty()
            && self.exclude_presets.is_empty()
            && self.custom_excludes.iter().all(|s| s.trim().is_empty())
    }
}

/// PoE 2 Trial of the Sekhemas Relic base size/type filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelicBasePreset {
    /// Urn Relic (1x2).
    Urn,
    /// Amphora Relic (1x3).
    Amphora,
    /// Vase Relic (1x4).
    Vase,
    /// Seal Relic (2x1).
    Seal,
    /// Coffer Relic (2x2).
    Coffer,
    /// Tapestry Relic (3x1).
    Tapestry,
    /// Incense Relic (4x1).
    Incense,
}

impl RelicBasePreset {
    /// All non-unique Sekhema Relic base shapes in display order.
    pub const ALL: [Self; 7] = [
        Self::Urn,
        Self::Amphora,
        Self::Vase,
        Self::Seal,
        Self::Coffer,
        Self::Tapestry,
        Self::Incense,
    ];

    /// Concise UI chip label including inventory grid footprint.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Urn => "Urn 1×2",
            Self::Amphora => "Amphora 1×3",
            Self::Vase => "Vase 1×4",
            Self::Seal => "Seal 2×1",
            Self::Coffer => "Coffer 2×2",
            Self::Tapestry => "Tapestry 3×1",
            Self::Incense => "Incense 4×1",
        }
    }

    /// Terse tooltip naming the exact base item type.
    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::Urn => "Urn Relic (1×2)",
            Self::Amphora => "Amphora Relic (1×3)",
            Self::Vase => "Vase Relic (1×4)",
            Self::Seal => "Seal Relic (2×1)",
            Self::Coffer => "Coffer Relic (2×2)",
            Self::Tapestry => "Tapestry Relic (3×1)",
            Self::Incense => "Incense Relic (4×1)",
        }
    }

    /// Shortest unambiguous PoE 2 search-box token for this relic base.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Urn => "urn rel",
            Self::Amphora => "amphora",
            Self::Vase => "vase rel",
            Self::Seal => "seal rel",
            Self::Coffer => "coffer",
            Self::Tapestry => "tapestry",
            Self::Incense => "incense",
        }
    }
}

/// Curated PoE 2 Trial of the Sekhemas Relic high-value positive modifier presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelicModPreset {
    /// `+#% to Honour Resistance`.
    HonourResistance,
    /// `#% increased maximum Honour`.
    MaximumHonour,
    /// `The Merchant has # additional Choice(s)`.
    MerchantChoices,
    /// `Bosses take #% increased Damage`.
    BossesTakeDamage,
    /// `#% increased Quantity of Relics dropped by Monsters`.
    RelicQuantity,
    /// `#% increased Movement Speed`.
    MovementSpeed,
    /// `#% reduced Merchant Prices`.
    MerchantDiscount,
    /// `# additional Room(s) are revealed on the Trial Map`.
    RoomsRevealed,
    /// `Monsters drop #% increased Sacred Water` / `Start with # Sacred Water`.
    SacredWater,
    /// `#% increased Defences`.
    Defences,
    /// `#% reduced Trap Damage taken`.
    TrapDamage,
    /// `#% chance to avoid gaining an Affliction`.
    AvoidAffliction,
    /// `#% increased Honour restored` / `Restore # Honour`.
    HonourRestored,
    /// `additional Key` / `chance to upgrade a Key`.
    Keys,
    /// `Fountains have #% chance to grant double Sacred Water`.
    Fountains,
}

impl RelicModPreset {
    /// All curated Sekhema Relic positive modifier presets in display order.
    pub const ALL: [Self; 15] = [
        Self::HonourResistance,
        Self::MaximumHonour,
        Self::MerchantChoices,
        Self::BossesTakeDamage,
        Self::RelicQuantity,
        Self::MovementSpeed,
        Self::MerchantDiscount,
        Self::RoomsRevealed,
        Self::SacredWater,
        Self::Defences,
        Self::TrapDamage,
        Self::AvoidAffliction,
        Self::HonourRestored,
        Self::Keys,
        Self::Fountains,
    ];

    /// Concise UI chip label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::HonourResistance => "Honour Res",
            Self::MaximumHonour => "Max Honour",
            Self::MerchantChoices => "Merchant Choices",
            Self::BossesTakeDamage => "Boss Damage",
            Self::RelicQuantity => "Relic Qty",
            Self::MovementSpeed => "Move Speed",
            Self::MerchantDiscount => "Merchant Discount",
            Self::RoomsRevealed => "Rooms Revealed",
            Self::SacredWater => "Sacred Water",
            Self::Defences => "Defences",
            Self::TrapDamage => "Trap Damage",
            Self::AvoidAffliction => "Avoid Affliction",
            Self::HonourRestored => "Honour Restored",
            Self::Keys => "Keys",
            Self::Fountains => "Fountains",
        }
    }

    /// Terse tooltip naming the exact PoE 2 relic modifier line matched.
    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::HonourResistance => "+#% to Honour Resistance",
            Self::MaximumHonour => "#% increased maximum Honour",
            Self::MerchantChoices => "The Merchant has # additional Choice(s)",
            Self::BossesTakeDamage => "Bosses take #% increased Damage",
            Self::RelicQuantity => "#% increased Quantity of Relics dropped by Monsters",
            Self::MovementSpeed => "#% increased Movement Speed",
            Self::MerchantDiscount => "#% reduced Merchant Prices",
            Self::RoomsRevealed => "# additional Room(s) are revealed on the Trial Map",
            Self::SacredWater => "Sacred Water gained / starting Sacred Water",
            Self::Defences => "#% increased Defences",
            Self::TrapDamage => "#% reduced Trap Damage taken",
            Self::AvoidAffliction => "#% chance to avoid gaining an Affliction",
            Self::HonourRestored => "#% increased Honour restored",
            Self::Keys => "Key drop / upgrade chance",
            Self::Fountains => "Fountains have #% chance to grant double Sacred Water",
        }
    }

    /// Shortest unambiguous PoE 2 search-box token for this relic modifier.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::HonourResistance => "honour resi",
            Self::MaximumHonour => "mum hon",
            Self::MerchantChoices => "has.*choice",
            Self::BossesTakeDamage => "bosses take",
            Self::RelicQuantity => "of relics",
            Self::MovementSpeed => "ment spe",
            Self::MerchantDiscount => "hant pri",
            Self::RoomsRevealed => "revealed",
            Self::SacredWater => "ed sacred|with.*sacred",
            Self::Defences => "ed defen",
            Self::TrapDamage => "trap dam",
            Self::AvoidAffliction => "avoid ga",
            Self::HonourRestored => "honour rest",
            Self::Keys => "a key|nal.*key",
            Self::Fountains => "fountains",
        }
    }

    /// Returns any [`RelicExcludePreset`] variants that directly contradict
    /// requiring this positive modifier.
    #[must_use]
    pub const fn conflicting_excludes(self) -> &'static [RelicExcludePreset] {
        match self {
            Self::TrapDamage => &[RelicExcludePreset::TrapDamage],
            Self::Fountains => &[RelicExcludePreset::Fountains],
            Self::SacredWater => &[RelicExcludePreset::SacredWater],
            Self::Keys => &[RelicExcludePreset::KeyUpgrade],
            _ => &[],
        }
    }
}

/// Logical UI display groups covering every [`RelicModPreset`] variant exactly once.
pub const RELIC_MOD_GROUPS: &[(&str, &[RelicModPreset])] = &[
    (
        "Survival & Honour",
        &[
            RelicModPreset::HonourResistance,
            RelicModPreset::MaximumHonour,
            RelicModPreset::Defences,
            RelicModPreset::HonourRestored,
            RelicModPreset::TrapDamage,
            RelicModPreset::AvoidAffliction,
        ],
    ),
    (
        "Boss & Rewards",
        &[
            RelicModPreset::BossesTakeDamage,
            RelicModPreset::RelicQuantity,
            RelicModPreset::MovementSpeed,
            RelicModPreset::Keys,
        ],
    ),
    (
        "Merchant & Trial",
        &[
            RelicModPreset::MerchantChoices,
            RelicModPreset::MerchantDiscount,
            RelicModPreset::RoomsRevealed,
            RelicModPreset::SacredWater,
            RelicModPreset::Fountains,
        ],
    ),
];

/// Curated PoE 2 Sekhema Relic negative exclusion presets (`!`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelicExcludePreset {
    /// Exclude already-corrupted relics when rolling.
    Corrupted,
    /// Exclude Unique Relics when sorting normal/magic relics.
    UniqueRarity,
    /// Exclude Trap Damage modifiers.
    TrapDamage,
    /// Exclude Dodge Roll distance modifiers.
    DodgeRoll,
    /// Exclude Fountains modifiers.
    Fountains,
    /// Exclude Sacred Water modifiers.
    SacredWater,
    /// Exclude Key upgrade modifiers.
    KeyUpgrade,
}

impl RelicExcludePreset {
    /// All Sekhema Relic exclusion presets in display order.
    pub const ALL: [Self; 7] = [
        Self::Corrupted,
        Self::UniqueRarity,
        Self::TrapDamage,
        Self::DodgeRoll,
        Self::Fountains,
        Self::SacredWater,
        Self::KeyUpgrade,
    ];

    /// Concise UI chip label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Corrupted => "Corrupted",
            Self::UniqueRarity => "Unique",
            Self::TrapDamage => "Trap Damage",
            Self::DodgeRoll => "Dodge Roll",
            Self::Fountains => "Fountains",
            Self::SacredWater => "Sacred Water",
            Self::KeyUpgrade => "Key Upgrade",
        }
    }

    /// Terse tooltip naming the excluded modifier text.
    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::Corrupted => "Exclude Corrupted relics",
            Self::UniqueRarity => "Exclude Unique relics",
            Self::TrapDamage => "Exclude Trap Damage modifiers",
            Self::DodgeRoll => "Exclude Dodge Roll distance modifiers",
            Self::Fountains => "Exclude Fountains modifiers",
            Self::SacredWater => "Exclude Sacred Water modifiers",
            Self::KeyUpgrade => "Exclude Key upgrade modifiers",
        }
    }

    /// Shortest unambiguous exclusion token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Corrupted => "corrupted",
            Self::UniqueRarity => "rarity: uni",
            Self::TrapDamage => "trap dam",
            Self::DodgeRoll => "dodge ro",
            Self::Fountains => "fountains",
            Self::SacredWater => "ed sacred|with.*sacred",
            Self::KeyUpgrade => "upgrade a",
        }
    }

    /// Returns any [`RelicModPreset`] variants that directly contradict
    /// excluding this modifier.
    #[must_use]
    pub const fn conflicting_requires(self) -> &'static [RelicModPreset] {
        match self {
            Self::TrapDamage => &[RelicModPreset::TrapDamage],
            Self::Fountains => &[RelicModPreset::Fountains],
            Self::SacredWater => &[RelicModPreset::SacredWater],
            Self::KeyUpgrade => &[RelicModPreset::Keys],
            _ => &[],
        }
    }
}

/// Filter inputs for PoE 2 Trial of the Sekhemas Relic rolling & stash-sorting regexes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelicRollFilters {
    /// Optional minimum `+#% to Honour Resistance`.
    pub min_honour_res: Option<u32>,
    /// Optional minimum `#% increased maximum Honour`.
    pub min_max_honour: Option<u32>,
    /// Optional minimum `Bosses take #% increased Damage`.
    pub min_boss_damage: Option<u32>,
    /// Optional minimum `#% increased Quantity of Relics dropped by Monsters`.
    pub min_relic_quantity: Option<u32>,
    /// Optional minimum `The Merchant has # additional Choice(s)`.
    pub min_merchant_choices: Option<u32>,
    /// Optional minimum `#% increased Movement Speed`.
    pub min_movement_speed: Option<u32>,
    /// Optional relic base shape filter (matches any selected base; empty = all bases).
    pub relic_bases: Vec<RelicBasePreset>,
    /// Selected positive modifier presets.
    pub positive_presets: Vec<RelicModPreset>,
    /// Whether `positive_presets` require all (`All`) or any (`Any`) selected modifier.
    pub match_mode: PresetMatchMode,
    /// Selected negative exclusion presets (`!`).
    pub exclude_presets: Vec<RelicExcludePreset>,
    /// User-entered custom negative exclusion phrases (`!`).
    pub custom_excludes: Vec<String>,
}

impl RelicRollFilters {
    /// Returns `true` when no relic filters, presets, or exclusions are active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.min_honour_res.unwrap_or(0) == 0
            && self.min_max_honour.unwrap_or(0) == 0
            && self.min_boss_damage.unwrap_or(0) == 0
            && self.min_relic_quantity.unwrap_or(0) == 0
            && self.min_merchant_choices.unwrap_or(0) == 0
            && self.min_movement_speed.unwrap_or(0) == 0
            && self.relic_bases.is_empty()
            && self.positive_presets.is_empty()
            && self.exclude_presets.is_empty()
            && self.custom_excludes.iter().all(|s| s.trim().is_empty())
    }
}

fn compose_structured_regex(
    neg_tokens: &[String],
    base_tokens: &[String],
    pos_clauses: &[String],
    any_pos_tokens: &[String],
) -> String {
    let mut parts = Vec::with_capacity(pos_clauses.len() + 3);
    if !neg_tokens.is_empty() {
        parts.push(format_negated_alternation(neg_tokens));
    }
    if !base_tokens.is_empty() {
        parts.push(format_positive_alternation(base_tokens));
    }
    parts.extend(pos_clauses.iter().cloned());
    if !any_pos_tokens.is_empty() {
        parts.push(format_positive_alternation(any_pos_tokens));
    }
    parts.join(" ")
}

#[derive(Default)]
struct StructuredPackState {
    neg_tokens: Vec<String>,
    base_tokens: Vec<String>,
    pos_clauses: Vec<String>,
    any_pos_tokens: Vec<String>,
    seen_neg: HashSet<String>,
    seen_base: HashSet<String>,
    seen_pos: HashSet<String>,
    matched: Vec<RegexEntry>,
    overflow: Vec<RegexEntry>,
}

impl StructuredPackState {
    fn push_neg(&mut self, label: String, tok: String) {
        if !self.seen_neg.insert(tok.clone()) {
            return;
        }
        let mut trial = self.neg_tokens.clone();
        trial.push(tok.clone());
        let candidate = compose_structured_regex(
            &trial,
            &self.base_tokens,
            &self.pos_clauses,
            &self.any_pos_tokens,
        );
        if candidate.chars().count() <= MAX_SEARCH_REGEX_LEN {
            self.neg_tokens = trial;
            self.matched.push(RegexEntry {
                name: label,
                value: None,
                token: tok,
                negated: true,
            });
        } else {
            self.overflow.push(RegexEntry {
                name: label,
                value: None,
                token: tok,
                negated: true,
            });
        }
    }

    fn push_base(&mut self, label: String, tok: String) {
        if !self.seen_base.insert(tok.clone()) {
            return;
        }
        let mut trial = self.base_tokens.clone();
        trial.push(tok.clone());
        let candidate = compose_structured_regex(
            &self.neg_tokens,
            &trial,
            &self.pos_clauses,
            &self.any_pos_tokens,
        );
        if candidate.chars().count() <= MAX_SEARCH_REGEX_LEN {
            self.base_tokens = trial;
            self.matched.push(RegexEntry {
                name: label,
                value: None,
                token: tok,
                negated: false,
            });
        } else {
            self.overflow.push(RegexEntry {
                name: label,
                value: None,
                token: tok,
                negated: false,
            });
        }
    }

    fn push_required_clause(&mut self, label: String, raw_token: String) {
        if !self.seen_pos.insert(raw_token.clone()) {
            return;
        }
        let formatted = format_positive_alternation(std::slice::from_ref(&raw_token));
        let mut trial = self.pos_clauses.clone();
        trial.push(formatted);
        let candidate = compose_structured_regex(
            &self.neg_tokens,
            &self.base_tokens,
            &trial,
            &self.any_pos_tokens,
        );
        if candidate.chars().count() <= MAX_SEARCH_REGEX_LEN {
            self.pos_clauses = trial;
            self.matched.push(RegexEntry {
                name: label,
                value: None,
                token: raw_token,
                negated: false,
            });
        } else {
            self.overflow.push(RegexEntry {
                name: label,
                value: None,
                token: raw_token,
                negated: false,
            });
        }
    }

    fn push_any_positive(&mut self, label: String, raw_token: String) {
        if !self.seen_pos.insert(raw_token.clone()) {
            return;
        }
        let mut trial = self.any_pos_tokens.clone();
        trial.push(raw_token.clone());
        let candidate = compose_structured_regex(
            &self.neg_tokens,
            &self.base_tokens,
            &self.pos_clauses,
            &trial,
        );
        if candidate.chars().count() <= MAX_SEARCH_REGEX_LEN {
            self.any_pos_tokens = trial;
            self.matched.push(RegexEntry {
                name: label,
                value: None,
                token: raw_token,
                negated: false,
            });
        } else {
            self.overflow.push(RegexEntry {
                name: label,
                value: None,
                token: raw_token,
                negated: false,
            });
        }
    }

    fn finish(self) -> RegexBuildResult {
        let regex = compose_structured_regex(
            &self.neg_tokens,
            &self.base_tokens,
            &self.pos_clauses,
            &self.any_pos_tokens,
        );
        let char_count = regex.chars().count();
        let overflowed = !self.overflow.is_empty();
        RegexBuildResult {
            regex,
            char_count,
            matched: self.matched,
            excluded_count: 0,
            overflow: self.overflow,
            overflowed,
        }
    }
}

/// Builds a PoE 2 Precursor Tablet rolling and stash-sorting search regex
/// strictly bounded to [`MAX_SEARCH_REGEX_LEN`] with overflow diagnostics.
#[must_use]
pub fn build_tablet_rolling_regex(filters: &TabletRollFilters) -> RegexBuildResult {
    let mut state = StructuredPackState::default();

    for preset in TabletExcludePreset::ALL {
        if filters.exclude_presets.contains(&preset) {
            state.push_neg(preset.label().to_owned(), preset.token().to_owned());
        }
    }

    for kind in TabletTypePreset::ALL {
        if filters.tablet_types.contains(&kind) {
            state.push_base(kind.tooltip().to_owned(), kind.token().to_owned());
        }
    }

    if let Some(min) = filters.min_uses.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Uses ≥ {min}"),
            format!("^{} use", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_quantity.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Item Quantity ≥ {min}%"),
            format!("^{}%.*tity of i", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_rarity.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Item Rarity ≥ {min}%"),
            format!("^{}%.*rity of i", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_rare_monsters.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Rare Monsters ≥ {min}%"),
            format!("^{}%.*of rare m", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_pack_size.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Pack Size ≥ {min}%"),
            format!("^{}%.*pack size", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_magic_monsters.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Magic Monsters ≥ {min}%"),
            format!("^{}%.*magic m", min_number_regex(min)),
        );
    }

    for preset in TabletModPreset::ALL {
        if filters.positive_presets.contains(&preset)
            && !preset
                .conflicting_excludes()
                .iter()
                .any(|ex| filters.exclude_presets.contains(ex))
        {
            let label = preset.label().to_owned();
            let token = preset.token().to_owned();
            match filters.match_mode {
                PresetMatchMode::All => state.push_required_clause(label, token),
                PresetMatchMode::Any => state.push_any_positive(label, token),
            }
        }
    }

    for phrase in &filters.custom_excludes {
        let trimmed = phrase.trim();
        if !trimmed.is_empty() {
            state.push_neg(
                trimmed.to_owned(),
                escape_poe_regex_literal(&trimmed.to_lowercase()),
            );
        }
    }

    state.finish()
}

/// Builds a PoE 2 Trial of the Sekhemas Relic rolling and stash-sorting search
/// regex strictly bounded to [`MAX_SEARCH_REGEX_LEN`] with overflow diagnostics.
#[must_use]
pub fn build_relic_rolling_regex(filters: &RelicRollFilters) -> RegexBuildResult {
    let mut state = StructuredPackState::default();

    for preset in RelicExcludePreset::ALL {
        if filters.exclude_presets.contains(&preset) {
            state.push_neg(preset.label().to_owned(), preset.token().to_owned());
        }
    }

    for base in RelicBasePreset::ALL {
        if filters.relic_bases.contains(&base) {
            state.push_base(base.tooltip().to_owned(), base.token().to_owned());
        }
    }

    if let Some(min) = filters.min_honour_res.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Honour Resistance ≥ {min}%"),
            format!(r"\+{}% to honour resi", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_max_honour.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Maximum Honour ≥ {min}%"),
            format!("^{}%.*mum hon", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_boss_damage.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Boss Damage ≥ {min}%"),
            format!("bosses take {}%", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_relic_quantity.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Relic Quantity ≥ {min}%"),
            format!("^{}%.*of relics", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_merchant_choices.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Merchant Choices ≥ {min}"),
            format!("merchant has {} add", min_number_regex(min)),
        );
    }
    if let Some(min) = filters.min_movement_speed.filter(|&v| v > 0) {
        state.push_required_clause(
            format!("Movement Speed ≥ {min}%"),
            format!("^{}%.*ment spe", min_number_regex(min)),
        );
    }

    for preset in RelicModPreset::ALL {
        if filters.positive_presets.contains(&preset)
            && !preset
                .conflicting_excludes()
                .iter()
                .any(|ex| filters.exclude_presets.contains(ex))
        {
            let label = preset.label().to_owned();
            let token = preset.token().to_owned();
            match filters.match_mode {
                PresetMatchMode::All => state.push_required_clause(label, token),
                PresetMatchMode::Any => state.push_any_positive(label, token),
            }
        }
    }

    for phrase in &filters.custom_excludes {
        let trimmed = phrase.trim();
        if !trimmed.is_empty() {
            state.push_neg(
                trimmed.to_owned(),
                escape_poe_regex_literal(&trimmed.to_lowercase()),
            );
        }
    }

    state.finish()
}

// Zero-dependency PoE search-box regex evaluator

/// Evaluates whether `text` (an item name or full multi-line PoE clipboard
/// tooltip) matches `search_regex` under PoE 1 & 2 search-box semantics:
///
/// - Space-separated clauses are combined with logical AND
/// - `"..."` quotes keep spaces inside a single clause
/// - Leading `!` negates a clause (`!"..."` or `!word`)
/// - Matching is case-insensitive and supports `|`, `.`, `\d`, `\w`, `\s`,
///   `[...]`, `(...)`, `*`, `+`, `?`, `{n,m}`, `^`, `$`, and `\` escapes.
#[cfg(test)]
#[must_use]
fn matches_poe_search_regex(search_regex: &str, text: &str) -> bool {
    let clauses = parse_search_clauses(search_regex);
    if clauses.is_empty() {
        return true;
    }
    let lower_text = text.to_lowercase();
    for (negated, pattern) in clauses {
        let hit = regex_pattern_matches(&pattern, &lower_text);
        if negated && hit {
            return false;
        }
        if !negated && !hit {
            return false;
        }
    }
    true
}

#[cfg(test)]
fn parse_search_clauses(raw: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut chars = raw.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        let mut negated = false;
        if ch == '!' {
            negated = true;
            chars.next();
        }
        let mut pat = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                pat.push(c);
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                pat.push(c);
                chars.next();
            }
        }
        if !pat.is_empty() {
            out.push((negated, pat));
        }
    }
    out
}

#[derive(Debug, Clone)]
enum Expr {
    Alt(Vec<Self>),
    Seq(Vec<Self>),
    Repeat {
        inner: Box<Self>,
        min: usize,
        max: Option<usize>,
    },
    Atom(Atom),
}

#[derive(Debug, Clone)]
enum Atom {
    Literal(char),
    Any,
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
    LineStart,
    LineEnd,
}

/// Evaluates a single PoE regex clause against `lower_text` line-by-line
/// (supporting `^`/`$` anchors per line, alternations, classes, quantifiers,
/// and `\d`/`\D`/`\w`/`\W`/`\s`/`\S` shorthands with case-insensitive literals).
fn regex_pattern_matches(pattern: &str, lower_text: &str) -> bool {
    let pat_chars: Vec<char> = pattern.chars().collect();
    let mut pos = 0usize;
    let ast = parse_alt(&pat_chars, &mut pos);

    // Match line-by-line (PoE matches tooltip lines and supports ^ / $ per line).
    for line in lower_text.lines() {
        let line_chars: Vec<char> = line.chars().collect();
        for start in 0..=line_chars.len() {
            if eval_expr(&ast, &line_chars, start).is_some() {
                return true;
            }
        }
    }
    // Handle empty text case cleanly.
    if lower_text.is_empty() {
        return eval_expr(&ast, &[], 0).is_some();
    }
    false
}

fn parse_alt(chars: &[char], pos: &mut usize) -> Expr {
    let mut branches = vec![parse_seq(chars, pos)];
    while *pos < chars.len() && chars[*pos] == '|' {
        *pos += 1;
        branches.push(parse_seq(chars, pos));
    }
    if branches.len() == 1 {
        branches.into_iter().next().unwrap_or(Expr::Seq(Vec::new()))
    } else {
        Expr::Alt(branches)
    }
}

fn parse_seq(chars: &[char], pos: &mut usize) -> Expr {
    let mut items = Vec::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == '|' || ch == ')' {
            break;
        }
        let atom_expr = parse_atom(chars, pos);
        let quantified = parse_quantifier(chars, pos, atom_expr);
        items.push(quantified);
    }
    if items.len() == 1 {
        items.into_iter().next().unwrap_or(Expr::Seq(Vec::new()))
    } else {
        Expr::Seq(items)
    }
}

fn parse_atom(chars: &[char], pos: &mut usize) -> Expr {
    let ch = chars[*pos];
    *pos += 1;
    match ch {
        '.' => Expr::Atom(Atom::Any),
        '^' => Expr::Atom(Atom::LineStart),
        '$' => Expr::Atom(Atom::LineEnd),
        '\\' => {
            if *pos < chars.len() {
                let esc = chars[*pos];
                *pos += 1;
                match esc {
                    'd' => Expr::Atom(Atom::Digit),
                    'D' => Expr::Atom(Atom::NonDigit),
                    'w' => Expr::Atom(Atom::Word),
                    'W' => Expr::Atom(Atom::NonWord),
                    's' => Expr::Atom(Atom::Space),
                    'S' => Expr::Atom(Atom::NonSpace),
                    other => Expr::Atom(Atom::Literal(lower_char(other))),
                }
            } else {
                Expr::Atom(Atom::Literal('\\'))
            }
        }
        '[' => parse_char_class(chars, pos),
        '(' => {
            // Support non-capturing `(?:...)` as well as standard `(...)`.
            if *pos + 1 < chars.len() && chars[*pos] == '?' && chars[*pos + 1] == ':' {
                *pos += 2;
            }
            let inner = parse_alt(chars, pos);
            if *pos < chars.len() && chars[*pos] == ')' {
                *pos += 1;
            }
            inner
        }
        other => Expr::Atom(Atom::Literal(lower_char(other))),
    }
}

fn lower_char(ch: char) -> char {
    ch.to_lowercase().next().unwrap_or(ch)
}

fn parse_char_class(chars: &[char], pos: &mut usize) -> Expr {
    let negated = if *pos < chars.len() && chars[*pos] == '^' {
        *pos += 1;
        true
    } else {
        false
    };
    let mut ranges = Vec::new();
    while *pos < chars.len() && chars[*pos] != ']' {
        let start_ch = if chars[*pos] == '\\' && *pos + 1 < chars.len() {
            *pos += 1;
            let c = chars[*pos];
            *pos += 1;
            lower_char(c)
        } else {
            let c = chars[*pos];
            *pos += 1;
            lower_char(c)
        };
        if *pos + 1 < chars.len() && chars[*pos] == '-' && chars[*pos + 1] != ']' {
            *pos += 1;
            let end_ch = if chars[*pos] == '\\' && *pos + 1 < chars.len() {
                *pos += 1;
                let c = chars[*pos];
                *pos += 1;
                lower_char(c)
            } else {
                let c = chars[*pos];
                *pos += 1;
                lower_char(c)
            };
            ranges.push((start_ch, end_ch));
        } else {
            ranges.push((start_ch, start_ch));
        }
    }
    if *pos < chars.len() && chars[*pos] == ']' {
        *pos += 1;
    }
    Expr::Atom(Atom::Class { negated, ranges })
}

fn parse_quantifier(chars: &[char], pos: &mut usize, inner: Expr) -> Expr {
    if *pos >= chars.len() {
        return inner;
    }
    match chars[*pos] {
        '*' => {
            *pos += 1;
            Expr::Repeat {
                inner: Box::new(inner),
                min: 0,
                max: None,
            }
        }
        '+' => {
            *pos += 1;
            Expr::Repeat {
                inner: Box::new(inner),
                min: 1,
                max: None,
            }
        }
        '?' => {
            *pos += 1;
            Expr::Repeat {
                inner: Box::new(inner),
                min: 0,
                max: Some(1),
            }
        }
        '{' => {
            let save = *pos;
            *pos += 1;
            if let Some((min, max)) = parse_brace_bounds(chars, pos) {
                Expr::Repeat {
                    inner: Box::new(inner),
                    min,
                    max,
                }
            } else {
                *pos = save;
                inner
            }
        }
        _ => inner,
    }
}

fn parse_brace_bounds(chars: &[char], pos: &mut usize) -> Option<(usize, Option<usize>)> {
    let min = parse_usize_digits(chars, pos)?;
    if *pos < chars.len() && chars[*pos] == '}' {
        *pos += 1;
        return Some((min, Some(min)));
    }
    if *pos < chars.len() && chars[*pos] == ',' {
        *pos += 1;
        if *pos < chars.len() && chars[*pos] == '}' {
            *pos += 1;
            return Some((min, None));
        }
        let max = parse_usize_digits(chars, pos)?;
        if *pos < chars.len() && chars[*pos] == '}' {
            *pos += 1;
            return Some((min, Some(max)));
        }
    }
    None
}

fn parse_usize_digits(chars: &[char], pos: &mut usize) -> Option<usize> {
    let start = *pos;
    let mut val = 0usize;
    while *pos < chars.len() && chars[*pos].is_ascii_digit() {
        val = val
            .checked_mul(10)?
            .checked_add((chars[*pos] as u8 - b'0') as usize)?;
        *pos += 1;
    }
    (*pos > start).then_some(val)
}

fn eval_expr(expr: &Expr, text: &[char], pos: usize) -> Option<usize> {
    eval_all(expr, text, pos).into_iter().next()
}

/// Breadth-first NFA evaluator returning all reachable end character positions
/// for `expr` starting at `pos` in `text`, deduplicating frontier states to
/// prevent exponential backtracking on nested quantifiers.
fn eval_all(expr: &Expr, text: &[char], pos: usize) -> Vec<usize> {
    match expr {
        Expr::Alt(branches) => {
            let mut out = Vec::new();
            for b in branches {
                for end in eval_all(b, text, pos) {
                    if !out.contains(&end) {
                        out.push(end);
                    }
                }
            }
            out
        }
        Expr::Seq(items) => {
            let mut positions = vec![pos];
            for item in items {
                let mut next = Vec::new();
                for p in positions {
                    for end in eval_all(item, text, p) {
                        if !next.contains(&end) {
                            next.push(end);
                        }
                    }
                }
                positions = next;
                if positions.is_empty() {
                    break;
                }
            }
            positions
        }
        Expr::Repeat { inner, min, max } => {
            let mut results = Vec::new();
            let mut frontier = vec![pos];
            let mut count = 0usize;
            if *min == 0 {
                results.push(pos);
            }
            while max.is_none_or(|m| count < m) && !frontier.is_empty() {
                count += 1;
                let mut next = Vec::new();
                for p in frontier {
                    for end in eval_all(inner, text, p) {
                        if end > p && !next.contains(&end) {
                            next.push(end);
                        }
                    }
                }
                if count >= *min {
                    for &end in &next {
                        if !results.contains(&end) {
                            results.push(end);
                        }
                    }
                }
                frontier = next;
            }
            results
        }
        Expr::Atom(atom) => match atom {
            Atom::LineStart => (pos == 0).then_some(pos).into_iter().collect(),
            Atom::LineEnd => (pos == text.len()).then_some(pos).into_iter().collect(),
            _ => {
                if pos >= text.len() {
                    return Vec::new();
                }
                let ch = text[pos];
                let ok = match atom {
                    Atom::Literal(expected) => ch == *expected,
                    Atom::Any => ch != '\n',
                    Atom::Digit => ch.is_ascii_digit(),
                    Atom::NonDigit => !ch.is_ascii_digit(),
                    Atom::Word => ch.is_ascii_alphanumeric() || ch == '_',
                    Atom::NonWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
                    Atom::Space => ch.is_whitespace(),
                    Atom::NonSpace => !ch.is_whitespace(),
                    Atom::Class { negated, ranges } => {
                        let in_set = ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi);
                        if *negated { !in_set } else { in_set }
                    }
                    Atom::LineStart | Atom::LineEnd => false,
                };
                if ok { vec![pos + 1] } else { Vec::new() }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(
        name: &str,
        category: &str,
        base_type: Option<&str>,
        base_value: f64,
        divine_value: Option<f64>,
    ) -> PriceIndexEntry {
        PriceIndexEntry {
            lookup_key: format!("item:{}", normalize_lookup_name(name)),
            display_name: name.to_owned(),
            base_type: base_type.map(str::to_owned),
            variant: None,
            category: category.to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(base_value),
            divine_value,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(25),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }
    }

    #[test]
    fn hard_250_char_limit_and_value_priority_overflow_handling() {
        // 80 distinct valuable items whose shortest safe discriminating token is
        // uniquely 5 chars each (since both its prefix without `x` and suffix
        // without its leading char appear in the excluded universe) cannot all
        // fit in 250 characters (80 * 6 - 1 = 479 > 250).
        let mut included = Vec::new();
        let mut excluded = Vec::new();
        for i in 0..80u32 {
            let c1 = char::from(b'a' + ((i / 26) % 26) as u8);
            let c2 = char::from(b'a' + (i % 26) as u8);
            let tag = format!("{c1}{c2}{:02}", i % 100);
            included.push(PackCandidate {
                name: format!("Relic {tag}x"),
                base_type: None,
                value: f64::from(1000 - i),
            });
            excluded.push(PackCandidate {
                name: format!("Relic {tag}y"),
                base_type: None,
                value: 1.0,
            });
            excluded.push(PackCandidate {
                name: format!("Other {c2}{:02}x", i % 100),
                base_type: None,
                value: 1.0,
            });
        }

        let res = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
        assert!(res.char_count <= MAX_SEARCH_REGEX_LEN);
        assert_eq!(res.regex.chars().count(), res.char_count);
        assert!(res.overflowed);
        assert_ne!(res.overflow.len(), 0);
        assert_ne!(res.matched.len(), 0);
        assert_eq!(res.matched.len() + res.overflow.len(), included.len());
        assert_eq!(res.excluded_count, excluded.len());

        // Highest-value item MUST be packed first, never displaced by low-value items.
        assert_eq!(res.matched[0].name, "Relic aa00x");

        // Every matched item matches the generated regex; zero excluded items falsely match.
        for m in &res.matched {
            assert!(
                matches_poe_search_regex(&res.regex, &m.name),
                "matched item `{}` failed regex `{}`",
                m.name,
                res.regex
            );
        }
        for ex in &excluded {
            assert!(
                !matches_poe_search_regex(&res.regex, &ex.name),
                "excluded item `{}` falsely matched regex `{}`",
                ex.name,
                res.regex
            );
        }
    }

    #[test]
    fn greedy_set_cover_collapses_shared_safe_substrings() {
        let included = vec![
            PackCandidate {
                name: "Vivid Vulture".to_owned(),
                base_type: None,
                value: 200.0,
            },
            PackCandidate {
                name: "Vivid Watcher".to_owned(),
                base_type: None,
                value: 150.0,
            },
            PackCandidate {
                name: "Vivid Abberarach".to_owned(),
                base_type: None,
                value: 80.0,
            },
        ];
        let excluded = vec![PackCandidate {
            name: "Wild Bristle Matron".to_owned(),
            base_type: None,
            value: 5.0,
        }];
        let res = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
        assert!(!res.overflowed);
        assert_eq!(res.matched.len(), 3);
        // All three Vivid beasts collapse into a single short safe substring (<= 5 chars).
        assert!(
            res.char_count <= 5,
            "expected set-cover collapse into single token, got `{}` ({} chars)",
            res.regex,
            res.char_count
        );
        for item in &included {
            assert!(matches_poe_search_regex(&res.regex, &item.name));
        }
        assert!(!matches_poe_search_regex(&res.regex, "Wild Bristle Matron"));
    }

    #[test]
    fn zero_false_positives_including_shared_base_types_and_superstring_names() {
        let included = vec![
            PackCandidate {
                name: "Headhunter".to_owned(),
                base_type: Some("Leather Belt".to_owned()),
                value: 8000.0,
            },
            PackCandidate {
                name: "The Fool".to_owned(),
                base_type: None,
                value: 50.0,
            },
            PackCandidate {
                name: "Black Mórrigan".to_owned(),
                base_type: None,
                value: 250.0,
            },
        ];
        let excluded = vec![
            PackCandidate {
                name: "Wurm's Molt".to_owned(),
                base_type: Some("Leather Belt".to_owned()),
                value: 1.0,
            },
            PackCandidate {
                name: "The Fool's Gold".to_owned(),
                base_type: None,
                value: 1.0,
            },
            PackCandidate {
                name: "Black Scythe".to_owned(),
                base_type: None,
                value: 2.0,
            },
        ];

        let res = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
        assert!(!res.overflowed);
        assert_eq!(res.matched.len(), 3);
        assert!(res.char_count <= MAX_SEARCH_REGEX_LEN);

        // Included names match.
        for item in &included {
            assert!(
                matches_poe_search_regex(&res.regex, &item.name),
                "missing match for `{}` in `{}`",
                item.name,
                res.regex
            );
        }
        // Excluded names & base types (simulated as multi-line tooltips) do NOT match.
        for ex in &excluded {
            let tooltip = ex
                .base_type
                .as_deref()
                .map_or_else(|| ex.name.clone(), |bt| format!("{}\n{bt}", ex.name));
            assert!(
                !matches_poe_search_regex(&res.regex, &tooltip),
                "false positive on excluded `{tooltip}` with `{}`",
                res.regex
            );
        }
    }

    #[test]
    fn special_characters_escaped_and_quotes_sanitized() {
        let escaped = escape_poe_regex_literal(r#"Waystone (Tier 15) +10% [a|b] "quoted" $foo^"#);
        assert!(!escaped.contains('"'));
        assert!(escaped.contains(r"\(Tier 15\)"));
        assert!(escaped.contains(r"\+10%"));
        assert!(escaped.contains(r"\[a\|b\]"));
        assert!(escaped.contains(r"\$foo\^"));

        let included = vec![PackCandidate {
            name: "Uncut Skill Gem (Level 20)".to_owned(),
            base_type: None,
            value: 400.0,
        }];
        let excluded = vec![PackCandidate {
            name: "Uncut Skill Gem (Level 19)".to_owned(),
            base_type: None,
            value: 5.0,
        }];
        let res = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
        assert!(!res.overflowed);
        assert!(matches_poe_search_regex(
            &res.regex,
            "Uncut Skill Gem (Level 20)"
        ));
        assert!(!matches_poe_search_regex(
            &res.regex,
            "Uncut Skill Gem (Level 19)"
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn value_regex_derives_poe1_and_poe2_categories_and_converts_threshold_units() {
        let poe1_index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            entries: vec![
                mk_entry("Black Mórrigan", "Beast", None, 220.0, Some(1.47)),
                mk_entry("Craicic Chimeral", "Beast", None, 180.0, Some(1.2)),
                mk_entry("Wild Hellion Alpha", "Beast", None, 40.0, Some(0.27)),
                mk_entry("Saqawal, First of the Sky", "Beast", None, 5.0, Some(0.03)),
                mk_entry("The Apothecary", "DivinationCard", None, 9000.0, Some(60.0)),
                mk_entry("Rain of Chaos", "DivinationCard", None, 0.2, Some(0.001)),
                // Exchange-classified Scarab & Essence (using RePoE item_class)
                mk_entry(
                    "Horned Scarab of Preservation",
                    "MapFragment",
                    None,
                    190.0,
                    Some(1.27),
                ),
                mk_entry("Titanic Scarab", "MapFragment", None, 2.0, Some(0.01)),
                mk_entry(
                    "Deafening Essence of Loathing",
                    "StackableCurrency",
                    None,
                    6.0,
                    Some(0.04),
                ),
                mk_entry(
                    "Shrieking Essence of Greed",
                    "StackableCurrency",
                    None,
                    1.0,
                    Some(0.006),
                ),
            ],
        };

        let cats = list_value_categories(&poe1_index);
        let ids: Vec<&str> = cats.iter().map(|c| c.id.as_str()).collect();
        assert!(ids.contains(&"beasts"));
        assert!(ids.contains(&"divination_cards"));
        assert!(ids.contains(&"scarabs"));
        assert!(ids.contains(&"essences"));

        // Chaos threshold: >= 50c -> Black Mórrigan & Craicic Chimeral only.
        let beasts_c = build_value_regex(&poe1_index, "beasts", 50.0, ThresholdUnit::Chaos);
        assert_eq!(beasts_c.matched.len(), 2);
        assert_eq!(beasts_c.excluded_count, 2);
        assert!(matches_poe_search_regex(&beasts_c.regex, "Black Mórrigan"));
        assert!(matches_poe_search_regex(
            &beasts_c.regex,
            "Craicic Chimeral"
        ));
        assert!(!matches_poe_search_regex(
            &beasts_c.regex,
            "Wild Hellion Alpha"
        ));
        assert!(!matches_poe_search_regex(
            &beasts_c.regex,
            "Saqawal, First of the Sky"
        ));

        // Divine threshold: >= 1.3 div -> Black Mórrigan only.
        let beasts_div = build_value_regex(&poe1_index, "beasts", 1.3, ThresholdUnit::Divine);
        assert_eq!(beasts_div.matched.len(), 1);
        assert_eq!(beasts_div.matched[0].name, "Black Mórrigan");

        // PoE 2 index with Exalted base_unit + Chaos Orb conversion.
        let poe2_index = PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(120.0),
            exalted_rate: Some(1.0),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            entries: vec![
                mk_entry("Chaos Orb", "Currency", None, 4.0, Some(4.0 / 120.0)),
                mk_entry("Soul Core of Azcapa", "SoulCores", None, 240.0, Some(2.0)),
                mk_entry(
                    "Soul Core of Citaqualotl",
                    "SoulCores",
                    None,
                    12.0,
                    Some(0.1),
                ),
                mk_entry(
                    "Temporalis",
                    "UniqueArmours",
                    Some("Silk Robe"),
                    2400.0,
                    Some(20.0),
                ),
                mk_entry(
                    "Ghostwrithe",
                    "UniqueArmours",
                    Some("Tattered Robe"),
                    2.0,
                    Some(0.016),
                ),
            ],
        };

        // 50 Chaos == 200 Exalted -> only Azcapa matches in Soul Cores.
        let cores_c = build_value_regex(&poe2_index, "soul_cores", 50.0, ThresholdUnit::Chaos);
        assert_eq!(cores_c.matched.len(), 1);
        assert_eq!(cores_c.matched[0].name, "Soul Core of Azcapa");
        assert!(matches_poe_search_regex(
            &cores_c.regex,
            "Soul Core of Azcapa"
        ));
        assert!(!matches_poe_search_regex(
            &cores_c.regex,
            "Soul Core of Citaqualotl"
        ));
    }

    #[test]
    fn min_number_regex_is_exact_across_boundaries() {
        for min in [
            1, 5, 9, 10, 25, 28, 30, 80, 85, 90, 99, 100, 120, 250, 280, 999, 1000,
        ] {
            let pat = format!("^\\+{}$", min_number_regex(min));
            for n in 0..=1200u32 {
                let text = format!("+{n}");
                let hit = regex_pattern_matches(&pat, &text);
                assert_eq!(
                    hit,
                    n >= min,
                    "min={min} pat={pat} failed on n={n} (expected {}, got {hit})",
                    n >= min
                );
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn danger_mod_exclusions_match_all_fourteen_presets_without_cross_false_positives() {
        let cases = [
            (
                DangerModPreset::ElementalReflect,
                Game::Poe1,
                "Monsters reflect 18% of Elemental Damage",
            ),
            (
                DangerModPreset::PhysicalReflect,
                Game::Poe1,
                "Monsters reflect 18% of Physical Damage",
            ),
            (
                DangerModPreset::NoRegen,
                Game::Poe1,
                "Players cannot Regenerate Life, Mana or Energy Shield",
            ),
            (
                DangerModPreset::NoLeech,
                Game::Poe1,
                "Monsters cannot be Leeched from",
            ),
            (
                DangerModPreset::LessRecovery,
                Game::Poe1,
                "Players have 40% less Recovery Rate of Life and Energy Shield",
            ),
            (
                DangerModPreset::MinusMaxRes,
                Game::Poe1,
                "Players have -12% to all maximum Resistances",
            ),
            (
                DangerModPreset::MinusMaxRes,
                Game::Poe2,
                "-10% maximum Player Resistances",
            ),
            (
                DangerModPreset::ElePenetration,
                Game::Poe1,
                "Monster Damage Penetrates 25% Elemental Resistances",
            ),
            (
                DangerModPreset::TemporalChains,
                Game::Poe1,
                "Players are Cursed with Temporal Chains",
            ),
            (
                DangerModPreset::LessFlaskCharges,
                Game::Poe1,
                "Players gain 50% reduced Flask Charges",
            ),
            (
                DangerModPreset::AvoidAilments,
                Game::Poe1,
                "Monsters have 70% chance to Avoid Elemental Ailments",
            ),
            (
                DangerModPreset::LessCooldownRecovery,
                Game::Poe1,
                "Players have 40% less Cooldown Recovery Rate",
            ),
            (
                DangerModPreset::LessBlock,
                Game::Poe1,
                "Players have 40% reduced Chance to Block",
            ),
            (
                DangerModPreset::StealCharges,
                Game::Poe1,
                "Monsters steal Power, Frenzy and Endurance charges on Hit",
            ),
            (
                DangerModPreset::BurningGround,
                Game::Poe1,
                "Area has patches of Burning Ground",
            ),
        ];

        for (preset, game, mod_line) in cases {
            let cfg = DangerModConfig {
                enabled_presets: vec![preset],
                custom_phrases: Vec::new(),
            };
            let built = build_map_rolling_regex(game, &cfg, MapRollFilters::default());
            assert!(
                built.regex.starts_with("!\""),
                "expected negation: {}",
                built.regex
            );
            assert!(
                !matches_poe_search_regex(&built.regex, mod_line),
                "preset {preset:?} (`{}`) failed to exclude `{mod_line}`",
                built.regex
            );
            // Must not falsely exclude a clean safe map tooltip.
            let safe_map = "Item Class: Maps\nRarity: Rare\nCrimson Temple Map\nItem Quantity: +92% (augmented)\nMonsters deal 28% of Damage as Extra Cold\nMonsters have +40% to Monster Elemental Resistances";
            assert!(
                matches_poe_search_regex(&built.regex, safe_map),
                "preset {preset:?} (`{}`) falsely excluded safe map",
                built.regex
            );
        }

        // Cross-check: LessRecovery must NOT exclude LessCooldownRecovery and vice versa.
        let only_rec = build_map_rolling_regex(
            Game::Poe1,
            &DangerModConfig {
                enabled_presets: vec![DangerModPreset::LessRecovery],
                custom_phrases: Vec::new(),
            },
            MapRollFilters::default(),
        );
        assert!(matches_poe_search_regex(
            &only_rec.regex,
            "Players have 40% less Cooldown Recovery Rate"
        ));
        let only_cdr = build_map_rolling_regex(
            Game::Poe1,
            &DangerModConfig {
                enabled_presets: vec![DangerModPreset::LessCooldownRecovery],
                custom_phrases: Vec::new(),
            },
            MapRollFilters::default(),
        );
        assert!(matches_poe_search_regex(
            &only_cdr.regex,
            "Players have 40% less Recovery Rate of Life and Energy Shield"
        ));

        // Monster -max res must NOT trip Player MinusMaxRes.
        let only_max = build_map_rolling_regex(
            Game::Poe1,
            &DangerModConfig {
                enabled_presets: vec![DangerModPreset::MinusMaxRes],
                custom_phrases: Vec::new(),
            },
            MapRollFilters::default(),
        );
        assert!(matches_poe_search_regex(
            &only_max.regex,
            "Monsters have -10% to all maximum Resistances"
        ));
    }

    #[test]
    fn map_and_waystone_positive_thresholds_match_real_clipboard_fixtures() {
        let poe1_map = include_str!("../../../fixtures/clipboard/poe1/map_blighted.txt");
        let poe2_waystone = include_str!("../../../fixtures/clipboard/poe2/waystone_t15.txt");

        // PoE 1 fixture has Quant +92%, Rarity +48%, Pack +28%, Ele Reflect, -Max Res.
        let clean_cfg = DangerModConfig {
            enabled_presets: Vec::new(),
            custom_phrases: Vec::new(),
        };
        let pass_filters = build_map_rolling_regex(
            Game::Poe1,
            &clean_cfg,
            MapRollFilters {
                min_quantity: Some(90),
                min_rarity: Some(45),
                min_pack_size: Some(28),
                ..MapRollFilters::default()
            },
        );
        assert!(matches_poe_search_regex(&pass_filters.regex, poe1_map));

        let too_high_quant = build_map_rolling_regex(
            Game::Poe1,
            &clean_cfg,
            MapRollFilters {
                min_quantity: Some(95),
                ..MapRollFilters::default()
            },
        );
        assert!(!matches_poe_search_regex(&too_high_quant.regex, poe1_map));

        // Enabling default danger mods rejects the PoE 1 fixture (it has Ele Reflect + -Max Res).
        let with_danger = build_map_rolling_regex(
            Game::Poe1,
            &DangerModConfig::default(),
            MapRollFilters {
                min_quantity: Some(80),
                ..MapRollFilters::default()
            },
        );
        assert!(!matches_poe_search_regex(&with_danger.regex, poe1_map));

        // PoE 2 fixture has Waystone Drop Chance: +280% and Less Recovery.
        let poe2_pass = build_map_rolling_regex(
            Game::Poe2,
            &clean_cfg,
            MapRollFilters {
                min_waystone_drop: Some(250),
                ..MapRollFilters::default()
            },
        );
        assert!(matches_poe_search_regex(&poe2_pass.regex, poe2_waystone));

        let poe2_fail = build_map_rolling_regex(
            Game::Poe2,
            &clean_cfg,
            MapRollFilters {
                min_waystone_drop: Some(300),
                ..MapRollFilters::default()
            },
        );
        assert!(!matches_poe_search_regex(&poe2_fail.regex, poe2_waystone));

        let poe2_danger = build_map_rolling_regex(
            Game::Poe2,
            &DangerModConfig::default(),
            MapRollFilters {
                min_waystone_drop: Some(200),
                ..MapRollFilters::default()
            },
        );
        assert!(!matches_poe_search_regex(&poe2_danger.regex, poe2_waystone));
    }

    #[test]
    fn map_rolling_reports_overflow_cleanly_within_250_chars() {
        let cfg = DangerModConfig {
            enabled_presets: DangerModPreset::ALL.to_vec(),
            custom_phrases: (0..25)
                .map(|i| format!("custom dangerous map modifier phrase {i:02}"))
                .collect(),
        };
        let built = build_map_rolling_regex(
            Game::Poe1,
            &cfg,
            MapRollFilters {
                min_quantity: Some(85),
                min_pack_size: Some(25),
                ..MapRollFilters::default()
            },
        );
        assert!(built.char_count <= MAX_SEARCH_REGEX_LEN);
        assert_eq!(built.regex.chars().count(), built.char_count);
        assert!(built.overflowed);
        assert_ne!(built.overflow.len(), 0);
        assert!(built.overflow.iter().all(|e| !e.token.is_empty()));
        // Built-in presets and positive filters fit ahead of excess custom phrases.
        assert!(built.matched.iter().any(|m| m.name == "Ele Reflect"));
        assert!(
            built
                .matched
                .iter()
                .any(|m| m.name == "Item Quantity ≥ 85%")
        );
        // Verify the overflowing regex still evaluates accurately against real map text.
        let safe_map = "Item Class: Maps\nItem Quantity: +92%\nMonster Pack Size: +28%\nMonsters fire 2 additional Projectiles";
        let dangerous_map = "Item Class: Maps\nItem Quantity: +92%\nMonster Pack Size: +28%\nMonsters reflect 18% of Elemental Damage";
        assert!(matches_poe_search_regex(&built.regex, safe_map));
        assert!(!matches_poe_search_regex(&built.regex, dangerous_map));
    }

    #[test]
    fn less_block_and_negated_shorthands_avoid_false_matches() {
        let cfg = DangerModConfig {
            enabled_presets: vec![DangerModPreset::LessBlock],
            custom_phrases: Vec::new(),
        };
        let built = build_map_rolling_regex(Game::Poe1, &cfg, MapRollFilters::default());
        let monster_block = "Item Class: Maps\nMonsters have +50% chance to Block Attack Damage";
        let player_less_block = "Item Class: Maps\nPlayers have 40% reduced Chance to Block";
        assert!(matches_poe_search_regex(&built.regex, monster_block));
        assert!(!matches_poe_search_regex(&built.regex, player_less_block));

        // Negated shorthand escapes \D, \W, \S retain uppercase semantics.
        assert!(matches_poe_search_regex(r"\D", "abc"));
        assert!(!matches_poe_search_regex(r"\D", "12345"));
        assert!(matches_poe_search_regex(r"\S", "a"));
        assert!(!matches_poe_search_regex(r"\S", "   "));
    }

    #[test]
    fn packer_avoids_tooltip_boilerplate_and_handles_quotes_and_bangs() {
        // Boilerplate avoidance: even when a shorter substring like "divin" or "cor"
        // is unique among names, non-boilerplate tokens must win so real PoE tooltips
        // for cheap cards do not false-match.
        let included = vec![PackCandidate {
            name: "Divine Justice".to_owned(),
            base_type: None,
            value: 80.0,
        }];
        let excluded = vec![PackCandidate {
            name: "The Scholar".to_owned(),
            base_type: None,
            value: 1.0,
        }];
        let built = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
        let cheap_card_tooltip = "\
Item Class: Divination Cards
Rarity: Divination Card
The Scholar
--------
Stack Size: 1/3
--------
40x Scroll of Wisdom
Corrupted";
        let target_card_tooltip = "\
Item Class: Divination Cards
Rarity: Divination Card
Divine Justice
--------
Stack Size: 1/1";
        assert!(matches_poe_search_regex(&built.regex, target_card_tooltip));
        assert!(!matches_poe_search_regex(&built.regex, cheap_card_tooltip));

        // Leading `!` and embedded `"` are safely escaped/quoted.
        let special = pack_unambiguous_regex(
            &[
                PackCandidate {
                    name: "!Alpha".to_owned(),
                    base_type: None,
                    value: 50.0,
                },
                PackCandidate {
                    name: "Quote \"Mark\"".to_owned(),
                    base_type: None,
                    value: 40.0,
                },
            ],
            &[PackCandidate {
                name: "Beta".to_owned(),
                base_type: None,
                value: 1.0,
            }],
            MAX_SEARCH_REGEX_LEN,
        );
        assert!(special.char_count <= MAX_SEARCH_REGEX_LEN);
        assert!(matches_poe_search_regex(&special.regex, "!Alpha"));
        assert!(matches_poe_search_regex(&special.regex, "Quote \"Mark\""));
        assert!(!matches_poe_search_regex(&special.regex, "Beta"));
    }

    #[test]
    fn value_regex_dedupes_variants_and_handles_missing_conversion_rates() {
        // Canonical variant deduplication prefers 0-link uniques and uncorrupted gems
        // over 6-link / corrupted 21/20 variants.
        let mut unlinked = mk_entry(
            "Shavronne's Wrappings",
            "UniqueArmour",
            Some("Occultist's Vestment"),
            25.0,
            None,
        );
        unlinked.links = Some(0);
        let mut six_link = mk_entry(
            "Shavronne's Wrappings",
            "UniqueArmour",
            Some("Occultist's Vestment"),
            450.0,
            None,
        );
        six_link.links = Some(6);
        let mut normal_gem = mk_entry("Enlighten Support", "SkillGem", None, 220.0, None);
        normal_gem.gem_level = Some(3);
        normal_gem.corrupted = false;
        let mut corrupted_gem = mk_entry("Enlighten Support", "SkillGem", None, 1200.0, None);
        corrupted_gem.gem_level = Some(4);
        corrupted_gem.corrupted = true;
        let idx = PriceIndexResponse {
            game: Game::Poe1,
            league: "Settlers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![six_link, unlinked, corrupted_gem, normal_gem],
        };
        let uniques_at_100 = build_value_regex(&idx, "uniques", 100.0, ThresholdUnit::Chaos);
        assert_eq!(uniques_at_100.matched.len(), 0);
        let gems_at_300 = build_value_regex(&idx, "gems", 300.0, ThresholdUnit::Chaos);
        assert_eq!(gems_at_300.matched.len(), 0);
        let gems_at_200 = build_value_regex(&idx, "gems", 200.0, ThresholdUnit::Chaos);
        assert_eq!(gems_at_200.matched.len(), 1);

        // Missing PoE 2 Chaos conversion rate yields an empty result instead of mispricing.
        let poe2_no_chaos = PriceIndexResponse {
            game: Game::Poe2,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(120.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![mk_entry(
                "Headhunter",
                "UniqueAccessory",
                Some("Heavy Belt"),
                900.0,
                None,
            )],
        };
        let missing_rate = build_value_regex(&poe2_no_chaos, "uniques", 10.0, ThresholdUnit::Chaos);
        assert_eq!(missing_rate.regex, "");
        assert_eq!(missing_rate.matched.len(), 0);
    }

    #[test]
    fn tablet_rolling_regex_matches_positive_thresholds_types_and_exclusions() {
        let breach_keeper = "\
Item Class: Tablet
Rarity: Rare
Rift Chronicle
Breach Precursor Tablet
--------
Adds Breaches to a Map
10 uses remaining
--------
7% increased Quantity of Items found in your Maps
24% increased number of Rare Monsters in your Maps
Maps have 12% chance to contain an additional Breach";

        let low_quant_breach = "\
Item Class: Tablet
Rarity: Rare
Dust Chronicle
Breach Precursor Tablet
--------
6 uses remaining
--------
5% increased Quantity of Items found in your Maps
18% increased number of Rare Monsters in your Maps
Maps have 12% chance to contain an additional Breach";

        let corrupted_breach = format!("{breach_keeper}\n--------\nCorrupted");

        // Realistic prefixed Magic Irradiated tablet (no separate base line).
        let irradiated_tablet = "\
Item Class: Tablet
Rarity: Magic
Bountiful Precursor Tablet of the Raider
--------
Adds Irradiation to a Map
1 use remaining
--------
8% increased Quantity of Items found in your Maps
25% increased number of Rare Monsters in your Maps";

        let filters = TabletRollFilters {
            min_uses: Some(8),
            min_quantity: Some(7),
            min_rare_monsters: Some(20),
            tablet_types: vec![TabletTypePreset::Breach],
            positive_presets: vec![TabletModPreset::AdditionalBreach],
            match_mode: PresetMatchMode::All,
            exclude_presets: vec![TabletExcludePreset::Corrupted],
            custom_excludes: vec!["dust chronicle".to_owned()],
            ..TabletRollFilters::default()
        };
        let built = build_tablet_rolling_regex(&filters);
        assert!(built.char_count <= MAX_SEARCH_REGEX_LEN);
        assert!(!built.overflowed);
        assert!(matches_poe_search_regex(&built.regex, breach_keeper));
        assert!(!matches_poe_search_regex(&built.regex, low_quant_breach));
        assert!(!matches_poe_search_regex(&built.regex, &corrupted_breach));
        assert!(!matches_poe_search_regex(&built.regex, irradiated_tablet));
    }

    #[test]
    fn tablet_rolling_regex_handles_irradiated_boss_drops_and_any_mode() {
        let breach_keeper = "\
Item Class: Tablet
Rarity: Rare
Rift Chronicle
Breach Precursor Tablet
--------
Adds Breaches to a Map
10 uses remaining
--------
Maps have 12% chance to contain an additional Breach";

        let irradiated_tablet = "\
Item Class: Tablet
Rarity: Magic
Bountiful Precursor Tablet of the Raider
--------
Adds Irradiation to a Map
1 use remaining
--------
8% increased Quantity of Items found in your Maps";

        let overseer_no_drops = "\
Item Class: Tablet
Rarity: Magic
Scholar's Overseer Precursor Tablet
--------
Adds a Map Boss to a Map
8 uses remaining
--------
Map Bosses grant 20% increased Experience";

        let overseer_with_drops = "\
Item Class: Tablet
Rarity: Magic
Bountiful Overseer Precursor Tablet
--------
Adds a Map Boss to a Map
8 uses remaining
--------
Map Bosses drop 40% increased Waystones";

        // Irradiated token matches prefixed Magic Irradiated tablets and singular `1 use remaining`.
        let irr_only = build_tablet_rolling_regex(&TabletRollFilters {
            min_uses: Some(1),
            tablet_types: vec![TabletTypePreset::Irradiated],
            ..TabletRollFilters::default()
        });
        assert!(matches_poe_search_regex(&irr_only.regex, irradiated_tablet));
        assert!(!matches_poe_search_regex(&irr_only.regex, breach_keeper));

        // BossDrops requires actual drop wording and ignores Overseer implicits / boss XP.
        let boss_drops = build_tablet_rolling_regex(&TabletRollFilters {
            positive_presets: vec![TabletModPreset::BossDrops],
            ..TabletRollFilters::default()
        });
        assert!(matches_poe_search_regex(
            &boss_drops.regex,
            overseer_with_drops
        ));
        assert!(!matches_poe_search_regex(
            &boss_drops.regex,
            overseer_no_drops
        ));

        // Any-match mode highlights tablets matching at least one selected modifier.
        let any_mode = build_tablet_rolling_regex(&TabletRollFilters {
            positive_presets: vec![
                TabletModPreset::AdditionalBreach,
                TabletModPreset::ExpeditionLogbooks,
            ],
            match_mode: PresetMatchMode::Any,
            ..TabletRollFilters::default()
        });
        assert!(matches_poe_search_regex(&any_mode.regex, breach_keeper));
        assert!(!matches_poe_search_regex(
            &any_mode.regex,
            irradiated_tablet
        ));
    }

    #[test]
    fn tablet_rolling_regex_overflow_preserves_tokens_and_limit() {
        let corrupted_breach = "\
Item Class: Tablet
Rarity: Rare
Rift Chronicle
Breach Precursor Tablet
--------
10 uses remaining
--------
7% increased Quantity of Items found in your Maps
--------
Corrupted";

        let overflow_tablets = build_tablet_rolling_regex(&TabletRollFilters {
            min_uses: Some(8),
            min_quantity: Some(7),
            min_rarity: Some(15),
            min_rare_monsters: Some(20),
            min_pack_size: Some(6),
            min_magic_monsters: Some(25),
            tablet_types: TabletTypePreset::ALL.to_vec(),
            positive_presets: TabletModPreset::ALL.to_vec(),
            match_mode: PresetMatchMode::All,
            exclude_presets: TabletExcludePreset::ALL.to_vec(),
            custom_excludes: vec!["unidentified".to_owned(), "low roll phrase".to_owned()],
        });
        assert!(overflow_tablets.char_count <= MAX_SEARCH_REGEX_LEN);
        assert!(overflow_tablets.overflowed);
        assert_ne!(overflow_tablets.overflow.len(), 0);
        assert!(
            overflow_tablets
                .overflow
                .iter()
                .all(|e| !e.token.is_empty())
        );
        assert!(!matches_poe_search_regex(
            &overflow_tablets.regex,
            corrupted_breach
        ));
    }

    #[test]
    fn relic_rolling_regex_avoids_token_collisions_and_enforces_250_limit() {
        // Realistic single-line prefixed Magic Urn Relic header.
        let bis_urn = "\
Item Class: Relics
Rarity: Magic
Bountiful Urn Relic of Resistance
--------
+38% to Honour Resistance
32% increased maximum Honour
Bosses take 14% increased Damage
The Merchant has 2 additional Choices
18% increased Quantity of Relics dropped by Monsters";

        let corrupted_urn = format!("{bis_urn}\n--------\nCorrupted");

        let unique_relic = "\
Item Class: Relics
Rarity: Unique
The Last Flame
Incense Relic
--------
+38% to Honour Resistance
32% increased maximum Honour
Bosses take 14% increased Damage
The Merchant has 2 additional Choices
18% increased Quantity of Relics dropped by Monsters";

        let honour_restore_only = "\
Item Class: Relics
Rarity: Magic
Mending Urn Relic of Speed
--------
24% increased Honour restored
10% increased Movement Speed";

        let low_honour_res = "\
Item Class: Relics
Rarity: Magic
Bountiful Urn Relic of Resistance
--------
+29% to Honour Resistance
35% increased maximum Honour";

        let filters = RelicRollFilters {
            min_honour_res: Some(30),
            min_max_honour: Some(30),
            min_boss_damage: Some(12),
            min_merchant_choices: Some(2),
            relic_bases: vec![RelicBasePreset::Urn, RelicBasePreset::Seal],
            positive_presets: vec![
                RelicModPreset::HonourResistance,
                RelicModPreset::RelicQuantity,
            ],
            match_mode: PresetMatchMode::All,
            exclude_presets: vec![
                RelicExcludePreset::Corrupted,
                RelicExcludePreset::UniqueRarity,
            ],
            custom_excludes: vec!["dodge roll".to_owned()],
            ..RelicRollFilters::default()
        };
        let built = build_relic_rolling_regex(&filters);
        assert!(built.char_count <= MAX_SEARCH_REGEX_LEN);
        assert!(!built.overflowed);
        assert!(matches_poe_search_regex(&built.regex, bis_urn));
        assert!(!matches_poe_search_regex(&built.regex, &corrupted_urn));
        assert!(!matches_poe_search_regex(&built.regex, unique_relic));
        assert!(!matches_poe_search_regex(&built.regex, low_honour_res));
        assert!(!matches_poe_search_regex(&built.regex, honour_restore_only));
    }

    #[test]
    fn relic_rolling_regex_avoids_token_collisions_and_supports_any_mode() {
        let bis_urn = "\
Item Class: Relics
Rarity: Magic
Bountiful Urn Relic of Resistance
--------
+38% to Honour Resistance
32% increased maximum Honour";

        let honour_restore_only = "\
Item Class: Relics
Rarity: Magic
Mending Urn Relic of Speed
--------
24% increased Honour restored
10% increased Movement Speed";

        let low_honour_res = "\
Item Class: Relics
Rarity: Magic
Bountiful Urn Relic of Resistance
--------
+29% to Honour Resistance";

        let fountains_only = "\
Item Class: Relics
Rarity: Magic
Flowing Seal Relic
--------
Fountains have 15% chance to grant double Sacred Water";

        let sacred_water_only = "\
Item Class: Relics
Rarity: Magic
Bountiful Seal Relic
--------
Monsters drop 18% increased Sacred Water";

        // Verify Honour Resistance and Honour Restored tokens do not collide.
        let res_only = build_relic_rolling_regex(&RelicRollFilters {
            positive_presets: vec![RelicModPreset::HonourResistance],
            ..RelicRollFilters::default()
        });
        assert!(matches_poe_search_regex(&res_only.regex, bis_urn));
        assert!(!matches_poe_search_regex(
            &res_only.regex,
            honour_restore_only
        ));

        let restore_only = build_relic_rolling_regex(&RelicRollFilters {
            positive_presets: vec![RelicModPreset::HonourRestored],
            ..RelicRollFilters::default()
        });
        assert!(matches_poe_search_regex(
            &restore_only.regex,
            honour_restore_only
        ));
        assert!(!matches_poe_search_regex(&restore_only.regex, bis_urn));

        // Verify Fountains + Exclude SacredWater do not collide.
        let fountains_no_water = build_relic_rolling_regex(&RelicRollFilters {
            positive_presets: vec![RelicModPreset::Fountains],
            exclude_presets: vec![RelicExcludePreset::SacredWater],
            ..RelicRollFilters::default()
        });
        assert!(matches_poe_search_regex(
            &fountains_no_water.regex,
            fountains_only
        ));
        assert!(!matches_poe_search_regex(
            &fountains_no_water.regex,
            sacred_water_only
        ));

        // Verify Any match mode on Relics.
        let any_relic = build_relic_rolling_regex(&RelicRollFilters {
            positive_presets: vec![RelicModPreset::Fountains, RelicModPreset::MovementSpeed],
            match_mode: PresetMatchMode::Any,
            ..RelicRollFilters::default()
        });
        assert!(matches_poe_search_regex(&any_relic.regex, fountains_only));
        assert!(matches_poe_search_regex(
            &any_relic.regex,
            honour_restore_only
        ));
        assert!(!matches_poe_search_regex(&any_relic.regex, low_honour_res));
    }

    #[test]
    fn relic_rolling_regex_overflow_preserves_tokens_and_limit() {
        let corrupted_urn = "\
Item Class: Relics
Rarity: Magic
Bountiful Urn Relic of Resistance
--------
+38% to Honour Resistance
--------
Corrupted";
        let unique_relic = "\
Item Class: Relics
Rarity: Unique
The Last Flame
Incense Relic
--------
+38% to Honour Resistance";

        let overflow_filters = RelicRollFilters {
            min_honour_res: Some(35),
            min_max_honour: Some(30),
            min_boss_damage: Some(12),
            min_relic_quantity: Some(15),
            min_merchant_choices: Some(2),
            min_movement_speed: Some(8),
            relic_bases: RelicBasePreset::ALL.to_vec(),
            positive_presets: RelicModPreset::ALL.to_vec(),
            match_mode: PresetMatchMode::All,
            exclude_presets: RelicExcludePreset::ALL.to_vec(),
            custom_excludes: vec![
                "extra long exclusion phrase alpha".to_owned(),
                "extra long exclusion phrase beta".to_owned(),
                "extra long exclusion phrase gamma".to_owned(),
            ],
        };
        let packed = build_relic_rolling_regex(&overflow_filters);
        assert!(packed.char_count <= MAX_SEARCH_REGEX_LEN);
        assert!(packed.overflowed);
        assert_ne!(packed.overflow.len(), 0);
        assert!(packed.overflow.iter().all(|e| !e.token.is_empty()));
        assert!(!matches_poe_search_regex(&packed.regex, corrupted_urn));
        assert!(!matches_poe_search_regex(&packed.regex, unique_relic));
    }

    #[test]
    fn packer_prefers_clean_word_tokens_over_opaque_three_char_fragments() {
        let included = vec![
            PackCandidate {
                name: "Astramentis".to_owned(),
                base_type: Some("Onyx Amulet".to_owned()),
                value: 300.0,
            },
            PackCandidate {
                name: "The Apothecary".to_owned(),
                base_type: None,
                value: 9000.0,
            },
            PackCandidate {
                name: "The Sephirot".to_owned(),
                base_type: None,
                value: 450.0,
            },
            PackCandidate {
                name: "Mageblood".to_owned(),
                base_type: Some("Heavy Belt".to_owned()),
                value: 15000.0,
            },
            PackCandidate {
                name: "Temporalis".to_owned(),
                base_type: Some("Silk Robe".to_owned()),
                value: 12000.0,
            },
            PackCandidate {
                name: "Voices".to_owned(),
                base_type: Some("Large Cluster Jewel".to_owned()),
                value: 1200.0,
            },
            PackCandidate {
                name: "Shavronne's Wrappings".to_owned(),
                base_type: Some("Occultist's Vestment".to_owned()),
                value: 250.0,
            },
        ];
        let excluded = vec![
            PackCandidate {
                name: "Voice of the Storm".to_owned(),
                base_type: Some("Lapis Amulet".to_owned()),
                value: 2.0,
            },
            PackCandidate {
                name: "Shavronne's Pace".to_owned(),
                base_type: Some("Scholar Boots".to_owned()),
                value: 1.0,
            },
            PackCandidate {
                name: "The Scholar".to_owned(),
                base_type: None,
                value: 0.5,
            },
            PackCandidate {
                name: "Wurm's Molt".to_owned(),
                base_type: Some("Leather Belt".to_owned()),
                value: 1.0,
            },
        ];

        let res = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
        assert!(!res.overflowed);
        assert_eq!(res.matched.len(), included.len());

        let forbidden_fragments = ["emp", "ces", "ebl", "s w"];
        for entry in &res.matched {
            assert!(
                entry.token.chars().count() >= 5,
                "expected readable >=5-char word token for `{}`, got `{}`",
                entry.name,
                entry.token
            );
            assert!(
                !forbidden_fragments.contains(&entry.token.as_str()),
                "unexpected noisy fragment `{}` for `{}`",
                entry.token,
                entry.name
            );
            assert!(
                !entry.token.contains(' '),
                "expected space-free word token for `{}`, got `{}`",
                entry.name,
                entry.token
            );
            assert!(matches_poe_search_regex(&res.regex, &entry.name));
        }

        for ex in &excluded {
            let tooltip = ex
                .base_type
                .as_deref()
                .map_or_else(|| ex.name.clone(), |bt| format!("{}\n{bt}", ex.name));
            assert!(
                !matches_poe_search_regex(&res.regex, &tooltip),
                "excluded `{tooltip}` falsely matched `{}`",
                res.regex
            );
        }
    }

    #[test]
    fn packer_avoids_expanded_tooltip_noise_words() {
        let included = vec![PackCandidate {
            name: "Fire Astramentis Ring".to_owned(),
            base_type: None,
            value: 500.0,
        }];
        let excluded = vec![PackCandidate {
            name: "Cold Sapphire".to_owned(),
            base_type: None,
            value: 1.0,
        }];

        let res = pack_unambiguous_regex(&included, &excluded, MAX_SEARCH_REGEX_LEN);
        assert_eq!(res.matched.len(), 1);
        let token = &res.matched[0].token;
        assert_ne!(token, "fire");
        assert_ne!(token, "ring");
        assert!(
            token.starts_with("astra"),
            "expected non-noisy word token starting with `astra`, got `{token}`"
        );
        let generic_ring_tooltip =
            "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n+30% to Fire Resistance";
        assert!(!matches_poe_search_regex(&res.regex, generic_ring_tooltip));
        assert!(matches_poe_search_regex(
            &res.regex,
            "Fire Astramentis Ring"
        ));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn multi_category_value_regex_applies_pins_excludes_and_multi_chunk_packing() {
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
                    "Mageblood",
                    "UniqueAccessory",
                    Some("Heavy Belt"),
                    15000.0,
                    Some(100.0),
                ),
                mk_entry(
                    "Headhunter",
                    "UniqueAccessory",
                    Some("Leather Belt"),
                    8000.0,
                    Some(53.3),
                ),
                mk_entry(
                    "Wurm's Molt",
                    "UniqueAccessory",
                    Some("Leather Belt"),
                    1.0,
                    Some(0.006),
                ),
                mk_entry("The Apothecary", "DivinationCard", None, 9000.0, Some(60.0)),
                mk_entry("The Doctor", "DivinationCard", None, 1200.0, Some(8.0)),
                mk_entry("The Scholar", "DivinationCard", None, 0.5, Some(0.003)),
                mk_entry("Rain of Chaos", "DivinationCard", None, 0.2, Some(0.001)),
                mk_entry("Horned Scarab of Bloodlines", "Scarab", None, 80.0, None),
            ],
        };

        let categories = vec!["uniques".to_owned(), "divination_cards".to_owned()];
        let mut pinned = HashSet::new();
        pinned.insert("The Scholar".to_owned());
        // Item in both pinned and excluded: excluded must take precedence.
        pinned.insert("The Doctor".to_owned());
        let mut excluded = HashSet::new();
        excluded.insert("headhunter".to_owned());
        excluded.insert("the doctor".to_owned());

        let res = build_multi_category_value_regex(
            &index,
            &ValueRegexRequest {
                category_ids: &categories,
                min_threshold: 500.0,
                unit: ThresholdUnit::Chaos,
                pinned_names: &pinned,
                excluded_names: &excluded,
            },
        );

        assert!(!res.overflowed);
        assert_eq!(res.chunks.len(), 1);
        assert_eq!(res.total_included, 3);
        assert_eq!(res.total_pinned, 1);
        assert_eq!(res.total_manually_excluded, 2);
        assert_eq!(res.total_below, 2);
        assert_eq!(res.items.len(), 7);

        let find_item = |name: &str| res.items.iter().find(|i| i.name == name).unwrap();
        assert_eq!(find_item("Mageblood").status, ValueItemStatus::Included);
        assert_eq!(find_item("Mageblood").chunk_index, Some(0));
        assert!(find_item("Mageblood").token.is_some());
        assert_eq!(
            find_item("The Apothecary").status,
            ValueItemStatus::Included
        );
        assert_eq!(find_item("The Scholar").status, ValueItemStatus::Pinned);
        assert_eq!(find_item("The Scholar").chunk_index, Some(0));
        assert_eq!(
            find_item("Headhunter").status,
            ValueItemStatus::ManuallyExcluded
        );
        assert_eq!(find_item("Headhunter").chunk_index, None);
        assert_eq!(find_item("Headhunter").token, None);
        assert_eq!(
            find_item("The Doctor").status,
            ValueItemStatus::ManuallyExcluded
        );
        assert_eq!(
            find_item("Wurm's Molt").status,
            ValueItemStatus::BelowThreshold
        );
        assert_eq!(
            find_item("Rain of Chaos").status,
            ValueItemStatus::BelowThreshold
        );

        let regex = &res.chunks[0].regex;
        assert!(matches_poe_search_regex(regex, "Mageblood"));
        assert!(matches_poe_search_regex(regex, "The Apothecary"));
        assert!(matches_poe_search_regex(regex, "The Scholar"));
        assert!(!matches_poe_search_regex(regex, "Headhunter"));
        assert!(!matches_poe_search_regex(regex, "The Doctor"));
        assert!(!matches_poe_search_regex(regex, "Wurm's Molt"));
        assert!(!matches_poe_search_regex(regex, "Rain of Chaos"));

        // Empty category list returns an empty result.
        let empty = build_multi_category_value_regex(
            &index,
            &ValueRegexRequest {
                category_ids: &[],
                min_threshold: 10.0,
                unit: ThresholdUnit::Chaos,
                pinned_names: &HashSet::new(),
                excluded_names: &HashSet::new(),
            },
        );
        assert_eq!(empty, ValueRegexResult::empty());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn multi_category_packs_multiple_chunks_and_computes_smart_fit_thresholds() {
        let mut entries = Vec::new();
        for i in 0..85u32 {
            let c1 = char::from(b'a' + ((i / 26) % 26) as u8);
            let c2 = char::from(b'a' + (i % 26) as u8);
            let tag = format!("{c1}{c2}{:02}", i % 100);
            let price = f64::from(10 + i * 5);
            entries.push(mk_entry(
                &format!("Relic {tag}x"),
                "UniqueJewel",
                None,
                price,
                Some(price / 150.0),
            ));
            entries.push(mk_entry(
                &format!("Relic {tag}y"),
                "UniqueJewel",
                None,
                1.0,
                Some(1.0 / 150.0),
            ));
            entries.push(mk_entry(
                &format!("Other {c2}{:02}x", i % 100),
                "UniqueJewel",
                None,
                1.0,
                Some(1.0 / 150.0),
            ));
        }

        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries,
        };
        let cats = vec!["uniques".to_owned()];
        let empty = HashSet::new();

        // At threshold 10c, all 85 valuable items are included -> requires multiple chunks.
        let multi = build_multi_category_value_regex(
            &index,
            &ValueRegexRequest {
                category_ids: &cats,
                min_threshold: 10.0,
                unit: ThresholdUnit::Chaos,
                pinned_names: &empty,
                excluded_names: &empty,
            },
        );
        assert!(multi.overflowed);
        assert!(multi.chunks.len() >= 2);
        let mut total_matched = 0usize;
        for (expected_idx, chunk) in multi.chunks.iter().enumerate() {
            assert_eq!(chunk.index, expected_idx);
            assert!(chunk.char_count <= MAX_SEARCH_REGEX_LEN);
            assert_eq!(chunk.regex.chars().count(), chunk.char_count);
            total_matched += chunk.matched.len();
            for entry in &chunk.matched {
                assert!(matches_poe_search_regex(&chunk.regex, &entry.name));
            }
        }
        assert_eq!(total_matched, 85);
        assert_eq!(multi.total_included, 85);
        assert!(
            multi
                .items
                .iter()
                .filter(|item| item.status == ValueItemStatus::Included)
                .all(|item| item.chunk_index.is_some() && item.token.is_some())
        );

        // Auto-fit threshold must fit cleanly in <= 1 chunk.
        let fit = compute_fit_threshold(&index, &cats, ThresholdUnit::Chaos, &empty, &empty)
            .expect("auto-fit threshold should exist");
        assert!(fit > 10.0);
        let fitted = build_multi_category_value_regex(
            &index,
            &ValueRegexRequest {
                category_ids: &cats,
                min_threshold: fit,
                unit: ThresholdUnit::Chaos,
                pinned_names: &empty,
                excluded_names: &empty,
            },
        );
        assert!(fitted.chunks.len() <= 1);
        assert!(!fitted.overflowed);

        // smart_default_threshold raises above base floor 10.0 when 10.0 overflows.
        let smart_c = smart_default_threshold(&index, &cats, ThresholdUnit::Chaos);
        assert!((smart_c - fit).abs() <= f64::EPSILON);

        // When base floor already fits in 1 chunk, smart_default_threshold returns it directly.
        let small_index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![
                mk_entry("Mageblood", "UniqueAccessory", None, 15000.0, Some(100.0)),
                mk_entry("Headhunter", "UniqueAccessory", None, 8000.0, Some(53.3)),
            ],
        };
        assert_eq!(
            smart_default_threshold(&small_index, &cats, ThresholdUnit::Chaos),
            10.0
        );
        assert_eq!(
            smart_default_threshold(&small_index, &cats, ThresholdUnit::Divine),
            0.5
        );

        // When all items are below the first standard step (5.0), compute_fit_threshold
        // uses exact item cutoffs rather than jumping to an empty threshold.
        let cheap_index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![
                mk_entry("Deafening Essence of Greed", "Essence", None, 4.0, None),
                mk_entry("Deafening Essence of Anger", "Essence", None, 2.5, None),
                mk_entry("Deafening Essence of Hatred", "Essence", None, 1.5, None),
            ],
        };
        let ess_cats = vec!["essences".to_owned()];
        let cheap_fit = compute_fit_threshold(
            &cheap_index,
            &ess_cats,
            ThresholdUnit::Chaos,
            &empty,
            &empty,
        );
        assert_eq!(cheap_fit, Some(1.5));
    }

    #[test]
    fn multi_category_and_fit_threshold_handle_non_finite_negative_and_unfit_boundaries() {
        let mut tied_entries = Vec::new();
        let mut all_pinned = HashSet::new();
        for i in 0..85u32 {
            let c1 = char::from(b'a' + ((i / 26) % 26) as u8);
            let c2 = char::from(b'a' + (i % 26) as u8);
            let name = format!("Artifact {c1}{c2}{:02}x", i % 100);
            all_pinned.insert(name.to_lowercase());
            tied_entries.push(mk_entry(&name, "UniqueJewel", None, 250.0, Some(1.5)));
            tied_entries.push(mk_entry(
                &format!("Artifact {c1}{c2}{:02}y", i % 100),
                "UniqueJewel",
                None,
                1.0,
                Some(0.01),
            ));
        }

        let index = PriceIndexResponse {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: tied_entries,
        };
        let cats = vec!["uniques".to_owned()];
        let empty = HashSet::new();

        // NaN and +INFINITY min_threshold return empty cleanly.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let res = build_multi_category_value_regex(
                &index,
                &ValueRegexRequest {
                    category_ids: &cats,
                    min_threshold: bad,
                    unit: ThresholdUnit::Chaos,
                    pinned_names: &empty,
                    excluded_names: &empty,
                },
            );
            assert_eq!(res, ValueRegexResult::empty());
        }

        // Negative min_threshold clamps to 0.0 and includes every priced item.
        let neg = build_multi_category_value_regex(
            &index,
            &ValueRegexRequest {
                category_ids: &cats,
                min_threshold: -25.0,
                unit: ThresholdUnit::Chaos,
                pinned_names: &empty,
                excluded_names: &empty,
            },
        );
        assert_eq!(neg.total_included, 170);
        assert_eq!(neg.total_below, 0);

        // Empty categories returns Some(0.0).
        assert_eq!(
            compute_fit_threshold(&index, &[], ThresholdUnit::Chaos, &empty, &empty),
            Some(0.0)
        );

        // Tied max-value items exceeding 250 chars cannot fit in 1 chunk -> None.
        assert_eq!(
            compute_fit_threshold(&index, &cats, ThresholdUnit::Chaos, &empty, &empty),
            None
        );

        // Pinned items alone exceeding 250 chars cannot fit in 1 chunk even when prices differ -> None.
        let mut varied_entries = Vec::new();
        for i in 0..85u32 {
            let c1 = char::from(b'a' + ((i / 26) % 26) as u8);
            let c2 = char::from(b'a' + (i % 26) as u8);
            varied_entries.push(mk_entry(
                &format!("Artifact {c1}{c2}{:02}x", i % 100),
                "UniqueJewel",
                None,
                f64::from(10 + i * 10),
                None,
            ));
            varied_entries.push(mk_entry(
                &format!("Artifact {c1}{c2}{:02}y", i % 100),
                "UniqueJewel",
                None,
                1.0,
                None,
            ));
        }
        let varied_index = PriceIndexResponse {
            entries: varied_entries,
            ..index
        };
        assert_eq!(
            compute_fit_threshold(
                &varied_index,
                &cats,
                ThresholdUnit::Chaos,
                &all_pinned,
                &empty
            ),
            None
        );
    }

    #[test]
    fn dump_tab_categories_selects_game_preferred_or_falls_back() {
        let mk_cat = |id: &str| RegexCategory {
            id: id.to_owned(),
            label: id.to_owned(),
            item_count: 10,
        };

        let poe1_avail = vec![
            mk_cat("beasts"),
            mk_cat("essences"),
            mk_cat("uniques"),
            mk_cat("divination_cards"),
            mk_cat("scarabs"),
            mk_cat("gems"),
        ];
        assert_eq!(
            dump_tab_categories(Game::Poe1, &poe1_avail),
            vec!["uniques", "divination_cards", "scarabs", "essences"]
        );

        let poe2_avail = vec![
            mk_cat("currency"),
            mk_cat("omens"),
            mk_cat("uniques"),
            mk_cat("precursor_tablets"),
            mk_cat("runes"),
            mk_cat("soul_cores"),
        ];
        assert_eq!(
            dump_tab_categories(Game::Poe2, &poe2_avail),
            vec!["uniques", "precursor_tablets", "runes", "omens"]
        );

        let fallback_avail = vec![
            mk_cat("beasts"),
            mk_cat("fossils"),
            mk_cat("gems"),
            mk_cat("maps"),
            mk_cat("oils"),
        ];
        assert_eq!(
            dump_tab_categories(Game::Poe1, &fallback_avail),
            vec!["beasts", "fossils", "gems", "maps"]
        );
    }

    #[test]
    fn map_rolling_filters_poe1_only_danger_presets_on_poe2() {
        let cfg = DangerModConfig {
            enabled_presets: vec![
                DangerModPreset::ElementalReflect,
                DangerModPreset::PhysicalReflect,
                DangerModPreset::StealCharges,
                DangerModPreset::LessRecovery,
            ],
            custom_phrases: Vec::new(),
        };

        let poe2 = build_map_rolling_regex(Game::Poe2, &cfg, MapRollFilters::default());
        assert_eq!(poe2.matched.len(), 1);
        assert_eq!(poe2.matched[0].name, DangerModPreset::LessRecovery.label());
        assert!(!poe2.regex.contains("ref.*ele"));
        assert!(!poe2.regex.contains("ref.*phy"));
        assert!(!poe2.regex.contains("steal"));

        let poe1 = build_map_rolling_regex(Game::Poe1, &cfg, MapRollFilters::default());
        assert_eq!(poe1.matched.len(), 4);
        assert!(poe1.regex.contains("ref.*ele"));
        assert!(poe1.regex.contains("ref.*phy"));
        assert!(poe1.regex.contains("steal"));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn tablet_and_relic_mutual_exclusions_are_symmetric_and_non_contradictory() {
        // Symmetry check for tablets.
        for req in TabletModPreset::ALL {
            for &ex in req.conflicting_excludes() {
                assert!(
                    ex.conflicting_requires().contains(&req),
                    "tablet conflict asymmetric: {req:?} -> {ex:?}"
                );
            }
        }
        for ex in TabletExcludePreset::ALL {
            for &req in ex.conflicting_requires() {
                assert!(
                    req.conflicting_excludes().contains(&ex),
                    "tablet conflict asymmetric: {ex:?} -> {req:?}"
                );
            }
        }

        // Symmetry check for relics.
        for req in RelicModPreset::ALL {
            for &ex in req.conflicting_excludes() {
                assert!(
                    ex.conflicting_requires().contains(&req),
                    "relic conflict asymmetric: {req:?} -> {ex:?}"
                );
            }
        }
        for ex in RelicExcludePreset::ALL {
            for &req in ex.conflicting_requires() {
                assert!(
                    req.conflicting_excludes().contains(&ex),
                    "relic conflict asymmetric: {ex:?} -> {req:?}"
                );
            }
        }

        // Defensive precedence: exclude wins over conflicting require on tablets.
        let tablet_conflict = build_tablet_rolling_regex(&TabletRollFilters {
            positive_presets: vec![
                TabletModPreset::ItemQuantity,
                TabletModPreset::Experience,
                TabletModPreset::AdditionalStrongbox,
                TabletModPreset::SlowerBreach,
            ],
            exclude_presets: vec![
                TabletExcludePreset::Experience,
                TabletExcludePreset::Strongbox,
                TabletExcludePreset::BreachSpeed,
            ],
            ..TabletRollFilters::default()
        });
        assert!(
            tablet_conflict
                .matched
                .iter()
                .any(|e| !e.negated && e.name == TabletModPreset::ItemQuantity.label())
        );
        assert!(
            !tablet_conflict
                .matched
                .iter()
                .any(|e| !e.negated && e.name == TabletModPreset::Experience.label())
        );
        assert!(
            !tablet_conflict
                .matched
                .iter()
                .any(|e| !e.negated && e.name == TabletModPreset::AdditionalStrongbox.label())
        );
        assert!(
            !tablet_conflict
                .matched
                .iter()
                .any(|e| !e.negated && e.name == TabletModPreset::SlowerBreach.label())
        );
        let clean_tablet = "7% increased Quantity of Items found in your Maps";
        assert!(matches_poe_search_regex(
            &tablet_conflict.regex,
            clean_tablet
        ));

        // Defensive precedence: exclude wins over conflicting require on relics.
        let relic_conflict = build_relic_rolling_regex(&RelicRollFilters {
            positive_presets: vec![
                RelicModPreset::HonourResistance,
                RelicModPreset::TrapDamage,
                RelicModPreset::Fountains,
                RelicModPreset::SacredWater,
                RelicModPreset::Keys,
            ],
            exclude_presets: vec![
                RelicExcludePreset::TrapDamage,
                RelicExcludePreset::Fountains,
                RelicExcludePreset::SacredWater,
                RelicExcludePreset::KeyUpgrade,
            ],
            ..RelicRollFilters::default()
        });
        assert!(
            relic_conflict
                .matched
                .iter()
                .any(|e| !e.negated && e.name == RelicModPreset::HonourResistance.label())
        );
        for skipped in [
            RelicModPreset::TrapDamage,
            RelicModPreset::Fountains,
            RelicModPreset::SacredWater,
            RelicModPreset::Keys,
        ] {
            assert!(
                !relic_conflict
                    .matched
                    .iter()
                    .any(|e| !e.negated && e.name == skipped.label()),
                "conflicting relic require {skipped:?} should have been skipped"
            );
        }
        let clean_relic = "+38% to Honour Resistance";
        assert!(matches_poe_search_regex(&relic_conflict.regex, clean_relic));
    }

    #[test]
    fn tablet_and_relic_mod_groups_cover_every_preset_exactly_once() {
        let mut seen_tablet: HashSet<TabletModPreset> = HashSet::new();
        let mut tablet_total = 0usize;
        for &(group_name, presets) in TABLET_MOD_GROUPS {
            assert_ne!(group_name, "");
            assert_ne!(presets, []);
            for &preset in presets {
                assert!(
                    seen_tablet.insert(preset),
                    "duplicate tablet preset {preset:?} in group {group_name}"
                );
                tablet_total += 1;
            }
        }
        assert_eq!(tablet_total, TabletModPreset::ALL.len());
        for preset in TabletModPreset::ALL {
            assert!(
                seen_tablet.contains(&preset),
                "missing tablet preset {preset:?} from TABLET_MOD_GROUPS"
            );
        }

        let mut seen_relic: HashSet<RelicModPreset> = HashSet::new();
        let mut relic_total = 0usize;
        for &(group_name, presets) in RELIC_MOD_GROUPS {
            assert_ne!(group_name, "");
            assert_ne!(presets, []);
            for &preset in presets {
                assert!(
                    seen_relic.insert(preset),
                    "duplicate relic preset {preset:?} in group {group_name}"
                );
                relic_total += 1;
            }
        }
        assert_eq!(relic_total, RelicModPreset::ALL.len());
        for preset in RelicModPreset::ALL {
            assert!(
                seen_relic.contains(&preset),
                "missing relic preset {preset:?} from RELIC_MOD_GROUPS"
            );
        }
    }
}

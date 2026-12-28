//! Pure Path of Exile 1 & 2 clipboard item parser.
//!
//! Parses both standard (`Ctrl+C`) and advanced (`Ctrl+Alt+C`) in-game item
//! descriptions into a strongly-typed [`ParsedItem`] with affix tier metadata,
//! roll-range percentiles, weapon DPS, defences, sockets, flags, and game
//! detection. Performs zero I/O so it can run on every hotkey press in well
//! under a millisecond.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Game;

/// Errors returned by [`parse_item_text`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    /// Clipboard text was empty or contained only whitespace.
    #[error("Clipboard text is empty.")]
    Empty,
    /// Clipboard text does not contain a Path of Exile `Rarity:` header.
    #[error("Clipboard text is not a Path of Exile item.")]
    NotAnItem,
    /// Item header was missing a recognizable name or base type.
    #[error("Item header is missing a name or base type.")]
    MissingName,
}

impl ParseError {
    /// Returns a plain, actionable user-facing sentence suitable for UI alerts.
    #[must_use]
    pub const fn user_message(&self) -> &'static str {
        match self {
            Self::Empty => {
                "Clipboard text is empty. Copy an item in-game with Ctrl+C and try again."
            }
            Self::NotAnItem => {
                "Clipboard text is not a Path of Exile item. Copy an item in-game with Ctrl+C."
            }
            Self::MissingName => "Item text is missing a name or base type.",
        }
    }
}

/// Rarity header reported on a copied Path of Exile item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemRarity {
    /// Normal (white) item.
    Normal,
    /// Magic (blue) item.
    Magic,
    /// Rare (yellow) item.
    Rare,
    /// Unique (amber/brown) item.
    Unique,
    /// Skill or support gem.
    Gem,
    /// Stackable currency, scarab, fragment, essence, omen, etc.
    Currency,
    /// Divination card.
    DivinationCard,
    /// Quest item.
    Quest,
}

impl ItemRarity {
    /// Returns the human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Magic => "Magic",
            Self::Rare => "Rare",
            Self::Unique => "Unique",
            Self::Gem => "Gem",
            Self::Currency => "Currency",
            Self::DivinationCard => "Divination Card",
            Self::Quest => "Quest",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "Normal" => Some(Self::Normal),
            "Magic" => Some(Self::Magic),
            "Rare" => Some(Self::Rare),
            "Unique" | "Unique (Foil)" => Some(Self::Unique),
            "Gem" => Some(Self::Gem),
            "Currency" => Some(Self::Currency),
            "Divination Card" => Some(Self::DivinationCard),
            "Quest" => Some(Self::Quest),
            _ => None,
        }
    }
}

/// Boolean item-level markers parsed from dedicated lines or prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemFlag {
    /// Item has not been identified (`Unidentified`).
    Unidentified,
    /// Item is corrupted (`Corrupted`).
    Corrupted,
    /// Item is mirrored (`Mirrored`).
    Mirrored,
    /// Item is split (`Split`).
    Split,
    /// Item is synthesised (`Synthesised Item`).
    Synthesised,
    /// Item has one or more fractured modifiers (`Fractured Item`).
    Fractured,
    /// Item is a foil/relic unique.
    Foil,
    /// PoE 1 Vaal active skill gem.
    Vaal,
    /// Blighted map.
    Blighted,
    /// Blight-ravaged map.
    BlightRavaged,
    /// PoE 2 sanctified item (cannot be further modified).
    Sanctified,
    /// PoE 2 exceptional base item (over-quality or extra rune sockets).
    Exceptional,
}

/// Endgame item influences (PoE 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Influence {
    /// Shaper influence.
    Shaper,
    /// Elder influence.
    Elder,
    /// Crusader influence.
    Crusader,
    /// Redeemer influence.
    Redeemer,
    /// Hunter influence.
    Hunter,
    /// Warlord influence.
    Warlord,
    /// Searing Exarch eldritch influence.
    SearingExarch,
    /// Eater of Worlds eldritch influence.
    EaterOfWorlds,
}

impl Influence {
    /// Human-readable short label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Shaper => "Shaper",
            Self::Elder => "Elder",
            Self::Crusader => "Crusader",
            Self::Redeemer => "Redeemer",
            Self::Hunter => "Hunter",
            Self::Warlord => "Warlord",
            Self::SearingExarch => "Exarch",
            Self::EaterOfWorlds => "Eater",
        }
    }

    fn parse_section_line(line: &str) -> Option<Self> {
        match line.trim() {
            "Shaper Item" => Some(Self::Shaper),
            "Elder Item" => Some(Self::Elder),
            "Crusader Item" => Some(Self::Crusader),
            "Redeemer Item" => Some(Self::Redeemer),
            "Hunter Item" => Some(Self::Hunter),
            "Warlord Item" => Some(Self::Warlord),
            "Searing Exarch Item" => Some(Self::SearingExarch),
            "Eater of Worlds Item" => Some(Self::EaterOfWorlds),
            _ => None,
        }
    }
}

/// Socket colour parsed from PoE 1 or PoE 2 `Sockets:` lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketColour {
    /// Strength (red).
    Red,
    /// Dexterity (green).
    Green,
    /// Intelligence (blue).
    Blue,
    /// White (any colour).
    White,
    /// Abyssal socket.
    Abyss,
    /// Delve resonator socket.
    Delve,
    /// PoE 2 rune / soul core socket (`S`).
    Rune,
}

/// Parsed socket layout for PoE 1 linked groups or PoE 2 rune sockets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSockets {
    /// Linked groups of sockets (each unlinked socket is a 1-element group).
    pub groups: Vec<Vec<SocketColour>>,
    /// Total socket count.
    pub count: u8,
    /// Largest linked group size (`0` for PoE 2 rune sockets or unlinked single sockets).
    pub max_links: u8,
    /// Count of PoE 2 rune/soul-core sockets (`S`).
    pub rune_sockets: u8,
}

/// Stack quantity (`current / max`) for stackable items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackSize {
    /// Current items in the hovered stack.
    pub current: u32,
    /// Maximum stack size of one stack.
    pub max: u32,
}

/// Skill gem properties parsed from gem items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedGem {
    /// Current gem level (including PoE 2 uncut gem level).
    pub level: u8,
    /// Whether the level line carried `(Max)`.
    pub is_max_level: bool,
    /// Gem quality percentage (`0..=30`).
    pub quality: u8,
    /// Whether this is a PoE 2 uncut gem (`Uncut Skill/Spirit/Support Gems`).
    pub is_uncut: bool,
    /// Imbued support gem name on PoE 1 3.30 Imbued Skill Gems (e.g.
    /// `"Returning Projectiles Support"` or `"Empower"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imbued_support: Option<String>,
}

/// Map, Waystone, or area-level properties.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedMap {
    /// PoE 1 Map Tier (`1..=17`).
    pub map_tier: Option<u8>,
    /// PoE 2 Waystone Tier (`1..=16`).
    pub waystone_tier: Option<u8>,
    /// Area or monster level (Contracts, Logbooks, Valdo's, Beasts, etc.).
    pub area_level: Option<u8>,
    /// Delirium percentage (e.g. `40` for `40% Delirious`), if present.
    pub delirium_pct: Option<u8>,
    /// Rolled Item Quantity percentage (e.g. `112` for `+112%`), if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_quantity_pct: Option<u16>,
    /// Rolled Item Rarity percentage (e.g. `68` for `+68%`), if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_rarity_pct: Option<u16>,
    /// Rolled Monster Pack Size percentage (e.g. `38` for `+38%`), if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_size_pct: Option<u16>,
    /// PoE 2 Waystone Drop Chance percentage (e.g. `240` for `+240%`), if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waystone_drop_pct: Option<u16>,
}

/// Armour and defensive stats parsed from equipment headers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDefences {
    /// Local armour rating.
    pub armour: Option<u32>,
    /// Local evasion rating.
    pub evasion: Option<u32>,
    /// Local energy shield.
    pub energy_shield: Option<u32>,
    /// Local ward.
    pub ward: Option<u32>,
    /// Shield/staff block chance percentage.
    pub block_chance: Option<u8>,
    /// PoE 2 Spirit granted by the item.
    pub spirit: Option<u32>,
}

impl ItemDefences {
    fn is_empty(&self) -> bool {
        self.armour.is_none()
            && self.evasion.is_none()
            && self.energy_shield.is_none()
            && self.ward.is_none()
            && self.block_chance.is_none()
            && self.spirit.is_none()
    }
}

/// Weapon offence stats and computed DPS figures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponStats {
    /// Physical DPS at current quality.
    pub phys_dps: f64,
    /// Elemental DPS (sum of fire/cold/lightning ranges).
    pub ele_dps: f64,
    /// Chaos DPS.
    pub chaos_dps: f64,
    /// Total DPS (`phys_dps + ele_dps + chaos_dps`).
    pub total_dps: f64,
    /// Attacks per second.
    pub attacks_per_second: f64,
    /// Local critical strike / hit chance percentage.
    pub crit_chance: Option<f64>,
}

/// Modifier section/tag kind on a Path of Exile item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModKind {
    /// Enchantment (`(enchant)`).
    Enchant,
    /// Implicit modifier (`(implicit)`).
    Implicit,
    /// Fractured modifier (`(fractured)`).
    Fractured,
    /// Standard explicit modifier.
    Explicit,
    /// Crafting bench modifier (`(crafted)`).
    Crafted,
    /// Scourge / crucible modifier (`(scourge)`).
    Scourge,
    /// PoE 2 socketed rune / soul core modifier (`(rune)`).
    Rune,
    /// PoE 2 desecrated modifier (`(desecrated)`).
    Desecrated,
}

impl ModKind {
    /// Short badge label for compact UI chips.
    pub const fn short_code(self) -> &'static str {
        match self {
            Self::Enchant => "EN",
            Self::Implicit => "I",
            Self::Fractured => "F",
            Self::Explicit => "E",
            Self::Crafted => "C",
            Self::Scourge => "SC",
            Self::Rune => "R",
            Self::Desecrated => "D",
        }
    }
}

/// Prefix or suffix slot reported by advanced (`Ctrl+Alt+C`) modifier headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AffixSlot {
    /// Prefix modifier.
    Prefix,
    /// Suffix modifier.
    Suffix,
}

impl fmt::Display for AffixSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Prefix => f.write_str("P"),
            Self::Suffix => f.write_str("S"),
        }
    }
}

/// Advanced modifier tier and roll-range metadata extracted from `Ctrl+Alt+C`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModTier {
    /// Prefix or suffix slot, when stated in the header.
    pub slot: Option<AffixSlot>,
    /// Numeric tier (1 = highest) or rank (for unveiled mods), if present.
    pub tier: Option<u8>,
    /// Affix display name (e.g. `"Tyrannical"`, `"of the Tempest"`).
    pub name: Option<String>,
    /// Modifier tags (e.g. `["Life"]`, `["Elemental", "Fire", "Resistance"]`).
    pub tags: Vec<String>,
    /// Min/max bounds for each rolled numeric slot in this mod line.
    pub ranges: Vec<(f64, f64)>,
    /// Mean roll quality across variable ranges in `0.0..=1.0`, if any range varies.
    pub roll_percentile: Option<f64>,
    /// Monotonic per-header group ID distinguishing consecutive `{ ... }` affix
    /// headers that share a name (e.g. multiple Master Crafted `"Upgraded"` mods).
    #[serde(default)]
    pub group: Option<u16>,
}

impl ModTier {
    /// Compact UI badge string such as `"P1"`, `"S2"`, `"P"`, or `"T1"`.
    pub fn badge_label(&self) -> Option<String> {
        match (self.slot, self.tier) {
            (Some(slot), Some(t)) => Some(format!("{slot}{t}")),
            (Some(slot), None) => Some(slot.to_string()),
            (None, Some(t)) => Some(format!("T{t}")),
            (None, None) => None,
        }
    }
}

/// One parsed modifier line on an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedMod {
    /// Modifier category (implicit, explicit, fractured, crafted, enchant, etc.).
    pub kind: ModKind,
    /// Canonical mod text with inline `(min-max)` ranges and suffix tags stripped.
    pub text: String,
    /// Rolled numeric values extracted in left-to-right order.
    pub values: Vec<f64>,
    /// Advanced affix tier & roll-range details (present when copied with `Ctrl+Alt+C`).
    pub tier: Option<ModTier>,
}

/// Complete structured representation of a copied Path of Exile 1 or 2 item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedItem {
    /// Game inferred from PoE 1 / PoE 2 specific markers, or `None` if ambiguous.
    pub game_hint: Option<Game>,
    /// Item class header (e.g. `"Helmets"`, `"Stackable Currency"`, `"Quarterstaves"`).
    pub item_class: String,
    /// Rarity header.
    pub rarity: ItemRarity,
    /// Item display name (for identified Rares/Uniques this is the proper name;
    /// for identified Magic items this is the full affix-decorated title;
    /// otherwise matches the cleaned base type).
    pub name: String,
    /// Canonical base item type name (leading `"Superior "` / `"Synthesised "`
    /// and Magic prefix/suffix affixes stripped when known).
    pub base_type: String,
    /// Item flags (`Unidentified`, `Corrupted`, `Fractured`, `Synthesised`, etc.).
    pub flags: BTreeSet<ItemFlag>,
    /// Endgame influences (PoE 1).
    pub influences: Vec<Influence>,
    /// Item level, if present.
    pub item_level: Option<u16>,
    /// Required character level, if present.
    pub required_level: Option<u8>,
    /// Item quality percentage (`+20%` -> `Some(20)`).
    pub quality: Option<u8>,
    /// Optional catalyst / quality modifier label (e.g. `"Life and Mana Modifiers"`).
    pub quality_type: Option<String>,
    /// Stack quantity (`current/max`) for stackable items.
    pub stack_size: Option<StackSize>,
    /// Parsed socket groups / links (PoE 1) or rune sockets (PoE 2).
    pub sockets: Option<ParsedSockets>,
    /// Skill or uncut gem attributes.
    pub gem: Option<ParsedGem>,
    /// Map, Waystone, or area-level metadata.
    pub map: Option<ParsedMap>,
    /// Defensive equipment stats.
    pub defences: Option<ItemDefences>,
    /// Weapon DPS and attack stats.
    pub weapon: Option<WeaponStats>,
    /// Cluster jewel passive skill count (`Adds N Passive Skills`).
    pub cluster_passives: Option<u8>,
    /// Divination card reward line (if `rarity == ItemRarity::DivinationCard`).
    pub divination_reward: Option<String>,
    /// Parsed modifiers across enchants, implicits, fractured, explicits, crafted, and runes.
    pub mods: Vec<ParsedMod>,
    /// Existing stash price note (`Note: ~b/o ...`), if present.
    pub note: Option<String>,
    /// Whether the clipboard text contained advanced (`Ctrl+Alt+C`) modifier headers.
    pub has_advanced_mods: bool,
    /// Deterministic 128-bit hex fingerprint for session history deduplication.
    pub fingerprint: String,
    /// Original normalized clipboard text (`\n` line endings).
    pub raw_text: String,
}

impl ParsedItem {
    /// Returns `true` if `flag` is set on this item.
    pub fn has_flag(&self, flag: ItemFlag) -> bool {
        self.flags.contains(&flag)
    }

    /// Returns the largest linked socket count (`0` if unlinked or no sockets).
    pub fn max_links(&self) -> u8 {
        self.sockets.as_ref().map_or(0, |s| s.max_links)
    }

    /// Returns `true` if this item is a stackable commodity (currency, div card,
    /// fragment, scarab, essence, omen, oil, rune, etc.) suitable for instant
    /// `PriceIndex` valuation without auto-firing a live Trade API search.
    pub fn is_commodity(&self) -> bool {
        if self.item_class == "Misc Map Items"
            && (self.base_type.eq_ignore_ascii_case("Chronicle of Atzoatl")
                || self.name.eq_ignore_ascii_case("Chronicle of Atzoatl")
                || self.base_type.eq_ignore_ascii_case("Inscribed Ultimatum")
                || self.name.eq_ignore_ascii_case("Inscribed Ultimatum"))
        {
            return false;
        }
        matches!(
            self.rarity,
            ItemRarity::Currency | ItemRarity::DivinationCard
        ) || matches!(
            self.item_class.as_str(),
            "Stackable Currency"
                | "Map Fragments"
                | "Misc Map Items"
                | "Delve Stackable Socketable Currency"
                | "Omen"
                | "Socketable"
                | "Runes"
                | "Soul Cores"
                | "Uncut Skill Gems"
                | "Uncut Spirit Gems"
                | "Uncut Support Gems"
        ) || (self.item_class == "Waystones" && self.rarity == ItemRarity::Normal)
    }
    /// Returns `true` when `base_type` is already known to be a canonical base
    /// item type without unstripped Magic prefix/suffix affixes.
    ///
    /// For non-Magic or unidentified items this is `true` whenever `base_type`
    /// is non-empty. For identified Magic items this becomes `true` once
    /// [`parse_item_text`] strips all `Ctrl+Alt+C` affix names or a trade
    /// catalog lookup matches a known base type.
    pub fn has_clean_base_type(&self) -> bool {
        if self.base_type.is_empty() {
            return false;
        }
        if self.rarity != ItemRarity::Magic || self.has_flag(ItemFlag::Unidentified) {
            return true;
        }
        let stripped_name = strip_state_prefixes(&self.name);
        if self.base_type.eq_ignore_ascii_case(stripped_name) {
            // Only treat an unstripped Magic name as clean when we have parsed
            // modifiers (or advanced headers) proving there are no prefix/suffix
            // naming affixes (e.g. a crafted-only or `Ctrl+Alt+C` implicit-only
            // Magic item). A `Ctrl+C` snippet with zero parsed mods may still
            // carry affix tokens in `base_type`, so keep it eligible for catalog
            // base resolution.
            let has_naming_mod = self.mods.iter().any(|m| {
                matches!(
                    m.kind,
                    ModKind::Explicit | ModKind::Fractured | ModKind::Desecrated
                )
            });
            let has_mod_evidence = !self.mods.is_empty() || self.has_advanced_mods;
            return has_mod_evidence && !has_naming_mod;
        }
        if self.has_advanced_mods {
            let (unnamed_prefix, unnamed_suffix) = unnamed_magic_naming_slots(&self.mods);
            if unnamed_prefix && starts_with_word_ci(stripped_name, &self.base_type) {
                return false;
            }
            if unnamed_suffix && ends_with_word_ci(stripped_name, &self.base_type) {
                return false;
            }
        }
        true
    }
}

/// Returns the standard maximum prefix/suffix count for a Rare item class
/// (`2` for Jewels, `3` for standard gear), or `None` for non-standard classes
/// where empty-affix counts do not follow the standard 3P/3S or 2P/2S cap.
pub fn rare_affix_cap(item: &ParsedItem) -> Option<usize> {
    if item.is_commodity()
        || item.map.is_some()
        || item.item_class.ends_with("Flasks")
        || matches!(
            item.item_class.as_str(),
            "Maps"
                | "Waystones"
                | "Tinctures"
                | "Charms"
                | "Trinkets"
                | "Heist Gear"
                | "Heist Brooches"
                | "Heist Cloak"
                | "Heist Tool"
                | "Heist Tools"
                | "Heist Cloaks"
                | "Contracts"
                | "Blueprints"
                | "Expedition Logbooks"
                | "Captured Beasts"
                | "Precursor Tablets"
                | "Tablets"
                | "Tablet"
                | "Relics"
                | "Sekhema Relics"
                | "Sanctified Relics"
        )
    {
        return None;
    }
    if item.item_class.contains("Jewel") {
        Some(2)
    } else {
        Some(3)
    }
}

/// Iterates over distinct Rare affix headers copied with advanced (`Ctrl+Alt+C`)
/// metadata, deduplicating consecutive lines belonging to the same hybrid affix
/// group (falling back to `(slot, name)` when no group ID is present).
///
/// When `strict_slots` is `true`, returns `false` (aborting) if any counted
/// affix modifier lacks a parsed `Prefix`/`Suffix` slot so callers can fail
/// closed instead of over-reporting open affix slots.
fn for_each_deduped_rare_affix(
    item: &ParsedItem,
    include_crafted: bool,
    strict_slots: bool,
    mut visit: impl FnMut(&ModTier),
) -> bool {
    if item.rarity != ItemRarity::Rare {
        return false;
    }
    let mut prev_group: Option<(Option<AffixSlot>, u16)> = None;
    let mut prev_named: Option<(Option<AffixSlot>, &str)> = None;

    for m in &item.mods {
        let allowed_kind = matches!(
            m.kind,
            ModKind::Explicit | ModKind::Fractured | ModKind::Desecrated
        ) || (include_crafted && m.kind == ModKind::Crafted);
        if !allowed_kind {
            prev_group = None;
            prev_named = None;
            continue;
        }
        let Some(tier) = m.tier.as_ref() else {
            if strict_slots {
                return false;
            }
            prev_group = None;
            prev_named = None;
            continue;
        };
        if strict_slots && tier.slot.is_none() {
            return false;
        }
        if let Some(grp) = tier.group {
            if prev_group == Some((tier.slot, grp)) {
                continue;
            }
            prev_group = Some((tier.slot, grp));
            prev_named = None;
        } else {
            prev_group = None;
            let name = tier.name.as_deref().filter(|s| !s.is_empty());
            if let Some(n) = name
                && prev_named == Some((tier.slot, n))
            {
                continue;
            }
            prev_named = name.map(|n| (tier.slot, n));
        }
        visit(tier);
    }
    true
}

/// Counts distinct Prefix and Suffix affixes on a Rare item copied with
/// advanced (`Ctrl+Alt+C`) mod headers, returning `(prefixes, suffixes, has_open_slot)`.
///
/// Deduplicates consecutive lines from the same `{ ... }` header group (falling
/// back to `(slot, name)` when no group ID is present) so 2-line hybrid
/// modifiers count once while distinct Master Crafted affixes sharing a generic
/// name (`"Upgraded"` / `"of Craft"`) count separately. Fails closed (`None`)
/// when any counted affix lacks a `Prefix`/`Suffix` slot or when the item class
/// has no standard rare affix cap.
pub fn count_rare_affix_slots(item: &ParsedItem) -> Option<(usize, usize, bool)> {
    let cap = rare_affix_cap(item)?;
    let mut prefixes = 0usize;
    let mut suffixes = 0usize;
    if !for_each_deduped_rare_affix(item, true, true, |tier| match tier.slot {
        Some(AffixSlot::Prefix) => prefixes += 1,
        Some(AffixSlot::Suffix) => suffixes += 1,
        None => {}
    }) {
        return None;
    }

    if prefixes == 0 && suffixes == 0 {
        return None;
    }
    Some((prefixes, suffixes, prefixes < cap || suffixes < cap))
}

/// Counts distinct rolled `T1` and `T2` affixes on a Rare item copied with
/// advanced (`Ctrl+Alt+C`) mod headers, returning `(t1_count, t2_count)`.
///
/// Deduplicates consecutive lines belonging to the same hybrid affix group and
/// excludes bench-crafted, implicit, and enchant modifiers so the summary
/// reflects naturally rolled or fractured top-tier affixes.
pub fn count_rare_high_tiers(item: &ParsedItem) -> (usize, usize) {
    let mut t1 = 0usize;
    let mut t2 = 0usize;
    let _ = for_each_deduped_rare_affix(item, false, false, |tier| match tier.tier {
        Some(1) => t1 += 1,
        Some(2) => t2 += 1,
        _ => {}
    });
    (t1, t2)
}

/// Strips Magic prefix/suffix affix names carried in `Ctrl+Alt+C` modifier
/// headers from an identified Magic item's `base_type` in place.
///
/// Safe and idempotent to call on items deserialized from legacy history files:
/// non-Magic, unidentified, and already-stripped items are left untouched.
/// Returns `true` if `item.base_type` was updated.
pub fn strip_magic_affixes(item: &mut ParsedItem) -> bool {
    if item.rarity != ItemRarity::Magic
        || item.has_flag(ItemFlag::Unidentified)
        || item.base_type.is_empty()
        || item.has_clean_base_type()
    {
        return false;
    }
    strip_magic_affixes_from_mods(&mut item.base_type, &item.mods, &mut item.flags)
}

/// Resolves an identified Magic [`ParsedItem`]'s `base_type` against a set of
/// known catalog base types (for example from GGG `/api/trade[2]/data/items`).
///
/// Needed for standard `Ctrl+C` Magic items (which omit `{ Prefix/Suffix Modifier }`
/// headers) and partially named `Ctrl+Alt+C` Magic items: finds the longest
/// matching known base type at whitespace token boundaries in valid Magic item
/// affix positions (respecting leading `"Superior "` / `"Synthesised "` /
/// `"Blighted "` / `"Blight-ravaged "` and trailing `" of ..."` suffixes),
/// updates `item.base_type` and any mid-name item flags in place, and never
/// shortens a `base_type` that is already cleanly stripped.
///
/// Returns `true` if `item.base_type` was updated.
#[cfg(test)]
pub fn resolve_magic_base_type<'a>(
    item: &mut ParsedItem,
    known_base_types: impl IntoIterator<Item = &'a str>,
) -> bool {
    if item.rarity != ItemRarity::Magic
        || item.has_flag(ItemFlag::Unidentified)
        || item.base_type.is_empty()
        || item.has_clean_base_type()
    {
        return false;
    }

    let raw_lower = item.base_type.trim().to_ascii_lowercase();
    if raw_lower.is_empty() {
        return false;
    }

    let mut best: Option<(&str, usize, usize)> = None;
    for candidate in known_base_types {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        let needle_lower = trimmed.to_ascii_lowercase();
        let Some((idx, _end)) = match_magic_base_type_span(&raw_lower, &needle_lower) else {
            continue;
        };
        let is_better = best.is_none_or(|(prev_base, prev_len, _)| {
            needle_lower.len() > prev_len || (needle_lower.len() == prev_len && trimmed < prev_base)
        });
        if is_better {
            best = Some((trimmed, needle_lower.len(), idx));
        }
    }

    let Some((canonical, _len, before_idx)) = best else {
        return false;
    };
    apply_magic_prefix_flags(&raw_lower[..before_idx], canonical, &mut item.flags);
    if item.base_type == canonical {
        return false;
    }
    canonical.clone_into(&mut item.base_type);
    true
}

/// Parses a Path of Exile 1 or 2 clipboard item tooltip into a [`ParsedItem`].
///
/// # Errors
/// Returns [`ParseError::Empty`] on blank input, [`ParseError::NotAnItem`] if no
/// `Rarity:` header is found, or [`ParseError::MissingName`] if the header lacks
/// an item name.
#[allow(clippy::too_many_lines)]
pub fn parse_item_text(raw: &str) -> Result<ParsedItem, ParseError> {
    let normalized = normalize_line_endings(raw);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err(ParseError::Empty);
    }

    let sections: Vec<Vec<&str>> = split_sections(trimmed);
    if sections.is_empty() {
        return Err(ParseError::Empty);
    }

    let header = parse_header(&sections[0])?;
    let mut game_hint = detect_game_from_item_class(&header.item_class);
    let mut flags = header.initial_flags;
    let mut influences = Vec::new();
    let mut item_level: Option<u16> = None;
    let mut required_level: Option<u8> = None;
    let mut quality: Option<u8> = None;
    let mut quality_type: Option<String> = None;
    let mut stack_size: Option<StackSize> = None;
    let mut sockets: Option<ParsedSockets> = None;
    let mut gem_level: Option<(u8, bool)> = None;
    let mut imbued_support: Option<String> = None;
    let mut map_props = ParsedMap::default();
    let mut defences = ItemDefences::default();
    let mut weapon_acc = WeaponAccumulator::default();
    let mut cluster_passives: Option<u8> = None;
    let mut divination_reward: Option<String> = None;
    let mut mods: Vec<ParsedMod> = Vec::new();
    let mut note: Option<String> = None;
    let mut has_advanced_mods = false;
    let mut next_header_group = 0u16;

    let mut name = header.name;
    let mut base_type = header.base_type;
    let mut seen_implicit_or_enchant_section = false;
    let mut seen_explicit_section = false;
    let mut vaal_gem_promoted = false;

    if header.rarity == ItemRarity::Gem && name.starts_with("Vaal ") {
        flags.insert(ItemFlag::Vaal);
        game_hint = Some(Game::Poe1);
    }

    for section in sections.iter().skip(1) {
        if section.is_empty() {
            continue;
        }

        // Single-line or multi-line flag / status / note / influence sections.
        if consume_flag_or_status_section(section, &mut flags, &mut influences, &mut note) {
            if influences.iter().any(|_| true) && game_hint.is_none() {
                game_hint = Some(Game::Poe1);
            }
            continue;
        }

        // Requirements block (PoE 1 multiline `Requirements:` or PoE 2 single-line `Requires: Level N, ...`).
        if section[0] == "Requirements:" {
            for &line in section.iter().skip(1) {
                if let Some(val) = line.strip_prefix("Level:")
                    && let Some(lvl) = parse_leading_u8(val)
                {
                    required_level = Some(lvl);
                }
            }
            continue;
        }
        if let Some(rest) = section[0].strip_prefix("Requires:") {
            if game_hint.is_none() {
                game_hint = Some(Game::Poe2);
            }
            if let Some(idx) = rest.find("Level ")
                && let Some(lvl) = parse_leading_u8(&rest[idx + 6..])
            {
                required_level = Some(lvl);
            }
            continue;
        }

        // Sockets block.
        if let Some(raw_sockets) = section[0].strip_prefix("Sockets:") {
            let parsed = parse_sockets(raw_sockets);
            if parsed.rune_sockets > 0 {
                game_hint = Some(Game::Poe2);
            } else if parsed.count > 0 && header.rarity != ItemRarity::Gem && game_hint.is_none() {
                game_hint = Some(Game::Poe1);
            }
            sockets = Some(parsed);
            continue;
        }

        // Item Level block.
        if let Some(raw_ilvl) = section[0].strip_prefix("Item Level:") {
            item_level = parse_leading_u16(raw_ilvl);
            continue;
        }

        // Captured Beast metadata block (`Genus:`, `Group:`, `Family:`).
        if section
            .iter()
            .any(|l| l.starts_with("Genus:") || l.starts_with("Family:"))
        {
            game_hint = Some(Game::Poe1);
            continue;
        }

        // Vaal skill gem secondary header section (`Vaal <Name>`, including `Vaal Impurity of ...`).
        if header.rarity == ItemRarity::Gem
            && !vaal_gem_promoted
            && section.len() == 1
            && section[0].starts_with("Vaal ")
        {
            section[0].clone_into(&mut name);
            base_type.clone_from(&name);
            flags.insert(ItemFlag::Vaal);
            vaal_gem_promoted = true;
            game_hint = Some(Game::Poe1);
            continue;
        }

        // Divination card reward section (first non-stack section on a card).
        if header.rarity == ItemRarity::DivinationCard
            && divination_reward.is_none()
            && !is_properties_section(section, item_level.is_some())
            && !is_instruction_section(section)
        {
            divination_reward = Some(clean_card_markup(&section.join(" ")));
            continue;
        }

        // Properties block (Stack Size, Quality, Level, Weapon Damage, Defences, Map/Waystone Tier).
        if !section_has_advanced_headers(section)
            && !section_has_explicit_mod_tags(section)
            && is_properties_section(section, item_level.is_some())
        {
            parse_properties_section(
                section,
                &mut game_hint,
                &mut stack_size,
                &mut quality,
                &mut quality_type,
                &mut gem_level,
                &mut map_props,
                &mut defences,
                &mut weapon_acc,
            );
            if header.rarity == ItemRarity::Gem && imbued_support.is_none() {
                for &line in section {
                    if let Some(support) = extract_imbued_support_from_property_line(line) {
                        imbued_support = Some(support);
                        break;
                    }
                }
            }
            continue;
        }

        // Dedicated PoE 1 3.30 Imbued Gem property/header section (without `(enchant)` tag).
        if header.rarity == ItemRarity::Gem
            && !section_has_explicit_mod_tags(section)
            && !section_has_enchant_header(section)
        {
            let mut found_imbued = false;
            for &line in section {
                if let Some(support) = extract_imbued_support_from_property_line(line) {
                    if imbued_support.is_none() {
                        imbued_support = Some(support);
                    }
                    found_imbued = true;
                }
            }
            if found_imbued {
                continue;
            }
        }

        // Usage / instruction / experience / crucible-info blocks.
        if is_instruction_section(section) {
            continue;
        }

        // Gems, Currency, Divination Cards, and Quest items carry description/flavor
        // prose rather than rollable gear affixes (except explicit `(enchant)`/`(implicit)`
        // or a `{ Enchant Modifier }` block on a gem).
        let is_non_affix_rarity = matches!(
            header.rarity,
            ItemRarity::Gem | ItemRarity::Currency | ItemRarity::DivinationCard | ItemRarity::Quest
        );
        let is_gem_enchant_section =
            header.rarity == ItemRarity::Gem && section_has_enchant_header(section);
        if is_non_affix_rarity && !section_has_explicit_mod_tags(section) && !is_gem_enchant_section
        {
            continue;
        }

        // Skip Unique flavor text section:
        // - After the explicit mod section, any untagged non-header prose block is flavor text.
        // - On implicit- or enchant-only uniques (e.g. String of Servitude, Voices), a trailing
        //   untagged lore section with no numeric/mod syntax is also flavor text.
        if header.rarity == ItemRarity::Unique
            && !section_has_advanced_headers(section)
            && !section_has_explicit_mod_tags(section)
            && (seen_explicit_section
                || (seen_implicit_or_enchant_section && looks_like_flavor_text(section)))
        {
            continue;
        }

        let section_mods = parse_mod_section(
            section,
            &mut has_advanced_mods,
            &mut game_hint,
            &mut next_header_group,
        );
        if !section_mods.is_empty() {
            if section_mods
                .iter()
                .any(|m| matches!(m.kind, ModKind::Implicit | ModKind::Enchant | ModKind::Rune))
            {
                seen_implicit_or_enchant_section = true;
            }
            if section_mods.iter().any(|m| {
                matches!(
                    m.kind,
                    ModKind::Explicit | ModKind::Fractured | ModKind::Crafted | ModKind::Desecrated
                )
            }) {
                seen_explicit_section = true;
            }
            for m in section_mods {
                if m.kind == ModKind::Enchant
                    && let Some(passives) = extract_cluster_passives(&m.text)
                {
                    cluster_passives = Some(passives);
                }
                if header.rarity == ItemRarity::Gem && imbued_support.is_none() {
                    imbued_support = match m.kind {
                        ModKind::Enchant => extract_imbued_support_from_enchant(&m.text),
                        ModKind::Explicit => extract_imbued_support_from_property_line(&m.text),
                        _ => None,
                    };
                }
                if m.kind == ModKind::Fractured {
                    flags.insert(ItemFlag::Fractured);
                }
                if let Some(pct) = extract_delirium_pct(&m.text) {
                    map_props.delirium_pct = Some(pct);
                }
                mods.push(m);
            }
        }
    }

    // Reconcile unidentified rares/uniques where section 0 had only a single base-type line.
    if flags.contains(&ItemFlag::Unidentified) && base_type.is_empty() {
        base_type.clone_from(&name);
    }

    // Strip exact Magic prefix/suffix affix names when Ctrl+Alt+C headers provide them.
    if header.rarity == ItemRarity::Magic
        && !flags.contains(&ItemFlag::Unidentified)
        && !base_type.is_empty()
    {
        strip_magic_affixes_from_mods(&mut base_type, &mods, &mut flags);
    }

    if imbued_support.is_some() {
        game_hint = Some(Game::Poe1);
    } else if flags.contains(&ItemFlag::Exceptional) && game_hint.is_none() {
        game_hint = Some(Game::Poe2);
    }

    // Build gem metadata when applicable.
    let is_uncut = header.item_class.starts_with("Uncut ");
    let gem = if header.rarity == ItemRarity::Gem || is_uncut {
        let (level, is_max_level) = gem_level.unwrap_or((1, false));
        Some(ParsedGem {
            level,
            is_max_level,
            quality: quality.unwrap_or(0),
            is_uncut,
            imbued_support,
        })
    } else {
        None
    };

    // Build map/waystone metadata when any map field is populated.
    let map = if map_props.map_tier.is_some()
        || map_props.waystone_tier.is_some()
        || map_props.area_level.is_some()
        || map_props.delirium_pct.is_some()
        || map_props.item_quantity_pct.is_some()
        || map_props.item_rarity_pct.is_some()
        || map_props.pack_size_pct.is_some()
        || map_props.waystone_drop_pct.is_some()
        || flags.contains(&ItemFlag::Blighted)
        || flags.contains(&ItemFlag::BlightRavaged)
    {
        Some(map_props)
    } else {
        None
    };

    let weapon = weapon_acc.finish();
    let defences_opt = if defences.is_empty() {
        None
    } else {
        Some(defences)
    };

    let fingerprint = compute_fingerprint(trimmed);

    Ok(ParsedItem {
        game_hint,
        item_class: header.item_class,
        rarity: header.rarity,
        name,
        base_type,
        flags,
        influences,
        item_level,
        required_level,
        quality,
        quality_type,
        stack_size,
        sockets,
        gem,
        map,
        defences: defences_opt,
        weapon,
        cluster_passives,
        divination_reward,
        mods,
        note,
        has_advanced_mods,
        fingerprint,
        raw_text: trimmed.to_owned(),
    })
}

struct ParsedHeader {
    item_class: String,
    rarity: ItemRarity,
    name: String,
    base_type: String,
    initial_flags: BTreeSet<ItemFlag>,
}

fn parse_header(lines: &[&str]) -> Result<ParsedHeader, ParseError> {
    let mut item_class = String::new();
    let mut rarity: Option<ItemRarity> = None;
    let mut name_lines: Vec<&str> = Vec::new();
    let mut initial_flags = BTreeSet::new();

    for &line in lines {
        if let Some(rest) = line.strip_prefix("Item Class:") {
            rest.trim().clone_into(&mut item_class);
        } else if let Some(rest) = line.strip_prefix("Rarity:") {
            let trimmed = rest.trim();
            if trimmed == "Unique (Foil)" {
                initial_flags.insert(ItemFlag::Foil);
            }
            rarity = ItemRarity::parse(trimmed);
        } else if rarity.is_some() && !line.is_empty() {
            name_lines.push(line);
        }
    }

    let rarity = rarity.ok_or(ParseError::NotAnItem)?;
    if name_lines.is_empty() {
        return Err(ParseError::MissingName);
    }

    let allow_exceptional = is_exceptional_prefix_rarity(rarity);
    let (name, base_type) = match name_lines.as_slice() {
        [single] => {
            if rarity == ItemRarity::Magic
                && (item_class.eq_ignore_ascii_case("Maps") || single.contains(" Map"))
            {
                if single.contains(" Blight-ravaged ") {
                    initial_flags.insert(ItemFlag::BlightRavaged);
                } else if single.contains(" Blighted ") {
                    initial_flags.insert(ItemFlag::Blighted);
                }
            }
            let cleaned = clean_single_name(single, allow_exceptional, &mut initial_flags);
            (cleaned.display, cleaned.base)
        }
        [first, second, ..] => {
            let cleaned_base = clean_base_prefix(second, allow_exceptional, &mut initial_flags);
            ((*first).to_owned(), cleaned_base)
        }
        [] => unreachable!("checked above"),
    };

    Ok(ParsedHeader {
        item_class,
        rarity,
        name,
        base_type,
        initial_flags,
    })
}

struct CleanedName {
    display: String,
    base: String,
}

fn is_exceptional_prefix_rarity(rarity: ItemRarity) -> bool {
    matches!(
        rarity,
        ItemRarity::Normal | ItemRarity::Magic | ItemRarity::Rare | ItemRarity::Unique
    )
}

/// Normalizes a single-line item header into a display name and canonical
/// `base_type`, stripping quality/state prefixes (`Superior`, `Exceptional`,
/// `Synthesised`, `Blighted`, `Blight-ravaged`) consistently with multi-line
/// headers while preserving `Blighted ` / `Blight-ravaged ` / `Exceptional `
/// in `display` for single-line items.
fn clean_single_name(
    raw: &str,
    allow_exceptional: bool,
    flags: &mut BTreeSet<ItemFlag>,
) -> CleanedName {
    let without_superior = raw.trim().trim_start_matches("Superior ").trim();
    let preserve_display = without_superior.starts_with("Blight-ravaged ")
        || without_superior.starts_with("Blighted ")
        || (allow_exceptional
            && without_superior
                .strip_prefix("Exceptional ")
                .is_some_and(|rest| !rest.trim().is_empty()));
    let display = if preserve_display {
        without_superior.to_owned()
    } else {
        clean_base_prefix(without_superior, allow_exceptional, flags)
    };
    let base = clean_base_prefix(without_superior, allow_exceptional, flags);
    CleanedName { display, base }
}

fn is_synthesised_map_tail(rest: &str) -> bool {
    if rest.eq_ignore_ascii_case("Map") {
        return true;
    }
    if let Some(after_map) = strip_word_prefix(rest, "Map") {
        let mut words = after_map.split_whitespace();
        return words.next().is_some_and(|w| w.eq_ignore_ascii_case("of"))
            && words.next().is_some();
    }
    false
}

fn strip_state_prefixes_with_flags<'a>(
    raw: &'a str,
    allow_exceptional: bool,
    mut flags: Option<&mut BTreeSet<ItemFlag>>,
) -> &'a str {
    let mut s = raw.trim();
    loop {
        if let Some(rest) = s.strip_prefix("Superior ") {
            s = rest;
        } else if allow_exceptional
            && let Some(rest) = s.strip_prefix("Exceptional ")
            && !rest.trim().is_empty()
        {
            if let Some(f) = flags.as_deref_mut() {
                f.insert(ItemFlag::Exceptional);
            }
            s = rest;
        } else if let Some(rest) = s.strip_prefix("Synthesised ")
            && !is_synthesised_map_tail(rest)
        {
            if let Some(f) = flags.as_deref_mut() {
                f.insert(ItemFlag::Synthesised);
            }
            s = rest;
        } else if let Some(rest) = s.strip_prefix("Blight-ravaged ") {
            if let Some(f) = flags.as_deref_mut() {
                f.insert(ItemFlag::BlightRavaged);
            }
            s = rest;
        } else if let Some(rest) = s.strip_prefix("Blighted ") {
            if let Some(f) = flags.as_deref_mut() {
                f.insert(ItemFlag::Blighted);
            }
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn clean_base_prefix(raw: &str, allow_exceptional: bool, flags: &mut BTreeSet<ItemFlag>) -> String {
    strip_state_prefixes_with_flags(raw, allow_exceptional, Some(flags)).to_owned()
}

fn strip_state_prefixes(raw: &str) -> &str {
    strip_state_prefixes_with_flags(raw, true, None)
}

fn is_magic_naming_mod_kind(kind: ModKind) -> bool {
    matches!(
        kind,
        ModKind::Explicit | ModKind::Fractured | ModKind::Desecrated
    )
}

fn is_unnamed_magic_affix(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty() || trimmed == "Veiled Prefix" || trimmed == "Veiled Suffix"
}

/// Reports `(has_unnamed_prefix, has_unnamed_suffix)` for Magic naming
/// modifiers (`Explicit`, `Fractured`, `Desecrated`) whose `Ctrl+Alt+C` header
/// does not provide a strippable affix name (missing headers, empty names,
/// `"Veiled Prefix"` / `"Veiled Suffix"`, or slot-less headers).
fn unnamed_magic_naming_slots(mods: &[ParsedMod]) -> (bool, bool) {
    let mut unnamed_prefix = false;
    let mut unnamed_suffix = false;
    for m in mods {
        if !is_magic_naming_mod_kind(m.kind) {
            continue;
        }
        match m.tier.as_ref() {
            None => {
                unnamed_prefix = true;
                unnamed_suffix = true;
            }
            Some(t) if t.name.as_deref().is_none_or(is_unnamed_magic_affix) => match t.slot {
                Some(AffixSlot::Prefix) => unnamed_prefix = true,
                Some(AffixSlot::Suffix) => unnamed_suffix = true,
                None => {
                    unnamed_prefix = true;
                    unnamed_suffix = true;
                }
            },
            Some(_) => {}
        }
    }
    (unnamed_prefix, unnamed_suffix)
}

fn starts_with_word_ci(text: &str, prefix: &str) -> bool {
    if text.eq_ignore_ascii_case(prefix) {
        return true;
    }
    strip_word_prefix(text, prefix).is_some()
}

fn ends_with_word_ci(text: &str, suffix: &str) -> bool {
    if text.eq_ignore_ascii_case(suffix) {
        return true;
    }
    strip_word_suffix(text, suffix).is_some()
}

/// Strips at most one Magic prefix name and one Magic suffix name sourced from
/// `Ctrl+Alt+C` modifier headers (`Explicit`, `Fractured`, `Desecrated`) off
/// `base_type`, then re-strips mid-name state prefixes (`Superior`,
/// `Synthesised`, `Blighted`, `Blight-ravaged`) while updating `flags`.
fn strip_magic_affixes_from_mods(
    base_type: &mut String,
    mods: &[ParsedMod],
    flags: &mut BTreeSet<ItemFlag>,
) -> bool {
    let mut prefixes: Vec<&str> = Vec::new();
    let mut suffixes: Vec<&str> = Vec::new();

    for m in mods {
        if !is_magic_naming_mod_kind(m.kind) {
            continue;
        }
        let Some(tier) = m.tier.as_ref() else {
            continue;
        };
        let Some(affix_name) = tier
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !is_unnamed_magic_affix(n))
        else {
            continue;
        };
        match tier.slot {
            Some(AffixSlot::Prefix)
                if !prefixes.iter().any(|p| p.eq_ignore_ascii_case(affix_name)) =>
            {
                prefixes.push(affix_name);
            }
            Some(AffixSlot::Suffix)
                if !suffixes.iter().any(|s| s.eq_ignore_ascii_case(affix_name)) =>
            {
                suffixes.push(affix_name);
            }
            _ => {}
        }
    }

    if prefixes.is_empty() && suffixes.is_empty() {
        return false;
    }

    let mut current: &str = base_type.trim();
    for prefix in prefixes {
        if let Some(rest) = strip_word_prefix(current, prefix) {
            current = rest;
            break;
        }
    }
    for suffix in suffixes {
        if let Some(rest) = strip_word_suffix(current, suffix) {
            current = rest;
            break;
        }
    }

    // Re-strip state prefixes that appear between a Magic prefix and the base
    // type (e.g. `"Bountiful Blighted Crimson Temple Map"` or `"Hale Synthesised ..."`).
    let cleaned = clean_base_prefix(current, true, flags);
    if cleaned.is_empty() || cleaned == *base_type {
        return false;
    }
    *base_type = cleaned;
    true
}

/// Strips `prefix` from the start of `text` (ASCII case-insensitive) only when
/// followed by whitespace and a non-empty remainder.
fn strip_word_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() || text.len() <= prefix.len() {
        return None;
    }
    let head = text.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let after = &text[prefix.len()..];
    let first_ws = after.chars().next()?;
    if !first_ws.is_whitespace() {
        return None;
    }
    let rest = after.trim_start();
    if rest.is_empty() { None } else { Some(rest) }
}

/// Strips `suffix` from the end of `text` (ASCII case-insensitive) only when
/// preceded by whitespace and a non-empty leading remainder.
fn strip_word_suffix<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    if suffix.is_empty() || text.len() <= suffix.len() {
        return None;
    }
    let split = text.len() - suffix.len();
    let tail = text.get(split..)?;
    if !tail.eq_ignore_ascii_case(suffix) {
        return None;
    }
    let before = &text[..split];
    let last_ws = before.chars().next_back()?;
    if !last_ws.is_whitespace() {
        return None;
    }
    let rest = before.trim_end();
    if rest.is_empty() { None } else { Some(rest) }
}

/// Searches `haystack_lower` (ASCII-lowercased) for `needle_lower`
/// (ASCII-lowercased, non-empty) at whitespace token boundaries in a valid
/// Magic item base-type position:
/// - No standalone `"of"` token appears before the match (preventing false
///   matches inside a trailing `"of ..."` suffix).
/// - Any trailing text after the match is either empty or begins with
///   `"of <word>"` (valid Magic suffix boundary).
///
/// Returns the byte span `(start, end)` of the first valid match.
pub(crate) fn match_magic_base_type_span(
    haystack_lower: &str,
    needle_lower: &str,
) -> Option<(usize, usize)> {
    if needle_lower.is_empty() || needle_lower.len() > haystack_lower.len() {
        return None;
    }
    let mut search_from = 0;
    while let Some(rel) = haystack_lower[search_from..].find(needle_lower) {
        let idx = search_from + rel;
        let end = idx + needle_lower.len();
        let before_ok = idx == 0
            || haystack_lower[..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        let after_ok = end == haystack_lower.len()
            || haystack_lower[end..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace);
        if before_ok && after_ok {
            let before = haystack_lower[..idx].trim();
            let after = haystack_lower[end..].trim();
            let before_has_of = before.split_whitespace().any(|tok| tok == "of");
            let after_valid = after.is_empty() || {
                let mut words = after.split_whitespace();
                words.next() == Some("of") && words.next().is_some()
            };
            if !before_has_of && after_valid {
                return Some((idx, end));
            }
        }
        let step = haystack_lower[idx..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        search_from = idx + step;
    }
    None
}

/// Records mid-name state flags (`Blighted`, `Blight-ravaged`, `Synthesised`,
/// `Exceptional`) discovered in the prefix tokens preceding a resolved Magic
/// base type.
pub(crate) fn apply_magic_prefix_flags(
    before_lower: &str,
    matched_base: &str,
    flags: &mut BTreeSet<ItemFlag>,
) {
    for token in before_lower.split_whitespace() {
        match token {
            "blight-ravaged" => {
                flags.insert(ItemFlag::BlightRavaged);
            }
            "blighted" => {
                flags.insert(ItemFlag::Blighted);
            }
            "synthesised" if !matched_base.eq_ignore_ascii_case("Synthesised Map") => {
                flags.insert(ItemFlag::Synthesised);
            }
            "exceptional" => {
                flags.insert(ItemFlag::Exceptional);
            }
            _ => {}
        }
    }
}

fn detect_game_from_item_class(item_class: &str) -> Option<Game> {
    match item_class {
        "Quarterstaves" | "Crossbows" | "Foci" | "Focus" | "Charms" | "Waystones" | "Tablet"
        | "Tablets" | "Precursor Tablets" | "Uncut Skill Gems" | "Uncut Spirit Gems"
        | "Uncut Support Gems" | "Socketable" | "Runes" | "Soul Cores" | "Spears" | "Bucklers" => {
            Some(Game::Poe2)
        }
        "Utility Flasks"
        | "Divination Cards"
        | "Delve Stackable Socketable Currency"
        | "Heist Contracts"
        | "Heist Blueprints"
        | "Cluster Jewels"
        | "Abyss Jewels"
        | "Tinctures"
        | "Grafts" => Some(Game::Poe1),
        _ => None,
    }
}

fn normalize_line_endings(raw: &str) -> String {
    raw.replace("\r\n", "\n").replace('\r', "\n")
}

fn split_sections(text: &str) -> Vec<Vec<&str>> {
    let mut sections = Vec::new();
    let mut current: Vec<&str> = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "--------" {
            if !current.is_empty() {
                sections.push(std::mem::take(&mut current));
            }
        } else if !trimmed.is_empty() {
            current.push(trimmed);
        }
    }
    if !current.is_empty() {
        sections.push(current);
    }
    sections
}

/// Consumes a section consisting exclusively of status flags (`Corrupted`,
/// `Unidentified`, `Mirrored`, `Split`, etc.), influence markers, or `Note:`.
///
/// Returns `true` only when every line in `section` is recognized so mixed
/// mod sections are never partially swallowed.
fn consume_flag_or_status_section(
    section: &[&str],
    flags: &mut BTreeSet<ItemFlag>,
    influences: &mut Vec<Influence>,
    note: &mut Option<String>,
) -> bool {
    let mut matched_all = true;
    let mut local_flags = Vec::new();
    let mut local_influences = Vec::new();
    let mut local_note = None;

    for &line in section {
        if let Some(rest) = line.strip_prefix("Note:") {
            local_note = Some(rest.trim().to_owned());
        } else if let Some(inf) = Influence::parse_section_line(line) {
            local_influences.push(inf);
        } else {
            match line {
                "Corrupted" => local_flags.push(ItemFlag::Corrupted),
                "Unidentified" => local_flags.push(ItemFlag::Unidentified),
                "Mirrored" => local_flags.push(ItemFlag::Mirrored),
                "Split" => local_flags.push(ItemFlag::Split),
                "Synthesised Item" => local_flags.push(ItemFlag::Synthesised),
                "Fractured Item" => local_flags.push(ItemFlag::Fractured),
                "Relic Unique" => local_flags.push(ItemFlag::Foil),
                s if s.starts_with("Foil Unique") => local_flags.push(ItemFlag::Foil),
                "Sanctified" => local_flags.push(ItemFlag::Sanctified),
                "Cannot be traded or modified"
                | "You cannot use this item. Its stats will be ignored"
                | "Abyss"
                | "Scourged" => {}
                _ => {
                    matched_all = false;
                    break;
                }
            }
        }
    }

    if matched_all {
        for flag in local_flags {
            flags.insert(flag);
        }
        for inf in local_influences {
            if !influences.contains(&inf) {
                influences.push(inf);
            }
        }
        if let Some(n) = local_note {
            *note = Some(n);
        }
    }
    matched_all
}

fn is_properties_section(section: &[&str], after_item_level: bool) -> bool {
    let has_strict_property = section.iter().any(|line| {
        line.starts_with("Stack Size:")
            || line.starts_with("Quality:")
            || line.starts_with("Quality (")
            || line.starts_with("Level:")
            || line.starts_with("Map Tier:")
            || line.starts_with("Waystone Tier:")
            || line.starts_with("Item Quantity:")
            || line.starts_with("Item Rarity:")
            || line.starts_with("Monster Pack Size:")
            || line.starts_with("Waystone Drop Chance:")
            || line.starts_with("Area Level:")
            || line.starts_with("Monster Level:")
            || line.starts_with("Armour:")
            || line.starts_with("Evasion Rating:")
            || line.starts_with("Energy Shield:")
            || line.starts_with("Ward:")
            || line.starts_with("Chance to Block:")
            || line.starts_with("Block chance:")
            || line.starts_with("Spirit:")
            || line.starts_with("Physical Damage:")
            || line.starts_with("Elemental Damage:")
            || line.starts_with("Fire Damage:")
            || line.starts_with("Cold Damage:")
            || line.starts_with("Lightning Damage:")
            || line.starts_with("Chaos Damage:")
            || line.starts_with("Critical Strike Chance:")
            || line.starts_with("Critical Hit Chance:")
            || line.starts_with("Attacks per Second:")
            || line.starts_with("Weapon Range:")
            || line.starts_with("Charm Slots:")
            || line.starts_with("Cooldown Time:")
    });
    if has_strict_property {
        return true;
    }
    let has_standalone_meta_property = section.iter().all(|line| {
        line.starts_with("Grants Skill:")
            || line.starts_with("Memory Strands:")
            || line.starts_with("Limited to:")
            || line.starts_with("Radius:")
            || line.starts_with('(')
    }) && section.iter().any(|line| {
        line.starts_with("Grants Skill:")
            || line.starts_with("Memory Strands:")
            || line.starts_with("Limited to:")
            || line.starts_with("Radius:")
    });
    if has_standalone_meta_property {
        return true;
    }
    // Prose-like flask/tincture property prefixes only belong to the top
    // properties block before `Item Level:` - after `Item Level:` they can be
    // genuine explicit mods (e.g. Soul Ripper `"Consumes Maximum Charges to use"`).
    !after_item_level
        && section.iter().any(|line| {
            line.starts_with("Limited to:")
                || line.starts_with("Radius:")
                || line.starts_with("Lasts ")
                || line.starts_with("Consumes ")
                || line.starts_with("Currently has ")
                || line.starts_with("Recovers ")
                || line.starts_with("Inflicts Mana Burn")
                || line.starts_with("Grants Skill:")
                || line.starts_with("Memory Strands:")
        })
}

fn is_instruction_section(section: &[&str]) -> bool {
    let first = section[0];
    first.starts_with("Experience:")
        || first.starts_with("Right click")
        || first.starts_with("Right-click")
        || first.starts_with("Left click")
        || first.starts_with("Shift click")
        || first.starts_with("Place into an allocated")
        || first.starts_with("Place into an Abyssal Socket")
        || first.starts_with("Used automatically when ")
        || first.starts_with("Can be used in a ")
        || first.starts_with("Travel to this Map")
        || first.starts_with("Hold Ctrl")
        || first.starts_with("Click on a ")
        || first.starts_with("Socket into ")
        || first.starts_with("Give this Contract to ")
        || first.starts_with("Give this Blueprint to ")
        || first.starts_with("Take this item to ")
        || first.starts_with("Use this item in ")
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn parse_properties_section(
    section: &[&str],
    game_hint: &mut Option<Game>,
    stack_size: &mut Option<StackSize>,
    quality: &mut Option<u8>,
    quality_type: &mut Option<String>,
    gem_level: &mut Option<(u8, bool)>,
    map_props: &mut ParsedMap,
    defences: &mut ItemDefences,
    weapon: &mut WeaponAccumulator,
) {
    for &line in section {
        if let Some(rest) = line.strip_prefix("Stack Size:") {
            *stack_size = parse_stack_size(rest);
        } else if let Some(rest) = line.strip_prefix("Quality:") {
            *quality = parse_leading_u8(rest);
        } else if let Some(rest) = line.strip_prefix("Quality (") {
            if let Some((qtype, val_part)) = rest.split_once("):") {
                *quality_type = Some(qtype.trim().to_owned());
                *quality = parse_leading_u8(val_part);
            }
        } else if let Some(rest) = line.strip_prefix("Level:") {
            if let Some(lvl) = parse_leading_u8(rest) {
                let is_max = rest.contains("(Max)");
                *gem_level = Some((lvl, is_max));
            }
        } else if let Some(rest) = line.strip_prefix("Map Tier:") {
            map_props.map_tier = parse_leading_u8(rest);
            *game_hint = Some(Game::Poe1);
        } else if let Some(rest) = line.strip_prefix("Waystone Tier:") {
            map_props.waystone_tier = parse_leading_u8(rest);
            *game_hint = Some(Game::Poe2);
        } else if let Some(rest) = line.strip_prefix("Item Quantity:") {
            map_props.item_quantity_pct = parse_leading_u16(rest);
        } else if let Some(rest) = line.strip_prefix("Item Rarity:") {
            map_props.item_rarity_pct = parse_leading_u16(rest);
        } else if let Some(rest) = line.strip_prefix("Monster Pack Size:") {
            map_props.pack_size_pct = parse_leading_u16(rest);
        } else if let Some(rest) = line.strip_prefix("Waystone Drop Chance:") {
            map_props.waystone_drop_pct = parse_leading_u16(rest);
            *game_hint = Some(Game::Poe2);
        } else if let Some(rest) = line
            .strip_prefix("Area Level:")
            .or_else(|| line.strip_prefix("Monster Level:"))
        {
            map_props.area_level = parse_leading_u8(rest);
        } else if let Some(rest) = line.strip_prefix("Armour:") {
            defences.armour = parse_leading_u32(rest);
        } else if let Some(rest) = line.strip_prefix("Evasion Rating:") {
            defences.evasion = parse_leading_u32(rest);
        } else if let Some(rest) = line.strip_prefix("Energy Shield:") {
            defences.energy_shield = parse_leading_u32(rest);
        } else if let Some(rest) = line.strip_prefix("Ward:") {
            defences.ward = parse_leading_u32(rest);
        } else if let Some(rest) = line
            .strip_prefix("Chance to Block:")
            .or_else(|| line.strip_prefix("Block chance:"))
        {
            defences.block_chance = parse_leading_u8(rest);
        } else if let Some(rest) = line.strip_prefix("Spirit:") {
            defences.spirit = parse_leading_u32(rest);
            *game_hint = Some(Game::Poe2);
        } else if let Some(rest) = line.strip_prefix("Physical Damage:") {
            weapon.phys_avg = sum_damage_ranges(rest);
        } else if let Some(rest) = line.strip_prefix("Elemental Damage:") {
            weapon.ele_avg += sum_damage_ranges(rest);
        } else if let Some(rest) = line
            .strip_prefix("Fire Damage:")
            .or_else(|| line.strip_prefix("Cold Damage:"))
            .or_else(|| line.strip_prefix("Lightning Damage:"))
        {
            weapon.ele_avg += sum_damage_ranges(rest);
            *game_hint = Some(Game::Poe2);
        } else if let Some(rest) = line.strip_prefix("Chaos Damage:") {
            weapon.chaos_avg = sum_damage_ranges(rest);
        } else if let Some(rest) = line.strip_prefix("Attacks per Second:") {
            weapon.aps = parse_leading_f64(rest);
        } else if let Some(rest) = line.strip_prefix("Critical Strike Chance:") {
            weapon.crit = parse_leading_f64(rest);
        } else if let Some(rest) = line.strip_prefix("Critical Hit Chance:") {
            weapon.crit = parse_leading_f64(rest);
            *game_hint = Some(Game::Poe2);
        } else if let Some(pct) = extract_delirium_pct(line) {
            map_props.delirium_pct = Some(pct);
        }
    }
}

#[derive(Default)]
struct WeaponAccumulator {
    phys_avg: f64,
    ele_avg: f64,
    chaos_avg: f64,
    aps: Option<f64>,
    crit: Option<f64>,
}

impl WeaponAccumulator {
    fn finish(self) -> Option<WeaponStats> {
        let aps = self.aps?;
        if aps <= 0.0 || (self.phys_avg <= 0.0 && self.ele_avg <= 0.0 && self.chaos_avg <= 0.0) {
            return None;
        }
        let phys_dps = round1(self.phys_avg * aps);
        let ele_dps = round1(self.ele_avg * aps);
        let chaos_dps = round1(self.chaos_avg * aps);
        let total_dps = round1((self.phys_avg + self.ele_avg + self.chaos_avg) * aps);
        Some(WeaponStats {
            phys_dps,
            ele_dps,
            chaos_dps,
            total_dps,
            attacks_per_second: aps,
            crit_chance: self.crit,
        })
    }
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn sum_damage_ranges(raw: &str) -> f64 {
    let mut sum = 0.0;
    for part in raw.split(',') {
        let cleaned = part.split('(').next().unwrap_or(part).trim();
        if let Some((lo_s, hi_s)) = cleaned.split_once('-')
            && let (Ok(lo), Ok(hi)) = (lo_s.trim().parse::<f64>(), hi_s.trim().parse::<f64>())
        {
            sum += f64::midpoint(lo, hi);
        }
    }
    sum
}

fn parse_sockets(raw: &str) -> ParsedSockets {
    let mut groups: Vec<Vec<SocketColour>> = Vec::new();
    let mut count: u8 = 0;
    let mut max_links: u8 = 0;
    let mut rune_sockets: u8 = 0;

    for token in raw.split_whitespace() {
        let mut group = Vec::new();
        for piece in token.split('-') {
            let colour = match piece {
                "R" => Some(SocketColour::Red),
                "G" => Some(SocketColour::Green),
                "B" => Some(SocketColour::Blue),
                "W" => Some(SocketColour::White),
                "A" => Some(SocketColour::Abyss),
                "DV" => Some(SocketColour::Delve),
                "S" => {
                    rune_sockets = rune_sockets.saturating_add(1);
                    Some(SocketColour::Rune)
                }
                _ => None,
            };
            if let Some(c) = colour {
                group.push(c);
                count = count.saturating_add(1);
            }
        }
        if !group.is_empty() {
            let has_non_rune = group.iter().any(|c| *c != SocketColour::Rune);
            if has_non_rune && group.len() > 1 {
                let len_u8 = u8::try_from(group.len()).unwrap_or(u8::MAX);
                max_links = max_links.max(len_u8);
            }
            groups.push(group);
        }
    }

    ParsedSockets {
        groups,
        count,
        max_links,
        rune_sockets,
    }
}

fn parse_stack_size(raw: &str) -> Option<StackSize> {
    let (cur_s, max_s) = raw.trim().split_once('/')?;
    let current = parse_digits_u32(cur_s)?;
    let max = parse_digits_u32(max_s)?;
    Some(StackSize { current, max })
}

fn parse_digits_u32(raw: &str) -> Option<u32> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

fn parse_leading_u8(raw: &str) -> Option<u8> {
    parse_leading_u32(raw).and_then(|v| u8::try_from(v).ok())
}

fn parse_leading_u16(raw: &str) -> Option<u16> {
    parse_leading_u32(raw).and_then(|v| u16::try_from(v).ok())
}

fn parse_leading_u32(raw: &str) -> Option<u32> {
    let trimmed = raw.trim().trim_start_matches('+');
    let digits: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

fn parse_leading_f64(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().trim_start_matches('+');
    let num: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    num.parse().ok()
}

fn section_has_advanced_headers(section: &[&str]) -> bool {
    section
        .iter()
        .any(|l| l.starts_with('{') && l.ends_with('}'))
}

fn section_has_enchant_header(section: &[&str]) -> bool {
    section.iter().any(|l| {
        parse_advanced_header(l).is_some_and(|h| h.kind_override == Some(ModKind::Enchant))
    })
}

fn section_has_explicit_mod_tags(section: &[&str]) -> bool {
    section.iter().any(|l| {
        let stripped = strip_unscalable_suffix(l);
        stripped.ends_with("(implicit)")
            || stripped.ends_with("(enchant)")
            || stripped.ends_with("(crafted)")
            || stripped.ends_with("(fractured)")
            || stripped.ends_with("(scourge)")
            || stripped.ends_with("(rune)")
            || stripped.ends_with("(desecrated)")
    })
}

/// Heuristic for distinguishing Unique lore prose from rollable explicit mods
/// on implicit-only uniques (e.g. String of Servitude).
fn looks_like_flavor_text(section: &[&str]) -> bool {
    section.iter().all(|line| {
        !line.chars().any(|c| c.is_ascii_digit())
            && !line.contains('%')
            && !line.starts_with("Grants ")
            && !line.starts_with("Trigger ")
            && !line.starts_with("Your ")
            && !line.starts_with("You ")
            && !line.starts_with("Socketed ")
            && !line.starts_with("Cannot ")
            && !line.starts_with("Unaffected ")
            && !line.starts_with("Immune ")
            && !line.starts_with("Hits ")
            && !line.starts_with("Skills ")
            && !line.starts_with("Minions ")
            && !line.starts_with("Nearby ")
            && !line.starts_with("Has ")
    })
}

#[derive(Debug, Clone)]
struct ParsedAdvHeader {
    kind_override: Option<ModKind>,
    slot: Option<AffixSlot>,
    tier: Option<u8>,
    name: Option<String>,
    tags: Vec<String>,
}

/// Parses a `Ctrl+Alt+C` brace modifier header such as
/// `{ Prefix Modifier "Tyrannical" (Tier: 1) - Damage, Physical, Attack }`,
/// `{ Searing Exarch Implicit Modifier - ... }`, or `{ Veiled Prefix }`.
fn parse_advanced_header(line: &str) -> Option<ParsedAdvHeader> {
    let inner = line.strip_prefix('{')?.strip_suffix('}')?.trim();
    if inner.is_empty() {
        return None;
    }

    if inner == "Veiled Prefix" || inner == "Veiled Suffix" {
        let slot = if inner.ends_with("Prefix") {
            Some(AffixSlot::Prefix)
        } else {
            Some(AffixSlot::Suffix)
        };
        return Some(ParsedAdvHeader {
            kind_override: Some(ModKind::Explicit),
            slot,
            tier: None,
            name: Some(inner.to_owned()),
            tags: Vec::new(),
        });
    }

    if !inner.contains("Modifier") {
        return None;
    }

    let (left, tags) = match inner.split_once('—').or_else(|| inner.split_once(" - ")) {
        Some((l, r)) => {
            let parsed_tags = r
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty() && *t != "Unscalable Value")
                .map(str::to_owned)
                .collect();
            (l.trim(), parsed_tags)
        }
        None => (inner, Vec::new()),
    };

    let kind_override = if left.contains("Implicit Modifier") {
        Some(ModKind::Implicit)
    } else if left.starts_with("Master Crafted ") || left.starts_with("Crafted ") {
        Some(ModKind::Crafted)
    } else if left.starts_with("Fractured ") {
        Some(ModKind::Fractured)
    } else if left.starts_with("Enchant") {
        Some(ModKind::Enchant)
    } else if left.starts_with("Rune ") {
        Some(ModKind::Rune)
    } else if left.starts_with("Desecrated ") {
        Some(ModKind::Desecrated)
    } else {
        None
    };

    let slot = if left.contains("Prefix Modifier") {
        Some(AffixSlot::Prefix)
    } else if left.contains("Suffix Modifier") {
        Some(AffixSlot::Suffix)
    } else {
        None
    };

    let name = extract_quoted_segment(left);
    let tier = extract_paren_number(left, "Tier:").or_else(|| extract_paren_number(left, "Rank:"));

    Some(ParsedAdvHeader {
        kind_override,
        slot,
        tier,
        name,
        tags,
    })
}

fn extract_quoted_segment(text: &str) -> Option<String> {
    let start = text.find('"')? + 1;
    let end = text[start..].find('"')? + start;
    let name = text[start..end].trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_owned())
    }
}

fn extract_paren_number(text: &str, key: &str) -> Option<u8> {
    let idx = text.find(key)? + key.len();
    let rest = &text[idx..];
    parse_leading_u8(rest)
}

/// Parses one modifier section into [`ParsedMod`] items, skipping single- and
/// multi-line parenthesized mechanic reminders and tracking `Ctrl+Alt+C`
/// `{ ... }` affix headers across multi-line hybrid modifiers.
fn parse_mod_section(
    section: &[&str],
    has_advanced_mods: &mut bool,
    game_hint: &mut Option<Game>,
    next_header_group: &mut u16,
) -> Vec<ParsedMod> {
    let mut out = Vec::new();
    let mut active_header: Option<(u16, ParsedAdvHeader)> = None;
    let mut in_paren_note = false;

    for &raw_line in section {
        if raw_line.starts_with('{') && raw_line.ends_with('}') {
            in_paren_note = false;
            if let Some(hdr) = parse_advanced_header(raw_line) {
                *has_advanced_mods = true;
                if matches!(hdr.kind_override, Some(ModKind::Rune | ModKind::Desecrated)) {
                    *game_hint = Some(Game::Poe2);
                }
                *next_header_group = next_header_group.saturating_add(1);
                active_header = Some((*next_header_group, hdr));
            } else {
                active_header = None;
            }
            continue;
        }

        // Skip single- and multi-line parenthesized reminder text (e.g. Armour/Ignite notes).
        if in_paren_note {
            if raw_line.ends_with(')') {
                in_paren_note = false;
            }
            continue;
        }
        if raw_line.starts_with('(') {
            if !raw_line.ends_with(')') {
                in_paren_note = true;
            }
            continue;
        }

        let trimmed_unscalable = strip_unscalable_suffix(raw_line);
        let (text_without_tag, tag_kind) = strip_mod_suffix_tag(trimmed_unscalable);
        if matches!(tag_kind, Some(ModKind::Rune | ModKind::Desecrated)) {
            *game_hint = Some(Game::Poe2);
        }
        let text_without_tag = strip_unscalable_suffix(text_without_tag);

        let kind = tag_kind
            .or_else(|| active_header.as_ref().and_then(|(_, h)| h.kind_override))
            .unwrap_or(ModKind::Explicit);

        let (clean_text, paired_values) = strip_inline_ranges_and_extract(text_without_tag);
        let values: Vec<f64> = paired_values.iter().map(|rv| rv.value).collect();
        let ranges: Vec<(f64, f64)> = paired_values.iter().filter_map(|rv| rv.range).collect();
        let roll_percentile = compute_roll_percentile(&paired_values);
        let tier = active_header.as_ref().map(|(grp, hdr)| ModTier {
            slot: hdr.slot,
            tier: hdr.tier,
            name: hdr.name.clone(),
            tags: hdr.tags.clone(),
            ranges,
            roll_percentile,
            group: Some(*grp),
        });

        if !clean_text.is_empty() {
            out.push(ParsedMod {
                kind,
                text: clean_text,
                values,
                tier,
            });
        }
    }

    // On standard `Ctrl+C` (no `{ ... }` advanced headers in this section), PoE
    // appends `(implicit)`, `(enchant)`, or `(rune)` only to the last line of a
    // multi-line modifier. Propagate those section-exclusive tags backward onto
    // preceding untagged lines so multi-line implicits/enchants/runes never look
    // like explicit mods or prematurely trip `seen_explicit_section`.
    if active_header.is_none() {
        let has_explicit_family_tag = out.iter().any(|m| {
            matches!(
                m.kind,
                ModKind::Crafted | ModKind::Fractured | ModKind::Desecrated | ModKind::Scourge
            )
        });
        let has_header_family_tag = out
            .iter()
            .any(|m| matches!(m.kind, ModKind::Implicit | ModKind::Enchant | ModKind::Rune));
        if has_header_family_tag && !has_explicit_family_tag {
            let mut trailing_kind: Option<ModKind> = None;
            for m in out.iter_mut().rev() {
                if matches!(m.kind, ModKind::Implicit | ModKind::Enchant | ModKind::Rune) {
                    trailing_kind = Some(m.kind);
                } else if let Some(tk) = trailing_kind {
                    m.kind = tk;
                }
            }
        }
    }

    out
}

fn strip_unscalable_suffix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        let next = s
            .trim_end_matches("(unscalable)")
            .trim_end_matches("— Unscalable Value")
            .trim_end_matches("- Unscalable Value")
            .trim_end();
        if next.len() == s.len() {
            return next;
        }
        s = next;
    }
}

fn strip_mod_suffix_tag(line: &str) -> (&str, Option<ModKind>) {
    let trimmed = line.trim();
    let suffixes = [
        ("(implicit)", ModKind::Implicit),
        ("(crafted)", ModKind::Crafted),
        ("(fractured)", ModKind::Fractured),
        ("(enchant)", ModKind::Enchant),
        ("(scourge)", ModKind::Scourge),
        ("(rune)", ModKind::Rune),
        ("(desecrated)", ModKind::Desecrated),
    ];
    for (suffix, kind) in suffixes {
        if let Some(rest) = trimmed.strip_suffix(suffix) {
            return (rest.trim_end(), Some(kind));
        }
    }
    (trimmed, None)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RolledValue {
    value: f64,
    range: Option<(f64, f64)>,
}

/// Strips inline advanced roll ranges like `+44(42-45)%` or `-12(-15--10)`
/// from a modifier line, pairing each `(lo, hi)` directly with the rolled value
/// immediately preceding it so fixed constants on the same line stay un-ranged.
fn strip_inline_ranges_and_extract(line: &str) -> (String, Vec<RolledValue>) {
    let bytes = line.as_bytes();
    let mut clean = String::with_capacity(line.len());
    let mut paired: Vec<RolledValue> = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let is_signed_num = (bytes[i] == b'-' || bytes[i] == b'+')
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());

        if bytes[i].is_ascii_digit() || is_signed_num {
            let start = i;
            if bytes[i] == b'-' || bytes[i] == b'+' {
                i += 1;
            }
            let mut seen_dot = false;
            while i < bytes.len() {
                if bytes[i].is_ascii_digit() {
                    i += 1;
                } else if bytes[i] == b'.'
                    && !seen_dot
                    && i + 1 < bytes.len()
                    && bytes[i + 1].is_ascii_digit()
                {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let num_slice = &line[start..i];
            clean.push_str(num_slice);
            let parsed_val = num_slice.parse::<f64>().ok();

            // Check if a parenthesized `(lo-hi)` range immediately follows this value.
            let mut range = None;
            if i < bytes.len()
                && bytes[i] == b'('
                && let Some((close_idx, r)) = parse_parenthesized_range(line, i)
            {
                range = Some(r);
                i = close_idx + 1;
            }

            if let Some(value) = parsed_val {
                paired.push(RolledValue { value, range });
            }
            continue;
        }

        if bytes[i] == b'('
            && let Some((close_idx, range)) = parse_parenthesized_range(line, i)
        {
            if let Some(last) = paired.last_mut()
                && last.range.is_none()
            {
                last.range = Some(range);
            }
            i = close_idx + 1;
            continue;
        }

        let ch = line[i..].chars().next().unwrap_or('\0');
        clean.push(ch);
        i += ch.len_utf8();
    }

    (clean, paired)
}

/// Parses a `(lo-hi)` numeric range starting at `open_idx` (supporting signed
/// bounds like `(-15--10)` and decimals like `(0.3-0.5)`).
fn parse_parenthesized_range(line: &str, open_idx: usize) -> Option<(usize, (f64, f64))> {
    let rest = &line[open_idx + 1..];
    let rel_close = rest.find(')')?;
    let inside = &rest[..rel_close];

    // Find the range separator '-' that is NOT a leading negative sign.
    let mut sep_idx = None;
    for (idx, b) in inside.bytes().enumerate() {
        if b == b'-' && idx > 0 {
            sep_idx = Some(idx);
            break;
        }
    }
    let sep = sep_idx?;
    let lo_str = inside[..sep].trim();
    let hi_str = inside[sep + 1..].trim();
    if lo_str.is_empty() || hi_str.is_empty() {
        return None;
    }
    let lo = lo_str.parse::<f64>().ok()?;
    let hi = hi_str.parse::<f64>().ok()?;
    Some((open_idx + 1 + rel_close, (lo, hi)))
}

/// Computes the average roll quality in `0.0..=1.0` across all values that have
/// an attached non-degenerate `(lo, hi)` range.
fn compute_roll_percentile(paired: &[RolledValue]) -> Option<f64> {
    let mut sum = 0.0;
    let mut count = 0u32;
    for rv in paired {
        let Some((lo, hi)) = rv.range else {
            continue;
        };
        let (min_v, max_v) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        let span = max_v - min_v;
        if span > 1.0e-9 {
            // For `-#` stats rendered with a leading minus outside a positive range
            // (e.g. `-7(6-7) to Total Mana Cost`), evaluate the magnitude against `[min_v, max_v]`.
            let effective_val = if rv.value < 0.0 && min_v >= 0.0 && max_v > 0.0 {
                rv.value.abs()
            } else {
                rv.value
            };
            let pct = ((effective_val - min_v) / span).clamp(0.0, 1.0);
            sum += pct;
            count += 1;
        }
    }
    if count == 0 {
        None
    } else {
        Some(sum / f64::from(count))
    }
}

fn extract_cluster_passives(text: &str) -> Option<u8> {
    let rest = text.strip_prefix("Adds ")?;
    if !rest.contains("Passive Skill") {
        return None;
    }
    parse_leading_u8(rest)
}

fn extract_delirium_pct(text: &str) -> Option<u8> {
    let rest = text.strip_prefix("Players in Area are ")?;
    if !rest.contains("Delirious") {
        return None;
    }
    parse_leading_u8(rest)
}

fn strip_ascii_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then_some(&text[prefix.len()..])
}

fn strip_ascii_suffix_ci<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let start = text.len().checked_sub(suffix.len())?;
    let tail = text.get(start..)?;
    tail.eq_ignore_ascii_case(suffix).then_some(&text[..start])
}

/// Strips a leading `Level <N> ` prefix (ASCII case-insensitive), requiring at
/// least one digit and a non-empty remainder after whitespace.
fn strip_level_prefix(text: &str) -> Option<&str> {
    let after_word = strip_ascii_prefix_ci(text.trim_start(), "level")?;
    let after_ws = after_word.strip_prefix(char::is_whitespace)?.trim_start();
    let digit_len = after_ws.bytes().take_while(u8::is_ascii_digit).count();
    if digit_len == 0 {
        return None;
    }
    let after_digits = &after_ws[digit_len..];
    let rest = after_digits.strip_prefix(char::is_whitespace)?.trim_start();
    if rest.is_empty() { None } else { Some(rest) }
}

/// Strips a trailing `(Level <N>)` or ` Level <N>` tag from a support name.
fn strip_trailing_level_tag(text: &str) -> &str {
    let trimmed = text.trim_end();
    if let Some(before_close) = trimmed.strip_suffix(')')
        && let Some(open_idx) = before_close.rfind('(')
    {
        let inside = before_close[open_idx + 1..].trim();
        if let Some(after_word) = strip_ascii_prefix_ci(inside, "level")
            && let Some(after_ws) = after_word.strip_prefix(char::is_whitespace)
        {
            let digits = after_ws.trim();
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return before_close[..open_idx].trim_end();
            }
        }
    }

    // Trailing ` Level <N>` without parentheses.
    let digit_start = trimmed
        .bytes()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |idx| idx + 1);
    if digit_start < trimmed.len() && digit_start > 0 {
        let before_digits = &trimmed[..digit_start];
        if before_digits
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
        {
            let before_ws = before_digits.trim_end();
            if let Some(before_level) = strip_ascii_suffix_ci(before_ws, "level")
                && before_level
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace)
            {
                let rest = before_level.trim_end();
                if !rest.is_empty() {
                    return rest;
                }
            }
        }
    }

    trimmed
}

/// Normalizes an extracted imbued support gem display name by stripping
/// `(enchant)`/`(augmented)`/`(unscalable)` tags, leading `Level N `, and
/// trailing `(Level N)` / `Level N` suffixes.
fn normalize_imbued_support_name(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    loop {
        let before_len = s.len();
        s = strip_unscalable_suffix(s);
        for suffix in ["(enchant)", "(augmented)", "(unscalable)"] {
            if let Some(stripped) = strip_ascii_suffix_ci(s, suffix) {
                s = stripped.trim_end();
            }
        }
        s = strip_trailing_level_tag(s);
        if let Some(after_lvl) = strip_level_prefix(s) {
            s = after_lvl;
        }
        if s.len() == before_len {
            break;
        }
    }
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty()
        || !collapsed.chars().any(char::is_alphabetic)
        || is_bare_level_label(&collapsed)
    {
        None
    } else {
        Some(collapsed)
    }
}

fn is_bare_level_label(s: &str) -> bool {
    strip_ascii_prefix_ci(s, "level").is_some_and(|rest| {
        let trimmed = rest.trim();
        trimmed.is_empty() || trimmed.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Parses property/dedicated imbued gem lines:
/// - `Imbued Support: <Support>` (with optional `(Level N)` / `Level N`)
/// - `Imbued: <Support>`
/// - `Imbued Support by Level N <Support>` (with or without `(enchant)`)
fn extract_imbued_support_from_property_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if let Some(rest) = strip_ascii_prefix_ci(trimmed, "imbued support:") {
        return normalize_imbued_support_name(rest);
    }
    if let Some(rest) = strip_ascii_prefix_ci(trimmed, "imbued:") {
        return normalize_imbued_support_name(rest);
    }
    if let Some(rest) = strip_ascii_prefix_ci(trimmed, "imbued support by ") {
        let after_lvl = strip_level_prefix(rest)?;
        return normalize_imbued_support_name(after_lvl);
    }
    None
}

/// Parses imbued support names from gem enchant modifier text:
/// - `Supported by Level N <Support>`
/// - `Imbued Support by Level N <Support>`
/// - `Imbued Support: <Support>` / `Imbued: <Support>`
fn extract_imbued_support_from_enchant(text: &str) -> Option<String> {
    if let Some(support) = extract_imbued_support_from_property_line(text) {
        return Some(support);
    }
    let rest = strip_ascii_prefix_ci(text.trim(), "supported by ")?;
    let after_lvl = strip_level_prefix(rest)?;
    normalize_imbued_support_name(after_lvl)
}

/// Converts PoE divination card reward markup such as `<uniqueitem>{Headhunter}`
/// into plain display text (`"Headhunter"`).
fn clean_card_markup(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            for inner in chars.by_ref() {
                if inner == '>' {
                    break;
                }
            }
        } else if c != '{' && c != '}' {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Computes a deterministic 128-bit FNV-1a hex fingerprint over the item text,
/// ignoring `Note:` lines so pricing an item in stash preserves its identity.
fn compute_fingerprint(normalized: &str) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    let mut hash = OFFSET;
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "--------" || trimmed.starts_with("Note:") {
            continue;
        }
        for b in trimmed.as_bytes() {
            hash ^= u128::from(*b);
            hash = hash.wrapping_mul(PRIME);
        }
        hash ^= u128::from(b'\n');
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_and_non_item_text() {
        assert_eq!(parse_item_text("   \n\t "), Err(ParseError::Empty));
        assert_eq!(
            parse_item_text("just some random clipboard string"),
            Err(ParseError::NotAnItem)
        );
        assert_eq!(
            parse_item_text("Item Class: Helmets\nRarity: Rare\n"),
            Err(ParseError::MissingName)
        );
        for err in [
            ParseError::Empty,
            ParseError::NotAnItem,
            ParseError::MissingName,
        ] {
            let msg = err.user_message();
            assert_ne!(msg, "");
            assert!(msg.ends_with('.'));
        }
    }

    #[test]
    fn parses_poe1_advanced_rare_with_tiers_fractured_and_crafted_mods() {
        let raw = "\
Item Class: Helmets
Rarity: Rare
Sorrow Bite
Hubris Circlet
--------
Quality: +20% (augmented)
Energy Shield: 356 (augmented)
--------
Requirements:
Level: 69
Int: 154
--------
Sockets: B-B-B-B 
--------
Item Level: 86
--------
{ Fractured Suffix Modifier \"of the Magma\" (Tier: 1) — Elemental, Fire, Resistance }
+44(42-45)% to Fire Resistance (fractured)
{ Prefix Modifier \"Blazing\" (Tier: 1) — Defences, Energy Shield }
+118(101-120) to maximum Energy Shield
{ Suffix Modifier \"of the Tempest\" (Tier: 2) — Elemental, Lightning, Resistance }
+38(36-41)% to Lightning Resistance
{ Master Crafted Prefix Modifier \"Upgraded\" — Life }
+62(55-70) to maximum Life (crafted)
--------
Fractured Item
--------
Note: ~b/o 3.5 divine";

        let item = parse_item_text(raw).unwrap();
        assert_eq!(item.game_hint, Some(Game::Poe1));
        assert_eq!(item.item_class, "Helmets");
        assert_eq!(item.rarity, ItemRarity::Rare);
        assert_eq!(item.name, "Sorrow Bite");
        assert_eq!(item.base_type, "Hubris Circlet");
        assert_eq!(item.quality, Some(20));
        assert_eq!(item.item_level, Some(86));
        assert_eq!(item.required_level, Some(69));
        assert!(item.has_flag(ItemFlag::Fractured));
        assert!(item.has_advanced_mods);
        assert_eq!(item.note.as_deref(), Some("~b/o 3.5 divine"));
        assert_eq!(item.defences.as_ref().unwrap().energy_shield, Some(356));
        assert_eq!(item.max_links(), 4);

        assert_eq!(item.mods.len(), 4);
        assert_eq!(item.mods[0].kind, ModKind::Fractured);
        assert_eq!(item.mods[0].text, "+44% to Fire Resistance");
        assert_eq!(item.mods[0].values, vec![44.0]);
        let t0 = item.mods[0].tier.as_ref().unwrap();
        assert_eq!(t0.slot, Some(AffixSlot::Suffix));
        assert_eq!(t0.tier, Some(1));
        assert_eq!(t0.badge_label().as_deref(), Some("S1"));
        assert_eq!(t0.ranges, vec![(42.0, 45.0)]);
        assert!((t0.roll_percentile.unwrap() - (2.0 / 3.0)).abs() < 1e-6);

        assert_eq!(item.mods[3].kind, ModKind::Crafted);
        assert_eq!(item.mods[3].text, "+62 to maximum Life");
    }

    #[test]
    fn fingerprint_ignores_note_line_changes() {
        let base = "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20";
        let with_note = format!("{base}\n--------\nNote: ~b/o 140 chaos");
        let a = parse_item_text(base).unwrap();
        let b = parse_item_text(&with_note).unwrap();
        assert_eq!(a.fingerprint, b.fingerprint);
    }

    #[test]
    fn computes_weapon_dps_across_physical_and_multiple_elemental_ranges() {
        let raw = "\
Item Class: Claws
Rarity: Rare
Blight Talons
Imperial Claw
--------
Claw
Quality: +20% (augmented)
Physical Damage: 100-200 (augmented)
Elemental Damage: 50-150 (augmented), 100-200 (augmented)
Chaos Damage: 20-40 (augmented)
Critical Strike Chance: 7.50% (augmented)
Attacks per Second: 2.00 (augmented)
--------
Item Level: 84
--------
+46 Life gained for each Enemy hit by Attacks (implicit)";

        let item = parse_item_text(raw).unwrap();
        let w = item.weapon.expect("weapon stats");
        assert!((w.phys_dps - 300.0).abs() < 1e-6);
        assert!((w.ele_dps - 500.0).abs() < 1e-6);
        assert!((w.chaos_dps - 60.0).abs() < 1e-6);
        assert!((w.total_dps - 860.0).abs() < 1e-6);
        assert_eq!(w.crit_chance, Some(7.5));
    }

    #[test]
    fn handles_negative_roll_ranges_and_constant_plus_ranged_mods() {
        let (clean, paired) =
            strip_inline_ranges_and_extract("-12(-15--10)% to Lightning Resistance");
        assert_eq!(clean, "-12% to Lightning Resistance");
        assert_eq!(
            paired,
            vec![RolledValue {
                value: -12.0,
                range: Some((-15.0, -10.0)),
            }]
        );
        let pct = compute_roll_percentile(&paired).unwrap();
        assert!((pct - 0.6).abs() < 1e-6);

        let (clean_const, paired_const) =
            strip_inline_ranges_and_extract("Every 4 seconds, Regenerate 15(12-18)% of Life");
        assert_eq!(clean_const, "Every 4 seconds, Regenerate 15% of Life");
        assert_eq!(
            paired_const,
            vec![
                RolledValue {
                    value: 4.0,
                    range: None,
                },
                RolledValue {
                    value: 15.0,
                    range: Some((12.0, 18.0)),
                },
            ]
        );
        let pct_const = compute_roll_percentile(&paired_const).unwrap();
        assert!((pct_const - 0.5).abs() < 1e-6);
    }

    #[test]
    fn skips_multiline_paren_reminders_and_handles_veiled_eldritch_and_unscalable() {
        let raw = "\
Item Class: Helmets\r
Rarity: Rare\r
Dread Crown\r
Hubris Circlet\r
--------\r
Item Level: 86\r
--------\r
{ Searing Exarch Implicit Modifier (Lesser) — Fire }\r
10(9-11)% increased Fire Damage (implicit) (unscalable)\r
--------\r
{ Prefix Modifier \"Unveiled\" (Rank: 1) — Life }\r
+60(55-60) to maximum Life\r
(Life determines how much damage you can take\r
before dying in combat)\r
{ Veiled Suffix }\r
Veiled Suffix\r
{ Unknown Header }\r
+20 to Strength";

        let item = parse_item_text(raw).unwrap();
        assert_eq!(item.mods.len(), 4);
        assert_eq!(item.mods[0].kind, ModKind::Implicit);
        assert_eq!(item.mods[0].text, "10% increased Fire Damage");
        assert_eq!(item.mods[1].tier.as_ref().unwrap().tier, Some(1));
        assert_eq!(
            item.mods[1].tier.as_ref().unwrap().roll_percentile,
            Some(1.0)
        );
        assert_eq!(item.mods[2].text, "Veiled Suffix");
        assert_eq!(
            item.mods[2].tier.as_ref().unwrap().slot,
            Some(AffixSlot::Suffix)
        );
        assert!(item.mods[3].tier.is_none());
        assert_eq!(item.mods[3].text, "+20 to Strength");
    }

    #[test]
    fn strips_unscalable_value_em_dash_suffix_on_unique_mods() {
        let raw = "\
Item Class: Body Armours
Rarity: Unique
Loreweave
Elegant Ringmail
--------
Item Level: 70
--------
+15 to all Attributes (implicit) — Unscalable Value
--------
Your Maximum Resistances are 80% — Unscalable Value
Has 6 Sockets - Unscalable Value
+20 to all Attributes";

        let item = parse_item_text(raw).unwrap();
        assert_eq!(item.mods.len(), 4);
        assert_eq!(item.mods[0].kind, ModKind::Implicit);
        assert_eq!(item.mods[0].text, "+15 to all Attributes");
        assert_eq!(item.mods[1].text, "Your Maximum Resistances are 80%");
        assert_eq!(item.mods[1].values, vec![80.0]);
        assert_eq!(item.mods[2].text, "Has 6 Sockets");
        assert_eq!(item.mods[2].values, vec![6.0]);
        assert_eq!(item.mods[3].text, "+20 to all Attributes");
    }

    #[test]
    fn parses_poe2_per_element_weapon_damage_lines() {
        let raw = "\
Item Class: Quarterstaves
Rarity: Rare
Elemental Rod
Expert Gothic Quarterstaff
--------
Fire Damage: 20-40 (augmented)
Cold Damage: 30-50 (augmented)
Lightning Damage: 10-90 (augmented)
Critical Hit Chance: 10.00%
Attacks per Second: 1.50
--------
Item Level: 80";

        let item = parse_item_text(raw).unwrap();
        assert_eq!(item.game_hint, Some(Game::Poe2));
        let w = item.weapon.expect("weapon stats");
        assert!((w.phys_dps - 0.0).abs() < 1e-6);
        assert!((w.ele_dps - 180.0).abs() < 1e-6);
        assert!((w.total_dps - 180.0).abs() < 1e-6);
    }

    #[test]
    fn skips_jewel_and_flask_property_headers_and_implicit_only_unique_flavor() {
        let jewel = "\
Item Class: Jewels
Rarity: Unique
Watcher's Eye
Prismatic Jewel
--------
Limited to: 1
Radius: Medium
--------
Item Level: 86
--------
+5% to maximum Energy Shield
--------
You cannot outrun what watches from within, since 1339.";
        let parsed_jewel = parse_item_text(jewel).unwrap();
        assert_eq!(parsed_jewel.mods.len(), 1);
        assert_eq!(parsed_jewel.mods[0].text, "+5% to maximum Energy Shield");

        let implicit_only = "\
Item Class: Belts
Rarity: Unique
String of Servitude
Heavy Belt
--------
Item Level: 83
--------
+48% to all Elemental Resistances (implicit)
--------
A leash worn willingly is still a leash.
--------
Corrupted";
        let parsed_belt = parse_item_text(implicit_only).unwrap();
        assert_eq!(parsed_belt.mods.len(), 1);
        assert_eq!(parsed_belt.mods[0].kind, ModKind::Implicit);
        assert!(parsed_belt.has_flag(ItemFlag::Corrupted));

        let flask = "\
Item Class: Utility Flasks
Rarity: Magic
Experimenter's Quicksilver Flask of the Cheetah
--------
Lasts 6.00 Seconds
Consumes 30 of 60 Charges on use
Currently has 0 Charges
40% increased Movement Speed
--------
Item Level: 84
--------
32% increased Duration";
        let parsed_flask = parse_item_text(flask).unwrap();
        assert_eq!(parsed_flask.mods.len(), 1);
        assert_eq!(parsed_flask.mods[0].text, "32% increased Duration");
    }

    #[test]
    fn parses_vaal_impurity_and_standalone_vaal_breach() {
        let impurity = "\
Item Class: Skill Gems
Rarity: Gem
Purity of Fire
--------
Level: 20 (Max)
--------
Vaal Impurity of Fire
--------
Corrupted";
        let parsed_imp = parse_item_text(impurity).unwrap();
        assert_eq!(parsed_imp.name, "Vaal Impurity of Fire");
        assert!(parsed_imp.has_flag(ItemFlag::Vaal));
        assert_eq!(parsed_imp.game_hint, Some(Game::Poe1));

        let breach = "\
Item Class: Skill Gems
Rarity: Gem
Vaal Breach
--------
Level: 1 (Max)
--------
Corrupted";
        let parsed_breach = parse_item_text(breach).unwrap();
        assert_eq!(parsed_breach.name, "Vaal Breach");
        assert!(parsed_breach.has_flag(ItemFlag::Vaal));
        assert_eq!(parsed_breach.game_hint, Some(Game::Poe1));
    }

    #[test]
    fn normalizes_blighted_superior_synthesised_bases_catalysts_defences_sockets_and_flags() {
        let normal_blighted = "\
Item Class: Maps
Rarity: Normal
Superior Blighted Crimson Temple Map
--------
Map Tier: 16
Quality: +20% (augmented)";
        let nb = parse_item_text(normal_blighted).unwrap();
        assert_eq!(nb.name, "Blighted Crimson Temple Map");
        assert_eq!(nb.base_type, "Crimson Temple Map");
        assert!(nb.has_flag(ItemFlag::Blighted));

        let rich_gear = "\
Item Class: Shields
Rarity: Unique (Foil)
Superior Synthesised Titanium Spirit Shield
--------
Quality (Life and Mana Modifiers): +20% (augmented)
Armour: 120
Evasion Rating: 240
Ward: 95
Chance to Block: 28%
--------
Sockets: R-G-B W A DV
--------
Item Level: 86
--------
Mirrored
Split
Relic Unique";
        let g = parse_item_text(rich_gear).unwrap();
        assert_eq!(g.base_type, "Titanium Spirit Shield");
        assert!(g.has_flag(ItemFlag::Synthesised));
        assert!(g.has_flag(ItemFlag::Foil));
        assert!(g.has_flag(ItemFlag::Mirrored));
        assert!(g.has_flag(ItemFlag::Split));
        assert_eq!(g.quality, Some(20));
        assert_eq!(g.quality_type.as_deref(), Some("Life and Mana Modifiers"));
        let d = g.defences.as_ref().unwrap();
        assert_eq!(d.armour, Some(120));
        assert_eq!(d.evasion, Some(240));
        assert_eq!(d.ward, Some(95));
        assert_eq!(d.block_chance, Some(28));
        let s = g.sockets.as_ref().unwrap();
        assert_eq!(s.count, 6);
        assert_eq!(s.max_links, 3);
        assert_eq!(s.groups.len(), 4);
        assert_eq!(s.groups[2], vec![SocketColour::Abyss]);
        assert_eq!(s.groups[3], vec![SocketColour::Delve]);
    }

    #[test]
    fn handles_unmet_requirements_poe2_requires_grants_skill_abyss_jewels_and_charms() {
        let unmet_unique_real = "\
Item Class: Belts
Rarity: Unique
Mageblood
Heavy Belt
--------
Requirements:
Level: 44
--------
Item Level: 85
--------
You cannot use this item. Its stats will be ignored
--------
+35 to Strength (implicit)
--------
Magic Utility Flasks cannot be Used
Leftmost 4 Magic Utility Flasks constantly apply their Flask Effects to you
--------
Wait not for the storm.";
        let mb = parse_item_text(unmet_unique_real).unwrap();
        assert_eq!(mb.mods.len(), 3);
        assert_eq!(mb.mods[0].kind, ModKind::Implicit);
        assert_eq!(mb.mods[1].text, "Magic Utility Flasks cannot be Used");

        let poe2_sceptre = "\
Item Class: Sceptres
Rarity: Unique
Sacred Flame
Shrine Sceptre
--------
Spirit: 100
--------
Requires: Level 72, 110 Int
--------
Grants Skill: Level 18 Purity of Fire
--------
Item Level: 81
--------
Allies in your Presence Gain 48% of Damage as Extra Fire Damage
Enemies in your Presence Resist Elemental Damage based on their Lowest Resistance
--------
The flame spares none.";
        let sc = parse_item_text(poe2_sceptre).unwrap();
        assert_eq!(sc.game_hint, Some(Game::Poe2));
        assert_eq!(sc.required_level, Some(72));
        assert_eq!(sc.mods.len(), 2);
        assert!(sc.mods[0].text.contains("48% of Damage as Extra Fire"));

        let abyss_unique = "\
Item Class: Abyss Jewels
Rarity: Unique
Amanamu's Gaze
Ghastly Eye Jewel
--------
Abyss
--------
Item Level: 84
--------
+6% to Damage over Time Multiplier with Minions per Ghastly Eye Jewel affecting you, up to +30%
--------
The depths look back.
--------
Place into an Abyssal Socket on an Item or into an allocated Jewel Socket on the Passive Skill Tree.";
        let ab = parse_item_text(abyss_unique).unwrap();
        assert_eq!(ab.game_hint, Some(Game::Poe1));
        assert_eq!(ab.mods.len(), 1);
        assert!(ab.mods[0].text.contains("Damage over Time Multiplier"));

        let poe2_charm = "\
Item Class: Charms
Rarity: Magic
Thawing Charm of the Bear
--------
Lasts 3.00 Seconds
Consumes 40 of 80 Charges on use
Currently has 80 Charges
--------
Requires: Level 32
--------
Item Level: 68
--------
24% increased Duration
--------
Used automatically when you become Frozen. Recharges when you kill monsters.";
        let ch = parse_item_text(poe2_charm).unwrap();
        assert_eq!(ch.game_hint, Some(Game::Poe2));
        assert_eq!(ch.required_level, Some(32));
        assert_eq!(ch.mods.len(), 1);
        assert_eq!(ch.mods[0].text, "24% increased Duration");
    }

    #[test]
    fn preserves_synthesised_map_magic_blight_poe2_hints_voices_and_status_lines() {
        // Cortex preserves base_type "Synthesised Map" without setting ItemFlag::Synthesised.
        let cortex = parse_item_text(
            "Item Class: Maps\nRarity: Unique\nCortex\nSynthesised Map\n--------\nMap Tier: 16\n--------\nArea is inhabited by Synthesised Monsters",
        )
        .unwrap();
        assert_eq!(cortex.base_type, "Synthesised Map");
        assert!(!cortex.has_flag(ItemFlag::Synthesised));

        // Magic Blighted / Blight-ravaged maps detect mid-name prefixes.
        let magic_blighted = parse_item_text(
            "Item Class: Maps\nRarity: Magic\nBountiful Blighted Crimson Temple Map of Smothering\n--------\nMap Tier: 16",
        )
        .unwrap();
        assert!(magic_blighted.has_flag(ItemFlag::Blighted));
        assert!(!magic_blighted.has_flag(ItemFlag::BlightRavaged));

        let magic_ravaged = parse_item_text(
            "Item Class: Maps\nRarity: Magic\nBountiful Blight-ravaged Crimson Temple Map of Smothering\n--------\nMap Tier: 16",
        )
        .unwrap();
        assert!(magic_ravaged.has_flag(ItemFlag::BlightRavaged));

        // Only Normal Waystones are commodities; Magic/Rare Waystones are not.
        let normal_ws = parse_item_text(
            "Item Class: Waystones\nRarity: Normal\nWaystone (Tier 15)\n--------\nWaystone Tier: 15",
        )
        .unwrap();
        assert!(normal_ws.is_commodity());
        let rare_ws = parse_item_text(
            "Item Class: Waystones\nRarity: Rare\nRuin Path\nWaystone (Tier 15)\n--------\nWaystone Tier: 15",
        )
        .unwrap();
        assert!(!rare_ws.is_commodity());

        // PoE 2 single-line `Requires:` sets Poe2 hint; PoE 2 gem `Sockets:` does not force Poe1.
        let poe2_ring = parse_item_text(
            "Item Class: Rings\nRarity: Rare\nViper Band\nRuby Ring\n--------\nRequires: Level 60\n--------\nItem Level: 80",
        )
        .unwrap();
        assert_eq!(poe2_ring.game_hint, Some(Game::Poe2));

        let poe2_gem = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20\n--------\nSockets: G G G\n--------\nRequires: Level 72, 100 Int",
        )
        .unwrap();
        assert_eq!(poe2_gem.game_hint, Some(Game::Poe2));

        // Enchant-only Unique (Voices) skips trailing flavor text instead of parsing it as explicit mod.
        let voices = parse_item_text(
            "Item Class: Jewels\nRarity: Unique\nVoices\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 3 Jewel Socket Passive Skills (enchant)\nAdds 3 Small Passive Skills which grant nothing (enchant)\n--------\nOnly a madman would ignore a voice of reason.",
        )
        .unwrap();
        assert_eq!(voices.mods.len(), 2);
        assert!(voices.mods.iter().all(|m| m.kind == ModKind::Enchant));

        // Sanctified/Scourged alongside Corrupted keep Corrupted flag, and Memory Strands is a property.
        let status_item = parse_item_text(
            "Item Class: Rings\nRarity: Rare\nDread Loop\nRuby Ring\n--------\nMemory Strands: 42\n--------\nItem Level: 85\n--------\n+40 to maximum Life\n--------\nSanctified\nCorrupted",
        )
        .unwrap();
        assert!(status_item.has_flag(ItemFlag::Corrupted));
        assert_eq!(status_item.mods.len(), 1);
        assert_eq!(status_item.mods[0].text, "+40 to maximum Life");
    }

    #[test]
    fn strips_poe2_advanced_magic_affixes_from_base_type() {
        let mitts = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts of the Whelpling
--------
Armour: 42
--------
Requires: Level 12, 22 Str
--------
Item Level: 15
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+15(10-19) to maximum Life
{ Suffix Modifier \"of the Whelpling\" (Tier: 8) — Elemental, Fire, Resistance }
+9(6-11)% to Fire Resistance",
        )
        .unwrap();
        assert_eq!(mitts.game_hint, Some(Game::Poe2));
        assert_eq!(mitts.name, "Hale Stocky Mitts of the Whelpling");
        assert_eq!(mitts.base_type, "Stocky Mitts");
        assert!(mitts.has_clean_base_type());

        let belt = parse_item_text(
            "\
Item Class: Belts
Rarity: Magic
Healthy Wide Belt of the Penguin
--------
Requires: Level 14
--------
Item Level: 18
--------
{ Prefix Modifier \"Healthy\" (Tier: 7) — Life }
+25(20-29) to maximum Life
{ Suffix Modifier \"of the Penguin\" (Tier: 8) — Elemental, Cold, Resistance }
+8(6-11)% to Cold Resistance",
        )
        .unwrap();
        assert_eq!(belt.name, "Healthy Wide Belt of the Penguin");
        assert_eq!(belt.base_type, "Wide Belt");
        assert!(belt.has_clean_base_type());

        let shield = parse_item_text(
            "\
Item Class: Shields
Rarity: Magic
Superior Crab's Rampart Tower Shield of the Narwhal
--------
Quality: +10% (augmented)
Armour: 120 (augmented)
Block chance: 26%
--------
Requires: Level 32, 60 Str
--------
Item Level: 35
--------
{ Prefix Modifier \"Crab's\" (Tier: 3) — Defences, Armour }
+45(40-50) to Armour
{ Suffix Modifier \"of the Narwhal\" (Tier: 2) — Defences }
+15(12-18)% increased Block chance",
        )
        .unwrap();
        assert_eq!(shield.name, "Crab's Rampart Tower Shield of the Narwhal");
        assert_eq!(shield.base_type, "Rampart Tower Shield");
        assert!(shield.has_clean_base_type());
    }

    #[test]
    fn strips_prefix_only_suffix_only_multiword_fractured_and_state_prefixed_magic_items() {
        // Prefix-only with Master Crafted suffix (crafted mod must not affect base_type).
        let prefix_only = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts
--------
Item Level: 70
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+12(10-15) to maximum Life
{ Master Crafted Suffix Modifier \"Upgraded\" — Elemental, Fire, Resistance }
+20(18-22)% to Fire Resistance (crafted)",
        )
        .unwrap();
        assert_eq!(prefix_only.name, "Hale Stocky Mitts");
        assert_eq!(prefix_only.base_type, "Stocky Mitts");
        assert!(prefix_only.has_clean_base_type());

        // Suffix-only PoE 2 magic item.
        let suffix_only = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Stocky Mitts of the Whelpling
--------
Item Level: 15
--------
{ Suffix Modifier \"of the Whelpling\" (Tier: 8) — Elemental, Fire, Resistance }
+9(6-11)% to Fire Resistance",
        )
        .unwrap();
        assert_eq!(suffix_only.name, "Stocky Mitts of the Whelpling");
        assert_eq!(suffix_only.base_type, "Stocky Mitts");
        assert!(suffix_only.has_clean_base_type());

        // Multi-word prefix + multi-word suffix + hybrid multi-line prefix (stripped once).
        let multiword = parse_item_text(
            "\
Item Class: Shields
Rarity: Magic
The Shaper's Rampart Tower Shield of the Polar Bear
--------
Item Level: 85
--------
{ Fractured Prefix Modifier \"The Shaper's\" (Tier: 1) — Defences, Armour }
+80(70-90) to Armour (fractured)
15(10-20)% increased Stun and Block Recovery (fractured)
{ Suffix Modifier \"of the Polar Bear\" (Tier: 1) — Elemental, Cold, Resistance }
+45(42-45)% to Cold Resistance",
        )
        .unwrap();
        assert_eq!(
            multiword.name,
            "The Shaper's Rampart Tower Shield of the Polar Bear"
        );
        assert_eq!(multiword.base_type, "Rampart Tower Shield");
        assert!(multiword.has_clean_base_type());
    }

    #[test]
    fn strips_state_prefixed_poe1_magic_items_and_is_idempotent() {
        // PoE 1 Magic Blighted map & mid-name Synthesised item & Cortex-style Synthesised Map.
        let poe1_blighted = parse_item_text(
            "\
Item Class: Maps
Rarity: Magic
Superior Bountiful Blighted Crimson Temple Map of Smothering
--------
Map Tier: 16
--------
{ Prefix Modifier \"Bountiful\" (Tier: 1) }
20% more Monster Life
{ Suffix Modifier \"of Smothering\" (Tier: 1) }
Players have 40% less Recovery Rate of Life and Energy Shield",
        )
        .unwrap();
        assert_eq!(
            poe1_blighted.name,
            "Bountiful Blighted Crimson Temple Map of Smothering"
        );
        assert_eq!(poe1_blighted.base_type, "Crimson Temple Map");
        assert!(poe1_blighted.has_flag(ItemFlag::Blighted));
        assert!(poe1_blighted.has_clean_base_type());

        let poe1_synth = parse_item_text(
            "\
Item Class: Helmets
Rarity: Magic
Hale Synthesised Hubris Circlet of the Tempest
--------
Item Level: 86
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+12(10-15) to maximum Life
{ Suffix Modifier \"of the Tempest\" (Tier: 2) — Elemental, Lightning, Resistance }
+38(36-41)% to Lightning Resistance",
        )
        .unwrap();
        assert_eq!(poe1_synth.base_type, "Hubris Circlet");
        assert!(poe1_synth.has_flag(ItemFlag::Synthesised));
        assert!(poe1_synth.has_clean_base_type());

        let poe1_synth_map = parse_item_text(
            "\
Item Class: Maps
Rarity: Magic
Bountiful Synthesised Map of Smothering
--------
Map Tier: 16
--------
{ Prefix Modifier \"Bountiful\" (Tier: 1) }
20% more Monster Life
{ Suffix Modifier \"of Smothering\" (Tier: 1) }
Players have 40% less Recovery Rate of Life and Energy Shield",
        )
        .unwrap();
        assert_eq!(poe1_synth_map.base_type, "Synthesised Map");
        assert!(!poe1_synth_map.has_flag(ItemFlag::Synthesised));

        // Suffix-only Magic Synthesised Map must not strip "Synthesised " in parse_header.
        let poe1_synth_map_suffix = parse_item_text(
            "\
Item Class: Maps
Rarity: Magic
Synthesised Map of Smothering
--------
Map Tier: 16
--------
{ Suffix Modifier \"of Smothering\" (Tier: 1) }
Players have 40% less Recovery Rate of Life and Energy Shield",
        )
        .unwrap();
        assert_eq!(poe1_synth_map_suffix.base_type, "Synthesised Map");
        assert!(!poe1_synth_map_suffix.has_flag(ItemFlag::Synthesised));
        assert!(poe1_synth_map_suffix.has_clean_base_type());

        // Idempotency even when the prefix matches the base type's leading word.
        let mut repeat_word = parse_item_text(
            "\
Item Class: Rings
Rarity: Magic
Iron Iron Ring
--------
Item Level: 20
--------
{ Prefix Modifier \"Iron\" (Tier: 5) — Attack }
Adds 1(1-2) to 4(3-5) Physical Damage to Attacks",
        )
        .unwrap();
        assert_eq!(repeat_word.base_type, "Iron Ring");
        assert!(!strip_magic_affixes(&mut repeat_word));
        assert_eq!(repeat_word.base_type, "Iron Ring");
    }

    #[test]
    fn resolves_standard_ctrl_c_magic_base_types_via_catalog_and_guards_edge_cases() {
        let known_bases = [
            "Mitts",
            "Stocky Mitts",
            "Belt",
            "Wide Belt",
            "Shield",
            "Tower Shield",
            "Rampart Tower Shield",
            "Quicksilver Flask",
            "Crimson Temple Map",
            "Hubris Circlet",
            "Waystone (Tier 15)",
            "Stocky",
        ];

        // All three PoE 2 Conquerors examples (Ctrl+C without advanced mod headers).
        let mut mitts = parse_item_text(
            "Item Class: Gloves\nRarity: Magic\nHale Stocky Mitts of the Whelpling\n--------\nRequires: Level 12\n--------\n+15 to maximum Life",
        )
        .unwrap();
        assert!(!mitts.has_clean_base_type());
        assert!(resolve_magic_base_type(&mut mitts, known_bases));
        assert_eq!(mitts.name, "Hale Stocky Mitts of the Whelpling");
        assert_eq!(mitts.base_type, "Stocky Mitts");
        assert!(mitts.has_clean_base_type());

        let mut belt = parse_item_text(
            "Item Class: Belts\nRarity: Magic\nHealthy Wide Belt of the Penguin\n--------\nRequires: Level 14",
        )
        .unwrap();
        assert!(resolve_magic_base_type(&mut belt, known_bases));
        assert_eq!(belt.base_type, "Wide Belt");

        let mut shield = parse_item_text(
            "Item Class: Shields\nRarity: Magic\nSuperior Crab's Rampart Tower Shield of the Narwhal\n--------\nRequires: Level 32",
        )
        .unwrap();
        assert!(resolve_magic_base_type(&mut shield, known_bases));
        assert_eq!(shield.name, "Crab's Rampart Tower Shield of the Narwhal");
        assert_eq!(shield.base_type, "Rampart Tower Shield");

        // Prefix-only, suffix-only, multi-word prefix, PoE 1 flask/map/synth, and PoE 2 waystone.
        let mut prefix_only = parse_item_text(
            "Item Class: Belts\nRarity: Magic\nThe Shaper's Wide Belt\n--------\nItem Level: 84",
        )
        .unwrap();
        assert!(resolve_magic_base_type(&mut prefix_only, known_bases));
        assert_eq!(prefix_only.base_type, "Wide Belt");

        let mut suffix_only = parse_item_text(
            "Item Class: Gloves\nRarity: Magic\nStocky Mitts of the Whelpling\n--------\nItem Level: 20",
        )
        .unwrap();
        assert!(resolve_magic_base_type(&mut suffix_only, known_bases));
        assert_eq!(suffix_only.base_type, "Stocky Mitts");

        let mut poe1_flask = parse_item_text(
            "Item Class: Utility Flasks\nRarity: Magic\nExperimenter's Quicksilver Flask of the Cheetah\n--------\nItem Level: 73",
        )
        .unwrap();
        assert!(resolve_magic_base_type(&mut poe1_flask, known_bases));
        assert_eq!(poe1_flask.base_type, "Quicksilver Flask");

        let mut poe1_synth = parse_item_text(
            "Item Class: Helmets\nRarity: Magic\nHale Synthesised Hubris Circlet of the Tempest\n--------\nItem Level: 86",
        )
        .unwrap();
        assert!(resolve_magic_base_type(&mut poe1_synth, known_bases));
        assert_eq!(poe1_synth.base_type, "Hubris Circlet");
        assert!(poe1_synth.has_flag(ItemFlag::Synthesised));

        let mut poe2_ws = parse_item_text(
            "Item Class: Waystones\nRarity: Magic\nBountiful Waystone (Tier 15) of Smothering\n--------\nWaystone Tier: 15",
        )
        .unwrap();
        assert!(resolve_magic_base_type(&mut poe2_ws, known_bases));
        assert_eq!(poe2_ws.base_type, "Waystone (Tier 15)");
    }

    #[test]
    fn catalog_magic_base_resolution_guards_suffix_traps_stale_catalogs_and_partial_headers() {
        let known_bases = ["Mitts", "Stocky Mitts", "Wide Belt", "Stocky"];

        // Must NOT match a base type hidden inside a trailing "of ..." suffix.
        let mut suffix_trap = parse_item_text(
            "Item Class: Belts\nRarity: Magic\nHale Unknown Base of the Wide Belt\n--------\nItem Level: 40",
        )
        .unwrap();
        assert!(!resolve_magic_base_type(&mut suffix_trap, known_bases));
        assert_eq!(suffix_trap.base_type, "Hale Unknown Base of the Wide Belt");

        // Must NOT shorten an already-clean Ctrl+Alt+C base_type against a stale catalog.
        let mut clean_adv = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts of the Whelpling
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+15(10-19) to maximum Life
{ Suffix Modifier \"of the Whelpling\" (Tier: 8) — Elemental, Fire, Resistance }
+9(6-11)% to Fire Resistance",
        )
        .unwrap();
        assert_eq!(clean_adv.base_type, "Stocky Mitts");
        assert!(!resolve_magic_base_type(&mut clean_adv, ["Mitts"]));
        assert_eq!(clean_adv.base_type, "Stocky Mitts");

        // Partially named Ctrl+Alt+C (unnamed Desecrated suffix) CAN still refine via catalog.
        let mut partial_adv = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts of the Whelpling
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+15(10-19) to maximum Life
{ Desecrated Suffix Modifier — Elemental, Fire, Resistance }
+9(6-11)% to Fire Resistance (desecrated)",
        )
        .unwrap();
        assert_eq!(partial_adv.base_type, "Stocky Mitts of the Whelpling");
        assert!(!partial_adv.has_clean_base_type());
        assert!(resolve_magic_base_type(&mut partial_adv, known_bases));
        assert_eq!(partial_adv.base_type, "Stocky Mitts");
        assert!(partial_adv.has_clean_base_type());

        // Unidentified Magic items are left untouched.
        let mut unid = parse_item_text(
            "Item Class: Gloves\nRarity: Magic\nStocky Mitts\n--------\nUnidentified",
        )
        .unwrap();
        assert!(unid.has_clean_base_type());
        assert!(!resolve_magic_base_type(&mut unid, ["Mitts"]));
        assert_eq!(unid.base_type, "Stocky Mitts");

        // Veiled Prefix/Suffix and slot-less unnamed headers count as unnamed so
        // partially stripped Magic items still refine via catalog.
        let mut veiled_suffix = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts of the Whelpling
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+15(10-19) to maximum Life
{ Veiled Suffix }
Veiled Suffix",
        )
        .unwrap();
        assert_eq!(veiled_suffix.base_type, "Stocky Mitts of the Whelpling");
        assert!(!veiled_suffix.has_clean_base_type());
        assert!(resolve_magic_base_type(&mut veiled_suffix, known_bases));
        assert_eq!(veiled_suffix.base_type, "Stocky Mitts");
        assert!(veiled_suffix.has_clean_base_type());

        let mut veiled_prefix = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts of the Whelpling
--------
{ Veiled Prefix }
Veiled Prefix
{ Suffix Modifier \"of the Whelpling\" (Tier: 8) — Elemental, Fire, Resistance }
+9(6-11)% to Fire Resistance",
        )
        .unwrap();
        assert_eq!(veiled_prefix.base_type, "Hale Stocky Mitts");
        assert!(!veiled_prefix.has_clean_base_type());
        assert!(resolve_magic_base_type(&mut veiled_prefix, known_bases));
        assert_eq!(veiled_prefix.base_type, "Stocky Mitts");
        assert!(veiled_prefix.has_clean_base_type());

        let mut slotless_unnamed = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts of the Whelpling
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+15(10-19) to maximum Life
{ Modifier — Elemental, Fire, Resistance }
+9(6-11)% to Fire Resistance",
        )
        .unwrap();
        assert_eq!(slotless_unnamed.base_type, "Stocky Mitts of the Whelpling");
        assert!(!slotless_unnamed.has_clean_base_type());
        assert!(resolve_magic_base_type(&mut slotless_unnamed, known_bases));
        assert_eq!(slotless_unnamed.base_type, "Stocky Mitts");
        assert!(slotless_unnamed.has_clean_base_type());
    }

    #[test]
    fn rare_affix_cap_distinguishes_jewels_gear_and_non_standard_classes() {
        let helmet = parse_item_text(
            "Item Class: Helmets\nRarity: Rare\nBramble Crown\nHubris Circlet\n--------\nItem Level: 84",
        )
        .unwrap();
        assert_eq!(rare_affix_cap(&helmet), Some(3));

        let jewel = parse_item_text(
            "Item Class: Jewels\nRarity: Rare\nHypnotic Eye\nCobalt Jewel\n--------\nItem Level: 84",
        )
        .unwrap();
        assert_eq!(rare_affix_cap(&jewel), Some(2));

        for (class, base, extra) in [
            ("Utility Flasks", "Quicksilver Flask", ""),
            ("Maps", "Cemetery Map", "Map Tier: 16\n"),
            ("Waystones", "Waystone (Tier 15)", "Waystone Tier: 15\n"),
            ("Trinkets", "Thief's Trinket", ""),
            ("Heist Gear", "Foliate Brooch", ""),
            ("Precursor Tablets", "Breach Precursor Tablet", ""),
            ("Relics", "Urn Relic", ""),
            ("Sanctified Relics", "Sanctified Urn Relic", ""),
        ] {
            let item = parse_item_text(&format!(
                "Item Class: {class}\nRarity: Rare\nTest Name\n{base}\n--------\n{extra}Item Level: 83"
            ))
            .unwrap();
            assert_eq!(
                rare_affix_cap(&item),
                None,
                "{class} should not have a standard rare affix cap"
            );
        }

        // Fail closed when any counted rare affix lacks a parsed Prefix/Suffix slot.
        let slotless_rare = parse_item_text(
            "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Item Level: 86
--------
{ Prefix Modifier \"Incandescent\" (Tier: 1) }
+64(55-68) to maximum Energy Shield
{ Modifier }
+40% to Fire Resistance",
        )
        .unwrap();
        assert_eq!(count_rare_affix_slots(&slotless_rare), None);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn parses_poe1_imbued_skill_gems_across_enchant_and_property_formats() {
        // Enchant line form (`Supported by Level N <Support> (enchant)`).
        let enchant_gem = parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Arc
--------
Spell, Chaining, Lightning
Level: 20 (Max)
Quality: +20% (augmented)
--------
Supported by Level 1 Returning Projectiles (enchant)
--------
Corrupted",
        )
        .unwrap();
        assert_eq!(enchant_gem.game_hint, Some(Game::Poe1));
        assert_eq!(enchant_gem.rarity, ItemRarity::Gem);
        assert_eq!(enchant_gem.name, "Arc");
        assert!(enchant_gem.has_flag(ItemFlag::Corrupted));
        let gem = enchant_gem.gem.as_ref().expect("gem metadata");
        assert_eq!(gem.level, 20);
        assert!(gem.is_max_level);
        assert_eq!(gem.quality, 20);
        assert!(!gem.is_uncut);
        assert_eq!(gem.imbued_support.as_deref(), Some("Returning Projectiles"));

        // Advanced Ctrl+Alt+C gem enchant block without trailing `(enchant)` tag.
        let adv_enchant = parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Arc of Surging
--------
Level: 20
Quality: +20%
--------
{ Enchant Modifier }
Supported by Level 1(1-1) Awakened Spell Echo Support",
        )
        .unwrap();
        assert_eq!(adv_enchant.game_hint, Some(Game::Poe1));
        assert_eq!(adv_enchant.name, "Arc of Surging");
        assert_eq!(
            adv_enchant.gem.as_ref().unwrap().imbued_support.as_deref(),
            Some("Awakened Spell Echo Support")
        );

        // `Imbued Support by Level N <Support>` with and without `(enchant)`.
        let imbued_by_enchant = parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Spark
--------
Level: 20
--------
Imbued Support by Level 1 Empower Support (enchant)",
        )
        .unwrap();
        assert_eq!(imbued_by_enchant.game_hint, Some(Game::Poe1));
        assert_eq!(
            imbued_by_enchant
                .gem
                .as_ref()
                .unwrap()
                .imbued_support
                .as_deref(),
            Some("Empower Support")
        );

        let imbued_by_plain = parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Spark
--------
Level: 20
--------
Imbued Support by Level 1 Empower",
        )
        .unwrap();
        assert_eq!(imbued_by_plain.game_hint, Some(Game::Poe1));
        assert_eq!(
            imbued_by_plain
                .gem
                .as_ref()
                .unwrap()
                .imbued_support
                .as_deref(),
            Some("Empower")
        );

        // Property/dedicated line forms (`Imbued Support:` with/without `(Level N)`, `Imbued:`).
        for (line, expected) in [
            (
                "Imbued Support: Returning Projectiles Support",
                "Returning Projectiles Support",
            ),
            (
                "Imbued Support: Returning Projectiles Support (Level 1)",
                "Returning Projectiles Support",
            ),
            (
                "Imbued Support: Level 1 Returning Projectiles",
                "Returning Projectiles",
            ),
            (
                "Imbued Support: Returning Projectiles Level 1",
                "Returning Projectiles",
            ),
            ("Imbued: Empower Support", "Empower Support"),
            ("Imbued: Empower (Level 1)", "Empower"),
        ] {
            let in_props = parse_item_text(&format!(
                "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20\n{line}"
            ))
            .unwrap();
            assert_eq!(in_props.game_hint, Some(Game::Poe1));
            assert_eq!(
                in_props.gem.as_ref().unwrap().imbued_support.as_deref(),
                Some(expected),
                "property-section line failed: {line}"
            );

            let standalone = parse_item_text(&format!(
                "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20\n--------\n{line}"
            ))
            .unwrap();
            assert_eq!(standalone.game_hint, Some(Game::Poe1));
            assert_eq!(
                standalone.gem.as_ref().unwrap().imbued_support.as_deref(),
                Some(expected),
                "standalone-section line failed: {line}"
            );
        }

        // Vaal imbued skill gem preserves Vaal promotion + imbued support.
        let vaal_imbued = parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Arc
--------
Spell, Chaining, Lightning, Vaal
Level: 21 (Max)
Quality: +20% (augmented)
--------
Supported by Level 1 Empower (enchant)
--------
Vaal Arc
--------
Corrupted",
        )
        .unwrap();
        assert_eq!(vaal_imbued.game_hint, Some(Game::Poe1));
        assert_eq!(vaal_imbued.name, "Vaal Arc");
        assert!(vaal_imbued.has_flag(ItemFlag::Vaal));
        assert!(vaal_imbued.has_flag(ItemFlag::Corrupted));
        assert_eq!(
            vaal_imbued.gem.as_ref().unwrap().imbued_support.as_deref(),
            Some("Empower")
        );

        // Normal gem prose, plain support gems, and PoE 2 uncut gems stay `imbued_support: None`.
        let normal_prose = parse_item_text(
            "\
Item Class: Skill Gems
Rarity: Gem
Arc
--------
Level: 20
--------
Supported by Level 10 Arcane Surge prose without enchant tag.",
        )
        .unwrap();
        assert_eq!(normal_prose.gem.as_ref().unwrap().imbued_support, None);

        let support_gem = parse_item_text(
            "\
Item Class: Support Gems
Rarity: Gem
Returning Projectiles Support
--------
Level: 20
Quality: +20%
--------
Supports projectile skills. Projectiles return to you.",
        )
        .unwrap();
        assert_eq!(support_gem.gem.as_ref().unwrap().imbued_support, None);

        let uncut_poe2 = parse_item_text(
            "\
Item Class: Uncut Skill Gems
Rarity: Currency
Uncut Skill Gem
--------
Level: 19",
        )
        .unwrap();
        assert_eq!(uncut_poe2.game_hint, Some(Game::Poe2));
        assert_eq!(uncut_poe2.gem.as_ref().unwrap().imbued_support, None);

        // Non-gem equipment with `Supported by Level N ... (enchant)` does not become a gem.
        let enchanted_helm = parse_item_text(
            "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Item Level: 86
--------
Supported by Level 1 Returning Projectiles (enchant)",
        )
        .unwrap();
        assert_eq!(enchanted_helm.gem, None);

        // `ParsedGem` omits `imbued_support` on JSON when `None` and round-trips when `Some`.
        let plain_json = serde_json::to_string(support_gem.gem.as_ref().unwrap()).unwrap();
        assert!(!plain_json.contains("imbued_support"));
        let decoded_legacy: ParsedGem = serde_json::from_str(&plain_json).unwrap();
        assert_eq!(decoded_legacy.imbued_support, None);

        let imbued_json = serde_json::to_string(enchant_gem.gem.as_ref().unwrap()).unwrap();
        assert!(imbued_json.contains("\"imbued_support\":\"Returning Projectiles\""));
        let decoded_imbued: ParsedGem = serde_json::from_str(&imbued_json).unwrap();
        assert_eq!(decoded_imbued, *enchant_gem.gem.as_ref().unwrap());
    }

    #[test]
    fn parses_sanctified_multiline_tags_soul_ripper_chronicle_and_negated_range_pct() {
        // Multi-line (enchant) on standard Ctrl+C Unique must not trip seen_explicit_section.
        let heist_unique = parse_item_text(
            "\
Item Class: Body Armours
Rarity: Unique
Shavronne's Wrappings
Occultist's Vestment
--------
Item Level: 84
--------
Explicit Defence Modifiers have 8% increased effect
200% increased Attribute Requirements (enchant)
--------
10% increased Spell Damage (implicit)
--------
150% increased Energy Shield
Chaos Damage does not bypass Energy Shield
--------
Shavronne's pride was her downfall.",
        )
        .unwrap();
        assert!(
            heist_unique
                .mods
                .iter()
                .any(|m| m.kind == ModKind::Enchant && m.text.contains("8% increased effect"))
        );
        assert!(heist_unique.mods.iter().any(
            |m| m.kind == ModKind::Explicit && m.text.contains("150% increased Energy Shield")
        ));

        // Soul Ripper explicit section with `Consumes ` after Item Level must not be swallowed.
        let soul_ripper = parse_item_text(
            "\
Item Class: Utility Flasks
Rarity: Unique
Soul Ripper
Quartz Flask
--------
Lasts 4.00 Seconds
Consumes 30 of 60 Charges on use
--------
Item Level: 83
--------
100% increased Charges used
Vaal Skills used during effect do not apply Soul Gain Prevention
Consumes Maximum Charges to use",
        )
        .unwrap();
        assert!(
            soul_ripper
                .mods
                .iter()
                .any(|m| m.text.contains("Consumes Maximum Charges to use"))
        );
        assert!(
            soul_ripper
                .mods
                .iter()
                .any(|m| m.text.contains("100% increased Charges used"))
        );

        // Chronicle of Atzoatl & Inscribed Ultimatum are not fungible commodities.
        let chronicle = parse_item_text(
            "Item Class: Misc Map Items\nRarity: Currency\nChronicle of Atzoatl\n--------\nArea Level: 83",
        )
        .unwrap();
        assert!(!chronicle.is_commodity());
        let ultimatum = parse_item_text(
            "Item Class: Misc Map Items\nRarity: Currency\nInscribed Ultimatum\n--------\nArea Level: 83",
        )
        .unwrap();
        assert!(!ultimatum.is_commodity());

        // Crafted-only Magic item has clean base_type; Sekhema Relics have no rare affix cap.
        let crafted_magic = parse_item_text(
            "Item Class: Rings\nRarity: Magic\nAmethyst Ring\n--------\nItem Level: 84\n--------\n+55 to maximum Life (crafted)",
        )
        .unwrap();
        assert!(crafted_magic.has_clean_base_type());
        let relic = parse_item_text(
            "Item Class: Sekhema Relics\nRarity: Rare\nAncient Urn\nUrn Relic\n--------\nItem Level: 80",
        )
        .unwrap();
        assert_eq!(rare_affix_cap(&relic), None);

        // Negated positive range `-7(6-7)` computes 1.0 percentile (not 0.0).
        let (clean, paired) = strip_inline_ranges_and_extract(
            "Non-Channelling Skills have -7(6-7) to Total Mana Cost",
        );
        assert_eq!(clean, "Non-Channelling Skills have -7 to Total Mana Cost");
        let pct = compute_roll_percentile(&paired).unwrap();
        assert!((pct - 1.0).abs() < 1e-6);

        // PoE 2 Sanctified flag parses cleanly.
        let sanc = parse_item_text(
            "Item Class: Rings\nRarity: Rare\nTest Band\nGold Ring\n--------\nItem Level: 82\n--------\nSanctified",
        )
        .unwrap();
        assert!(sanc.has_flag(ItemFlag::Sanctified));
    }

    #[test]
    fn parses_poe2_exceptional_prefix_and_preserves_exceptional_currencies() {
        let exceptional_sword = parse_item_text(
            "\
Item Class: Two Hand Swords
Rarity: Normal
Exceptional Holy Longsword
--------
Physical Damage: 79-131
Critical Hit Chance: 5.00%
Attacks per Second: 1.25
--------
Requires: Level 75, 95 Str, 67 Dex
--------
Sockets: S S S 
--------
Item Level: 82
--------
{ Implicit Modifier }
Purifies on Killing Blow",
        )
        .unwrap();
        assert_eq!(exceptional_sword.name, "Exceptional Holy Longsword");
        assert_eq!(exceptional_sword.base_type, "Holy Longsword");
        assert!(exceptional_sword.has_flag(ItemFlag::Exceptional));
        assert_eq!(exceptional_sword.game_hint, Some(Game::Poe2));
        assert_eq!(
            exceptional_sword.sockets.as_ref().map(|s| s.rune_sockets),
            Some(3)
        );

        let superior_exceptional = parse_item_text(
            "Item Class: Two Hand Swords\nRarity: Normal\nSuperior Exceptional Holy Longsword\n--------\nItem Level: 82",
        )
        .unwrap();
        assert_eq!(superior_exceptional.name, "Exceptional Holy Longsword");
        assert_eq!(superior_exceptional.base_type, "Holy Longsword");
        assert!(superior_exceptional.has_flag(ItemFlag::Exceptional));
        assert_eq!(superior_exceptional.game_hint, Some(Game::Poe2));

        let rare_exceptional = parse_item_text(
            "Item Class: Two Hand Swords\nRarity: Rare\nDoom Edge\nExceptional Holy Longsword\n--------\nItem Level: 82",
        )
        .unwrap();
        assert_eq!(rare_exceptional.name, "Doom Edge");
        assert_eq!(rare_exceptional.base_type, "Holy Longsword");
        assert!(rare_exceptional.has_flag(ItemFlag::Exceptional));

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
        assert_eq!(magic_exceptional.base_type, "Holy Longsword");
        assert!(magic_exceptional.has_flag(ItemFlag::Exceptional));
        assert!(magic_exceptional.has_clean_base_type());

        for currency_name in [
            "Exceptional Verisium",
            "Exceptional Eldritch Ember",
            "Exceptional Eldritch Ichor",
        ] {
            let parsed = parse_item_text(&format!(
                "Item Class: Stackable Currency\nRarity: Currency\n{currency_name}\n--------\nStack Size: 1/20"
            ))
            .unwrap();
            assert_eq!(parsed.name, currency_name);
            assert_eq!(parsed.base_type, currency_name);
            assert!(!parsed.has_flag(ItemFlag::Exceptional));
        }
    }
}

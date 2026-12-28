//! Persistent per-game loot filter profile schema, strictness presets,
//! colour themes, and Layer 1 / Layer 2 configuration types.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::filter_economy::FilterCategory;

/// Strictness preset governing tier thresholds, utility currency hiding,
/// map/waystone floors, crafting bases, and routine rare visibility.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterStrictness {
    /// Early league progression: low thresholds, show utility singles, C-tier sounds on.
    LeagueStart,
    /// Balanced endgame mapping (default).
    #[default]
    Standard,
    /// Juiced endgame mapping: higher floors, tighter rare and crafting base rules.
    Strict,
    /// High-investment speed farming: hide clutter aggressively, show top drops only.
    Uber,
}

impl FilterStrictness {
    /// All strictness presets in display order.
    pub const ALL: [Self; 4] = [Self::LeagueStart, Self::Standard, Self::Strict, Self::Uber];

    /// Human-readable preset label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LeagueStart => "League Start",
            Self::Standard => "Standard",
            Self::Strict => "Strict",
            Self::Uber => "Uber",
        }
    }
}

/// Colour theme for compiled `.filter` plates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterTheme {
    /// Default upgraded Path of Exile native drop-colour palette.
    ///
    /// Legacy and removed theme slugs deserialize here for config compatibility.
    #[default]
    #[serde(
        alias = "wraeclast_native",
        alias = "vaal_empire",
        alias = "vaal_azurite",
        alias = "kalguur_runes",
        alias = "kalandra_twilight",
        alias = "maraketh_vastiri",
        alias = "azmeri_wildwood"
    )]
    WraeclastClassic,
    /// Exarch & Eater (Eldritch Atlas): bioluminescent cyan, searing magma, abyssal cobalt, and Maven pink.
    #[serde(alias = "atlas_eldritch")]
    ExarchEater,
    /// Breach & Delirium (Nightmare): Breach magenta, Xoph fire, Delirium mist, Chayula violet, and Tul ice.
    BreachDelirium,
    /// Pastel: creamy macaron A plates, powdery dusty-pastel B plates, and soft twilight-slate C plates.
    Pastel,
    /// Kanagawa: sumi-ink darks, warm washi highlights, and ukiyo-e mineral pigments.
    Kanagawa,
}

impl FilterTheme {
    /// All available colour themes in display order.
    pub const ALL: [Self; 5] = [
        Self::WraeclastClassic,
        Self::ExarchEater,
        Self::BreachDelirium,
        Self::Pastel,
        Self::Kanagawa,
    ];

    /// Human-readable theme name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::WraeclastClassic => "Wraeclast Classic",
            Self::ExarchEater => "Exarch & Eater",
            Self::BreachDelirium => "Breach & Delirium",
            Self::Pastel => "Pastel",
            Self::Kanagawa => "Kanagawa",
        }
    }
}

/// Handling mode for Portal Scrolls and Scrolls of Wisdom.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollMode {
    /// Show single scrolls and stacks.
    Show,
    /// Hide single scrolls and show stacks (`StackSize >= 5`).
    #[default]
    Stacks,
    /// Hide all scrolls in endgame.
    Hide,
}

impl ScrollMode {
    /// All scroll modes in display order.
    pub const ALL: [Self; 3] = [Self::Show, Self::Stacks, Self::Hide];

    /// Human-readable mode label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Show => "Show",
            Self::Stacks => "Stacks",
            Self::Hide => "Hide",
        }
    }
}

/// Visibility mode for plain (non-crafting, non-tiered, non-jewel) endgame rares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlainRareMode {
    /// Show top endgame bases, jewellery (and PoE 2 offhands).
    TopAndJewellery,
    /// Show high-ilvl jewellery (`82+` PoE 1 / `78+` PoE 2) and top bases (`84+` / `81+`).
    #[default]
    JewelleryAndTop,
    /// Show top-tier `82+` / `84+` equipment bases only (jewels have dedicated Step 4 rules).
    JewelsAndTop,
    /// Hide plain endgame equipment & jewellery rares (protected crafting, tiered, and jewel rules still show).
    Hide,
}

impl PlainRareMode {
    /// All plain rare modes in display order.
    pub const ALL: [Self; 4] = [
        Self::TopAndJewellery,
        Self::JewelleryAndTop,
        Self::JewelsAndTop,
        Self::Hide,
    ];

    /// Human-readable mode label (game-neutral fallback).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TopAndJewellery => "All Jewellery + Top",
            Self::JewelleryAndTop => "High Jewellery + Top",
            Self::JewelsAndTop => "Top Bases Only",
            Self::Hide => "Hide",
        }
    }

    /// Game-specific player-facing label reflecting exact item-level and slot rules.
    #[must_use]
    pub const fn label_for(self, game: Game) -> &'static str {
        match (game, self) {
            (Game::Poe1, Self::TopAndJewellery) => "All Jewellery + Top",
            (Game::Poe1, Self::JewelleryAndTop) => "Jewellery 82+ & Top",
            (Game::Poe1, Self::JewelsAndTop) => "Top Bases 84+",
            (Game::Poe2, Self::TopAndJewellery) => "Jewellery, Offhands & Top",
            (Game::Poe2, Self::JewelleryAndTop) => "Jewellery 78+ & Top 81+",
            (Game::Poe2, Self::JewelsAndTop) => "Marquee & Top 82+",
            (_, Self::Hide) => "Hide",
        }
    }

    /// Terse tooltip describing which plain rares stay visible in `game`.
    #[must_use]
    pub const fn tooltip_for(self, game: Game) -> &'static str {
        match (game, self) {
            (Game::Poe1, Self::TopAndJewellery) => {
                "Show all rare jewellery and top endgame weapon and armour bases."
            }
            (Game::Poe1, Self::JewelleryAndTop) => {
                "Show ilvl 82+ rare jewellery and ilvl 84+ top endgame bases."
            }
            (Game::Poe1, Self::JewelsAndTop) => {
                "Show ilvl 84+ top endgame bases only (rare jewels stay visible)."
            }
            (Game::Poe2, Self::TopAndJewellery) => {
                "Show all rare jewellery, offhands, and top endgame bases."
            }
            (Game::Poe2, Self::JewelleryAndTop) => {
                "Show ilvl 78+ rare jewellery and ilvl 81+ top endgame bases."
            }
            (Game::Poe2, Self::JewelsAndTop) => {
                "Show marquee rare jewellery bases and ilvl 82+ top endgame bases."
            }
            (_, Self::Hide) => "Hide plain rare equipment and jewellery.",
        }
    }

    /// Stable slug string for `<select>` bindings.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::TopAndJewellery => "top_and_jewellery",
            Self::JewelleryAndTop => "jewellery_and_top",
            Self::JewelsAndTop => "jewels_and_top",
            Self::Hide => "hide",
        }
    }

    /// Parses a `<select>` slug back into a [`PlainRareMode`].
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "top_and_jewellery" => Some(Self::TopAndJewellery),
            "jewellery_and_top" => Some(Self::JewelleryAndTop),
            "jewels_and_top" => Some(Self::JewelsAndTop),
            "hide" => Some(Self::Hide),
            _ => None,
        }
    }
}

/// PoE 2 salvageable gear (`Quality > 0` or `Sockets > 0`) handling mode.
///
/// Exceptional drops (extra-socket gear and `Quality > 20`) are always
/// protected regardless of this setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SalvageMode {
    /// Show all quality and socketed salvage gear.
    Show,
    /// Show only compact small-footprint salvage gear (`<= 2x2` or `1x4`).
    SmallFootprint,
    /// Hide routine salvage gear (exceptional drops stay protected).
    #[default]
    Hide,
}

impl SalvageMode {
    /// All salvage modes in display order.
    pub const ALL: [Self; 3] = [Self::Show, Self::SmallFootprint, Self::Hide];

    /// Human-readable mode label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Show => "Show",
            Self::SmallFootprint => "Small",
            Self::Hide => "Hide",
        }
    }
}

/// PoE 1 high-item-level crafting base highlighting mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Poe1CraftingBaseMode {
    /// Show priced `ilvl 84+` crafting bases.
    Ilvl84Plus,
    /// Show priced `ilvl 86+` crafting bases (`>= B` tier).
    #[default]
    Ilvl86Priced,
    /// Show only A/S-tier priced `ilvl 86+` crafting bases.
    Ilvl86HighOnly,
    /// Disable crafting base rules.
    Off,
}

impl Poe1CraftingBaseMode {
    /// All PoE 1 crafting base modes in display order.
    pub const ALL: [Self; 4] = [
        Self::Ilvl84Plus,
        Self::Ilvl86Priced,
        Self::Ilvl86HighOnly,
        Self::Off,
    ];

    /// Human-readable mode label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ilvl84Plus => "84+ All Bases",
            Self::Ilvl86Priced => "86+ Priced",
            Self::Ilvl86HighOnly => "86+ A/S Only",
            Self::Off => "Off",
        }
    }

    /// Stable slug string for `<select>` bindings.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Ilvl84Plus => "ilvl84_plus",
            Self::Ilvl86Priced => "ilvl86_priced",
            Self::Ilvl86HighOnly => "ilvl86_high_only",
            Self::Off => "off",
        }
    }

    /// Parses a `<select>` slug back into a [`Poe1CraftingBaseMode`].
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "ilvl84_plus" => Some(Self::Ilvl84Plus),
            "ilvl86_priced" => Some(Self::Ilvl86Priced),
            "ilvl86_high_only" => Some(Self::Ilvl86HighOnly),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// PoE 2 clean (`Normal` / `Magic`, uncorrupted) crafting base highlighting mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Poe2CraftingBaseMode {
    /// Show broad top equipment bases, marquee jewellery, and Breach Rings (`ilvl 80+`).
    #[serde(alias = "ilvl80_plus")]
    All80Plus,
    /// Show marquee jewellery and Breach Rings (`ilvl 81+`).
    #[default]
    #[serde(alias = "ilvl81_plus")]
    Jewellery81Plus,
    /// Show marquee jewellery and Breach Rings (`ilvl 82+`).
    #[serde(alias = "ilvl82_plus", alias = "ilvl82_top_only")]
    Jewellery82Plus,
    /// Show `ilvl 82+` top weapon, armour, and offhand crafting bases alongside marquee jewellery and Breach Rings.
    TopGear82Plus,
    /// Disable clean crafting base rules.
    Off,
}

impl Poe2CraftingBaseMode {
    /// All PoE 2 crafting base modes in display order.
    pub const ALL: [Self; 5] = [
        Self::All80Plus,
        Self::Jewellery81Plus,
        Self::Jewellery82Plus,
        Self::TopGear82Plus,
        Self::Off,
    ];

    /// Human-readable mode label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All80Plus => "All 80+",
            Self::Jewellery81Plus => "Jewellery 81+",
            Self::Jewellery82Plus => "Jewellery 82+",
            Self::TopGear82Plus => "82+ Top Gear",
            Self::Off => "Off",
        }
    }

    /// Stable slug string for `<select>` bindings.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::All80Plus => "all80_plus",
            Self::Jewellery81Plus => "jewellery81_plus",
            Self::Jewellery82Plus => "jewellery82_plus",
            Self::TopGear82Plus => "top_gear82_plus",
            Self::Off => "off",
        }
    }

    /// Parses a `<select>` slug back into a [`Poe2CraftingBaseMode`].
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "all80_plus" => Some(Self::All80Plus),
            "jewellery81_plus" => Some(Self::Jewellery81Plus),
            "jewellery82_plus" => Some(Self::Jewellery82Plus),
            "top_gear82_plus" => Some(Self::TopGear82Plus),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Visual tier assigned to a manually pinned `Always Show` item.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PinTier {
    /// `S · Tink` highlight.
    S,
    /// `A · High` highlight.
    #[default]
    A,
    /// `B · Mid` highlight.
    B,
    /// `C · Low` highlight.
    C,
}

impl PinTier {
    /// All pin tiers in descending visual prominence.
    pub const ALL: [Self; 4] = [Self::S, Self::A, Self::B, Self::C];

    /// Short display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
        }
    }
}

/// Override behavior for a [`ManualPin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PinAction {
    /// Always show this item at the chosen visual tier (above all economy rules).
    AlwaysShow {
        /// Highlight tier for the pinned item.
        tier: PinTier,
    },
    /// Always hide this item (above all economy rules).
    AlwaysHide,
}

/// User-defined per-item override matching an exact `BaseType ==`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ManualPin {
    /// Exact in-game `BaseType` name.
    pub item_name: String,
    /// Override action (`AlwaysShow` or `AlwaysHide`).
    pub action: PinAction,
}

/// Per-category visibility and C-tier audio configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CategoryRuleConfig {
    /// Whether confident low-value items in this category may be hidden below `hide_below_base`.
    pub allow_hiding: bool,
    /// Whether visible C-tier items in this category play the soft C-tier alert sound.
    pub c_tier_sound: bool,
}

/// Editable Layer 1 economy cutoffs for a [`FilterProfile`].
///
/// `s_divine` is always in Divine Orbs. `a_value` is in Chaos Orbs for PoE 1
/// and Divine Orbs for PoE 2. `b_base` and `hide_below_base` are in the game's
/// primary base currency (Chaos Orbs for PoE 1, Exalted Orbs for PoE 2).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FilterThresholds {
    /// `S · Tink` cutoff in Divine Orbs.
    pub s_divine: f64,
    /// `A · High` cutoff (`c` in PoE 1, `div` in PoE 2).
    pub a_value: f64,
    /// `B · Mid` cutoff (`c` in PoE 1, `ex` in PoE 2).
    pub b_base: f64,
    /// `Hide below` cutoff and utility stack floor (`c` in PoE 1, `ex` in PoE 2).
    pub hide_below_base: f64,
}

/// PoE 1 endgame-specific Layer 2 filter settings.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Poe1EndgameConfig {
    /// Minimum map tier shown (`1` = all tiers shown, `14`, `16`).
    pub min_map_tier: u8,
    /// When `true` (`Uber`), restrict endgame maps to Tier 17, 8-mod corrupted T16, and influenced/guardian maps.
    pub t17_and_8mod_only: bool,
    /// Show non-unique 6-socket gear for Jeweller vendor value.
    pub show_six_sockets: bool,
    /// Show linked Red-Green-Blue chromatic vendor items.
    pub show_rgb: bool,
    /// High-ilvl crafting base highlighting mode.
    pub crafting_bases: Poe1CraftingBaseMode,
    /// Minimum Memory Strands required to highlight an item (`0` disables; `1` means `> 0`).
    pub min_memory_strands: u8,
    /// Allow hiding cheap utility currency singles below `hide_below_base` while keeping `StackSize >= N` visible.
    pub hide_utility_singles: bool,
}

impl Default for Poe1EndgameConfig {
    fn default() -> Self {
        Self::for_preset(FilterStrictness::Standard)
    }
}

impl Poe1EndgameConfig {
    /// Returns canonical PoE 1 endgame defaults for `strictness`.
    #[must_use]
    pub const fn for_preset(strictness: FilterStrictness) -> Self {
        match strictness {
            FilterStrictness::LeagueStart => Self {
                min_map_tier: 1,
                t17_and_8mod_only: false,
                show_six_sockets: true,
                show_rgb: true,
                crafting_bases: Poe1CraftingBaseMode::Ilvl84Plus,
                min_memory_strands: 1,
                hide_utility_singles: false,
            },
            FilterStrictness::Standard => Self {
                min_map_tier: 1,
                t17_and_8mod_only: false,
                show_six_sockets: true,
                show_rgb: false,
                crafting_bases: Poe1CraftingBaseMode::Ilvl86Priced,
                min_memory_strands: 50,
                hide_utility_singles: true,
            },
            FilterStrictness::Strict => Self {
                min_map_tier: 16,
                t17_and_8mod_only: false,
                show_six_sockets: false,
                show_rgb: false,
                crafting_bases: Poe1CraftingBaseMode::Ilvl86HighOnly,
                min_memory_strands: 70,
                hide_utility_singles: true,
            },
            FilterStrictness::Uber => Self {
                min_map_tier: 16,
                t17_and_8mod_only: true,
                show_six_sockets: false,
                show_rgb: false,
                crafting_bases: Poe1CraftingBaseMode::Ilvl86HighOnly,
                min_memory_strands: 80,
                hide_utility_singles: true,
            },
        }
    }
}

/// PoE 2 endgame-specific Layer 2 filter settings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Poe2EndgameConfig {
    /// Minimum Waystone tier shown (`1` = all tiers shown, `11`, `14`, `15`).
    pub min_waystone_tier: u8,
    /// Minimum `UnidentifiedItemTier` highlighted (`2`..=`5`; Tier 5 always gets elevated highlight).
    pub min_unid_item_tier: u8,
    /// Minimum top-unique Divine value for auto-derived white Chancing bases (`None` disables).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chancing_min_divine: Option<f64>,
    /// Clean (`Normal` / `Magic`, uncorrupted) crafting base mode.
    pub clean_crafting_bases: Poe2CraftingBaseMode,
    /// Salvageable (`Quality > 0` or `Sockets > 0`) gear handling mode.
    pub salvage: SalvageMode,
    /// Minimum Uncut Skill Gem level shown (`1` = Any, `17`, `19`, `20`; also gates Uncut Spirit & Support Gems on `Uber`).
    pub min_uncut_gem_level: u8,
    /// Allow hiding cheap utility currency singles below `hide_below_base` while keeping `StackSize >= N` visible.
    pub hide_utility_singles: bool,
}

impl Default for Poe2EndgameConfig {
    fn default() -> Self {
        Self::for_preset(FilterStrictness::Standard)
    }
}

impl Poe2EndgameConfig {
    /// Returns canonical PoE 2 endgame defaults for `strictness`.
    #[must_use]
    pub const fn for_preset(strictness: FilterStrictness) -> Self {
        match strictness {
            FilterStrictness::LeagueStart => Self {
                min_waystone_tier: 1,
                min_unid_item_tier: 2,
                chancing_min_divine: Some(1.0),
                clean_crafting_bases: Poe2CraftingBaseMode::All80Plus,
                salvage: SalvageMode::Show,
                min_uncut_gem_level: 1,
                hide_utility_singles: false,
            },
            FilterStrictness::Standard => Self {
                min_waystone_tier: 1,
                min_unid_item_tier: 3,
                chancing_min_divine: Some(2.0),
                clean_crafting_bases: Poe2CraftingBaseMode::Jewellery81Plus,
                salvage: SalvageMode::Hide,
                min_uncut_gem_level: 17,
                hide_utility_singles: true,
            },
            FilterStrictness::Strict => Self {
                min_waystone_tier: 14,
                min_unid_item_tier: 4,
                chancing_min_divine: Some(5.0),
                clean_crafting_bases: Poe2CraftingBaseMode::Jewellery82Plus,
                salvage: SalvageMode::Hide,
                min_uncut_gem_level: 19,
                hide_utility_singles: true,
            },
            FilterStrictness::Uber => Self {
                min_waystone_tier: 15,
                min_unid_item_tier: 5,
                chancing_min_divine: Some(10.0),
                clean_crafting_bases: Poe2CraftingBaseMode::Jewellery82Plus,
                salvage: SalvageMode::Hide,
                min_uncut_gem_level: 20,
                hide_utility_singles: true,
            },
        }
    }
}

/// Optional campaign leveling configuration.
///
/// When `enabled` is `true`, endgame `Hide` rules are gated to `AreaLevel >= 68`
/// (PoE 1) / `>= 65` (PoE 2) and data-driven RePoE leveling progression bands
/// keep campaign upgrades visible below endgame.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LevelingConfig {
    /// Gate endgame `Hide` rules to `AreaLevel >= 68` (PoE 1) / `>= 65` (PoE 2)
    /// and emit data-driven campaign leveling rules below endgame.
    pub enabled: bool,
    /// Preferred weapon archetype slugs (e.g. `"bow"`, `"wand"`, `"quarterstaff"`).
    pub weapon_archetypes: Vec<String>,
    /// Preferred armour defense archetype slugs (e.g. `"str"`, `"dex"`, `"int"`, `"dex_int"`).
    pub defense_archetypes: Vec<String>,
    /// Optional PoE 1 preferred linked socket colours (e.g. `"BB"`, `"RGB"`, `"GGBB"`).
    pub socket_colours: String,
}

/// One selectable weapon or defense archetype option shared between compiler and UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArchetypeOption {
    /// Canonical RePoE archetype slug stored in [`LevelingConfig`].
    pub slug: &'static str,
    /// Compact human-readable chip label.
    pub label: &'static str,
}

/// Canonical campaign armour defense archetypes shared by PoE 1 and PoE 2.
pub const LEVELING_DEFENSE_ARCHETYPES: &[ArchetypeOption] = &[
    ArchetypeOption {
        slug: "str",
        label: "Armour",
    },
    ArchetypeOption {
        slug: "dex",
        label: "Evasion",
    },
    ArchetypeOption {
        slug: "int",
        label: "Energy Shield",
    },
    ArchetypeOption {
        slug: "str_dex",
        label: "AR / EV",
    },
    ArchetypeOption {
        slug: "str_int",
        label: "AR / ES",
    },
    ArchetypeOption {
        slug: "dex_int",
        label: "EV / ES",
    },
];

/// Canonical PoE 1 campaign weapon & offhand archetypes matching RePoE `weapon_archetype`.
pub const POE1_LEVELING_WEAPON_ARCHETYPES: &[ArchetypeOption] = &[
    ArchetypeOption {
        slug: "bow",
        label: "Bow",
    },
    ArchetypeOption {
        slug: "quiver",
        label: "Quiver",
    },
    ArchetypeOption {
        slug: "wand",
        label: "Wand",
    },
    ArchetypeOption {
        slug: "sceptre",
        label: "Sceptre",
    },
    ArchetypeOption {
        slug: "staff",
        label: "Staff",
    },
    ArchetypeOption {
        slug: "warstaff",
        label: "Warstaff",
    },
    ArchetypeOption {
        slug: "claw",
        label: "Claw",
    },
    ArchetypeOption {
        slug: "dagger",
        label: "Dagger",
    },
    ArchetypeOption {
        slug: "rune_dagger",
        label: "Rune Dagger",
    },
    ArchetypeOption {
        slug: "one_hand_sword",
        label: "1H Sword",
    },
    ArchetypeOption {
        slug: "two_hand_sword",
        label: "2H Sword",
    },
    ArchetypeOption {
        slug: "one_hand_axe",
        label: "1H Axe",
    },
    ArchetypeOption {
        slug: "two_hand_axe",
        label: "2H Axe",
    },
    ArchetypeOption {
        slug: "one_hand_mace",
        label: "1H Mace",
    },
    ArchetypeOption {
        slug: "two_hand_mace",
        label: "2H Mace",
    },
    ArchetypeOption {
        slug: "shield",
        label: "Shield",
    },
];

/// Canonical PoE 2 campaign weapon & offhand archetypes matching RePoE `weapon_archetype`.
pub const POE2_LEVELING_WEAPON_ARCHETYPES: &[ArchetypeOption] = &[
    ArchetypeOption {
        slug: "bow",
        label: "Bow",
    },
    ArchetypeOption {
        slug: "quiver",
        label: "Quiver",
    },
    ArchetypeOption {
        slug: "crossbow",
        label: "Crossbow",
    },
    ArchetypeOption {
        slug: "quarterstaff",
        label: "Quarterstaff",
    },
    ArchetypeOption {
        slug: "wand",
        label: "Wand",
    },
    ArchetypeOption {
        slug: "staff",
        label: "Staff",
    },
    ArchetypeOption {
        slug: "sceptre",
        label: "Sceptre",
    },
    ArchetypeOption {
        slug: "focus",
        label: "Focus",
    },
    ArchetypeOption {
        slug: "one_hand_mace",
        label: "1H Mace",
    },
    ArchetypeOption {
        slug: "two_hand_mace",
        label: "2H Mace",
    },
    ArchetypeOption {
        slug: "spear",
        label: "Spear",
    },
    ArchetypeOption {
        slug: "flail",
        label: "Flail",
    },
    ArchetypeOption {
        slug: "talisman",
        label: "Talisman",
    },
    ArchetypeOption {
        slug: "shield",
        label: "Shield",
    },
    ArchetypeOption {
        slug: "buckler",
        label: "Buckler",
    },
];

/// Returns the campaign weapon & offhand archetype options for `game`.
#[must_use]
pub const fn leveling_weapon_archetypes(game: Game) -> &'static [ArchetypeOption] {
    match game {
        Game::Poe1 => POE1_LEVELING_WEAPON_ARCHETYPES,
        Game::Poe2 => POE2_LEVELING_WEAPON_ARCHETYPES,
    }
}

/// Normalizes and validates a PoE 1 preferred leveling `SocketGroup` string.
///
/// Accepts an empty string (disabled) or 2 to 4 socket colour letters
/// (`R`, `G`, `B`, `W`, case-insensitive, whitespace trimmed).
///
/// # Errors
/// Returns a user-facing sentence if the input contains invalid characters or
/// has an unsupported length.
pub fn normalize_socket_colours(input: &str) -> Result<String, &'static str> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let upper = trimmed.to_ascii_uppercase();
    if !(2..=4).contains(&upper.len())
        || !upper
            .bytes()
            .all(|b| matches!(b, b'R' | b'G' | b'B' | b'W'))
    {
        return Err("Use 2 to 4 socket colour letters (R, G, B, W), such as BB or RGB.");
    }
    Ok(upper)
}

/// Complete persisted loot filter profile for one game (`Game::Poe1` or `Game::Poe2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterProfile {
    /// Game this profile compiles for.
    pub game: Game,
    /// League pinned to this filter (defaults to active softcore challenge league in desktop).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_league: Option<String>,
    /// Optional override for the folder where `avarum.filter` is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir_override: Option<String>,
    /// Active strictness preset.
    pub strictness: FilterStrictness,
    /// Active Wraeclast colour theme.
    pub theme: FilterTheme,
    /// Layer 1 editable value cutoffs.
    pub thresholds: FilterThresholds,
    /// When `true`, thin-listed items (`listings < 5` or thin CX) are never hidden.
    pub thin_listing_guard: bool,
    /// When `true`, prefer Currency Exchange 24-hour traded prices over stash listings.
    pub cx_liquidity_weighting: bool,
    /// Scroll of Wisdom and Portal Scroll handling.
    pub scrolls: ScrollMode,
    /// Minimum Gold stack size shown in endgame (`0` shows all gold).
    pub min_gold: u32,
    /// Visibility mode for plain endgame rares.
    pub plain_rares: PlainRareMode,
    /// Per-category hiding and C-tier sound toggles.
    pub categories: BTreeMap<FilterCategory, CategoryRuleConfig>,
    /// PoE 1 endgame controls.
    pub poe1: Poe1EndgameConfig,
    /// PoE 2 endgame controls.
    pub poe2: Poe2EndgameConfig,
    /// User manual item pins (`Always Show` / `Always Hide`).
    pub pins: Vec<ManualPin>,
    /// Optional campaign leveling configuration.
    pub leveling: LevelingConfig,
}

impl Default for FilterProfile {
    fn default() -> Self {
        Self::for_preset(Game::Poe1, FilterStrictness::Standard)
    }
}

impl FilterProfile {
    /// Returns the categories shown in the Layer 2 Category Matrix for `game`.
    #[must_use]
    pub const fn categories_for_game(game: Game) -> &'static [FilterCategory] {
        match game {
            Game::Poe1 => &[
                FilterCategory::Currency,
                FilterCategory::Fragment,
                FilterCategory::Scarab,
                FilterCategory::DivinationCard,
                FilterCategory::Essence,
                FilterCategory::Fossil,
                FilterCategory::Oil,
                FilterCategory::Delirium,
                FilterCategory::Omen,
                FilterCategory::Unique,
                FilterCategory::Gem,
                FilterCategory::Map,
                FilterCategory::CraftingBase,
                FilterCategory::ClusterJewel,
                FilterCategory::Other,
            ],
            Game::Poe2 => &[
                FilterCategory::Currency,
                FilterCategory::Fragment,
                FilterCategory::Essence,
                FilterCategory::Delirium,
                FilterCategory::Omen,
                FilterCategory::Socketable,
                FilterCategory::Unique,
                FilterCategory::Gem,
                FilterCategory::Map,
                FilterCategory::CraftingBase,
                FilterCategory::Other,
            ],
        }
    }

    /// Returns canonical Layer 1 thresholds for `(game, strictness)`.
    #[must_use]
    pub const fn preset_thresholds(game: Game, strictness: FilterStrictness) -> FilterThresholds {
        match (game, strictness) {
            (Game::Poe1, FilterStrictness::LeagueStart) => FilterThresholds {
                s_divine: 0.8,
                a_value: 15.0,
                b_base: 2.0,
                hide_below_base: 0.2,
            },
            (Game::Poe1, FilterStrictness::Standard) => FilterThresholds {
                s_divine: 1.0,
                a_value: 25.0,
                b_base: 3.0,
                hide_below_base: 0.5,
            },
            (Game::Poe1, FilterStrictness::Strict) => FilterThresholds {
                s_divine: 1.0,
                a_value: 40.0,
                b_base: 5.0,
                hide_below_base: 1.5,
            },
            (Game::Poe1, FilterStrictness::Uber) => FilterThresholds {
                s_divine: 1.0,
                a_value: 60.0,
                b_base: 10.0,
                hide_below_base: 4.0,
            },
            (Game::Poe2, FilterStrictness::LeagueStart) => FilterThresholds {
                s_divine: 0.8,
                a_value: 0.15,
                b_base: 2.0,
                hide_below_base: 0.5,
            },
            (Game::Poe2, FilterStrictness::Standard) => FilterThresholds {
                s_divine: 1.0,
                a_value: 0.2,
                b_base: 5.0,
                hide_below_base: 1.0,
            },
            (Game::Poe2, FilterStrictness::Strict) => FilterThresholds {
                s_divine: 1.0,
                a_value: 0.3,
                b_base: 10.0,
                hide_below_base: 3.0,
            },
            (Game::Poe2, FilterStrictness::Uber) => FilterThresholds {
                s_divine: 1.0,
                a_value: 0.5,
                b_base: 20.0,
                hide_below_base: 8.0,
            },
        }
    }

    /// Returns default per-category rule settings for `(category, strictness)`.
    #[must_use]
    pub const fn default_category_rule(
        category: FilterCategory,
        strictness: FilterStrictness,
    ) -> CategoryRuleConfig {
        let allow_hiding = !matches!(
            category,
            FilterCategory::Gem
                | FilterCategory::Map
                | FilterCategory::CraftingBase
                | FilterCategory::ClusterJewel
        );
        let c_tier_sound = matches!(strictness, FilterStrictness::LeagueStart);
        CategoryRuleConfig {
            allow_hiding,
            c_tier_sound,
        }
    }

    /// Builds a complete [`FilterProfile`] populated with canonical preset values.
    #[must_use]
    pub fn for_preset(game: Game, strictness: FilterStrictness) -> Self {
        let mut profile = Self {
            game,
            pinned_league: None,
            output_dir_override: None,
            strictness,
            theme: FilterTheme::WraeclastClassic,
            thresholds: Self::preset_thresholds(game, strictness),
            thin_listing_guard: true,
            cx_liquidity_weighting: true,
            scrolls: ScrollMode::Stacks,
            min_gold: 100,
            plain_rares: PlainRareMode::JewelleryAndTop,
            categories: BTreeMap::new(),
            poe1: Poe1EndgameConfig::for_preset(strictness),
            poe2: Poe2EndgameConfig::for_preset(strictness),
            pins: Vec::new(),
            leveling: LevelingConfig::default(),
        };
        profile.apply_preset(strictness);
        profile
    }

    /// Applies `strictness` preset values to this profile while preserving
    /// `pinned_league`, `output_dir_override`, `theme`, `pins`, and `leveling`.
    pub fn apply_preset(&mut self, strictness: FilterStrictness) {
        self.strictness = strictness;
        self.thresholds = Self::preset_thresholds(self.game, strictness);
        self.scrolls = match strictness {
            FilterStrictness::LeagueStart => ScrollMode::Show,
            FilterStrictness::Standard => ScrollMode::Stacks,
            FilterStrictness::Strict | FilterStrictness::Uber => ScrollMode::Hide,
        };
        self.min_gold = match self.game {
            Game::Poe1 => match strictness {
                FilterStrictness::LeagueStart => 0,
                FilterStrictness::Standard => 100,
                FilterStrictness::Strict => 300,
                FilterStrictness::Uber => 600,
            },
            Game::Poe2 => match strictness {
                FilterStrictness::LeagueStart => 0,
                FilterStrictness::Standard => 150,
                FilterStrictness::Strict => 400,
                FilterStrictness::Uber => 800,
            },
        };
        self.plain_rares = match (self.game, strictness) {
            (_, FilterStrictness::LeagueStart) => PlainRareMode::TopAndJewellery,
            (_, FilterStrictness::Standard) => PlainRareMode::JewelleryAndTop,
            (Game::Poe1, FilterStrictness::Strict | FilterStrictness::Uber)
            | (Game::Poe2, FilterStrictness::Uber) => PlainRareMode::Hide,
            (Game::Poe2, FilterStrictness::Strict) => PlainRareMode::JewelsAndTop,
        };
        self.categories.clear();
        for &cat in Self::categories_for_game(self.game) {
            self.categories
                .insert(cat, Self::default_category_rule(cat, strictness));
        }
        self.poe1 = Poe1EndgameConfig::for_preset(strictness);
        self.poe2 = Poe2EndgameConfig::for_preset(strictness);
    }

    /// Returns the effective [`CategoryRuleConfig`] for `category`.
    #[must_use]
    pub fn category_config(&self, category: FilterCategory) -> CategoryRuleConfig {
        self.categories
            .get(&category)
            .copied()
            .unwrap_or_else(|| Self::default_category_rule(category, self.strictness))
    }

    /// Returns `true` when cheap utility currency singles may be hidden.
    #[must_use]
    pub const fn hide_utility_singles(&self) -> bool {
        match self.game {
            Game::Poe1 => self.poe1.hide_utility_singles,
            Game::Poe2 => self.poe2.hide_utility_singles,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_match_specification_and_preserve_user_overrides() {
        let mut p1 = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        assert_eq!(p1.theme, FilterTheme::WraeclastClassic);
        assert!((p1.thresholds.s_divine - 1.0).abs() < f64::EPSILON);
        assert!((p1.thresholds.a_value - 25.0).abs() < f64::EPSILON);
        assert!((p1.thresholds.b_base - 3.0).abs() < f64::EPSILON);
        assert!((p1.thresholds.hide_below_base - 0.5).abs() < f64::EPSILON);
        assert_eq!(p1.min_gold, 100);
        assert_eq!(p1.poe1.min_map_tier, 1);
        assert!(p1.poe1.show_six_sockets);
        assert!(!p1.poe1.show_rgb);
        assert_eq!(p1.poe1.min_memory_strands, 50);

        let p1_ls = FilterProfile::for_preset(Game::Poe1, FilterStrictness::LeagueStart);
        assert_eq!(p1_ls.min_gold, 0);

        p1.theme = FilterTheme::Kanagawa;
        p1.pinned_league = Some("Settlers".to_owned());
        p1.pins.push(ManualPin {
            item_name: "Divine Orb".to_owned(),
            action: PinAction::AlwaysShow { tier: PinTier::S },
        });
        p1.apply_preset(FilterStrictness::Uber);
        assert_eq!(p1.theme, FilterTheme::Kanagawa);
        assert_eq!(p1.pinned_league.as_deref(), Some("Settlers"));
        assert_eq!(p1.pins.len(), 1);
        assert!((p1.thresholds.a_value - 60.0).abs() < f64::EPSILON);
        assert!((p1.thresholds.hide_below_base - 4.0).abs() < f64::EPSILON);
        assert_eq!(p1.min_gold, 600);
        assert_eq!(p1.plain_rares, PlainRareMode::Hide);
        assert!(p1.poe1.t17_and_8mod_only);

        let p2_ls = FilterProfile::for_preset(Game::Poe2, FilterStrictness::LeagueStart);
        assert_eq!(
            p2_ls.poe2.clean_crafting_bases,
            Poe2CraftingBaseMode::All80Plus
        );

        let p2_std = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        assert_eq!(p2_std.poe2.min_waystone_tier, 1);
        assert_eq!(
            p2_std.poe2.clean_crafting_bases,
            Poe2CraftingBaseMode::Jewellery81Plus
        );
        assert_eq!(p2_std.poe2.salvage, SalvageMode::Hide);
        assert_eq!(SalvageMode::default(), SalvageMode::Hide);
        assert_eq!(p2_std.min_gold, 150);

        let p2 = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        assert!((p2.thresholds.a_value - 0.3).abs() < f64::EPSILON);
        assert!((p2.thresholds.b_base - 10.0).abs() < f64::EPSILON);
        assert!((p2.thresholds.hide_below_base - 3.0).abs() < f64::EPSILON);
        assert_eq!(p2.min_gold, 400);
        assert_eq!(p2.poe2.min_waystone_tier, 14);
        assert_eq!(p2.poe2.min_unid_item_tier, 4);
        assert_eq!(p2.poe2.chancing_min_divine, Some(5.0));
        assert_eq!(
            p2.poe2.clean_crafting_bases,
            Poe2CraftingBaseMode::Jewellery82Plus
        );
        assert_eq!(p2.poe2.salvage, SalvageMode::Hide);
        assert_eq!(p2.poe2.min_uncut_gem_level, 19);
        assert_eq!(p2.plain_rares, PlainRareMode::JewelsAndTop);

        let p2_uber = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        assert_eq!(
            p2_uber.poe2.clean_crafting_bases,
            Poe2CraftingBaseMode::Jewellery82Plus
        );

        let json = serde_json::to_string(&p2).unwrap();
        let decoded: FilterProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, p2);

        // Legacy PoE 2 crafting base mode slugs deserialize cleanly (including old Uber preset).
        for (legacy, expected) in [
            ("\"ilvl80_plus\"", Poe2CraftingBaseMode::All80Plus),
            ("\"ilvl81_plus\"", Poe2CraftingBaseMode::Jewellery81Plus),
            ("\"ilvl82_plus\"", Poe2CraftingBaseMode::Jewellery82Plus),
            ("\"ilvl82_top_only\"", Poe2CraftingBaseMode::Jewellery82Plus),
        ] {
            let parsed: Poe2CraftingBaseMode = serde_json::from_str(legacy).unwrap();
            assert_eq!(parsed, expected);
        }

        // Every active theme round-trips through serde JSON cleanly.
        for theme in FilterTheme::ALL {
            let encoded = serde_json::to_string(&theme).unwrap();
            let decoded: FilterTheme = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, theme);
        }

        // All active slugs and removed/legacy theme slugs deserialize cleanly.
        for (raw, expected) in [
            ("\"wraeclast_classic\"", FilterTheme::WraeclastClassic),
            ("\"exarch_eater\"", FilterTheme::ExarchEater),
            ("\"breach_delirium\"", FilterTheme::BreachDelirium),
            ("\"pastel\"", FilterTheme::Pastel),
            ("\"kanagawa\"", FilterTheme::Kanagawa),
            ("\"wraeclast_native\"", FilterTheme::WraeclastClassic),
            ("\"atlas_eldritch\"", FilterTheme::ExarchEater),
            ("\"vaal_empire\"", FilterTheme::WraeclastClassic),
            ("\"vaal_azurite\"", FilterTheme::WraeclastClassic),
            ("\"kalguur_runes\"", FilterTheme::WraeclastClassic),
            ("\"kalandra_twilight\"", FilterTheme::WraeclastClassic),
            ("\"maraketh_vastiri\"", FilterTheme::WraeclastClassic),
            ("\"azmeri_wildwood\"", FilterTheme::WraeclastClassic),
        ] {
            let parsed: FilterTheme = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, expected);
        }
    }

    #[test]
    fn leveling_socket_colours_and_archetype_catalogs_validate_cleanly() {
        assert_eq!(normalize_socket_colours("").unwrap(), "");
        assert_eq!(normalize_socket_colours("   ").unwrap(), "");
        assert_eq!(normalize_socket_colours("bb").unwrap(), "BB");
        assert_eq!(normalize_socket_colours(" rgb ").unwrap(), "RGB");
        assert_eq!(normalize_socket_colours("ggbw").unwrap(), "GGBW");

        assert!(normalize_socket_colours("B").is_err());
        assert!(normalize_socket_colours("RGBBB").is_err());
        assert!(normalize_socket_colours("R1B").is_err());
        assert!(normalize_socket_colours("R\"B").is_err());

        assert!(
            leveling_weapon_archetypes(Game::Poe1)
                .iter()
                .any(|o| o.slug == "bow")
        );
        assert!(
            leveling_weapon_archetypes(Game::Poe2)
                .iter()
                .any(|o| o.slug == "quarterstaff")
        );
        assert!(
            !leveling_weapon_archetypes(Game::Poe1)
                .iter()
                .any(|o| o.slug == "quarterstaff")
        );
        assert_eq!(LEVELING_DEFENSE_ARCHETYPES.len(), 6);
    }

    #[test]
    fn plain_rare_and_crafting_base_modes_have_distinct_labels_and_slugs() {
        for mode in PlainRareMode::ALL {
            assert_eq!(PlainRareMode::from_slug(mode.slug()), Some(mode));
            assert_ne!(mode.label_for(Game::Poe1), "");
            assert_ne!(mode.label_for(Game::Poe2), "");
            assert_ne!(mode.tooltip_for(Game::Poe1), "");
            assert_ne!(mode.tooltip_for(Game::Poe2), "");
        }
        assert_ne!(
            PlainRareMode::TopAndJewellery.label_for(Game::Poe2),
            PlainRareMode::JewelleryAndTop.label_for(Game::Poe2)
        );
        assert_ne!(
            PlainRareMode::TopAndJewellery.label_for(Game::Poe1),
            PlainRareMode::JewelleryAndTop.label_for(Game::Poe1)
        );

        for mode in Poe1CraftingBaseMode::ALL {
            assert_eq!(Poe1CraftingBaseMode::from_slug(mode.slug()), Some(mode));
        }
        for mode in Poe2CraftingBaseMode::ALL {
            assert_eq!(Poe2CraftingBaseMode::from_slug(mode.slug()), Some(mode));
        }
    }
}

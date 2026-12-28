//! Seven loot filter colour themes (Wraeclast Classic + 6 faction palettes)
//! built on the 3-axis visual grammar: Drop Group hue, Subtype border/tint
//! accent, and `C (32) -> B (38) -> A (42) -> S (45)` contrast & size ramp.
//!
//! See `docs/FILTER_THEMES.md` for full palette authoring rules.

use crate::filter_economy::FilterCategory;
use crate::filter_profile::FilterTheme;

use crate::filter::ir::{BeamColor, MinimapShape, MinimapSize, Rarity, Rgba, StyleAction};

/// One of the 8 core drop-group hue families in a [`ThemePalette`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DropGroup {
    /// Core currencies, utility stacks, and Gold.
    Currency,
    /// Unique items (standard, ambiguous, replica, foil).
    Unique,
    /// Maps, Waystones, Guardian/T17 maps, Tablets, Logbooks, Heist, and Sanctum.
    Map,
    /// Map Fragments, Scarabs, Invitations, Splinters, and Boss Keys.
    Fragment,
    /// Divination Cards and PoE 2 Socketables (Runes, Soul Cores, Idols).
    Card,
    /// League crafting materials (Essences, Fossils, Oils, Delirium, Omens).
    LeagueMat,
    /// Skill, Support, Vaal, Transfigured, Awakened, and Uncut Gems.
    Gem,
    /// Equipment, crafting bases, fractured/synthesised/influenced gear, jewels, and clusters.
    Gear,
}

impl DropGroup {
    /// All 8 core drop groups in canonical display order.
    pub const ALL: [Self; 8] = [
        Self::Currency,
        Self::Unique,
        Self::Map,
        Self::Fragment,
        Self::Card,
        Self::LeagueMat,
        Self::Gem,
        Self::Gear,
    ];

    /// Routes a [`FilterCategory`] to its primary [`DropGroup`].
    #[must_use]
    pub const fn for_category(category: FilterCategory) -> Self {
        match category {
            FilterCategory::Currency => Self::Currency,
            FilterCategory::Unique => Self::Unique,
            FilterCategory::Map => Self::Map,
            FilterCategory::Fragment | FilterCategory::Scarab => Self::Fragment,
            FilterCategory::DivinationCard | FilterCategory::Socketable => Self::Card,
            FilterCategory::Essence
            | FilterCategory::Fossil
            | FilterCategory::Oil
            | FilterCategory::Delirium
            | FilterCategory::Omen
            | FilterCategory::Other
            | FilterCategory::Unknown => Self::LeagueMat,
            FilterCategory::Gem => Self::Gem,
            FilterCategory::CraftingBase | FilterCategory::ClusterJewel => Self::Gear,
        }
    }

    /// Short human-readable drop-group label for rule comments and UI headers.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Currency => "Currency",
            Self::Unique => "Uniques",
            Self::Map => "Maps & Endgame",
            Self::Fragment => "Fragments & Scarabs",
            Self::Card => "Div Cards / Cores",
            Self::LeagueMat => "League Mats",
            Self::Gem => "Gems",
            Self::Gear => "Gear & Crafting",
        }
    }

    const fn default_minimap_shape(self) -> MinimapShape {
        match self {
            Self::Currency | Self::LeagueMat => MinimapShape::Circle,
            Self::Unique => MinimapShape::Cross,
            Self::Map | Self::Card => MinimapShape::Square,
            Self::Fragment => MinimapShape::Diamond,
            Self::Gem => MinimapShape::Triangle,
            Self::Gear => MinimapShape::Hexagon,
        }
    }

    const fn b_sound(self) -> (u8, u16) {
        match self {
            Self::Map => (5, 250),
            Self::Unique => (3, 260),
            Self::Gear => (3, 240),
            Self::Gem => (3, 220),
            Self::Currency | Self::Fragment | Self::Card | Self::LeagueMat => (2, 250),
        }
    }
}

/// Preview tier selector for desktop UI plate strips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewTier {
    /// `S · Tink` (`45px`).
    S,
    /// `A · High` (`42px`).
    A,
    /// `B · Mid` (`38px`).
    B,
    /// `C · Low` (`32px`).
    C,
}

/// One styled `.filter` item plate (also rendered directly as a 1px preview in `avarum-desktop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlateStyle {
    /// Short preview label (e.g. `"S · Currency"`, `"Fractured"`).
    pub label: &'static str,
    /// Example item name shown in UI plate previews.
    pub sample_item: &'static str,
    /// Plate text colour.
    pub text: Rgba,
    /// Optional 1px border colour (`None` = borderless).
    pub border: Option<Rgba>,
    /// Plate background fill colour.
    pub background: Rgba,
    /// In-game font size (`18..=45`).
    pub font_size: u8,
    /// Optional built-in `PlayAlertSound (id, volume)`.
    pub sound: Option<(u8, u16)>,
    /// Optional vertical beam `(color, temp)`.
    pub beam: Option<(BeamColor, bool)>,
    /// Optional minimap icon `(size, color, shape)`.
    pub minimap: Option<(MinimapSize, BeamColor, MinimapShape)>,
}

impl PlateStyle {
    /// Converts this plate into `.filter` [`StyleAction`] directives.
    ///
    /// When `with_sound` is `false`, `PlayAlertSound` is omitted (used for
    /// C-tier rules when `c_tier_sound` is disabled and for silent utility rules).
    #[must_use]
    pub fn to_actions(self, with_sound: bool) -> Vec<StyleAction> {
        let mut actions = Vec::with_capacity(7);
        actions.push(StyleAction::SetFontSize(self.font_size));
        actions.push(StyleAction::SetTextColor(self.text));
        if let Some(border) = self.border {
            actions.push(StyleAction::SetBorderColor(border));
        }
        actions.push(StyleAction::SetBackgroundColor(self.background));
        if with_sound && let Some((id, volume)) = self.sound {
            actions.push(StyleAction::PlayAlertSound { id, volume });
        }
        if let Some((color, temp)) = self.beam {
            actions.push(StyleAction::PlayEffect { color, temp });
        }
        if let Some((size, color, shape)) = self.minimap {
            actions.push(StyleAction::MinimapIcon { size, color, shape });
        }
        actions
    }

    const fn with_meta(mut self, label: &'static str, sample_item: &'static str) -> Self {
        self.label = label;
        self.sample_item = sample_item;
        self
    }

    const fn with_border(mut self, border: Rgba) -> Self {
        self.border = Some(border);
        self
    }

    /// Returns a copy of this plate with an overridden text colour.
    #[must_use]
    pub const fn with_text(mut self, text: Rgba) -> Self {
        self.text = text;
        self
    }

    const fn with_font_size(mut self, font_size: u8) -> Self {
        self.font_size = font_size;
        self
    }

    const fn with_accent_beam(mut self, color: BeamColor, temp: bool) -> Self {
        self.beam = Some((color, temp));
        if let Some((size, _, shape)) = self.minimap {
            self.minimap = Some((size, color, shape));
        }
        self
    }

    const fn with_minimap(
        mut self,
        size: MinimapSize,
        color: BeamColor,
        shape: MinimapShape,
    ) -> Self {
        self.minimap = Some((size, color, shape));
        self
    }

    const fn with_sound(mut self, sound: Option<(u8, u16)>) -> Self {
        self.sound = sound;
        self
    }

    const fn with_background(mut self, background: Rgba) -> Self {
        self.background = background;
        self
    }
}

/// Four-tier visual boldness & size ramp (`C 32 -> B 38 -> A 42 -> S 45`) for one [`DropGroup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupRamp {
    /// `S · Tink` (`45px`): inverted flash fill + deep group text & border + Star + permanent beam.
    pub s: PlateStyle,
    /// `A · High` (`42px`): vivid solid group fill + high-contrast ink + bright border + permanent beam.
    pub a: PlateStyle,
    /// `B · Mid` (`38px`): rich saturated dark-mid fill + crisp light text + vivid border + temp beam.
    pub b: PlateStyle,
    /// `C · Low` (`32px`): translucent dark backing + clean group text + muted border.
    pub c: PlateStyle,
}

impl GroupRamp {
    /// Returns the plate for `tier`.
    #[must_use]
    pub const fn tier(self, tier: PreviewTier) -> PlateStyle {
        match tier {
            PreviewTier::S => self.s,
            PreviewTier::A => self.a,
            PreviewTier::B => self.b,
            PreviewTier::C => self.c,
        }
    }
}

/// Complete 3-axis plate palette for one [`FilterTheme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    /// Theme identifier.
    pub theme: FilterTheme,
    /// Core Currency ramp (`S`/`A`/`B`/`C`).
    pub currency: GroupRamp,
    /// Unique item ramp (`S`/`A`/`B`/`C`).
    pub uniques: GroupRamp,
    /// Maps & Endgame ramp (`S`/`A`/`B`/`C`).
    pub maps: GroupRamp,
    /// Fragments & Scarabs ramp (`S`/`A`/`B`/`C`).
    pub fragments: GroupRamp,
    /// Divination Cards & PoE 2 Socketables ramp (`S`/`A`/`B`/`C`).
    pub cards: GroupRamp,
    /// League Crafting Mats ramp (`S`/`A`/`B`/`C`).
    pub mats: GroupRamp,
    /// Gems & Uncut Gems ramp (`S`/`A`/`B`/`C`).
    pub gems: GroupRamp,
    /// Gear & Crafting ramp (`S`/`A`/`B`/`C`).
    pub gear: GroupRamp,

    // Subtype accent plates
    /// Routine endgame/campaign rare gear (`32px`, quiet).
    pub gear_rare: PlateStyle,
    /// Prominent crafting base, chancing base, Stygian Vise, Breach Ring, Exotic base (`38px`).
    pub gear_base: PlateStyle,
    /// Routine PoE 2 clean crafting bases (`32px`, quiet, no sound/beam/minimap).
    pub gear_base_low: PlateStyle,
    /// Fractured, Memory Strands, Over-Quality, and drop-only mod gear (`38px`).
    pub gear_fractured: PlateStyle,
    /// Synthesised, Influenced, Eldritch-implicit, Enchanted, and Tiered Unid Rare gear (`38px`).
    pub gear_influenced: PlateStyle,
    /// Rare/Corrupted Jewels, Abyss Jewels, and Cluster Jewels (`38px`).
    pub gear_jewel: PlateStyle,
    /// Normal & Magic Jewels (`32px`, quiet).
    pub gear_jewel_low: PlateStyle,
    /// Salvage, 5-Link, 6-Socket, RGB, Flasks, Tinctures, Charms, and Heist Rogue Gear (`32px`).
    pub gear_utility: PlateStyle,
    /// Ambiguous / unpriced / chase unique bases and unique maps (`40px`).
    pub unique_ambig: PlateStyle,
    /// Replica Uniques and Corrupted Unique Jewels (`40px`).
    pub unique_special: PlateStyle,
    /// Tier 17, Guardian, Conqueror, Blight-Ravaged, and Tier 15+ Waystones (`42px`).
    pub map_pinnacle: PlateStyle,
    /// Blighted/Enchanted Maps, Precursor Tablets, Logbooks, Heist, Sanctum, Trial Keys, Relics (`38px`).
    pub map_special: PlateStyle,
    /// B-tier Scarabs (`38px`, warm accent within Fragments group).
    pub frag_scarab: PlateStyle,
    /// C-tier Scarabs (`32px`, warm accent within Fragments group).
    pub frag_scarab_c: PlateStyle,
    /// B-tier Oils & Delirium / Distilled Emotions (`38px`, cool accent within League Mats group).
    pub mat_delirium: PlateStyle,
    /// C-tier Oils & Delirium / Distilled Emotions (`32px`).
    pub mat_delirium_c: PlateStyle,
    /// B-tier Ritual Omens (`38px`, sharp crimson accent within League Mats group).
    pub mat_omen: PlateStyle,
    /// C-tier Ritual Omens (`32px`).
    pub mat_omen_c: PlateStyle,
    /// Vaal / Corrupted skill gems (`38px`, crimson border within Gems group).
    pub gem_vaal: PlateStyle,
    /// Exceptional, Awakened, Enchanted/Imbued, L21+, 20q+, and Level 20 Uncut gems (`42px`).
    pub gem_prestige: PlateStyle,

    // Utility & fixed system plates
    /// Generic quiet borderless fallback plate (scrolls, leveling bands, C manual pins).
    pub c_low: PlateStyle,
    /// Subtle high-contrast Magic-blue text tint for quiet (`32px`) mixed-rarity plates.
    pub quiet_magic_text: Rgba,
    /// Quest and instance-local items plate.
    pub quest: PlateStyle,
    /// Gold stack plate.
    pub gold: PlateStyle,
    /// Loud Safety Catch-All plate for unknown or new-league items.
    pub catch_all: PlateStyle,
}

impl ThemePalette {
    /// Returns a quiet (`32px`) plate variant with rarity-coded text colour while preserving
    /// the base plate's dark translucent background, 1px subtype border, and font size.
    ///
    /// `Rarity::Normal` keeps `plate.text` verbatim, so callers passing chromatic plates
    /// (`gear.c`, `gear_jewel_low`) should override text to neutral off-white first via
    /// `.with_text(pal.gear_base_low.text)`.
    #[must_use]
    pub const fn quiet_rarity_plate(&self, plate: PlateStyle, rarity: Rarity) -> PlateStyle {
        let text = match rarity {
            Rarity::Normal => plate.text,
            Rarity::Magic => self.quiet_magic_text,
            Rarity::Rare => self.gear_rare.text,
            Rarity::Unique => self.uniques.c.text,
        };
        plate.with_text(text)
    }

    /// Returns the 4-tier [`GroupRamp`] for `group`.
    #[must_use]
    pub const fn group(&self, group: DropGroup) -> GroupRamp {
        match group {
            DropGroup::Currency => self.currency,
            DropGroup::Unique => self.uniques,
            DropGroup::Map => self.maps,
            DropGroup::Fragment => self.fragments,
            DropGroup::Card => self.cards,
            DropGroup::LeagueMat => self.mats,
            DropGroup::Gem => self.gems,
            DropGroup::Gear => self.gear,
        }
    }

    /// Selects the B-tier (`38px`) group or subtype plate for `category`.
    #[must_use]
    pub const fn b_plate_for(&self, category: FilterCategory) -> PlateStyle {
        match category {
            FilterCategory::Currency => self.currency.b,
            FilterCategory::Unique => self.uniques.b,
            FilterCategory::Map => self.maps.b,
            FilterCategory::Fragment => self.fragments.b,
            FilterCategory::Scarab => self.frag_scarab,
            FilterCategory::DivinationCard | FilterCategory::Socketable => self.cards.b,
            FilterCategory::Essence
            | FilterCategory::Fossil
            | FilterCategory::Other
            | FilterCategory::Unknown => self.mats.b,
            FilterCategory::Oil | FilterCategory::Delirium => self.mat_delirium,
            FilterCategory::Omen => self.mat_omen,
            FilterCategory::Gem => self.gems.b,
            FilterCategory::CraftingBase => self.gear_base,
            FilterCategory::ClusterJewel => self.gear_jewel,
        }
    }

    /// Selects the C-tier (`32px`) group or subtype plate for `category`.
    #[must_use]
    pub const fn c_plate_for(&self, category: FilterCategory) -> PlateStyle {
        match category {
            FilterCategory::Currency => self.currency.c,
            FilterCategory::Unique => self.uniques.c,
            FilterCategory::Map => self.maps.c,
            FilterCategory::Fragment => self.fragments.c,
            FilterCategory::Scarab => self.frag_scarab_c,
            FilterCategory::DivinationCard | FilterCategory::Socketable => self.cards.c,
            FilterCategory::Essence
            | FilterCategory::Fossil
            | FilterCategory::Other
            | FilterCategory::Unknown => self.mats.c,
            FilterCategory::Oil | FilterCategory::Delirium => self.mat_delirium_c,
            FilterCategory::Omen => self.mat_omen_c,
            FilterCategory::Gem => self.gems.c,
            FilterCategory::CraftingBase | FilterCategory::ClusterJewel => self.gear.c,
        }
    }

    /// Returns 12 overview plates spanning all 8 drop groups and the `S -> A -> B -> C` ramp.
    #[must_use]
    pub const fn preview_overview(&self) -> [PlateStyle; 12] {
        [
            self.currency.s,
            self.uniques.s,
            self.currency.a,
            self.maps.a,
            self.fragments.a,
            self.cards.b,
            self.mats.b,
            self.gems.b,
            self.gear_fractured,
            self.unique_ambig,
            self.currency.c,
            self.catch_all,
        ]
    }

    /// Returns all 8 drop groups rendered at `tier` (`S`, `A`, `B`, or `C`).
    #[must_use]
    pub const fn preview_tier(&self, tier: PreviewTier) -> [PlateStyle; 8] {
        [
            self.currency.tier(tier),
            self.uniques.tier(tier),
            self.maps.tier(tier),
            self.fragments.tier(tier),
            self.cards.tier(tier),
            self.mats.tier(tier),
            self.gems.tier(tier),
            self.gear.tier(tier),
        ]
    }

    /// Returns 12 signature subtype accent plates for desktop UI preview for `game`.
    #[must_use]
    pub const fn preview_accents(&self, game: crate::Game) -> [PlateStyle; 12] {
        match game {
            crate::Game::Poe1 => [
                self.gear_base,
                self.gear_fractured,
                self.gear_influenced,
                self.gear_jewel,
                self.gear_rare,
                self.gear_utility,
                self.unique_ambig,
                self.map_pinnacle,
                self.map_special,
                self.frag_scarab,
                self.mat_omen,
                self.gem_vaal,
            ],
            crate::Game::Poe2 => [
                self.gear_base,
                self.gear_fractured,
                self.gear_influenced,
                self.gear_jewel,
                self.gear_rare,
                self.gear_utility,
                self.unique_ambig,
                self.unique_special,
                self.map_special,
                self.mat_delirium,
                self.mat_omen,
                self.gem_prestige,
            ],
        }
    }
}

const fn rgb(hex: u32, a: u8) -> Rgba {
    Rgba::new(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
        a,
    )
}

#[derive(Clone, Copy)]
struct RampSpec {
    group: DropGroup,
    s_label: &'static str,
    s_sample: &'static str,
    a_label: &'static str,
    a_sample: &'static str,
    b_label: &'static str,
    b_sample: &'static str,
    c_label: &'static str,
    c_sample: &'static str,
    s_bg: u32,
    s_text: u32,
    s_border: u32,
    a_bg: u32,
    a_text: u32,
    a_border: u32,
    b_bg: u32,
    b_text: u32,
    b_border: u32,
    c_bg: u32,
    c_text: u32,
    c_border: u32,
    beam: BeamColor,
}

const fn build_ramp(spec: RampSpec) -> GroupRamp {
    let shape = spec.group.default_minimap_shape();
    GroupRamp {
        s: PlateStyle {
            label: spec.s_label,
            sample_item: spec.s_sample,
            text: rgb(spec.s_text, 255),
            border: Some(rgb(spec.s_border, 255)),
            background: rgb(spec.s_bg, 255),
            font_size: 45,
            sound: Some((6, 300)),
            beam: Some((spec.beam, false)),
            minimap: Some((MinimapSize::Large, spec.beam, MinimapShape::Star)),
        },
        a: PlateStyle {
            label: spec.a_label,
            sample_item: spec.a_sample,
            text: rgb(spec.a_text, 255),
            border: Some(rgb(spec.a_border, 255)),
            background: rgb(spec.a_bg, 252),
            font_size: 42,
            sound: Some((1, 300)),
            beam: Some((spec.beam, false)),
            minimap: Some((MinimapSize::Medium, spec.beam, shape)),
        },
        b: PlateStyle {
            label: spec.b_label,
            sample_item: spec.b_sample,
            text: rgb(spec.b_text, 255),
            border: Some(rgb(spec.b_border, 255)),
            background: rgb(spec.b_bg, 246),
            font_size: 38,
            sound: Some(spec.group.b_sound()),
            beam: Some((spec.beam, true)),
            minimap: Some((MinimapSize::Small, spec.beam, shape)),
        },
        c: PlateStyle {
            label: spec.c_label,
            sample_item: spec.c_sample,
            text: rgb(spec.c_text, 255),
            border: Some(rgb(spec.c_border, 185)),
            background: rgb(spec.c_bg, 222),
            font_size: 32,
            sound: Some((4, 160)),
            beam: None,
            minimap: None,
        },
    }
}

#[derive(Clone, Copy)]
struct GroupHexes {
    s_text: u32,
    s_border: u32,
    a_bg: u32,
    a_text: u32,
    a_border: u32,
    b_bg: u32,
    b_text: u32,
    b_border: u32,
    c_bg: u32,
    c_text: u32,
    c_border: u32,
    beam: BeamColor,
}

const fn currency_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::Currency,
        s_label: "S · Currency",
        s_sample: "Divine Orb",
        a_label: "A · Currency",
        a_sample: "Exalted Orb",
        b_label: "B · Currency",
        b_sample: "Chaos Orb",
        c_label: "C · Currency",
        c_sample: "Orb of Alchemy",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const fn unique_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::Unique,
        s_label: "S · Unique",
        s_sample: "Heavy Belt",
        a_label: "A · Unique",
        a_sample: "Crimson Jewel",
        b_label: "B · Unique",
        b_sample: "Leather Belt",
        c_label: "C · Unique",
        c_sample: "Goldrim",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const fn map_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::Map,
        s_label: "S · Map / Key",
        s_sample: "Abomination Map",
        a_label: "A · Map",
        a_sample: "Forge of the Phoenix",
        b_label: "B · Map",
        b_sample: "Crimson Temple Map",
        c_label: "C · Map",
        c_sample: "Dunes Map",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const fn fragment_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::Fragment,
        s_label: "S · Fragment",
        s_sample: "Horned Scarab",
        a_label: "A · Fragment",
        a_sample: "Maven's Writ",
        b_label: "B · Fragment",
        b_sample: "Ambush Scarab",
        c_label: "C · Fragment",
        c_sample: "Sacrifice at Dusk",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const fn card_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::Card,
        s_label: "S · Div Card",
        s_sample: "The Apothecary",
        a_label: "A · Div Card",
        a_sample: "The Fortunate",
        b_label: "B · Div Card",
        b_sample: "Stacked Deck",
        c_label: "C · Div Card",
        c_sample: "The Gambler",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const fn mat_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::LeagueMat,
        s_label: "S · League Mat",
        s_sample: "Omen of Trichromatism",
        a_label: "A · League Mat",
        a_sample: "Essence of Horror",
        b_label: "B · League Mat",
        b_sample: "Deafening Essence",
        c_label: "C · League Mat",
        c_sample: "Clear Oil",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const fn gem_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::Gem,
        s_label: "S · Gem",
        s_sample: "Awakened Enlighten",
        a_label: "A · Gem",
        a_sample: "Enlighten Support",
        b_label: "B · Gem",
        b_sample: "Spark of the Nova",
        c_label: "C · Gem",
        c_sample: "Vaal Grace",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const fn gear_ramp(s_bg: u32, h: GroupHexes) -> GroupRamp {
    build_ramp(RampSpec {
        group: DropGroup::Gear,
        s_label: "S · Gear",
        s_sample: "Synth Hubris Circlet",
        a_label: "A · Gear",
        a_sample: "6-Link Vaal Regalia",
        b_label: "B · Gear",
        b_sample: "Necrotic Armour",
        c_label: "C · Gear",
        c_sample: "Opal Ring",
        s_bg,
        s_text: h.s_text,
        s_border: h.s_border,
        a_bg: h.a_bg,
        a_text: h.a_text,
        a_border: h.a_border,
        b_bg: h.b_bg,
        b_text: h.b_text,
        b_border: h.b_border,
        c_bg: h.c_bg,
        c_text: h.c_text,
        c_border: h.c_border,
        beam: h.beam,
    })
}

const DEFAULT_GEAR_RARE: PlateStyle = PlateStyle {
    label: "Routine Rare",
    sample_item: "Opal Ring",
    text: rgb(0xEF_E5_78, 255),
    border: Some(rgb(0x78_6E_2B, 185)),
    background: rgb(0x14_13_0F, 222),
    font_size: 32,
    sound: None,
    beam: None,
    minimap: None,
};

const DEFAULT_GEAR_UTILITY: PlateStyle = PlateStyle {
    label: "Salvage / 6S",
    sample_item: "6-Socket Plate",
    text: rgb(0xCF_D4_DC, 255),
    border: Some(rgb(0x7E_87_94, 185)),
    background: rgb(0x17_19_1D, 222),
    font_size: 32,
    sound: None,
    beam: None,
    minimap: None,
};

const DEFAULT_C_LOW: PlateStyle = PlateStyle {
    label: "C · Low",
    sample_item: "Scroll of Wisdom",
    text: rgb(0xC2_BA_A8, 255),
    border: None,
    background: rgb(0x0E_0D_0B, 215),
    font_size: 32,
    sound: Some((4, 160)),
    beam: None,
    minimap: None,
};

const DEFAULT_QUIET_MAGIC_TEXT: Rgba = rgb(0x9A_B4_FF, 255);

const DEFAULT_QUEST: PlateStyle = PlateStyle {
    label: "Quest Item",
    sample_item: "Book of Skill",
    text: rgb(0xB6_FF_AE, 255),
    border: Some(rgb(0x3E_E8_52, 255)),
    background: rgb(0x0E_33_14, 248),
    font_size: 40,
    sound: Some((3, 250)),
    beam: Some((BeamColor::Green, false)),
    minimap: Some((
        MinimapSize::Medium,
        BeamColor::Green,
        MinimapShape::Pentagon,
    )),
};

const DEFAULT_GOLD: PlateStyle = PlateStyle {
    label: "Gold",
    sample_item: "Gold",
    text: rgb(0xF5_D4_7A, 255),
    border: None,
    background: rgb(0x1A_16_0D, 215),
    font_size: 30,
    sound: None,
    beam: None,
    minimap: None,
};

const DEFAULT_CATCH_ALL: PlateStyle = PlateStyle {
    label: "Safety Catch-All",
    sample_item: "Unknown League Drop",
    text: rgb(0xFF_FF_FF, 255),
    border: Some(rgb(0xFF_66_E0, 255)),
    background: rgb(0x8C_14_70, 255),
    font_size: 42,
    sound: Some((10, 300)),
    beam: Some((BeamColor::Pink, false)),
    minimap: Some((MinimapSize::Large, BeamColor::Pink, MinimapShape::Kite)),
};

struct GearSubtypes {
    base: PlateStyle,
    base_low: PlateStyle,
    fractured: PlateStyle,
    influenced: PlateStyle,
    jewel: PlateStyle,
    jewel_low: PlateStyle,
}

const fn build_gear_subtypes(gear: GroupRamp) -> GearSubtypes {
    let base = gear
        .b
        .with_meta("Clean Base", "Necrotic Armour")
        .with_text(rgb(0xFF_FD_F2, 255))
        .with_border(rgb(0xF2_ED_E0, 255));
    let base_low = gear
        .c
        .with_meta("Routine Base", "Omen Sceptre")
        .with_text(rgb(0xE8_E4_D8, 255))
        .with_border(rgb(0xC8_C2_B2, 185))
        .with_sound(None);
    let fractured = gear
        .b
        .with_meta("Fractured", "Fractured Spine Bow")
        .with_text(rgb(0xFF_EF_A8, 255))
        .with_border(rgb(0xF2_C9_4C, 255))
        .with_background(rgb(
            ((gear.b.background.r as u32) << 16)
                | ((gear.b.background.g as u32) << 8)
                | (gear.b.background.b as u32),
            248,
        ));
    let influenced = gear
        .b
        .with_meta("Synth / Inf.", "Shaper Shield")
        .with_text(rgb(0xD4_F2_FF, 255))
        .with_border(rgb(0x56_CC_F2, 255))
        .with_accent_beam(BeamColor::Cyan, true);
    let jewel = gear
        .b
        .with_meta("Jewel / Cluster", "Large Cluster Jewel")
        .with_text(rgb(0xC7_FF_E8, 255))
        .with_border(rgb(0x3E_E0_A8, 255))
        .with_accent_beam(BeamColor::Green, true);
    let jewel_low = gear
        .c
        .with_meta("Magic Jewel", "Cobalt Jewel")
        .with_text(rgb(0x9E_E0_C8, 255))
        .with_border(rgb(0x3E_A8_84, 185))
        .with_sound(None);
    GearSubtypes {
        base,
        base_low,
        fractured,
        influenced,
        jewel,
        jewel_low,
    }
}

const fn build_mat_subtypes(
    league_mats: GroupRamp,
) -> (PlateStyle, PlateStyle, PlateStyle, PlateStyle) {
    let mat_delirium = league_mats
        .b
        .with_meta("Oil / Delirium", "Golden Oil")
        .with_text(rgb(0xD8_F7_FF, 255))
        .with_border(rgb(0x5C_E1_E6, 255));
    let mat_delirium_c = league_mats
        .c
        .with_meta("C · Oil / Delirium", "Clear Oil")
        .with_text(rgb(0x9E_D6_DE, 255))
        .with_border(rgb(0x3B_96_9C, 185));
    let mat_omen = league_mats
        .b
        .with_meta("Ritual Omen", "Omen of Connections")
        .with_text(rgb(0xFF_D6_DC, 255))
        .with_border(rgb(0xFF_5C_77, 255))
        .with_accent_beam(BeamColor::Red, true);
    let mat_omen_c = league_mats
        .c
        .with_meta("C · Omen", "Omen of Amelioration")
        .with_text(rgb(0xEB_9E_AB, 255))
        .with_border(rgb(0xB8_3E_52, 185));
    (mat_delirium, mat_delirium_c, mat_omen, mat_omen_c)
}

/// Derives standard subtype accent plates from a theme's 8 group ramps.
#[allow(clippy::too_many_arguments)]
const fn build_theme(
    theme: FilterTheme,
    currency: GroupRamp,
    uniques: GroupRamp,
    maps: GroupRamp,
    fragments: GroupRamp,
    cards: GroupRamp,
    league_mats: GroupRamp,
    gems: GroupRamp,
    gear: GroupRamp,
) -> ThemePalette {
    let GearSubtypes {
        base: gear_base,
        base_low: gear_base_low,
        fractured: gear_fractured,
        influenced: gear_influenced,
        jewel: gear_jewel,
        jewel_low: gear_jewel_low,
    } = build_gear_subtypes(gear);
    let (mat_delirium, mat_delirium_c, mat_omen, mat_omen_c) = build_mat_subtypes(league_mats);

    let unique_ambig = uniques
        .b
        .with_meta("Ambiguous Unique", "Heavy Belt")
        .with_text(rgb(0xFF_F2_DF, 255))
        .with_border(rgb(0xFF_D1_66, 255))
        .with_font_size(40)
        .with_sound(Some((3, 300)))
        .with_accent_beam(BeamColor::Orange, false)
        .with_minimap(MinimapSize::Medium, BeamColor::Orange, MinimapShape::Cross);
    let unique_special = uniques
        .b
        .with_meta("Replica / Corr. Jewel", "Replica Alberon")
        .with_text(rgb(0xFF_E0_F0, 255))
        .with_border(rgb(0xFF_7A_C6, 255))
        .with_font_size(40)
        .with_sound(Some((3, 300)))
        .with_accent_beam(BeamColor::Pink, false)
        .with_minimap(MinimapSize::Medium, BeamColor::Pink, MinimapShape::Cross);

    let map_pinnacle = maps
        .a
        .with_meta("T17 / Pinnacle", "Ziggurat Map")
        .with_border(rgb(0xF0_44_44, 255))
        .with_accent_beam(BeamColor::Red, false)
        .with_minimap(MinimapSize::Medium, BeamColor::Red, MinimapShape::Square);
    let map_special = maps
        .b
        .with_meta("Tablet / Logbook", "Expedition Logbook")
        .with_text(rgb(0xE8_F5_FF, 255))
        .with_border(rgb(0x59_C3_FF, 255))
        .with_accent_beam(BeamColor::Cyan, true);

    let frag_scarab = fragments
        .b
        .with_meta("Scarab", "Divination Scarab")
        .with_text(rgb(0xFF_E2_B8, 255))
        .with_border(rgb(0xF5_A6_42, 255));
    let frag_scarab_c = fragments
        .c
        .with_meta("C · Scarab", "Ambush Scarab")
        .with_text(rgb(0xEB_BD_85, 255))
        .with_border(rgb(0xB3_74_2B, 185));

    let gem_vaal = gems
        .b
        .with_meta("Vaal Gem", "Vaal Molten Shell")
        .with_text(rgb(0xFF_D6_D6, 255))
        .with_border(rgb(0xF2_44_44, 255))
        .with_accent_beam(BeamColor::Red, true);
    let gem_prestige = gems
        .a
        .with_meta("Prestige Gem", "Awakened Multistrike")
        .with_border(rgb(0xFF_D4_47, 255));

    ThemePalette {
        theme,
        currency,
        uniques,
        maps,
        fragments,
        cards,
        mats: league_mats,
        gems,
        gear,
        gear_rare: DEFAULT_GEAR_RARE,
        gear_base,
        gear_base_low,
        gear_fractured,
        gear_influenced,
        gear_jewel,
        gear_jewel_low,
        gear_utility: DEFAULT_GEAR_UTILITY,
        unique_ambig,
        unique_special,
        map_pinnacle,
        map_special,
        frag_scarab,
        frag_scarab_c,
        mat_delirium,
        mat_delirium_c,
        mat_omen,
        mat_omen_c,
        gem_vaal,
        gem_prestige,
        c_low: DEFAULT_C_LOW,
        quiet_magic_text: DEFAULT_QUIET_MAGIC_TEXT,
        quest: DEFAULT_QUEST,
        gold: DEFAULT_GOLD,
        catch_all: DEFAULT_CATCH_ALL,
    }
}

/// Returns the complete [`ThemePalette`] for `theme`.
#[must_use]
pub const fn palette(theme: FilterTheme) -> ThemePalette {
    match theme {
        FilterTheme::WraeclastClassic => WRAECLAST_CLASSIC,
        FilterTheme::VaalEmpire => VAAL_EMPIRE,
        FilterTheme::ExarchEater => EXARCH_EATER,
        FilterTheme::KalguurRunes => KALGUUR_RUNES,
        FilterTheme::MarakethVastiri => MARAKETH_VASTIRI,
        FilterTheme::BreachDelirium => BREACH_DELIRIUM,
        FilterTheme::AzmeriWildwood => AZMERI_WILDWOOD,
    }
}

// Wraeclast Classic (Default - Upgraded Path of Exile Native)
const WRAECLAST_CLASSIC: ThemePalette = build_theme(
    FilterTheme::WraeclastClassic,
    currency_ramp(
        0xFF_FD_F5,
        GroupHexes {
            s_text: 0x9C_62_00,
            s_border: 0xD4_92_0B,
            a_bg: 0xE6_B0_3C,
            a_text: 0x14_0D_02,
            a_border: 0xFF_F2_B8,
            b_bg: 0x4A_36_12,
            b_text: 0xFF_EB_B8,
            b_border: 0xE0_AA_3E,
            c_bg: 0x1C_16_0C,
            c_text: 0xDE_C3_85,
            c_border: 0x8C_6C_2D,
            beam: BeamColor::Yellow,
        },
    ),
    unique_ramp(
        0xFF_FB_F5,
        GroupHexes {
            s_text: 0xBD_42_08,
            s_border: 0xE6_5C_17,
            a_bg: 0xE6_6B_22,
            a_text: 0x14_07_02,
            a_border: 0xFF_D0_A6,
            b_bg: 0x4F_21_0A,
            b_text: 0xFF_D6_B0,
            b_border: 0xF0_7C_35,
            c_bg: 0x1F_10_08,
            c_text: 0xE8_9B_64u32,
            c_border: 0x99_4E_22,
            beam: BeamColor::Orange,
        },
    ),
    map_ramp(
        0xFF_FF_FF,
        GroupHexes {
            s_text: 0x1F_2C_3D,
            s_border: 0x4A_62_80,
            a_bg: 0xDC_E3_ED,
            a_text: 0x11_18_24,
            a_border: 0xFF_FF_FF,
            b_bg: 0x2F_38_47,
            b_text: 0xF0_F5_FA,
            b_border: 0xA9_BD_D6,
            c_bg: 0x14_18_1F,
            c_text: 0xBA_C7_D9,
            c_border: 0x64_75_8C,
            beam: BeamColor::White,
        },
    ),
    fragment_ramp(
        0xFF_F7_F8,
        GroupHexes {
            s_text: 0xB0_12_2E,
            s_border: 0xDC_26_47,
            a_bg: 0xC9_24_42,
            a_text: 0xFF_FF_FF,
            a_border: 0xFF_B3_C1,
            b_bg: 0x4D_12_1F,
            b_text: 0xFF_D1_DA,
            b_border: 0xE8_4A_67,
            c_bg: 0x1F_0C_11,
            c_text: 0xE6_8A_9B,
            c_border: 0x8F_30_42,
            beam: BeamColor::Red,
        },
    ),
    card_ramp(
        0xF5_FB_FF,
        GroupHexes {
            s_text: 0x00_68_AD,
            s_border: 0x1C_9C_EB,
            a_bg: 0x29_A8_F0,
            a_text: 0x06_18_26,
            a_border: 0xD4_F0_FF,
            b_bg: 0x10_36_52,
            b_text: 0xCC_F0_FF,
            b_border: 0x47_B8_F5,
            c_bg: 0x0B_1A_26,
            c_text: 0x84_CE_F5,
            c_border: 0x2D_77_A3,
            beam: BeamColor::Blue,
        },
    ),
    mat_ramp(
        0xFC_F7_FF,
        GroupHexes {
            s_text: 0x6B_21_BA,
            s_border: 0x93_44_E8,
            a_bg: 0x8B_45_E0,
            a_text: 0xFF_FF_FF,
            a_border: 0xE2_C4_FF,
            b_bg: 0x32_18_54,
            b_text: 0xE8_D1_FF,
            b_border: 0xA8_68_F2,
            c_bg: 0x16_0E_24,
            c_text: 0xC4_9A_F0,
            c_border: 0x6E_3E_A3,
            beam: BeamColor::Purple,
        },
    ),
    gem_ramp(
        0xF4_FF_FD,
        GroupHexes {
            s_text: 0x08_75_6A,
            s_border: 0x18_B3_A3,
            a_bg: 0x1B_B5_A5,
            a_text: 0x04_1C_19,
            a_border: 0xC7_FF_F8,
            b_bg: 0x0C_3D_38,
            b_text: 0xB8_FF_F7,
            b_border: 0x2E_D9_C8,
            c_bg: 0x0A_1F_1D,
            c_text: 0x6E_D9_CE,
            c_border: 0x26_85_7B,
            beam: BeamColor::Cyan,
        },
    ),
    gear_ramp(
        0xFF_FE_F2,
        GroupHexes {
            s_text: 0x75_62_00,
            s_border: 0xBA_A0_0C,
            a_bg: 0xDE_C8_3B,
            a_text: 0x17_14_03,
            a_border: 0xFF_FA_C2,
            b_bg: 0x3B_35_10,
            b_text: 0xFF_F4_A8,
            b_border: 0xDE_C8_3B,
            c_bg: 0x18_16_0B,
            c_text: 0xDE_D1_73,
            c_border: 0x85_78_28,
            beam: BeamColor::Yellow,
        },
    ),
);

// Vaal Empire (Utzaal / Atziri)
const VAAL_EMPIRE: ThemePalette = {
    let mut p = build_theme(
        FilterTheme::VaalEmpire,
        currency_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x05_66_5D,
                s_border: 0x10_B5_A6,
                a_bg: 0x14_C4_B4,
                a_text: 0x04_1C_1A,
                a_border: 0xFF_E9_A8,
                b_bg: 0x08_40_3B,
                b_text: 0xB8_FF_F7,
                b_border: 0x26_E0_CE,
                c_bg: 0x08_1F_1D,
                c_text: 0x6A_DB_D0,
                c_border: 0x1D_82_78,
                beam: BeamColor::Cyan,
            },
        ),
        unique_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0xA8_0F_28,
                s_border: 0xD9_1A_38,
                a_bg: 0xCC_19_35,
                a_text: 0xFF_FF_FF,
                a_border: 0xFF_D1_66,
                b_bg: 0x52_0B_17,
                b_text: 0xFF_CC_D5,
                b_border: 0xF0_3A_58,
                c_bg: 0x24_09_0E,
                c_text: 0xED_82_94,
                c_border: 0x94_24_37,
                beam: BeamColor::Red,
            },
        ),
        map_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x80_57_00,
                s_border: 0xD9_9E_16u32,
                a_bg: 0xF0_B8_2E,
                a_text: 0x17_10_02,
                a_border: 0xFF_F4_C7,
                b_bg: 0x4D_38_09,
                b_text: 0xFF_EE_B8,
                b_border: 0xF2_C0_3D,
                c_bg: 0x1F_17_07,
                c_text: 0xE3_C2_6B,
                c_border: 0x8F_6D_1A,
                beam: BeamColor::Yellow,
            },
        ),
        fragment_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x72_17_AD,
                s_border: 0xA3_36_EB,
                a_bg: 0x9C_2E_E0,
                a_text: 0xFF_FF_FF,
                a_border: 0xE8_BD_FF,
                b_bg: 0x3A_0E_52,
                b_text: 0xEC_CC_FF,
                b_border: 0xBD_5C_F5,
                c_bg: 0x1A_0B_24,
                c_text: 0xCE_8E_F2,
                c_border: 0x79_33_A3,
                beam: BeamColor::Purple,
            },
        ),
        card_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x69_54_32u32,
                s_border: 0xB3_96_64u32,
                a_bg: 0xE6_D5_B5,
                a_text: 0x1A_14_0B,
                a_border: 0xFF_FB_F0,
                b_bg: 0x3D_34_26,
                b_text: 0xFA_F0_DC,
                b_border: 0xCC_B6_8F,
                c_bg: 0x1C_18_13,
                c_text: 0xCF_C0_A3,
                c_border: 0x7A_6C_53,
                beam: BeamColor::White,
            },
        ),
        mat_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x3D_66_03,
                s_border: 0x7E_C4_18,
                a_bg: 0x8C_D9_1E,
                a_text: 0x11_1C_03,
                a_border: 0xE2_FF_A8,
                b_bg: 0x2A_42_08,
                b_text: 0xD9_FF_A3,
                b_border: 0xA2_EB_34,
                c_bg: 0x13_1F_06,
                c_text: 0xAE_E3_62,
                c_border: 0x5D_8C_18,
                beam: BeamColor::Green,
            },
        ),
        gem_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0xA3_3B_00,
                s_border: 0xEB_65_17,
                a_bg: 0xF2_6D_1D,
                a_text: 0x14_08_02,
                a_border: 0xFF_D6_B5,
                b_bg: 0x52_21_07,
                b_text: 0xFF_D8_BD,
                b_border: 0xFF_85_38,
                c_bg: 0x21_10_07,
                c_text: 0xF0_9D_67,
                c_border: 0x99_4C_1C,
                beam: BeamColor::Orange,
            },
        ),
        gear_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x1D_42_A8,
                s_border: 0x3C_6B_E6,
                a_bg: 0x30_5C_D4,
                a_text: 0xFF_FF_FF,
                a_border: 0xBF_D4_FF,
                b_bg: 0x16_25_4D,
                b_text: 0xCF_E0_FF,
                b_border: 0x5E_8A_FF,
                c_bg: 0x0E_15_29,
                c_text: 0x91_B4_FA,
                c_border: 0x38_58_A8,
                beam: BeamColor::Blue,
            },
        ),
    );
    p.gear_rare = PlateStyle {
        label: "Routine Rare",
        sample_item: "Opal Ring",
        text: rgb(0xF2_D4_79, 255),
        border: Some(rgb(0x8A_6D_24, 185)),
        background: rgb(0x1A_13_0D, 222),
        font_size: 32,
        sound: None,
        beam: None,
        minimap: None,
    };
    p.gear_fractured = p
        .gear_fractured
        .with_border(rgb(0xF0_B8_2E, 255))
        .with_accent_beam(BeamColor::Yellow, true);
    p.gear_jewel = p
        .gear_jewel
        .with_text(rgb(0xB8_FF_F7, 255))
        .with_border(rgb(0x14_C4_B4, 255))
        .with_accent_beam(BeamColor::Cyan, true);
    p.map_pinnacle = p.map_pinnacle.with_border(rgb(0xCC_19_35, 255));
    p.map_special = p
        .map_special
        .with_text(rgb(0xB8_FF_F7, 255))
        .with_border(rgb(0x14_C4_B4, 255));
    p.unique_ambig = p
        .unique_ambig
        .with_text(rgb(0xFF_EE_B8, 255))
        .with_border(rgb(0xF0_B8_2E, 255))
        .with_accent_beam(BeamColor::Yellow, false);
    p.gem_vaal = p
        .gem_vaal
        .with_text(rgb(0xFF_CC_D5, 255))
        .with_border(rgb(0xF0_3A_58, 255));
    p.catch_all = PlateStyle {
        label: "Safety Catch-All",
        sample_item: "Unknown League Drop",
        text: rgb(0xFF_FD_F0, 255),
        border: Some(rgb(0x14_C4_B4, 255)),
        background: rgb(0x8A_0B_4A, 255),
        font_size: 42,
        sound: Some((10, 300)),
        beam: Some((BeamColor::Pink, false)),
        minimap: Some((MinimapSize::Large, BeamColor::Pink, MinimapShape::Kite)),
    };
    p
};

// Exarch & Eater (Eldritch Atlas)
const EXARCH_EATER: ThemePalette = {
    let mut p = build_theme(
        FilterTheme::ExarchEater,
        currency_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0x00_6B_7A,
                s_border: 0x00_BE_D9,
                a_bg: 0x00_D4_F0,
                a_text: 0x04_1A_21,
                a_border: 0xE0_FC_FF,
                b_bg: 0x06_3B_47,
                b_text: 0xC2_F7_FF,
                b_border: 0x24_E3_FF,
                c_bg: 0x07_1C_24,
                c_text: 0x73_E0_F2,
                c_border: 0x1D_80_91,
                beam: BeamColor::Cyan,
            },
        ),
        unique_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0xBA_31_00,
                s_border: 0xF2_4D_16u32,
                a_bg: 0xFF_5C_24,
                a_text: 0x14_06_02,
                a_border: 0xFF_D9_C2,
                b_bg: 0x54_18_05,
                b_text: 0xFF_D4_BF,
                b_border: 0xFF_73_42,
                c_bg: 0x24_0C_07,
                c_text: 0xF5_97_73,
                c_border: 0x9E_3E_1C,
                beam: BeamColor::Orange,
            },
        ),
        map_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0x1C_44_BA,
                s_border: 0x3E_70_FF,
                a_bg: 0x33_62_F0,
                a_text: 0xFF_FF_FF,
                a_border: 0xC7_DB_FF,
                b_bg: 0x11_22_57,
                b_text: 0xD4_E3_FF,
                b_border: 0x5E_8B_FF,
                c_bg: 0x0B_13_2B,
                c_text: 0x96_B7_FF,
                c_border: 0x36_58_B3,
                beam: BeamColor::Blue,
            },
        ),
        fragment_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0x82_55_00,
                s_border: 0xE6_9F_00,
                a_bg: 0xFF_BD_29,
                a_text: 0x17_10_02,
                a_border: 0xFF_F4_C7,
                b_bg: 0x4F_38_08,
                b_text: 0xFF_F0_BD,
                b_border: 0xFF_C9_47,
                c_bg: 0x1F_17_07,
                c_text: 0xEC_C8_6E,
                c_border: 0x94_6F_1C,
                beam: BeamColor::Yellow,
            },
        ),
        card_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0x55_43_B0,
                s_border: 0x8D_7C_F0,
                a_bg: 0xC4_B8_FF,
                a_text: 0x12_0D_29,
                a_border: 0xFF_FF_FF,
                b_bg: 0x2C_24_4D,
                b_text: 0xEA_E6_FF,
                b_border: 0xAC_A0_FF,
                c_bg: 0x14_11_24,
                c_text: 0xBE_B3_F5,
                c_border: 0x69_5C_A8,
                beam: BeamColor::Purple,
            },
        ),
        mat_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0xA3_10_60,
                s_border: 0xE0_24_8B,
                a_bg: 0xCC_1F_7D,
                a_text: 0xFF_FF_FF,
                a_border: 0xFF_C2_E2,
                b_bg: 0x52_0E_34,
                b_text: 0xFF_CF_E8,
                b_border: 0xF5_4C_A6,
                c_bg: 0x24_0A_19,
                c_text: 0xED_8A_C0,
                c_border: 0x96_2B_66,
                beam: BeamColor::Pink,
            },
        ),
        gem_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0x04_66_40,
                s_border: 0x16_BF_7D,
                a_bg: 0x26_E6_9D,
                a_text: 0x04_1F_15,
                a_border: 0xD4_FF_ED,
                b_bg: 0x09_40_2C,
                b_text: 0xC2_FF_E8,
                b_border: 0x42_F2_AE,
                c_bg: 0x08_1F_17,
                c_text: 0x7A_E6_BC,
                c_border: 0x24_8A_63,
                beam: BeamColor::Green,
            },
        ),
        gear_ramp(
            0xF2_FA_FF,
            GroupHexes {
                s_text: 0x94_44_32u32,
                s_border: 0xD4_73_5D,
                a_bg: 0xE6_8F_7A,
                a_text: 0x1C_0B_07,
                a_border: 0xFF_E8_E0,
                b_bg: 0x47_25_1E,
                b_text: 0xFF_DC_D4,
                b_border: 0xED_98_82,
                c_bg: 0x1F_12_0F,
                c_text: 0xDB_A0_91,
                c_border: 0x8C_4E_40,
                beam: BeamColor::Red,
            },
        ),
    );
    p.gear_influenced = p
        .gear_influenced
        .with_text(rgb(0xC2_F7_FF, 255))
        .with_border(rgb(0x00_D4_F0, 255));
    p.gear_fractured = p
        .gear_fractured
        .with_text(rgb(0xFF_F0_BD, 255))
        .with_border(rgb(0xFF_BD_29, 255))
        .with_accent_beam(BeamColor::Yellow, true);
    p.map_pinnacle = p
        .map_pinnacle
        .with_border(rgb(0xFF_5C_24, 255))
        .with_accent_beam(BeamColor::Orange, false);
    p.map_special = p
        .map_special
        .with_text(rgb(0xFF_CF_E8, 255))
        .with_border(rgb(0xF5_4C_A6, 255))
        .with_accent_beam(BeamColor::Pink, true);
    p.mat_omen = p
        .mat_omen
        .with_text(rgb(0xFF_D4_BF, 255))
        .with_border(rgb(0xFF_5C_24, 255))
        .with_accent_beam(BeamColor::Orange, true);
    p.mat_omen_c = p
        .mat_omen_c
        .with_text(rgb(0xEB_A2_85, 255))
        .with_border(rgb(0xBA_49_1E, 185));
    p.catch_all = PlateStyle {
        label: "Safety Catch-All",
        sample_item: "Unknown League Drop",
        text: rgb(0xFF_FF_FF, 255),
        border: Some(rgb(0xFF_BD_29, 255)),
        background: rgb(0x7A_0D_5C, 255),
        font_size: 42,
        sound: Some((10, 300)),
        beam: Some((BeamColor::Pink, false)),
        minimap: Some((MinimapSize::Large, BeamColor::Pink, MinimapShape::Kite)),
    };
    p
};

// Kalguur & Runes (Kingsmarch / Nordic)
const KALGUUR_RUNES: ThemePalette = {
    let mut p = build_theme(
        FilterTheme::KalguurRunes,
        currency_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0x24_55_7A,
                s_border: 0x6B_A3_CC,
                a_bg: 0xCC_E6_FA,
                a_text: 0x0B_17_24,
                a_border: 0xFF_FF_FF,
                b_bg: 0x1F_36_47,
                b_text: 0xEA_F5_FF,
                b_border: 0x94_C5_EB,
                c_bg: 0x10_1A_24,
                c_text: 0xB5_D6_F0,
                c_border: 0x52_7B_9C,
                beam: BeamColor::White,
            },
        ),
        unique_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0xAD_46_0E,
                s_border: 0xE0_68_26,
                a_bg: 0xEB_78_36,
                a_text: 0x17_0A_03,
                a_border: 0xFF_E0_C7,
                b_bg: 0x4D_24_0E,
                b_text: 0xFF_DC_C2,
                b_border: 0xF2_8E_52,
                c_bg: 0x1F_11_0A,
                c_text: 0xE8_A5_7B,
                c_border: 0x94_4F_27,
                beam: BeamColor::Orange,
            },
        ),
        map_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0x14_4A_99,
                s_border: 0x28_72_DB,
                a_bg: 0x1E_63_C4,
                a_text: 0xFF_FF_FF,
                a_border: 0xB8_D6_FF,
                b_bg: 0x0F_29_52,
                b_text: 0xCC_E0_FF,
                b_border: 0x4C_91_F5,
                c_bg: 0x0B_16_29,
                c_text: 0x8C_B8_F5,
                c_border: 0x2D_5D_A3,
                beam: BeamColor::Blue,
            },
        ),
        fragment_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0x06_6E_64u32,
                s_border: 0x18_B8_A8,
                a_bg: 0x22_C9_B8,
                a_text: 0x04_1C_19,
                a_border: 0xD4_FF_F9,
                b_bg: 0x0B_3D_39,
                b_text: 0xC2_FF_F7,
                b_border: 0x3A_E0_CF,
                c_bg: 0x09_1F_1D,
                c_text: 0x7A_DE_D3,
                c_border: 0x24_85_7B,
                beam: BeamColor::Cyan,
            },
        ),
        card_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0x8C_5C_06,
                s_border: 0xD9_99_1E,
                a_bg: 0xF2_B4_38,
                a_text: 0x17_10_03,
                a_border: 0xFF_F3_C7,
                b_bg: 0x4A_34_0E,
                b_text: 0xFF_EC_BF,
                b_border: 0xF2_C0_52,
                c_bg: 0x1C_16_0A,
                c_text: 0xE3_C2_7B,
                c_border: 0x8C_6C_26,
                beam: BeamColor::Yellow,
            },
        ),
        mat_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0x9E_16_34,
                s_border: 0xD9_2E_54,
                a_bg: 0xCC_2B_4E,
                a_text: 0xFF_FF_FF,
                a_border: 0xFF_C2_D0,
                b_bg: 0x4D_11_20,
                b_text: 0xFF_D1_DC,
                b_border: 0xED_51_73,
                c_bg: 0x1F_0B_10,
                c_text: 0xE8_8C_A0,
                c_border: 0x91_2D_43,
                beam: BeamColor::Red,
            },
        ),
        gem_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0x26_73_1E,
                s_border: 0x52_C4_45,
                a_bg: 0x6C_E0_5E,
                a_text: 0x09_1C_07,
                a_border: 0xE0_FF_DB,
                b_bg: 0x1A_40_17,
                b_text: 0xD1_FF_CC,
                b_border: 0x82_ED_74,
                c_bg: 0x0E_1F_0D,
                c_text: 0x9C_E3_94,
                c_border: 0x40_8C_38,
                beam: BeamColor::Green,
            },
        ),
        gear_ramp(
            0xF5_FA_FF,
            GroupHexes {
                s_text: 0x4B_40_B3,
                s_border: 0x7D_72_EB,
                a_bg: 0x94_8A_F5,
                a_text: 0x11_0D_29,
                a_border: 0xEB_E8_FF,
                b_bg: 0x25_20_52,
                b_text: 0xE0_DC_FF,
                b_border: 0xAD_A3_FF,
                c_bg: 0x12_10_26,
                c_text: 0xB8_B0_FA,
                c_border: 0x5D_54_B0,
                beam: BeamColor::Purple,
            },
        ),
    );
    p.gear_base = p
        .gear_base
        .with_text(rgb(0xEA_F5_FF, 255))
        .with_border(rgb(0xCC_E6_FA, 255));
    p.gear_base_low = p
        .gear_base_low
        .with_text(rgb(0xD6_E8_F7, 255))
        .with_border(rgb(0xA8_C4_DC, 185));
    p.gear_fractured = p
        .gear_fractured
        .with_text(rgb(0xFF_EC_BF, 255))
        .with_border(rgb(0xF2_B4_38, 255))
        .with_accent_beam(BeamColor::Yellow, true);
    p.map_pinnacle = p
        .map_pinnacle
        .with_border(rgb(0xEB_78_36, 255))
        .with_accent_beam(BeamColor::Orange, false);
    p.map_special = p
        .map_special
        .with_text(rgb(0xC2_FF_F7, 255))
        .with_border(rgb(0x22_C9_B8, 255));
    p.unique_ambig = p
        .unique_ambig
        .with_text(rgb(0xEA_F5_FF, 255))
        .with_border(rgb(0xCC_E6_FA, 255));
    p
};

// Maraketh & Vastiri (PoE 2 Desert)
const MARAKETH_VASTIRI: ThemePalette = {
    let mut p = build_theme(
        FilterTheme::MarakethVastiri,
        currency_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x06_6B_66,
                s_border: 0x16_AB_A4,
                a_bg: 0x1C_B8_B0,
                a_text: 0x04_1C_1B,
                a_border: 0xD4_FF_FC,
                b_bg: 0x0A_3B_39,
                b_text: 0xC2_FA_F6,
                b_border: 0x36_D4_CC,
                c_bg: 0x09_1E_1D,
                c_text: 0x78_D6_D1,
                c_border: 0x24_80_7B,
                beam: BeamColor::Cyan,
            },
        ),
        unique_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x99_12_20,
                s_border: 0xCC_25_36,
                a_bg: 0xC4_25_35,
                a_text: 0xFF_FF_FF,
                a_border: 0xFF_C7_CC,
                b_bg: 0x4A_0E_14,
                b_text: 0xFA_D2_D6,
                b_border: 0xE6_47_57,
                c_bg: 0x1F_0A_0C,
                c_text: 0xE3_88_91,
                c_border: 0x8C_29_33,
                beam: BeamColor::Red,
            },
        ),
        map_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x6B_5B_38,
                s_border: 0xB8_A0_70,
                a_bg: 0xED_E0_C2,
                a_text: 0x1C_17_0E,
                a_border: 0xFF_FD_F5,
                b_bg: 0x40_39_2B,
                b_text: 0xFA_F4_E6,
                b_border: 0xD4_C3_9E,
                c_bg: 0x1C_19_14,
                c_text: 0xD4_C7_AD,
                c_border: 0x7D_70_56,
                beam: BeamColor::White,
            },
        ),
        fragment_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x85_52_00,
                s_border: 0xDE_92_16u32,
                a_bg: 0xF2_A7_24,
                a_text: 0x17_0F_02,
                a_border: 0xFF_F0_C2,
                b_bg: 0x4F_33_08,
                b_text: 0xFF_EA_B8,
                b_border: 0xF5_B8_42,
                c_bg: 0x1F_16_08,
                c_text: 0xE6_BF_70,
                c_border: 0x91_6A_1E,
                beam: BeamColor::Yellow,
            },
        ),
        card_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x1F_3B_A8,
                s_border: 0x3B_5E_E0,
                a_bg: 0x34_54_D9,
                a_text: 0xFF_FF_FF,
                a_border: 0xC7_D6_FF,
                b_bg: 0x14_1E_4D,
                b_text: 0xD4_E0_FF,
                b_border: 0x61_82_FA,
                c_bg: 0x0D_12_29,
                c_text: 0x99_B2_FA,
                c_border: 0x3B_54_A8,
                beam: BeamColor::Blue,
            },
        ),
        mat_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x9E_39_18,
                s_border: 0xD4_5B_33,
                a_bg: 0xDB_63_3B,
                a_text: 0x17_09_04,
                a_border: 0xFF_D9_C7,
                b_bg: 0x4A_1F_12,
                b_text: 0xFA_D7_C8,
                b_border: 0xED_7F_58,
                c_bg: 0x1F_10_0B,
                c_text: 0xE3_9A_80,
                c_border: 0x8F_46_2E,
                beam: BeamColor::Orange,
            },
        ),
        gem_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x24_6E_2F,
                s_border: 0x4E_B5_5E,
                a_bg: 0x63_C2_70,
                a_text: 0x08_1C_0B,
                a_border: 0xDC_FF_E0,
                b_bg: 0x1A_3D_20,
                b_text: 0xCE_F7_D4,
                b_border: 0x7A_D4_86,
                c_bg: 0x0E_1F_11,
                c_text: 0x94_D9_9E,
                c_border: 0x3D_82_47,
                beam: BeamColor::Green,
            },
        ),
        gear_ramp(
            0xFF_FB_F0,
            GroupHexes {
                s_text: 0x7D_26_66,
                s_border: 0xB3_47_97,
                a_bg: 0xA8_46_8E,
                a_text: 0xFF_FF_FF,
                a_border: 0xF7_CC_E9,
                b_bg: 0x3D_18_34,
                b_text: 0xF5_D1_EB,
                b_border: 0xCC_68_B2,
                c_bg: 0x1C_0D_18,
                c_text: 0xD9_96_C7,
                c_border: 0x80_38_6D,
                beam: BeamColor::Pink,
            },
        ),
    );
    p.gear_base = p
        .gear_base
        .with_text(rgb(0xFA_F4_E6, 255))
        .with_border(rgb(0xED_E0_C2, 255));
    p.gear_base_low = p
        .gear_base_low
        .with_text(rgb(0xEA_E2_CF, 255))
        .with_border(rgb(0xC9_BC_9E, 185));
    p.gear_fractured = p
        .gear_fractured
        .with_text(rgb(0xFF_EA_B8, 255))
        .with_border(rgb(0xF2_A7_24, 255))
        .with_accent_beam(BeamColor::Yellow, true);
    p.map_pinnacle = p.map_pinnacle.with_border(rgb(0xC4_25_35, 255));
    p.map_special = p
        .map_special
        .with_text(rgb(0xC2_FA_F6, 255))
        .with_border(rgb(0x1C_B8_B0, 255));
    p.frag_scarab = p
        .frag_scarab
        .with_text(rgb(0xFF_D9_C7, 255))
        .with_border(rgb(0xDB_63_3B, 255));
    p
};

// Breach & Delirium (Nightmare)
const BREACH_DELIRIUM: ThemePalette = {
    let mut p = build_theme(
        FilterTheme::BreachDelirium,
        currency_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0xAD_0E_5E,
                s_border: 0xEB_28_89,
                a_bg: 0xD9_1E_7C,
                a_text: 0xFF_FF_FF,
                a_border: 0xFF_C2_E2,
                b_bg: 0x54_0C_31,
                b_text: 0xFF_D1_E9,
                b_border: 0xFF_4D_A6,
                c_bg: 0x24_08_17,
                c_text: 0xFA_8C_C4,
                c_border: 0x9E_29_64u32,
                beam: BeamColor::Pink,
            },
        ),
        unique_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0xBA_40_00,
                s_border: 0xF2_60_16u32,
                a_bg: 0xFF_70_24,
                a_text: 0x14_06_00,
                a_border: 0xFF_FF_FF,
                b_bg: 0x52_20_07,
                b_text: 0xFF_D8_C2,
                b_border: 0xFF_85_42,
                c_bg: 0x21_0F_06,
                c_text: 0xFA_9E_6B,
                c_border: 0xA3_4A_1C,
                beam: BeamColor::Orange,
            },
        ),
        map_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0x2C_35_42,
                s_border: 0x75_85_99,
                a_bg: 0xDC_E2_EB,
                a_text: 0x0F_13_1A,
                a_border: 0xFF_FF_FF,
                b_bg: 0x2C_30_38,
                b_text: 0xF2_F5_FA,
                b_border: 0xB4_BF_C9,
                c_bg: 0x14_16_1A,
                c_text: 0xC2_C9_D4,
                c_border: 0x69_72_80,
                beam: BeamColor::White,
            },
        ),
        fragment_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0x66_1C_C9,
                s_border: 0x97_4D_FF,
                a_bg: 0x8F_42_FA,
                a_text: 0xFF_FF_FF,
                a_border: 0xE5_CC_FF,
                b_bg: 0x32_14_59,
                b_text: 0xE8_D1_FF,
                b_border: 0xB3_73_FF,
                c_bg: 0x17_0C_29,
                c_text: 0xCA_9E_FF,
                c_border: 0x74_3C_C2,
                beam: BeamColor::Purple,
            },
        ),
        card_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0x00_6B_8A,
                s_border: 0x1A_C2_F0,
                a_bg: 0x38_D4_FF,
                a_text: 0x04_18_21,
                a_border: 0xFF_FF_FF,
                b_bg: 0x0C_3B_4D,
                b_text: 0xD1_F5_FF,
                b_border: 0x5C_E0_FF,
                c_bg: 0x08_1B_24,
                c_text: 0x8C_E2_FA,
                c_border: 0x28_7F_99,
                beam: BeamColor::Cyan,
            },
        ),
        mat_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0x47_6E_06,
                s_border: 0x8B_D1_19,
                a_bg: 0xA0_E6_2E,
                a_text: 0x0F_1A_03,
                a_border: 0xFF_FF_FF,
                b_bg: 0x2C_42_0A,
                b_text: 0xE0_FF_A8,
                b_border: 0xB2_F2_44,
                c_bg: 0x14_1F_07,
                c_text: 0xBC_E8_6B,
                c_border: 0x62_8F_1A,
                beam: BeamColor::Green,
            },
        ),
        gem_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0x70_5E_00,
                s_border: 0xD4_B5_00,
                a_bg: 0xFF_E0_33,
                a_text: 0x17_14_02,
                a_border: 0xFF_FF_FF,
                b_bg: 0x4D_42_0B,
                b_text: 0xFF_F6_BF,
                b_border: 0xFF_E6_54,
                c_bg: 0x1F_1B_07,
                c_text: 0xF2_DC_73,
                c_border: 0x94_82_1E,
                beam: BeamColor::Yellow,
            },
        ),
        gear_ramp(
            0xFF_FF_FF,
            GroupHexes {
                s_text: 0x6E_53_35,
                s_border: 0xBA_96_6E,
                a_bg: 0xDE_C4_A6,
                a_text: 0x1A_13_0B,
                a_border: 0xFF_F6_EB,
                b_bg: 0x3D_32_27,
                b_text: 0xFA_EB_D9,
                b_border: 0xD4_B7_96,
                c_bg: 0x1C_17_13,
                c_text: 0xD1_BE_A8,
                c_border: 0x80_6B_54,
                beam: BeamColor::Brown,
            },
        ),
    );
    p.gear_fractured = p
        .gear_fractured
        .with_text(rgb(0xFF_D1_E9, 255))
        .with_border(rgb(0xFF_4D_A6, 255))
        .with_accent_beam(BeamColor::Pink, true);
    p.gear_influenced = p
        .gear_influenced
        .with_text(rgb(0xD1_F5_FF, 255))
        .with_border(rgb(0x38_D4_FF, 255));
    p.map_pinnacle = p
        .map_pinnacle
        .with_border(rgb(0xD9_1E_7C, 255))
        .with_accent_beam(BeamColor::Pink, false);
    p.map_special = p
        .map_special
        .with_text(rgb(0xE8_D1_FF, 255))
        .with_border(rgb(0xB3_73_FF, 255))
        .with_accent_beam(BeamColor::Purple, true);
    p.unique_ambig = p
        .unique_ambig
        .with_text(rgb(0xFF_F6_BF, 255))
        .with_border(rgb(0xFF_E0_33, 255));
    p.catch_all = PlateStyle {
        label: "Safety Catch-All",
        sample_item: "Unknown League Drop",
        text: rgb(0xFF_FF_FF, 255),
        border: Some(rgb(0xFF_E0_33, 255)),
        background: rgb(0x0B_4D_54, 255),
        font_size: 42,
        sound: Some((10, 300)),
        beam: Some((BeamColor::Cyan, false)),
        minimap: Some((MinimapSize::Large, BeamColor::Cyan, MinimapShape::Kite)),
    };
    p
};

// Azmeri Wildwood (Ogham / Wisps)
const AZMERI_WILDWOOD: ThemePalette = {
    let mut p = build_theme(
        FilterTheme::AzmeriWildwood,
        currency_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0x09_70_36,
                s_border: 0x1C_B8_5F,
                a_bg: 0x22_C4_68,
                a_text: 0x04_1C_0E,
                a_border: 0xD4_FF_E6,
                b_bg: 0x0B_3D_20,
                b_text: 0xC2_FF_DC,
                b_border: 0x3A_E0_82,
                c_bg: 0x09_1F_12,
                c_text: 0x78_E0_A5,
                c_border: 0x24_85_4E,
                beam: BeamColor::Green,
            },
        ),
        unique_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0xA6_12_29,
                s_border: 0xDE_28_44,
                a_bg: 0xD9_29_44,
                a_text: 0xFF_FF_FF,
                a_border: 0xFF_C2_CC,
                b_bg: 0x4F_10_1B,
                b_text: 0xFF_D1_D9,
                b_border: 0xF5_4C_66,
                c_bg: 0x21_0A_0E,
                c_text: 0xED_87_98,
                c_border: 0x94_29_3B,
                beam: BeamColor::Red,
            },
        ),
        map_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0x5E_5A_45,
                s_border: 0xA8_A2_85,
                a_bg: 0xE0_DC_C8,
                a_text: 0x17_16_10,
                a_border: 0xFF_FF_F5,
                b_bg: 0x34_34_2C,
                b_text: 0xF5_F3_E8,
                b_border: 0xC7_C2_AC,
                c_bg: 0x17_17_13,
                c_text: 0xCC_C8_B6,
                c_border: 0x73_70_5E,
                beam: BeamColor::White,
            },
        ),
        fragment_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0x73_1B_B5,
                s_border: 0xA8_42_F2,
                a_bg: 0xA3_42_EB,
                a_text: 0xFF_FF_FF,
                a_border: 0xEA_CC_FF,
                b_bg: 0x39_14_52,
                b_text: 0xEE_D1_FF,
                b_border: 0xC0_6B_F7,
                c_bg: 0x19_0C_24,
                c_text: 0xD2_99_F5,
                c_border: 0x7D_3B_A8,
                beam: BeamColor::Purple,
            },
        ),
        card_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0x06_6C_78,
                s_border: 0x16_C2_D4,
                a_bg: 0x1E_D4_E6,
                a_text: 0x04_1B_1E,
                a_border: 0xD4_FC_FF,
                b_bg: 0x08_3C_42,
                b_text: 0xC2_FA_FF,
                b_border: 0x3B_E4_F5,
                c_bg: 0x08_1E_21,
                c_text: 0x7A_E0_EB,
                c_border: 0x24_81_8C,
                beam: BeamColor::Cyan,
            },
        ),
        mat_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0x7D_5B_00,
                s_border: 0xDB_A6_14,
                a_bg: 0xF5_C4_2E,
                a_text: 0x17_12_03,
                a_border: 0xFF_F6_C7,
                b_bg: 0x4A_3A_0A,
                b_text: 0xFF_F0_BA,
                b_border: 0xF5_CE_4C,
                c_bg: 0x1C_17_08,
                c_text: 0xE6_CA_70,
                c_border: 0x8F_75_1E,
                beam: BeamColor::Yellow,
            },
        ),
        gem_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0x4A_6E_08,
                s_border: 0x93_CC_26,
                a_bg: 0xA8_E0_38,
                a_text: 0x11_1A_04,
                a_border: 0xEE_FF_BF,
                b_bg: 0x2E_42_0D,
                b_text: 0xE3_FF_A8,
                b_border: 0xB9_ED_4C,
                c_bg: 0x15_1F_08,
                c_text: 0xC0_E6_75,
                c_border: 0x68_8F_22,
                beam: BeamColor::Green,
            },
        ),
        gear_ramp(
            0xF7_FF_F7,
            GroupHexes {
                s_text: 0x22_48_99,
                s_border: 0x47_76_D9,
                a_bg: 0x3B_68_C4,
                a_text: 0xFF_FF_FF,
                a_border: 0xC7_DB_FF,
                b_bg: 0x16_27_4D,
                b_text: 0xD4_E4_FF,
                b_border: 0x63_92_F2,
                c_bg: 0x0D_16_29,
                c_text: 0x96_B8_FA,
                c_border: 0x3C_5F_A8,
                beam: BeamColor::Blue,
            },
        ),
    );
    p.gear_fractured = p
        .gear_fractured
        .with_text(rgb(0xFF_F0_BA, 255))
        .with_border(rgb(0xF5_C4_2E, 255))
        .with_accent_beam(BeamColor::Yellow, true);
    p.gear_jewel = p
        .gear_jewel
        .with_text(rgb(0xC2_FF_DC, 255))
        .with_border(rgb(0x22_C4_68, 255));
    p.map_pinnacle = p.map_pinnacle.with_border(rgb(0xD9_29_44, 255));
    p.map_special = p
        .map_special
        .with_text(rgb(0xEE_D1_FF, 255))
        .with_border(rgb(0xC0_6B_F7, 255))
        .with_accent_beam(BeamColor::Purple, true);
    p.frag_scarab = p
        .frag_scarab
        .with_text(rgb(0xC2_FA_FF, 255))
        .with_border(rgb(0x1E_D4_E6, 255));
    p.frag_scarab_c = p
        .frag_scarab_c
        .with_text(rgb(0x8A_E3_EB, 255))
        .with_border(rgb(0x16_A1_B0, 185));
    p.quest = PlateStyle {
        label: "Quest Item",
        sample_item: "Book of Skill",
        text: rgb(0xFF_F6_C7, 255),
        border: Some(rgb(0xF5_C4_2E, 255)),
        background: rgb(0x0B_3D_20, 250),
        font_size: 40,
        sound: Some((3, 250)),
        beam: Some((BeamColor::Yellow, false)),
        minimap: Some((
            MinimapSize::Medium,
            BeamColor::Yellow,
            MinimapShape::Pentagon,
        )),
    };
    p
};

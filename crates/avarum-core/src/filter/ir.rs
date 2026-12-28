//! Strongly-typed Path of Exile `.filter` AST, deterministic renderer, and
//! strict cross-game syntax validator.

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};

use crate::Game;

/// Top-level action for a `.filter` rule block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Display matching items and stop evaluating rules.
    Show,
    /// Hide matching items and stop evaluating rules.
    Hide,
    /// Apply styling to matching items and continue evaluating later rules.
    Continue,
}

impl Action {
    const fn keyword(self) -> &'static str {
        match self {
            Self::Show => "Show",
            Self::Hide => "Hide",
            Self::Continue => "Continue",
        }
    }
}

/// Comparison operator used in numeric and rarity filter conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompareOp {
    /// Equality (`=`).
    Eq,
    /// Exact equality (`==`).
    Exact,
    /// Inequality (`!=`).
    Neq,
    /// Less than (`<`).
    Lt,
    /// Less than or equal (`<=`).
    Lte,
    /// Greater than (`>`).
    Gt,
    /// Greater than or equal (`>=`).
    Gte,
}

impl CompareOp {
    const fn symbol(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Exact => "==",
            Self::Neq => "!=",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Gt => ">",
            Self::Gte => ">=",
        }
    }
}

/// Item rarity values accepted by the Path of Exile filter engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rarity {
    /// Normal (white) item.
    Normal,
    /// Magic (blue) item.
    Magic,
    /// Rare (yellow) item.
    Rare,
    /// Unique (brown/orange) item.
    Unique,
}

impl Rarity {
    /// Returns the canonical Path of Exile `.filter` keyword for this rarity.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Magic => "Magic",
            Self::Rare => "Rare",
            Self::Unique => "Unique",
        }
    }
}

/// RGBA colour in `0..=255` channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel (`0` transparent .. `255` opaque).
    pub a: u8,
}

impl Rgba {
    /// Constructs an [`Rgba`] colour from individual channel values.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Formats this colour as a CSS `rgba(...)` string for UI previews.
    #[must_use]
    pub fn to_css_rgba(self) -> String {
        let alpha = f32::from(self.a) / 255.0;
        format!("rgba({}, {}, {}, {alpha:.3})", self.r, self.g, self.b)
    }

    /// Formats this colour as a 6-digit `#RRGGBB` hex string.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

/// Minimap icon size (`0` = Large, `1` = Medium, `2` = Small).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MinimapSize {
    /// Largest minimap icon (`0`).
    Large = 0,
    /// Medium minimap icon (`1`).
    Medium = 1,
    /// Small minimap icon (`2`).
    Small = 2,
}

impl MinimapSize {
    /// Returns a human-readable size label (`"Large"`, `"Medium"`, `"Small"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Large => "Large",
            Self::Medium => "Medium",
            Self::Small => "Small",
        }
    }
}

/// Built-in PoE minimap icon and loot beam colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BeamColor {
    /// Red.
    Red,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Brown.
    Brown,
    /// White.
    White,
    /// Yellow.
    Yellow,
    /// Cyan.
    Cyan,
    /// Grey.
    Grey,
    /// Orange.
    Orange,
    /// Pink.
    Pink,
    /// Purple.
    Purple,
}

impl BeamColor {
    /// Returns the canonical Path of Exile `.filter` keyword for this beam/icon colour.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Brown => "Brown",
            Self::White => "White",
            Self::Yellow => "Yellow",
            Self::Cyan => "Cyan",
            Self::Grey => "Grey",
            Self::Orange => "Orange",
            Self::Pink => "Pink",
            Self::Purple => "Purple",
        }
    }
}

/// Built-in PoE minimap icon shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MinimapShape {
    /// Circle.
    Circle,
    /// Diamond.
    Diamond,
    /// Hexagon.
    Hexagon,
    /// Square.
    Square,
    /// Star.
    Star,
    /// Triangle.
    Triangle,
    /// Cross.
    Cross,
    /// Moon.
    Moon,
    /// Raindrop.
    Raindrop,
    /// Kite.
    Kite,
    /// Pentagon.
    Pentagon,
    /// Upside-down house.
    UpsideDownHouse,
}

impl MinimapShape {
    /// Returns the canonical Path of Exile `.filter` keyword for this minimap shape.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Circle => "Circle",
            Self::Diamond => "Diamond",
            Self::Hexagon => "Hexagon",
            Self::Square => "Square",
            Self::Star => "Star",
            Self::Triangle => "Triangle",
            Self::Cross => "Cross",
            Self::Moon => "Moon",
            Self::Raindrop => "Raindrop",
            Self::Kite => "Kite",
            Self::Pentagon => "Pentagon",
            Self::UpsideDownHouse => "UpsideDownHouse",
        }
    }
}

/// Strongly-typed filter condition inside a [`RuleBlock`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    /// Matches item class names (`Class == ...` when `exact` is `true`).
    Class {
        /// Emit `==` exact matching when `true`.
        exact: bool,
        /// Item class names.
        values: Vec<String>,
    },
    /// Matches item base types (`BaseType == ...` when `exact` is `true`).
    BaseType {
        /// Emit `==` exact matching when `true`.
        exact: bool,
        /// Base type names.
        values: Vec<String>,
    },
    /// Matches item rarity.
    Rarity(CompareOp, Rarity),
    /// Matches item level (`ItemLevel`).
    ItemLevel(CompareOp, u16),
    /// Matches zone/area level (`AreaLevel`).
    AreaLevel(CompareOp, u16),
    /// Matches base item drop level (`DropLevel`).
    DropLevel(CompareOp, u16),
    /// Matches item quality (`Quality`).
    Quality(CompareOp, u16),
    /// Matches currency/stackable stack size (`StackSize`).
    StackSize(CompareOp, u32),
    /// Matches total sockets (`Sockets`).
    Sockets(CompareOp, u8),
    /// Matches inventory height in cells (`Height`).
    Height(CompareOp, u8),
    /// Matches inventory width in cells (`Width`).
    Width(CompareOp, u8),
    /// Matches corruption state (`Corrupted True/False`).
    Corrupted(bool),
    /// Matches mirrored state (`Mirrored True/False`).
    Mirrored(bool),
    /// Matches identified state (`Identified True/False`).
    Identified(bool),
    /// Matches fractured state (`FracturedItem True/False`).
    FracturedItem(bool),
    /// Matches any of the listed explicit modifier names (`HasExplicitMod`).
    HasExplicitMod(Vec<String>),
    /// Matches a numeric count of listed explicit modifier names (`HasExplicitMod >= 7 "a" ...`).
    HasExplicitModCount {
        /// Numeric comparison operator on the matched explicit mod count.
        op: CompareOp,
        /// Explicit mod count threshold.
        count: u8,
        /// Substring modifier tokens matched by the engine.
        values: Vec<String>,
    },
    /// Matches skill/support/uncut gem level (`GemLevel`).
    GemLevel(CompareOp, u8),
    /// Matches any enchantment (`AnyEnchantment True/False`).
    AnyEnchantment(bool),
    /// Matches unidentified rare/magic drop tier (`UnidentifiedItemTier`, valid in both PoE 1 and PoE 2).
    UnidentifiedItemTier(CompareOp, u8),

    // PoE 1 only
    /// PoE 1 only: linked socket count (`LinkedSockets`).
    LinkedSockets(CompareOp, u8),
    /// PoE 1 only: socket colour/type pattern (`Sockets >= AA` for multi-Abyss sockets).
    SocketsColor {
        /// Comparison operator (`>=`, `==`, etc.).
        op: CompareOp,
        /// Canonical PoE 1 socket token string (`R`, `G`, `B`, `W`, `A`, `D`).
        pattern: String,
    },
    /// PoE 1 only: linked socket colour group (`SocketGroup`).
    SocketGroup {
        /// Emit `==` exact matching when `true`.
        exact: bool,
        /// Socket group tokens (e.g. `"RGB"`, `"BBBB"`).
        values: Vec<String>,
    },
    /// PoE 1 only: map tier (`MapTier`).
    MapTier(CompareOp, u8),
    /// PoE 1 only: item influence(s) (`HasInfluence`).
    HasInfluence {
        /// Emit `==` exact influence match (requires all listed influences) when `true`.
        exact: bool,
        /// Canonical PoE 1 influence tokens (`Shaper`, `Elder`, `Crusader`, `Hunter`, `Redeemer`, `Warlord`).
        values: Vec<String>,
    },
    /// PoE 1 only: synthesised item flag (`SynthesisedItem`).
    SynthesisedItem(bool),
    /// PoE 1 only: memory strands count (`MemoryStrands`).
    MemoryStrands(CompareOp, u16),
    /// PoE 1 only: foil unique flag (`FoilUnique`).
    FoilUnique(bool),
    /// PoE 1 only: blighted map flag (`BlightedMap`).
    BlightedMap(bool),
    /// PoE 1 only: blight-ravaged map flag (`UberBlightedMap`).
    UberBlightedMap(bool),
    /// PoE 1 only: shaped map flag (`ShapedMap`).
    ShapedMap(bool),
    /// PoE 1 only: elder map flag (`ElderMap`).
    ElderMap(bool),
    /// PoE 1 only: Zana Memory map/item flag (`ZanaMemory`).
    ZanaMemory(bool),
    /// PoE 1 only: imbued gem/item flag (`Imbued`).
    Imbued(bool),
    /// PoE 1 only: replica unique flag (`Replica`).
    Replica(bool),
    /// PoE 1 only: foulborn unique flag (`Foulborn`).
    Foulborn(bool),
    /// PoE 1 only: vestigial unique flag (`Vestigial`).
    Vestigial(bool),
    /// PoE 1 only: corrupted implicit count (`CorruptedMods`).
    CorruptedMods(CompareOp, u8),
    /// PoE 1 only: cluster jewel passive count (`EnchantmentPassiveNum`).
    EnchantmentPassiveNum(CompareOp, u8),
    /// PoE 1 only: cluster jewel passive node enchant (`EnchantmentPassiveNode`).
    EnchantmentPassiveNode(Vec<String>),
    /// PoE 1 only: transfigured skill gem flag (`TransfiguredGem`).
    TransfiguredGem(bool),
    /// PoE 1 only: Searing Exarch implicit tier (`HasSearingExarchImplicit`).
    HasSearingExarchImplicit(CompareOp, u8),
    /// PoE 1 only: Eater of Worlds implicit tier (`HasEaterOfWorldsImplicit`).
    HasEaterOfWorldsImplicit(CompareOp, u8),

    // PoE 2 only
    /// PoE 2 only: waystone tier (`WaystoneTier`).
    WaystoneTier(CompareOp, u8),
    /// PoE 2 only: double-corrupted item flag (`TwiceCorrupted`).
    TwiceCorrupted(bool),
    /// PoE 2 only: Vaal unique item flag (`IsVaalUnique`).
    IsVaalUnique(bool),
    /// PoE 2 only: Vaal unique modifier flag (`HasVaalUniqueMod`).
    HasVaalUniqueMod(bool),
    /// PoE 2 only: engine-marked always-show item flag (`AlwaysShow`).
    AlwaysShow(bool),
}

impl Condition {
    /// Convenience constructor for exact `Class == ...` matching.
    #[must_use]
    pub fn class_exact<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::Class {
            exact: true,
            values: normalize_string_list(values),
        }
    }

    /// Convenience constructor for exact `BaseType == ...` matching.
    #[must_use]
    pub fn base_type_exact<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::BaseType {
            exact: true,
            values: normalize_string_list(values),
        }
    }

    /// Convenience constructor for substring `BaseType ...` matching (e.g. `"Awakened"`, `"Vaal"`).
    #[must_use]
    pub fn base_type_contains<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::BaseType {
            exact: false,
            values: normalize_string_list(values),
        }
    }

    /// Convenience constructor for counted `HasExplicitMod <op> <count> ...` matching.
    #[must_use]
    pub fn has_explicit_mod_count<I, S>(op: CompareOp, count: u8, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::HasExplicitModCount {
            op,
            count,
            values: normalize_string_list(values),
        }
    }

    /// Returns the `.filter` keyword name for this condition.
    #[must_use]
    pub const fn keyword(&self) -> &'static str {
        match self {
            Self::Class { .. } => "Class",
            Self::BaseType { .. } => "BaseType",
            Self::Rarity(_, _) => "Rarity",
            Self::ItemLevel(_, _) => "ItemLevel",
            Self::AreaLevel(_, _) => "AreaLevel",
            Self::DropLevel(_, _) => "DropLevel",
            Self::Quality(_, _) => "Quality",
            Self::StackSize(_, _) => "StackSize",
            Self::Sockets(_, _) | Self::SocketsColor { .. } => "Sockets",
            Self::Height(_, _) => "Height",
            Self::Width(_, _) => "Width",
            Self::Corrupted(_) => "Corrupted",
            Self::Mirrored(_) => "Mirrored",
            Self::Identified(_) => "Identified",
            Self::FracturedItem(_) => "FracturedItem",
            Self::HasExplicitMod(_) | Self::HasExplicitModCount { .. } => "HasExplicitMod",
            Self::GemLevel(_, _) => "GemLevel",
            Self::AnyEnchantment(_) => "AnyEnchantment",
            Self::UnidentifiedItemTier(_, _) => "UnidentifiedItemTier",
            Self::LinkedSockets(_, _) => "LinkedSockets",
            Self::SocketGroup { .. } => "SocketGroup",
            Self::MapTier(_, _) => "MapTier",
            Self::HasInfluence { .. } => "HasInfluence",
            Self::SynthesisedItem(_) => "SynthesisedItem",
            Self::MemoryStrands(_, _) => "MemoryStrands",
            Self::FoilUnique(_) => "FoilUnique",
            Self::BlightedMap(_) => "BlightedMap",
            Self::UberBlightedMap(_) => "UberBlightedMap",
            Self::ShapedMap(_) => "ShapedMap",
            Self::ElderMap(_) => "ElderMap",
            Self::ZanaMemory(_) => "ZanaMemory",
            Self::Imbued(_) => "Imbued",
            Self::Replica(_) => "Replica",
            Self::Foulborn(_) => "Foulborn",
            Self::Vestigial(_) => "Vestigial",
            Self::CorruptedMods(_, _) => "CorruptedMods",
            Self::EnchantmentPassiveNum(_, _) => "EnchantmentPassiveNum",
            Self::EnchantmentPassiveNode(_) => "EnchantmentPassiveNode",
            Self::TransfiguredGem(_) => "TransfiguredGem",
            Self::HasSearingExarchImplicit(_, _) => "HasSearingExarchImplicit",
            Self::HasEaterOfWorldsImplicit(_, _) => "HasEaterOfWorldsImplicit",
            Self::WaystoneTier(_, _) => "WaystoneTier",
            Self::TwiceCorrupted(_) => "TwiceCorrupted",
            Self::IsVaalUnique(_) => "IsVaalUnique",
            Self::HasVaalUniqueMod(_) => "HasVaalUniqueMod",
            Self::AlwaysShow(_) => "AlwaysShow",
        }
    }

    /// Returns `true` if this condition is valid for `game`.
    #[must_use]
    pub const fn is_valid_for_game(&self, game: Game) -> bool {
        match self {
            Self::LinkedSockets(_, _)
            | Self::SocketsColor { .. }
            | Self::SocketGroup { .. }
            | Self::MapTier(_, _)
            | Self::HasInfluence { .. }
            | Self::SynthesisedItem(_)
            | Self::MemoryStrands(_, _)
            | Self::FoilUnique(_)
            | Self::BlightedMap(_)
            | Self::UberBlightedMap(_)
            | Self::ShapedMap(_)
            | Self::ElderMap(_)
            | Self::ZanaMemory(_)
            | Self::Imbued(_)
            | Self::Replica(_)
            | Self::Foulborn(_)
            | Self::Vestigial(_)
            | Self::CorruptedMods(_, _)
            | Self::EnchantmentPassiveNum(_, _)
            | Self::EnchantmentPassiveNode(_)
            | Self::TransfiguredGem(_)
            | Self::HasSearingExarchImplicit(_, _)
            | Self::HasEaterOfWorldsImplicit(_, _) => matches!(game, Game::Poe1),
            Self::WaystoneTier(_, _)
            | Self::TwiceCorrupted(_)
            | Self::IsVaalUnique(_)
            | Self::HasVaalUniqueMod(_)
            | Self::AlwaysShow(_) => matches!(game, Game::Poe2),
            _ => true,
        }
    }

    /// Returns `true` if this condition holds an empty list of match values.
    #[must_use]
    pub fn has_empty_list(&self) -> bool {
        match self {
            Self::Class { values, .. }
            | Self::BaseType { values, .. }
            | Self::SocketGroup { values, .. }
            | Self::HasExplicitMod(values)
            | Self::HasExplicitModCount { values, .. }
            | Self::HasInfluence { values, .. }
            | Self::EnchantmentPassiveNode(values) => {
                values.is_empty() || values.iter().all(|v| v.trim().is_empty())
            }
            Self::SocketsColor { pattern, .. } => pattern.trim().is_empty(),
            _ => false,
        }
    }

    fn render(&self, out: &mut String) -> Result<(), FilterValidationError> {
        match self {
            Self::Class { exact, values } => {
                render_string_list(out, "Class", *exact, values)?;
            }
            Self::BaseType { exact, values } => {
                render_string_list(out, "BaseType", *exact, values)?;
            }
            Self::Rarity(op, rarity) => {
                let _ = writeln!(out, "    Rarity {} {}", op.symbol(), rarity.keyword());
            }
            Self::ItemLevel(op, v) => write_cmp(out, "ItemLevel", *op, *v),
            Self::AreaLevel(op, v) => write_cmp(out, "AreaLevel", *op, *v),
            Self::DropLevel(op, v) => write_cmp(out, "DropLevel", *op, *v),
            Self::Quality(op, v) => write_cmp(out, "Quality", *op, *v),
            Self::StackSize(op, v) => write_cmp(out, "StackSize", *op, *v),
            Self::Sockets(op, v) => write_cmp(out, "Sockets", *op, *v),
            Self::Height(op, v) => write_cmp(out, "Height", *op, *v),
            Self::Width(op, v) => write_cmp(out, "Width", *op, *v),
            Self::Corrupted(b) => write_bool(out, "Corrupted", *b),
            Self::Mirrored(b) => write_bool(out, "Mirrored", *b),
            Self::Identified(b) => write_bool(out, "Identified", *b),
            Self::FracturedItem(b) => write_bool(out, "FracturedItem", *b),
            Self::HasExplicitMod(values) => {
                render_string_list(out, "HasExplicitMod", false, values)?;
            }
            Self::HasExplicitModCount { op, count, values } => {
                render_counted_string_list(out, "HasExplicitMod", *op, *count, values)?;
            }
            Self::GemLevel(op, v) => write_cmp(out, "GemLevel", *op, *v),
            Self::AnyEnchantment(b) => write_bool(out, "AnyEnchantment", *b),
            Self::UnidentifiedItemTier(op, v) => write_cmp(out, "UnidentifiedItemTier", *op, *v),
            Self::LinkedSockets(op, v) => write_cmp(out, "LinkedSockets", *op, *v),
            Self::SocketsColor { op, pattern } => write_cmp(out, "Sockets", *op, pattern),
            Self::SocketGroup { exact, values } => {
                render_string_list(out, "SocketGroup", *exact, values)?;
            }
            Self::MapTier(op, v) => write_cmp(out, "MapTier", *op, *v),
            Self::HasInfluence { exact, values } => {
                render_influence_list(out, *exact, values)?;
            }
            Self::SynthesisedItem(b) => write_bool(out, "SynthesisedItem", *b),
            Self::MemoryStrands(op, v) => write_cmp(out, "MemoryStrands", *op, *v),
            Self::FoilUnique(b) => write_bool(out, "FoilUnique", *b),
            Self::BlightedMap(b) => write_bool(out, "BlightedMap", *b),
            Self::UberBlightedMap(b) => write_bool(out, "UberBlightedMap", *b),
            Self::ShapedMap(b) => write_bool(out, "ShapedMap", *b),
            Self::ElderMap(b) => write_bool(out, "ElderMap", *b),
            Self::ZanaMemory(b) => write_bool(out, "ZanaMemory", *b),
            Self::Imbued(b) => write_bool(out, "Imbued", *b),
            Self::Replica(b) => write_bool(out, "Replica", *b),
            Self::Foulborn(b) => write_bool(out, "Foulborn", *b),
            Self::Vestigial(b) => write_bool(out, "Vestigial", *b),
            Self::CorruptedMods(op, v) => write_cmp(out, "CorruptedMods", *op, *v),
            Self::EnchantmentPassiveNum(op, v) => write_cmp(out, "EnchantmentPassiveNum", *op, *v),
            Self::EnchantmentPassiveNode(values) => {
                render_string_list(out, "EnchantmentPassiveNode", false, values)?;
            }
            Self::TransfiguredGem(b) => write_bool(out, "TransfiguredGem", *b),
            Self::HasSearingExarchImplicit(op, v) => {
                write_cmp(out, "HasSearingExarchImplicit", *op, *v);
            }
            Self::HasEaterOfWorldsImplicit(op, v) => {
                write_cmp(out, "HasEaterOfWorldsImplicit", *op, *v);
            }
            Self::WaystoneTier(op, v) => write_cmp(out, "WaystoneTier", *op, *v),
            Self::TwiceCorrupted(b) => write_bool(out, "TwiceCorrupted", *b),
            Self::IsVaalUnique(b) => write_bool(out, "IsVaalUnique", *b),
            Self::HasVaalUniqueMod(b) => write_bool(out, "HasVaalUniqueMod", *b),
            Self::AlwaysShow(b) => write_bool(out, "AlwaysShow", *b),
        }
        Ok(())
    }
}

/// Visual, audio, beam, or minimap styling action inside a [`RuleBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleAction {
    /// Plate font size (`18..=45`).
    SetFontSize(u8),
    /// Plate text colour.
    SetTextColor(Rgba),
    /// Plate 1px border colour.
    SetBorderColor(Rgba),
    /// Plate background colour.
    SetBackgroundColor(Rgba),
    /// Built-in PoE drop sound (`id` `1..=16`, `volume` `0..=300`).
    PlayAlertSound {
        /// Built-in sound ID (`1..=16`).
        id: u8,
        /// Alert volume (`0..=300`).
        volume: u16,
    },
    /// Vertical loot beam effect (`Temp` disappears after drop animation).
    PlayEffect {
        /// Beam colour.
        color: BeamColor,
        /// Emit `Temp` suffix when `true`.
        temp: bool,
    },
    /// Minimap icon marker.
    MinimapIcon {
        /// Icon size (`0`, `1`, `2`).
        size: MinimapSize,
        /// Icon colour.
        color: BeamColor,
        /// Icon shape.
        shape: MinimapShape,
    },
    /// Suppress default item drop sound (`DisableDropSound True/False`).
    DisableDropSound(bool),
}

impl StyleAction {
    fn validate(self) -> Result<(), FilterValidationError> {
        match self {
            Self::SetFontSize(size) if !(18..=45).contains(&size) => {
                Err(FilterValidationError::InvalidStyleValue(format!(
                    "SetFontSize {size} is outside the valid 18..=45 range"
                )))
            }
            Self::PlayAlertSound { id, volume } => {
                if !(1..=16).contains(&id) {
                    return Err(FilterValidationError::InvalidStyleValue(format!(
                        "PlayAlertSound id {id} is outside the valid 1..=16 range"
                    )));
                }
                if volume > 300 {
                    return Err(FilterValidationError::InvalidStyleValue(format!(
                        "PlayAlertSound volume {volume} exceeds 300"
                    )));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn render(self, out: &mut String) {
        match self {
            Self::SetFontSize(size) => {
                let _ = writeln!(out, "    SetFontSize {size}");
            }
            Self::SetTextColor(c) => {
                let _ = writeln!(out, "    SetTextColor {} {} {} {}", c.r, c.g, c.b, c.a);
            }
            Self::SetBorderColor(c) => {
                let _ = writeln!(out, "    SetBorderColor {} {} {} {}", c.r, c.g, c.b, c.a);
            }
            Self::SetBackgroundColor(c) => {
                let _ = writeln!(
                    out,
                    "    SetBackgroundColor {} {} {} {}",
                    c.r, c.g, c.b, c.a
                );
            }
            Self::PlayAlertSound { id, volume } => {
                let _ = writeln!(out, "    PlayAlertSound {id} {volume}");
            }
            Self::PlayEffect { color, temp } => {
                if temp {
                    let _ = writeln!(out, "    PlayEffect {} Temp", color.keyword());
                } else {
                    let _ = writeln!(out, "    PlayEffect {}", color.keyword());
                }
            }
            Self::MinimapIcon { size, color, shape } => {
                let _ = writeln!(
                    out,
                    "    MinimapIcon {} {} {}",
                    size as u8,
                    color.keyword(),
                    shape.keyword()
                );
            }
            Self::DisableDropSound(true) => {
                let _ = writeln!(out, "    DisableDropSound True");
            }
            Self::DisableDropSound(false) => {
                let _ = writeln!(out, "    DisableDropSound False");
            }
        }
    }
}

/// One `.filter` rule block (`Show`, `Hide`, or `Continue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleBlock {
    /// Optional single-line comment rendered above the block.
    pub comment: Option<String>,
    /// Block action (`Show` / `Hide` / `Continue`).
    pub action: Action,
    /// Match conditions (combined with logical AND by the game engine).
    pub conditions: Vec<Condition>,
    /// Styling and audio actions.
    pub actions: Vec<StyleAction>,
}

impl RuleBlock {
    /// Creates an empty `Show` rule block with an optional comment.
    #[must_use]
    pub fn show(comment: impl Into<String>) -> Self {
        Self {
            comment: Some(comment.into()),
            action: Action::Show,
            conditions: Vec::new(),
            actions: Vec::new(),
        }
    }

    /// Creates an empty `Hide` rule block with an optional comment.
    #[must_use]
    pub fn hide(comment: impl Into<String>) -> Self {
        Self {
            comment: Some(comment.into()),
            action: Action::Hide,
            conditions: Vec::new(),
            actions: Vec::new(),
        }
    }

    /// Appends a condition to this block.
    #[must_use]
    pub fn with_condition(mut self, cond: Condition) -> Self {
        self.conditions.push(cond);
        self
    }

    /// Appends multiple styling actions to this block.
    #[must_use]
    pub fn with_styles(mut self, styles: impl IntoIterator<Item = StyleAction>) -> Self {
        self.actions.extend(styles);
        self
    }

    /// Returns `true` if any condition in this block has an empty string list.
    #[must_use]
    pub fn has_empty_list_condition(&self) -> bool {
        self.conditions.iter().any(Condition::has_empty_list)
    }
}

/// Validation error returned when a [`FilterDocument`] violates game syntax rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterValidationError {
    /// A condition keyword is invalid for the target [`Game`].
    InvalidKeywordForGame {
        /// Target game.
        game: Game,
        /// Offending `.filter` keyword.
        keyword: &'static str,
    },
    /// A list-valued condition (`BaseType`, `Class`, etc.) contained zero values.
    EmptyConditionList {
        /// Offending `.filter` keyword.
        keyword: &'static str,
    },
    /// A string literal contained characters that cannot safely appear in `.filter` text.
    InvalidStringToken {
        /// Offending `.filter` keyword.
        keyword: &'static str,
        /// Offending token text.
        token: String,
    },
    /// A style parameter was out of the engine's accepted range.
    InvalidStyleValue(String),
}

impl fmt::Display for FilterValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKeywordForGame { game, keyword } => {
                write!(
                    f,
                    "Filter keyword {keyword} is not supported in {}",
                    game.label()
                )
            }
            Self::EmptyConditionList { keyword } => {
                write!(f, "Filter rule emitted an empty {keyword} condition")
            }
            Self::InvalidStringToken { keyword, token } => {
                write!(
                    f,
                    "Filter condition {keyword} contains an invalid value: {token:?}"
                )
            }
            Self::InvalidStyleValue(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for FilterValidationError {}

/// Complete `.filter` document targeting a specific [`Game`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterDocument {
    /// Target game (`Game::Poe1` or `Game::Poe2`).
    pub game: Game,
    /// Header comment lines emitted at the top of the `.filter` file.
    pub header_comments: Vec<String>,
    /// Ordered rule blocks.
    pub blocks: Vec<RuleBlock>,
}

impl FilterDocument {
    /// Creates an empty filter document for `game`.
    #[must_use]
    pub const fn new(game: Game) -> Self {
        Self {
            game,
            header_comments: Vec::new(),
            blocks: Vec::new(),
        }
    }

    /// Appends a header comment line (newlines are stripped).
    pub fn push_header(&mut self, line: impl Into<String>) {
        let sanitized = line.into().replace(['\r', '\n'], " ");
        self.header_comments.push(sanitized);
    }

    /// Appends a rule block, automatically eliding blocks with empty
    /// `BaseType`, `Class`, `SocketGroup`, `HasExplicitMod`, `HasInfluence`,
    /// or `EnchantmentPassiveNode` lists.
    pub fn push(&mut self, block: RuleBlock) {
        if block.has_empty_list_condition() {
            return;
        }
        self.blocks.push(block);
    }

    /// Validates every block against `self.game` and engine bounds.
    ///
    /// # Errors
    /// Returns [`FilterValidationError`] if any rule contains a cross-game
    /// keyword, empty string list, unsafe token, or out-of-range style parameter.
    pub fn validate(&self) -> Result<(), FilterValidationError> {
        for block in &self.blocks {
            for cond in &block.conditions {
                if !cond.is_valid_for_game(self.game) {
                    return Err(FilterValidationError::InvalidKeywordForGame {
                        game: self.game,
                        keyword: cond.keyword(),
                    });
                }
                if cond.has_empty_list() {
                    return Err(FilterValidationError::EmptyConditionList {
                        keyword: cond.keyword(),
                    });
                }
                validate_condition_tokens(cond)?;
            }
            for action in &block.actions {
                action.validate()?;
            }
        }
        Ok(())
    }

    /// Validates and renders the complete `.filter` text deterministically.
    ///
    /// # Errors
    /// Returns [`FilterValidationError`] if validation fails.
    pub fn render(&self) -> Result<String, FilterValidationError> {
        self.validate()?;

        let mut out = String::with_capacity(self.blocks.len() * 192 + 512);
        for line in &self.header_comments {
            let _ = writeln!(out, "# {line}");
        }
        if !self.header_comments.is_empty() {
            out.push('\n');
        }

        for (idx, block) in self.blocks.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            if let Some(comment) = &block.comment {
                let clean = comment.replace(['\r', '\n'], " ");
                let _ = writeln!(out, "# {clean}");
            }
            let _ = writeln!(out, "{}", block.action.keyword());
            for cond in &block.conditions {
                cond.render(&mut out)?;
            }
            for action in &block.actions {
                action.render(&mut out);
            }
        }

        validate_rendered_text(self.game, &out)?;
        Ok(out)
    }
}

/// Canonical PoE 1 influence tokens accepted by `HasInfluence`.
pub const POE1_VALID_INFLUENCES: &[&str] = &[
    "Shaper", "Elder", "Crusader", "Hunter", "Redeemer", "Warlord",
];

/// PoE 1-only condition keywords that must never appear in a PoE 2 `.filter`.
pub const POE1_ONLY_KEYWORDS: &[&str] = &[
    "LinkedSockets",
    "SocketGroup",
    "MapTier",
    "HasInfluence",
    "SynthesisedItem",
    "MemoryStrands",
    "FoilUnique",
    "BlightedMap",
    "UberBlightedMap",
    "ShapedMap",
    "ElderMap",
    "ZanaMemory",
    "Imbued",
    "Replica",
    "Foulborn",
    "Vestigial",
    "CorruptedMods",
    "EnchantmentPassiveNum",
    "EnchantmentPassiveNode",
    "TransfiguredGem",
    "HasSearingExarchImplicit",
    "HasEaterOfWorldsImplicit",
];

/// PoE 2-only condition keywords that must never appear in a PoE 1 `.filter`.
pub const POE2_ONLY_KEYWORDS: &[&str] = &[
    "WaystoneTier",
    "TwiceCorrupted",
    "IsVaalUnique",
    "HasVaalUniqueMod",
    "AlwaysShow",
];

/// Validates rendered `.filter` text against cross-game forbidden keywords and
/// empty list-valued matcher lines (`BaseType`, `Class`, `SocketGroup`,
/// `HasExplicitMod`, `HasInfluence`, `EnchantmentPassiveNode`).
///
/// # Errors
/// Returns [`FilterValidationError`] if any forbidden keyword or empty matcher
/// line is detected in `text`.
pub fn validate_rendered_text(game: Game, text: &str) -> Result<(), FilterValidationError> {
    let forbidden = match game {
        Game::Poe1 => POE2_ONLY_KEYWORDS,
        Game::Poe2 => POE1_ONLY_KEYWORDS,
    };

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let first_token = parts.next().unwrap_or("");
        for &kw in forbidden {
            if first_token == kw {
                return Err(FilterValidationError::InvalidKeywordForGame { game, keyword: kw });
            }
        }
        match first_token {
            "BaseType" | "Class" | "SocketGroup" | "HasExplicitMod" | "EnchantmentPassiveNode" => {
                if !trimmed.contains('"') {
                    return Err(FilterValidationError::EmptyConditionList {
                        keyword: static_list_keyword(first_token),
                    });
                }
            }
            "HasInfluence" => {
                let args: Vec<&str> = parts.filter(|&p| p != "==").collect();
                if args.is_empty() {
                    return Err(FilterValidationError::EmptyConditionList {
                        keyword: "HasInfluence",
                    });
                }
                for tok in args {
                    if !POE1_VALID_INFLUENCES.contains(&tok) {
                        return Err(FilterValidationError::InvalidStringToken {
                            keyword: "HasInfluence",
                            token: tok.to_owned(),
                        });
                    }
                }
            }
            "Sockets" if game == Game::Poe2 => {
                if let Some(tok) = parts
                    .take_while(|t| !t.starts_with('#'))
                    .find(|t| t.chars().any(|c| c.is_ascii_alphabetic()))
                {
                    return Err(FilterValidationError::InvalidStringToken {
                        keyword: "Sockets",
                        token: tok.to_owned(),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

const fn static_list_keyword(tok: &str) -> &'static str {
    match tok.as_bytes() {
        b"BaseType" => "BaseType",
        b"Class" => "Class",
        b"SocketGroup" => "SocketGroup",
        b"HasExplicitMod" => "HasExplicitMod",
        b"EnchantmentPassiveNode" => "EnchantmentPassiveNode",
        _ => "HasInfluence",
    }
}

fn validate_condition_tokens(cond: &Condition) -> Result<(), FilterValidationError> {
    match cond {
        Condition::Class { values, .. }
        | Condition::BaseType { values, .. }
        | Condition::SocketGroup { values, .. }
        | Condition::HasExplicitMod(values)
        | Condition::HasExplicitModCount { values, .. }
        | Condition::EnchantmentPassiveNode(values) => {
            let keyword = cond.keyword();
            for token in values {
                if token.trim().is_empty() || token.contains(['"', '\r', '\n']) {
                    return Err(FilterValidationError::InvalidStringToken {
                        keyword,
                        token: token.clone(),
                    });
                }
            }
            Ok(())
        }
        Condition::SocketsColor { pattern, .. } => {
            if pattern.is_empty()
                || !pattern
                    .chars()
                    .all(|c| matches!(c, 'R' | 'G' | 'B' | 'W' | 'A' | 'D'))
            {
                return Err(FilterValidationError::InvalidStringToken {
                    keyword: "Sockets",
                    token: pattern.clone(),
                });
            }
            Ok(())
        }
        Condition::HasInfluence { values, .. } => {
            for token in values {
                if !POE1_VALID_INFLUENCES.contains(&token.as_str()) {
                    return Err(FilterValidationError::InvalidStringToken {
                        keyword: "HasInfluence",
                        token: token.clone(),
                    });
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn normalize_string_list<I, S>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let set: BTreeSet<String> = values
        .into_iter()
        .map(Into::into)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    set.into_iter().collect()
}

fn write_bool(out: &mut String, keyword: &str, value: bool) {
    let val = if value { "True" } else { "False" };
    let _ = writeln!(out, "    {keyword} {val}");
}

fn write_cmp(out: &mut String, keyword: &str, op: CompareOp, value: impl fmt::Display) {
    let _ = writeln!(out, "    {keyword} {} {value}", op.symbol());
}

fn render_string_tokens(
    out: &mut String,
    keyword: &'static str,
    values: &[String],
) -> Result<(), FilterValidationError> {
    for token in values {
        if token.trim().is_empty() || token.contains(['"', '\r', '\n']) {
            return Err(FilterValidationError::InvalidStringToken {
                keyword,
                token: token.clone(),
            });
        }
        let _ = write!(out, " \"{token}\"");
    }
    out.push('\n');
    Ok(())
}

fn render_string_list(
    out: &mut String,
    keyword: &'static str,
    exact: bool,
    values: &[String],
) -> Result<(), FilterValidationError> {
    if values.is_empty() {
        return Err(FilterValidationError::EmptyConditionList { keyword });
    }
    let op = if exact { " ==" } else { "" };
    let _ = write!(out, "    {keyword}{op}");
    render_string_tokens(out, keyword, values)
}

fn render_counted_string_list(
    out: &mut String,
    keyword: &'static str,
    op: CompareOp,
    count: u8,
    values: &[String],
) -> Result<(), FilterValidationError> {
    if values.is_empty() {
        return Err(FilterValidationError::EmptyConditionList { keyword });
    }
    let _ = write!(out, "    {keyword} {} {count}", op.symbol());
    render_string_tokens(out, keyword, values)
}

fn render_influence_list(
    out: &mut String,
    exact: bool,
    values: &[String],
) -> Result<(), FilterValidationError> {
    if values.is_empty() {
        return Err(FilterValidationError::EmptyConditionList {
            keyword: "HasInfluence",
        });
    }
    let op = if exact { " ==" } else { "" };
    let _ = write!(out, "    HasInfluence{op}");
    for token in values {
        if !POE1_VALID_INFLUENCES.contains(&token.as_str()) {
            return Err(FilterValidationError::InvalidStringToken {
                keyword: "HasInfluence",
                token: token.clone(),
            });
        }
        let _ = write!(out, " {token}");
    }
    out.push('\n');
    Ok(())
}

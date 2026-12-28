//! Pure rule evaluator for compiled [`FilterDocument`] loot filters.
//!
//! Evaluates a [`SimulatedDrop`] top-to-bottom against a [`FilterDocument`]
//! using Path of Exile's filter matching semantics (`Show`, `Hide`, and
//! `Continue` style accumulation) and provides curated sample drops and
//! [`FilterEconomyBoard`] item builders for interactive previews.

use std::collections::{BTreeMap, BTreeSet};

use crate::Game;
use crate::filter::class_map::ClassResolver;
use crate::filter::ir::{
    Action, BeamColor, CompareOp, Condition, FilterDocument, MinimapShape, MinimapSize, Rarity,
    Rgba, StyleAction,
};
use crate::filter_economy::{FilterCategory, FilterEconomyBoard};

/// Visibility outcome of evaluating a [`SimulatedDrop`] against a [`FilterDocument`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropVisibility {
    /// Item is displayed on the ground (matched a `Show` rule or fell through to engine default).
    Shown,
    /// Item is hidden on the ground (matched a `Hide` rule).
    Hidden,
}

/// Resolved ground-plate styling produced by evaluating a [`SimulatedDrop`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedPlateStyle {
    /// Effective font size (`18..=45`, PoE default `32`).
    pub font_size: u8,
    /// Effective plate text colour.
    pub text_color: Rgba,
    /// Optional 1px plate border colour (`None` when unset).
    pub border_color: Option<Rgba>,
    /// Effective plate background colour.
    pub background_color: Rgba,
    /// Optional built-in PoE alert sound `(id, volume)`.
    pub sound: Option<(u8, u16)>,
    /// Optional loot beam `(color, temporary)`.
    pub beam: Option<(BeamColor, bool)>,
    /// Optional minimap icon `(size, color, shape)`.
    pub minimap: Option<(MinimapSize, BeamColor, MinimapShape)>,
    /// `true` when `DisableDropSound True` is active on the resolved plate.
    pub drop_sound_disabled: bool,
}

impl ResolvedPlateStyle {
    /// Returns the default PoE ground label style for `drop` before any filter styling actions apply.
    #[must_use]
    pub fn default_for(drop: &SimulatedDrop) -> Self {
        let text_color = if drop.class.eq_ignore_ascii_case("Stackable Currency") {
            Rgba::new(170, 158, 130, 255)
        } else if drop.class.to_ascii_lowercase().contains("gem") {
            Rgba::new(27, 162, 155, 255)
        } else {
            match drop.rarity {
                Rarity::Normal => Rgba::new(200, 200, 200, 255),
                Rarity::Magic => Rgba::new(136, 136, 255, 255),
                Rarity::Rare => Rgba::new(255, 255, 119, 255),
                Rarity::Unique => Rgba::new(175, 96, 37, 255),
            }
        };
        Self {
            font_size: 32,
            text_color,
            border_color: None,
            background_color: Rgba::new(0, 0, 0, 191),
            sound: None,
            beam: None,
            minimap: None,
            drop_sound_disabled: false,
        }
    }

    fn apply_actions(&mut self, actions: &[StyleAction]) {
        for &action in actions {
            match action {
                StyleAction::SetFontSize(size) => self.font_size = size,
                StyleAction::SetTextColor(color) => self.text_color = color,
                StyleAction::SetBorderColor(color) => self.border_color = Some(color),
                StyleAction::SetBackgroundColor(color) => self.background_color = color,
                StyleAction::PlayAlertSound { id, volume } => self.sound = Some((id, volume)),
                StyleAction::PlayEffect { color, temp } => self.beam = Some((color, temp)),
                StyleAction::MinimapIcon { size, color, shape } => {
                    self.minimap = Some((size, color, shape));
                }
                StyleAction::DisableDropSound(disabled) => self.drop_sound_disabled = disabled,
            }
        }
    }
}

/// Result of evaluating a [`SimulatedDrop`] against a compiled [`FilterDocument`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropEvaluation {
    /// Final visibility (`Shown` or `Hidden`).
    pub visibility: DropVisibility,
    /// Zero-based index of the terminating [`crate::filter::ir::RuleBlock`] in
    /// `FilterDocument::blocks`, or `None` if no terminating block matched (PoE
    /// shows unmatched items by default).
    pub matched_block_index: Option<usize>,
    /// Comment of the terminating [`crate::filter::ir::RuleBlock`], if any.
    pub matched_comment: Option<String>,
    /// Zero-based indices of any `Continue` blocks that matched prior to termination.
    pub continued_block_indices: Vec<usize>,
    /// Resolved ground-plate styling.
    pub style: ResolvedPlateStyle,
}

impl DropEvaluation {
    /// Returns `true` when the item is visible on the ground.
    #[must_use]
    pub const fn is_shown(&self) -> bool {
        matches!(self.visibility, DropVisibility::Shown)
    }

    /// Returns the 1-based rule number for display, if a block matched.
    #[must_use]
    pub fn matched_rule_number(&self) -> Option<usize> {
        self.matched_block_index.map(|idx| idx + 1)
    }
}

/// Synthetic ground item evaluated against a [`FilterDocument`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct SimulatedDrop {
    /// Optional UI display label (defaults to `base_type` via [`Self::display_name`]).
    pub label: Option<String>,
    /// Target game.
    pub game: Game,
    /// Exact in-game `BaseType` string.
    pub base_type: String,
    /// Exact in-game `.filter` `Class` string (e.g. `"Stackable Currency"`, `"Rings"`, `"Waystones"`).
    pub class: String,
    /// Item rarity.
    pub rarity: Rarity,
    /// Item level (`ItemLevel`).
    pub item_level: u16,
    /// Current zone/area level (`AreaLevel`).
    pub area_level: u16,
    /// Base item drop level (`DropLevel`).
    pub drop_level: u16,
    /// Item quality (`Quality`).
    pub quality: u16,
    /// Stack size (`StackSize`).
    pub stack_size: u32,
    /// Total socket count (`Sockets`).
    pub sockets: u8,
    /// PoE 1 socket colour pattern string (e.g. `"RRGGBB"`, `"AA"`).
    pub socket_colors: String,
    /// PoE 1 largest linked socket group size (`LinkedSockets`).
    pub linked_sockets: u8,
    /// PoE 1 linked socket colour groups (e.g. `["RGB"]`, `["BBBB"]`).
    pub socket_groups: Vec<String>,
    /// Inventory height in cells (`Height`).
    pub height: u8,
    /// Inventory width in cells (`Width`).
    pub width: u8,
    /// Corrupted flag (`Corrupted`).
    pub corrupted: bool,
    /// Mirrored flag (`Mirrored`).
    pub mirrored: bool,
    /// Identified flag (`Identified`).
    pub identified: bool,
    /// Fractured flag (`FracturedItem`).
    pub fractured: bool,
    /// Explicit modifier names (`HasExplicitMod`).
    pub explicit_mods: Vec<String>,
    /// Gem level (`GemLevel`).
    pub gem_level: u8,
    /// Any enchantment flag (`AnyEnchantment`).
    pub any_enchantment: bool,
    /// Unidentified drop tier (`UnidentifiedItemTier`).
    pub unidentified_item_tier: u8,
    /// PoE 1 map tier (`MapTier`).
    pub map_tier: u8,
    /// PoE 1 item influences (`HasInfluence`).
    pub influences: Vec<String>,
    /// PoE 1 synthesised flag (`SynthesisedItem`).
    pub synthesised: bool,
    /// PoE 1 memory strands count (`MemoryStrands`).
    pub memory_strands: u16,
    /// PoE 1 foil unique flag (`FoilUnique`).
    pub foil_unique: bool,
    /// PoE 1 blighted map flag (`BlightedMap`).
    pub blighted_map: bool,
    /// PoE 1 blight-ravaged map flag (`UberBlightedMap`).
    pub uber_blighted_map: bool,
    /// PoE 1 shaped map flag (`ShapedMap`).
    pub shaped_map: bool,
    /// PoE 1 elder map flag (`ElderMap`).
    pub elder_map: bool,
    /// PoE 1 Zana Memory flag (`ZanaMemory`).
    pub zana_memory: bool,
    /// PoE 1 imbued flag (`Imbued`).
    pub imbued: bool,
    /// PoE 1 replica unique flag (`Replica`).
    pub replica: bool,
    /// PoE 1 foulborn unique flag (`Foulborn`).
    pub foulborn: bool,
    /// PoE 1 vestigial unique flag (`Vestigial`).
    pub vestigial: bool,
    /// PoE 1 corrupted implicit count (`CorruptedMods`).
    pub corrupted_mods: u8,
    /// PoE 1 cluster jewel passive count (`EnchantmentPassiveNum`).
    pub enchantment_passive_num: u8,
    /// PoE 1 cluster jewel passive node enchant (`EnchantmentPassiveNode`).
    pub enchantment_passive_node: Option<String>,
    /// PoE 1 transfigured gem flag (`TransfiguredGem`).
    pub transfigured_gem: bool,
    /// PoE 1 Searing Exarch implicit tier (`HasSearingExarchImplicit`).
    pub searing_exarch_implicit: u8,
    /// PoE 1 Eater of Worlds implicit tier (`HasEaterOfWorldsImplicit`).
    pub eater_of_worlds_implicit: u8,
    /// PoE 2 waystone tier (`WaystoneTier`).
    pub waystone_tier: u8,
    /// PoE 2 double-corrupted flag (`TwiceCorrupted`).
    pub twice_corrupted: bool,
    /// PoE 2 Vaal unique flag (`IsVaalUnique`).
    pub is_vaal_unique: bool,
    /// PoE 2 Vaal unique modifier flag (`HasVaalUniqueMod`).
    pub has_vaal_unique_mod: bool,
    /// PoE 2 engine-marked always-show flag (`AlwaysShow`).
    pub always_show: bool,
}

impl SimulatedDrop {
    /// Creates a new [`SimulatedDrop`] with sensible neutral defaults for `game`.
    #[must_use]
    pub fn new(game: Game, base_type: impl Into<String>, class: impl Into<String>) -> Self {
        let default_area = match game {
            Game::Poe1 => 83,
            Game::Poe2 => 80,
        };
        Self {
            label: None,
            game,
            base_type: base_type.into(),
            class: class.into(),
            rarity: Rarity::Normal,
            item_level: default_area,
            area_level: default_area,
            drop_level: 1,
            quality: 0,
            stack_size: 1,
            sockets: 0,
            socket_colors: String::new(),
            linked_sockets: 0,
            socket_groups: Vec::new(),
            height: 1,
            width: 1,
            corrupted: false,
            mirrored: false,
            identified: false,
            fractured: false,
            explicit_mods: Vec::new(),
            gem_level: 0,
            any_enchantment: false,
            unidentified_item_tier: 0,
            map_tier: 0,
            influences: Vec::new(),
            synthesised: false,
            memory_strands: 0,
            foil_unique: false,
            blighted_map: false,
            uber_blighted_map: false,
            shaped_map: false,
            elder_map: false,
            zana_memory: false,
            imbued: false,
            replica: false,
            foulborn: false,
            vestigial: false,
            corrupted_mods: 0,
            enchantment_passive_num: 0,
            enchantment_passive_node: None,
            transfigured_gem: false,
            searing_exarch_implicit: 0,
            eater_of_worlds_implicit: 0,
            waystone_tier: 0,
            twice_corrupted: false,
            is_vaal_unique: false,
            has_vaal_unique_mod: false,
            always_show: false,
        }
    }

    /// Returns the preferred ground label text for this drop.
    #[must_use]
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.base_type)
    }

    /// Sets an optional display label (e.g. `"Gold (450)"`).
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets item rarity.
    #[must_use]
    pub const fn with_rarity(mut self, rarity: Rarity) -> Self {
        self.rarity = rarity;
        self
    }

    /// Sets item level.
    #[must_use]
    pub const fn with_item_level(mut self, item_level: u16) -> Self {
        self.item_level = item_level;
        self
    }

    /// Sets area level.
    #[must_use]
    pub const fn with_area_level(mut self, area_level: u16) -> Self {
        self.area_level = area_level;
        self
    }

    /// Sets stack size.
    #[must_use]
    pub const fn with_stack_size(mut self, stack_size: u32) -> Self {
        self.stack_size = stack_size;
        self
    }

    /// Sets item quality.
    #[must_use]
    pub const fn with_quality(mut self, quality: u16) -> Self {
        self.quality = quality;
        self
    }

    /// Sets gem level.
    #[must_use]
    pub const fn with_gem_level(mut self, gem_level: u8) -> Self {
        self.gem_level = gem_level;
        self
    }

    /// Sets fractured state.
    #[must_use]
    pub const fn with_fractured(mut self, fractured: bool) -> Self {
        self.fractured = fractured;
        self
    }

    /// Sets corrupted state.
    #[must_use]
    pub const fn with_corrupted(mut self, corrupted: bool) -> Self {
        self.corrupted = corrupted;
        self
    }

    /// Sets PoE 1 map tier.
    #[must_use]
    pub const fn with_map_tier(mut self, map_tier: u8) -> Self {
        self.map_tier = map_tier;
        self
    }

    /// Sets PoE 2 waystone tier.
    #[must_use]
    pub const fn with_waystone_tier(mut self, waystone_tier: u8) -> Self {
        self.waystone_tier = waystone_tier;
        self
    }

    /// Sets unidentified item tier.
    #[must_use]
    pub const fn with_unidentified_item_tier(mut self, tier: u8) -> Self {
        self.unidentified_item_tier = tier;
        self
    }

    /// Sets socket count.
    #[must_use]
    pub const fn with_sockets(mut self, sockets: u8) -> Self {
        self.sockets = sockets;
        self
    }

    /// Sets linked socket count.
    #[must_use]
    pub const fn with_linked_sockets(mut self, linked: u8) -> Self {
        self.linked_sockets = linked;
        self
    }

    /// Sets inventory footprint `(width, height)`.
    #[must_use]
    pub const fn with_dimensions(mut self, width: u8, height: u8) -> Self {
        self.width = width;
        self.height = height;
        self
    }
}

/// Evaluates `drop` top-to-bottom against `doc` using Path of Exile rule semantics.
///
/// `Continue` blocks accumulate styling changes and allow later blocks to refine or
/// override them. The first matching `Show` or `Hide` block terminates evaluation.
/// If no terminating block matches, the item is shown with default styling.
#[must_use]
pub fn evaluate_drop(doc: &FilterDocument, drop: &SimulatedDrop) -> DropEvaluation {
    let mut style = ResolvedPlateStyle::default_for(drop);
    let mut continued_block_indices = Vec::new();

    for (idx, block) in doc.blocks.iter().enumerate() {
        if block.has_empty_list_condition() {
            continue;
        }
        if !block
            .conditions
            .iter()
            .all(|cond| matches_condition(cond, drop))
        {
            continue;
        }

        style.apply_actions(&block.actions);

        match block.action {
            Action::Show => {
                return DropEvaluation {
                    visibility: DropVisibility::Shown,
                    matched_block_index: Some(idx),
                    matched_comment: block.comment.clone(),
                    continued_block_indices,
                    style,
                };
            }
            Action::Hide => {
                return DropEvaluation {
                    visibility: DropVisibility::Hidden,
                    matched_block_index: Some(idx),
                    matched_comment: block.comment.clone(),
                    continued_block_indices,
                    style,
                };
            }
            Action::Continue => {
                continued_block_indices.push(idx);
            }
        }
    }

    DropEvaluation {
        visibility: DropVisibility::Shown,
        matched_block_index: None,
        matched_comment: None,
        continued_block_indices,
        style,
    }
}

const fn rarity_rank(rarity: Rarity) -> u8 {
    match rarity {
        Rarity::Normal => 0,
        Rarity::Magic => 1,
        Rarity::Rare => 2,
        Rarity::Unique => 3,
    }
}

fn eval_ord<T: Ord + Copy>(op: CompareOp, actual: T, target: T) -> bool {
    match op {
        CompareOp::Eq | CompareOp::Exact => actual == target,
        CompareOp::Neq => actual != target,
        CompareOp::Lt => actual < target,
        CompareOp::Lte => actual <= target,
        CompareOp::Gt => actual > target,
        CompareOp::Gte => actual >= target,
    }
}

fn contains_ascii_icase(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn matches_string_list(actual: &str, exact: bool, values: &[String]) -> bool {
    values.iter().any(|candidate| {
        let candidate = candidate.trim();
        if candidate.is_empty() {
            return false;
        }
        if exact {
            actual.eq_ignore_ascii_case(candidate)
        } else {
            contains_ascii_icase(actual, candidate)
        }
    })
}

fn socket_color_counts(pattern: &str) -> [u8; 6] {
    let mut counts = [0u8; 6];
    for ch in pattern.bytes() {
        let idx = match ch.to_ascii_uppercase() {
            b'R' => 0,
            b'G' => 1,
            b'B' => 2,
            b'W' => 3,
            b'A' => 4,
            b'D' => 5,
            _ => continue,
        };
        counts[idx] = counts[idx].saturating_add(1);
    }
    counts
}

fn matches_socket_color_pattern(
    actual_colors: &str,
    socket_groups: &[String],
    actual_total: u8,
    op: CompareOp,
    pattern: &str,
) -> bool {
    let req = socket_color_counts(pattern);
    let req_total: u8 = req.iter().copied().fold(0u8, u8::saturating_add);
    if req_total == 0 {
        return false;
    }
    let actual = if actual_colors.trim().is_empty() && !socket_groups.is_empty() {
        let mut combined = [0u8; 6];
        for group in socket_groups {
            for (slot, add) in combined.iter_mut().zip(socket_color_counts(group)) {
                *slot = slot.saturating_add(add);
            }
        }
        combined
    } else {
        socket_color_counts(actual_colors)
    };
    let total = actual_total.max(actual.iter().copied().fold(0u8, u8::saturating_add));

    let has_required = actual
        .iter()
        .zip(req.iter())
        .all(|(&have, &need)| have >= need);

    match op {
        CompareOp::Eq | CompareOp::Exact => has_required && total == req_total,
        CompareOp::Neq => !(has_required && total == req_total),
        CompareOp::Gte => has_required && total >= req_total,
        CompareOp::Gt => has_required && total > req_total,
        CompareOp::Lte => has_required && total <= req_total,
        CompareOp::Lt => has_required && total < req_total,
    }
}

fn matches_socket_group(groups: &[String], exact: bool, patterns: &[String]) -> bool {
    groups.iter().any(|group| {
        let have = socket_color_counts(group);
        patterns.iter().any(|pat| {
            let need = socket_color_counts(pat);
            if need.iter().all(|&n| n == 0) {
                return false;
            }
            if exact {
                have == need
            } else {
                have.iter().zip(need.iter()).all(|(&h, &n)| h >= n)
            }
        })
    })
}

fn matches_influence(item_influences: &[String], exact: bool, values: &[String]) -> bool {
    if values.iter().any(|v| v.eq_ignore_ascii_case("None")) {
        return item_influences.is_empty();
    }
    if exact {
        values
            .iter()
            .all(|v| item_influences.iter().any(|i| i.eq_ignore_ascii_case(v)))
    } else {
        values
            .iter()
            .any(|v| item_influences.iter().any(|i| i.eq_ignore_ascii_case(v)))
    }
}

fn matches_condition(cond: &Condition, drop: &SimulatedDrop) -> bool {
    match cond {
        Condition::Class { exact, values } => matches_string_list(&drop.class, *exact, values),
        Condition::BaseType { exact, values } => {
            matches_string_list(&drop.base_type, *exact, values)
        }
        Condition::Rarity(op, target) => {
            eval_ord(*op, rarity_rank(drop.rarity), rarity_rank(*target))
        }
        Condition::ItemLevel(op, v) => eval_ord(*op, drop.item_level, *v),
        Condition::AreaLevel(op, v) => eval_ord(*op, drop.area_level, *v),
        Condition::DropLevel(op, v) => eval_ord(*op, drop.drop_level, *v),
        Condition::Quality(op, v) => eval_ord(*op, drop.quality, *v),
        Condition::StackSize(op, v) => eval_ord(*op, drop.stack_size, *v),
        Condition::Sockets(op, v) => eval_ord(*op, drop.sockets, *v),
        Condition::Height(op, v) => eval_ord(*op, drop.height, *v),
        Condition::Width(op, v) => eval_ord(*op, drop.width, *v),
        Condition::Corrupted(expected) => drop.corrupted == *expected,
        Condition::Mirrored(expected) => drop.mirrored == *expected,
        Condition::Identified(expected) => drop.identified == *expected,
        Condition::FracturedItem(expected) => drop.fractured == *expected,
        Condition::HasExplicitMod(values) => drop
            .explicit_mods
            .iter()
            .any(|m| values.iter().any(|v| contains_ascii_icase(m, v))),
        Condition::HasExplicitModCount { op, count, values } => {
            let matched = drop
                .explicit_mods
                .iter()
                .filter(|m| values.iter().any(|v| contains_ascii_icase(m, v)))
                .count();
            let matched_u8 = u8::try_from(matched).unwrap_or(u8::MAX);
            eval_ord(*op, matched_u8, *count)
        }
        Condition::GemLevel(op, v) => eval_ord(*op, drop.gem_level, *v),
        Condition::AnyEnchantment(expected) => drop.any_enchantment == *expected,
        Condition::UnidentifiedItemTier(op, v) => eval_ord(*op, drop.unidentified_item_tier, *v),
        Condition::LinkedSockets(op, v) => eval_ord(*op, drop.linked_sockets, *v),
        Condition::SocketsColor { op, pattern } => matches_socket_color_pattern(
            &drop.socket_colors,
            &drop.socket_groups,
            drop.sockets,
            *op,
            pattern,
        ),
        Condition::SocketGroup { exact, values } => {
            matches_socket_group(&drop.socket_groups, *exact, values)
        }
        Condition::MapTier(op, v) => eval_ord(*op, drop.map_tier, *v),
        Condition::HasInfluence { exact, values } => {
            matches_influence(&drop.influences, *exact, values)
        }
        Condition::SynthesisedItem(expected) => drop.synthesised == *expected,
        Condition::MemoryStrands(op, v) => eval_ord(*op, drop.memory_strands, *v),
        Condition::FoilUnique(expected) => drop.foil_unique == *expected,
        Condition::BlightedMap(expected) => drop.blighted_map == *expected,
        Condition::UberBlightedMap(expected) => drop.uber_blighted_map == *expected,
        Condition::ShapedMap(expected) => drop.shaped_map == *expected,
        Condition::ElderMap(expected) => drop.elder_map == *expected,
        Condition::ZanaMemory(expected) => drop.zana_memory == *expected,
        Condition::Imbued(expected) => drop.imbued == *expected,
        Condition::Replica(expected) => drop.replica == *expected,
        Condition::Foulborn(expected) => drop.foulborn == *expected,
        Condition::Vestigial(expected) => drop.vestigial == *expected,
        Condition::CorruptedMods(op, v) => eval_ord(*op, drop.corrupted_mods, *v),
        Condition::EnchantmentPassiveNum(op, v) => eval_ord(*op, drop.enchantment_passive_num, *v),
        Condition::EnchantmentPassiveNode(values) => drop
            .enchantment_passive_node
            .as_deref()
            .is_some_and(|node| values.iter().any(|v| contains_ascii_icase(node, v))),
        Condition::TransfiguredGem(expected) => drop.transfigured_gem == *expected,
        Condition::HasSearingExarchImplicit(op, v) => {
            eval_ord(*op, drop.searing_exarch_implicit, *v)
        }
        Condition::HasEaterOfWorldsImplicit(op, v) => {
            eval_ord(*op, drop.eater_of_worlds_implicit, *v)
        }
        Condition::WaystoneTier(op, v) => eval_ord(*op, drop.waystone_tier, *v),
        Condition::TwiceCorrupted(expected) => drop.twice_corrupted == *expected,
        Condition::IsVaalUnique(expected) => drop.is_vaal_unique == *expected,
        Condition::HasVaalUniqueMod(expected) => drop.has_vaal_unique_mod == *expected,
        Condition::AlwaysShow(expected) => drop.always_show == *expected,
    }
}

/// Returns a sorted, deduplicated list of known `.filter` `Class` strings for `game`.
#[must_use]
pub fn known_filter_classes(game: Game, live_classes: &BTreeMap<String, String>) -> Vec<String> {
    let mut set = BTreeSet::new();
    for class_name in live_classes.values() {
        let trimmed = class_name.trim();
        if !trimmed.is_empty() {
            set.insert(trimmed.to_owned());
        }
    }
    if set.is_empty() {
        for &(_, class_name) in crate::filter::class_map::fallback_table(game) {
            set.insert(class_name.to_owned());
        }
    }
    set.into_iter().collect()
}

/// Returns a curated set of representative ground drops for `game` at `area_level`
/// covering currency tiers, uniques, maps/waystones, crafting bases, quiet-rarity
/// gear, plain rares, fractured/tiered gear, gems, gold, and scrolls.
#[must_use]
pub fn sample_drops(game: Game, area_level: u16) -> Vec<SimulatedDrop> {
    match game {
        Game::Poe1 => sample_poe1_drops(area_level),
        Game::Poe2 => sample_poe2_drops(area_level),
    }
}

fn sample_poe1_drops(area_level: u16) -> Vec<SimulatedDrop> {
    let mut rgb_gloves = SimulatedDrop::new(Game::Poe1, "Iron Gauntlets", "Gloves")
        .with_label("Iron Gauntlets (RGB)")
        .with_rarity(Rarity::Magic)
        .with_item_level(area_level)
        .with_area_level(area_level)
        .with_sockets(3)
        .with_linked_sockets(3)
        .with_dimensions(2, 2);
    rgb_gloves.socket_colors.push_str("RGB");
    rgb_gloves.socket_groups.push("RGB".to_owned());

    vec![
        SimulatedDrop::new(Game::Poe1, "Divine Orb", "Stackable Currency")
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe1, "Heavy Belt", "Belts")
            .with_label("Heavy Belt (Unique)")
            .with_rarity(Rarity::Unique)
            .with_item_level(area_level)
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe1, "Chaos Orb", "Stackable Currency")
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe1, "Horned Scarab of Bloodlines", "Map Fragments")
            .with_area_level(area_level),
        SimulatedDrop::new(
            Game::Poe1,
            "Deafening Essence of Greed",
            "Stackable Currency",
        )
        .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe1, "Cemetery Map", "Maps")
            .with_label("Cemetery Map (T16)")
            .with_item_level(area_level)
            .with_area_level(area_level)
            .with_map_tier(16),
        SimulatedDrop::new(Game::Poe1, "Strand Map", "Maps")
            .with_label("Strand Map (T10)")
            .with_item_level(area_level)
            .with_area_level(area_level)
            .with_map_tier(10),
        SimulatedDrop::new(Game::Poe1, "Vaal Regalia", "Body Armours")
            .with_label("Vaal Regalia (ilvl 86)")
            .with_rarity(Rarity::Normal)
            .with_item_level(86)
            .with_area_level(area_level)
            .with_dimensions(2, 3),
        SimulatedDrop::new(Game::Poe1, "Amethyst Ring", "Rings")
            .with_label("Amethyst Ring (Rare, ilvl 83)")
            .with_rarity(Rarity::Rare)
            .with_item_level(83)
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe1, "Spine Bow", "Bows")
            .with_label("Fractured Spine Bow")
            .with_rarity(Rarity::Rare)
            .with_item_level(84)
            .with_area_level(area_level)
            .with_fractured(true)
            .with_dimensions(2, 4),
        SimulatedDrop::new(Game::Poe1, "Vaal Axe", "Two Hand Axes")
            .with_label("Vaal Axe (6-Socket)")
            .with_rarity(Rarity::Normal)
            .with_item_level(area_level)
            .with_area_level(area_level)
            .with_sockets(6)
            .with_dimensions(2, 4),
        rgb_gloves,
        SimulatedDrop::new(Game::Poe1, "Gold", "Stackable Currency")
            .with_label("Gold (450)")
            .with_area_level(area_level)
            .with_stack_size(450),
        SimulatedDrop::new(Game::Poe1, "Scroll of Wisdom", "Stackable Currency")
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe1, "Orb of Transmutation", "Stackable Currency")
            .with_area_level(area_level),
    ]
}

fn sample_poe2_drops(area_level: u16) -> Vec<SimulatedDrop> {
    vec![
        SimulatedDrop::new(Game::Poe2, "Divine Orb", "Stackable Currency")
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Perfect Jeweller's Orb", "Stackable Currency")
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Exalted Orb", "Stackable Currency")
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Stellar Amulet", "Amulets")
            .with_label("Stellar Amulet (Unique)")
            .with_rarity(Rarity::Unique)
            .with_item_level(area_level)
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Stellar Amulet", "Amulets")
            .with_label("Stellar Amulet (Normal)")
            .with_rarity(Rarity::Normal)
            .with_item_level(area_level)
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Waystone (Tier 15)", "Waystones")
            .with_item_level(area_level)
            .with_area_level(area_level)
            .with_waystone_tier(15),
        SimulatedDrop::new(Game::Poe2, "Waystone (Tier 9)", "Waystones")
            .with_item_level(area_level)
            .with_area_level(area_level)
            .with_waystone_tier(9),
        SimulatedDrop::new(Game::Poe2, "Heavy Belt", "Belts")
            .with_label("Heavy Belt (Normal, ilvl 82)")
            .with_rarity(Rarity::Normal)
            .with_item_level(82)
            .with_area_level(area_level)
            .with_dimensions(2, 1),
        SimulatedDrop::new(Game::Poe2, "Sapphire Ring", "Rings")
            .with_label("Sapphire Ring (Magic, ilvl 81)")
            .with_rarity(Rarity::Magic)
            .with_item_level(81)
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Amethyst Ring", "Rings")
            .with_label("Amethyst Ring (Rare, ilvl 79)")
            .with_rarity(Rarity::Rare)
            .with_item_level(79)
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Siphoning Wand", "Wands")
            .with_label("Fractured Siphoning Wand")
            .with_rarity(Rarity::Rare)
            .with_item_level(82)
            .with_area_level(area_level)
            .with_fractured(true)
            .with_dimensions(1, 3),
        SimulatedDrop::new(Game::Poe2, "Dualstring Bow", "Bows")
            .with_label("Dualstring Bow (Tier 4 Unid)")
            .with_rarity(Rarity::Rare)
            .with_item_level(82)
            .with_area_level(area_level)
            .with_unidentified_item_tier(4)
            .with_dimensions(2, 4),
        SimulatedDrop::new(Game::Poe2, "Uncut Skill Gem", "Uncut Skill Gems")
            .with_label("Uncut Skill Gem (Lv 19)")
            .with_item_level(area_level)
            .with_area_level(area_level)
            .with_gem_level(19),
        SimulatedDrop::new(Game::Poe2, "Gold", "Stackable Currency")
            .with_label("Gold (450)")
            .with_area_level(area_level)
            .with_stack_size(450),
        SimulatedDrop::new(Game::Poe2, "Scroll of Wisdom", "Stackable Currency")
            .with_area_level(area_level),
        SimulatedDrop::new(Game::Poe2, "Orb of Transmutation", "Stackable Currency")
            .with_area_level(area_level),
    ]
}

fn default_class_for_category(game: Game, category: FilterCategory) -> &'static str {
    match category {
        FilterCategory::Currency
        | FilterCategory::Essence
        | FilterCategory::Fossil
        | FilterCategory::Oil
        | FilterCategory::Delirium
        | FilterCategory::Other
        | FilterCategory::Unknown => "Stackable Currency",
        FilterCategory::Fragment | FilterCategory::Scarab => "Map Fragments",
        FilterCategory::DivinationCard => "Divination Cards",
        FilterCategory::Omen => match game {
            Game::Poe1 => "Stackable Currency",
            Game::Poe2 => "Omen",
        },
        FilterCategory::Socketable => "Augment",
        FilterCategory::Unique | FilterCategory::CraftingBase => "Body Armours",
        FilterCategory::Gem => "Skill Gems",
        FilterCategory::Map => match game {
            Game::Poe1 => "Maps",
            Game::Poe2 => "Waystones",
        },
        FilterCategory::ClusterJewel => "Jewels",
    }
}

fn apply_catalog_metadata(board: &FilterEconomyBoard, drop: &mut SimulatedDrop) {
    if let Some(base) = board
        .base_catalog
        .iter()
        .find(|b| b.name.eq_ignore_ascii_case(&drop.base_type))
    {
        if drop.drop_level <= 1 {
            drop.drop_level = u16::from(base.drop_level).max(1);
        }
        if let Some(w) = base.inventory_width {
            drop.width = w;
        }
        if let Some(h) = base.inventory_height {
            drop.height = h;
        }
    }
}

fn apply_crafting_influence(drop: &mut SimulatedDrop, raw_influence: &str) {
    for part in raw_influence.split('/') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        if token.eq_ignore_ascii_case("Synthesised") || token.eq_ignore_ascii_case("Synthesized") {
            drop.synthesised = true;
        } else {
            drop.influences.push(token.to_owned());
        }
    }
}

fn default_cluster_passives(base_type: &str) -> u8 {
    if contains_ascii_icase(base_type, "Small") {
        3
    } else if contains_ascii_icase(base_type, "Medium") {
        5
    } else {
        8
    }
}

fn drop_from_economy_item(
    board: &FilterEconomyBoard,
    query: &str,
    area_level: u16,
) -> Option<SimulatedDrop> {
    let item = board
        .items
        .iter()
        .find(|i| i.name.eq_ignore_ascii_case(query))?;
    let class = item
        .item_class
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_class_for_category(board.game, item.category));
    let rarity = if item.category == FilterCategory::Unique {
        Rarity::Unique
    } else {
        Rarity::Normal
    };
    let mut drop = SimulatedDrop::new(board.game, item.name.clone(), class)
        .with_rarity(rarity)
        .with_item_level(area_level)
        .with_area_level(area_level);
    match item.category {
        FilterCategory::Gem => {
            drop.gem_level = if board.game == Game::Poe2 && contains_ascii_icase(class, "Uncut") {
                u8::try_from(area_level.saturating_sub(62).clamp(1, 20)).unwrap_or(1)
            } else {
                1
            };
        }
        FilterCategory::Map => match board.game {
            Game::Poe1 if class.eq_ignore_ascii_case("Maps") => {
                drop.map_tier =
                    u8::try_from(area_level.saturating_sub(67).clamp(1, 16)).unwrap_or(1);
            }
            Game::Poe2 if class.eq_ignore_ascii_case("Waystones") => {
                drop.waystone_tier =
                    u8::try_from(area_level.saturating_sub(64).clamp(1, 15)).unwrap_or(1);
            }
            _ => {}
        },
        _ => {}
    }
    Some(drop)
}

fn drop_from_unique_or_chancing(
    board: &FilterEconomyBoard,
    query: &str,
    area_level: u16,
) -> Option<SimulatedDrop> {
    if let Some(u) = board.unique_bases.iter().find(|u| {
        u.base_type.eq_ignore_ascii_case(query)
            || u.unique_names
                .iter()
                .any(|un| un.eq_ignore_ascii_case(query))
    }) {
        let class = u
            .item_class
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if u.is_jewel { "Jewels" } else { "Amulets" });
        let mut drop = SimulatedDrop::new(board.game, u.base_type.clone(), class)
            .with_rarity(Rarity::Unique)
            .with_item_level(area_level)
            .with_area_level(area_level);
        if let Some(matched_unique) = u
            .unique_names
            .iter()
            .find(|un| un.eq_ignore_ascii_case(query))
        {
            drop = drop.with_label(format!("{matched_unique} ({})", u.base_type));
        }
        apply_catalog_metadata(board, &mut drop);
        return Some(drop);
    }

    let c = board
        .chancing_bases
        .iter()
        .find(|c| c.base_type.eq_ignore_ascii_case(query))?;
    let class = c
        .item_class
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Amulets");
    let mut drop = SimulatedDrop::new(board.game, c.base_type.clone(), class)
        .with_rarity(Rarity::Normal)
        .with_item_level(area_level)
        .with_area_level(area_level);
    apply_catalog_metadata(board, &mut drop);
    Some(drop)
}

fn drop_from_crafting_or_catalog(
    board: &FilterEconomyBoard,
    query: &str,
    area_level: u16,
) -> Option<SimulatedDrop> {
    if let Some(cb) = board
        .crafting_bases
        .iter()
        .find(|cb| cb.base_type.eq_ignore_ascii_case(query))
    {
        let class = cb
            .item_class
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Body Armours");
        let mut drop = SimulatedDrop::new(board.game, cb.base_type.clone(), class)
            .with_rarity(Rarity::Normal)
            .with_item_level(u16::from(cb.min_item_level).max(area_level))
            .with_area_level(area_level);
        if let Some(dl) = cb.drop_level {
            drop.drop_level = u16::from(dl).max(1);
        }
        if let Some(inf) = cb.influence.as_deref() {
            apply_crafting_influence(&mut drop, inf);
        }
        apply_catalog_metadata(board, &mut drop);
        return Some(drop);
    }

    if let Some(cj) = board.cluster_jewels.iter().find(|cj| {
        cj.base_type.eq_ignore_ascii_case(query) || cj.enchant.eq_ignore_ascii_case(query)
    }) {
        let mut drop = SimulatedDrop::new(board.game, cj.base_type.clone(), "Jewels")
            .with_rarity(Rarity::Rare)
            .with_item_level(u16::from(cj.min_item_level).max(area_level))
            .with_area_level(area_level);
        drop.any_enchantment = true;
        drop.enchantment_passive_num = cj
            .passives
            .unwrap_or_else(|| default_cluster_passives(&cj.base_type));
        drop.enchantment_passive_node = Some(cj.enchant.clone());
        return Some(drop);
    }

    let resolver = ClassResolver::new(board.game, &board.item_classes);
    let base = board
        .base_catalog
        .iter()
        .find(|b| b.name.eq_ignore_ascii_case(query))?;
    let class = base
        .item_class_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| resolver.get(&base.item_class_id))
        .unwrap_or("Body Armours");
    let mut drop = SimulatedDrop::new(board.game, base.name.clone(), class)
        .with_rarity(Rarity::Normal)
        .with_item_level(area_level)
        .with_area_level(area_level)
        .with_dimensions(
            base.inventory_width.unwrap_or(1),
            base.inventory_height.unwrap_or(1),
        );
    drop.drop_level = u16::from(base.drop_level).max(1);
    Some(drop)
}

/// Builds a [`SimulatedDrop`] for `name` by looking it up in `board` across economy
/// items, unique bases/names, chancing bases, crafting bases, cluster jewels, and
/// the RePoE base catalog.
#[must_use]
pub fn drop_from_board_item(
    board: &FilterEconomyBoard,
    name: &str,
    area_level: u16,
) -> Option<SimulatedDrop> {
    let query = name.trim();
    if query.is_empty() {
        return None;
    }

    drop_from_economy_item(board, query, area_level)
        .or_else(|| drop_from_unique_or_chancing(board, query, area_level))
        .or_else(|| drop_from_crafting_or_catalog(board, query, area_level))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Realm;
    use crate::filter::build_filter_document;
    use crate::filter::ir::RuleBlock;
    use crate::filter::themes::palette;
    use crate::filter_economy::{
        BaseItemCatalogEntry, ChancingBaseEntry, ClusterJewelEntry, CraftingBaseEntry,
        FilterEconomyItem, PriceSource, UniqueBaseGroup,
    };
    use crate::filter_profile::{
        CategoryRuleConfig, FilterProfile, FilterStrictness, ManualPin, PinAction, PinTier,
        Poe2CraftingBaseMode,
    };

    fn mk_poe2_currency(name: &str, ex_val: f64, dr: f64) -> FilterEconomyItem {
        FilterEconomyItem {
            name: name.to_owned(),
            category: FilterCategory::Currency,
            item_class: Some("Stackable Currency".to_owned()),
            chaos_value: None,
            exalted_value: Some(ex_val),
            divine_value: Some(ex_val / dr),
            cx_traded_price: Some(ex_val),
            cx_volume_24h: Some(500.0),
            cx_gold_fee: Some(5.0),
            ninja_value: Some(ex_val),
            ninja_listings: Some(500),
            thin: false,
            price_source: PriceSource::CxAndNinja,
            stack_size: Some(20),
        }
    }

    fn test_poe2_board() -> FilterEconomyBoard {
        let dr = 100.0;
        FilterEconomyBoard {
            game: Game::Poe2,
            realm: Realm::Pc,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(dr),
            exalted_rate: Some(1.0),
            chaos_rate: Some(5.0),
            fetched_at: Some(1_700_000_000),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            is_fresh: true,
            stale_reason: None,
            items: vec![
                mk_poe2_currency("Divine Orb", dr, dr),
                mk_poe2_currency("Exalted Orb", 1.0, dr),
                mk_poe2_currency("Orb of Transmutation", 0.05, dr),
            ],
            unique_bases: vec![UniqueBaseGroup {
                base_type: "Stellar Amulet".to_owned(),
                item_class: Some("Amulets".to_owned()),
                unique_names: vec!["Astramentis".to_owned(), "Fixation of Yix".to_owned()],
                min_base_value: Some(5.0),
                max_base_value: Some(15_000.0),
                min_divine_value: Some(0.05),
                max_divine_value: Some(150.0),
                is_ambiguous: true,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            }],
            chancing_bases: vec![ChancingBaseEntry {
                base_type: "Stellar Amulet".to_owned(),
                item_class: Some("Amulets".to_owned()),
                top_unique_name: "Astramentis".to_owned(),
                top_unique_divine: 150.0,
                top_unique_base_value: 15_000.0,
                thin: false,
            }],
            crafting_bases: vec![
                CraftingBaseEntry {
                    base_type: "Heavy Belt".to_owned(),
                    item_class: Some("Belts".to_owned()),
                    min_item_level: 82,
                    influence: None,
                    base_value: None,
                    divine_value: None,
                    listings: None,
                    thin: false,
                    drop_level: Some(68),
                    defense_archetype: None,
                    weapon_archetype: None,
                    is_top_tier: true,
                },
                CraftingBaseEntry {
                    base_type: "Expert Hexer's Robe".to_owned(),
                    item_class: Some("Body Armours".to_owned()),
                    min_item_level: 82,
                    influence: None,
                    base_value: None,
                    divine_value: None,
                    listings: None,
                    thin: false,
                    drop_level: Some(75),
                    defense_archetype: Some("int".to_owned()),
                    weapon_archetype: None,
                    is_top_tier: true,
                },
            ],
            cluster_jewels: Vec::new(),
            item_classes: BTreeMap::new(),
            base_catalog: vec![BaseItemCatalogEntry {
                name: "Expert Hexer's Robe".to_owned(),
                item_class_id: "Body Armour".to_owned(),
                item_class_name: Some("Body Armours".to_owned()),
                drop_level: 75,
                inventory_width: Some(2),
                inventory_height: Some(3),
                defense_archetype: Some("int".to_owned()),
                weapon_archetype: None,
                max_sockets: Some(2),
            }],
        }
    }

    fn test_poe1_board() -> FilterEconomyBoard {
        let dr = 150.0;
        FilterEconomyBoard {
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Settlers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(dr),
            exalted_rate: Some(12.0),
            chaos_rate: Some(1.0),
            fetched_at: Some(1_700_000_000),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            is_fresh: true,
            stale_reason: None,
            items: vec![
                FilterEconomyItem {
                    name: "Orb of Transmutation".to_owned(),
                    category: FilterCategory::Currency,
                    item_class: Some("Stackable Currency".to_owned()),
                    chaos_value: Some(0.05),
                    exalted_value: None,
                    divine_value: Some(0.05 / dr),
                    cx_traded_price: Some(0.05),
                    cx_volume_24h: Some(100.0),
                    cx_gold_fee: Some(1.0),
                    ninja_value: Some(0.05),
                    ninja_listings: Some(500),
                    thin: false,
                    price_source: PriceSource::CxAndNinja,
                    stack_size: Some(40),
                },
                FilterEconomyItem {
                    name: "Horned Scarab of Bloodlines".to_owned(),
                    category: FilterCategory::Scarab,
                    item_class: Some("Map Fragments".to_owned()),
                    chaos_value: Some(45.0),
                    exalted_value: None,
                    divine_value: Some(45.0 / dr),
                    cx_traded_price: Some(45.0),
                    cx_volume_24h: Some(80.0),
                    cx_gold_fee: Some(10.0),
                    ninja_value: Some(45.0),
                    ninja_listings: Some(200),
                    thin: false,
                    price_source: PriceSource::CxAndNinja,
                    stack_size: Some(20),
                },
            ],
            unique_bases: Vec::new(),
            chancing_bases: Vec::new(),
            crafting_bases: Vec::new(),
            cluster_jewels: vec![ClusterJewelEntry {
                base_type: "Large Cluster Jewel".to_owned(),
                enchant: "Added Small Passive Skills grant: 12% increased Bow Damage".to_owned(),
                passives: Some(8),
                min_item_level: 84,
                chaos_value: 200.0,
                divine_value: Some(200.0 / dr),
                listings: Some(30),
                thin: false,
            }],
            item_classes: BTreeMap::new(),
            base_catalog: Vec::new(),
        }
    }

    #[test]
    fn continue_block_accumulates_and_later_show_overrides_styles() {
        let mut doc = FilterDocument::new(Game::Poe1);
        doc.push(RuleBlock {
            comment: Some("Base highlight".to_owned()),
            action: Action::Continue,
            conditions: vec![Condition::class_exact(["Stackable Currency"])],
            actions: vec![
                StyleAction::SetFontSize(40),
                StyleAction::SetTextColor(Rgba::new(255, 255, 255, 255)),
                StyleAction::PlayEffect {
                    color: BeamColor::Cyan,
                    temp: true,
                },
            ],
        });
        doc.push(
            RuleBlock::show("Final currency rule")
                .with_condition(Condition::base_type_exact(["Divine Orb"]))
                .with_styles([
                    StyleAction::SetFontSize(45),
                    StyleAction::SetBorderColor(Rgba::new(212, 146, 11, 255)),
                ]),
        );

        let drop = SimulatedDrop::new(Game::Poe1, "Divine Orb", "Stackable Currency");
        let eval = evaluate_drop(&doc, &drop);

        assert!(eval.is_shown());
        assert_eq!(eval.matched_block_index, Some(1));
        assert_eq!(eval.continued_block_indices, vec![0]);
        assert_eq!(eval.style.font_size, 45);
        assert_eq!(eval.style.text_color, Rgba::new(255, 255, 255, 255));
        assert_eq!(eval.style.border_color, Some(Rgba::new(212, 146, 11, 255)));
        assert_eq!(eval.style.beam, Some((BeamColor::Cyan, true)));
    }

    #[test]
    fn unmatched_drop_falls_through_to_default_shown() {
        let doc = FilterDocument::new(Game::Poe1);
        let drop = SimulatedDrop::new(Game::Poe1, "Divine Orb", "Stackable Currency");
        let eval = evaluate_drop(&doc, &drop);

        assert!(eval.is_shown());
        assert_eq!(eval.matched_block_index, None);
        assert_eq!(eval.matched_comment, None);
        assert_eq!(eval.style.font_size, 32);
    }

    #[test]
    fn manual_pins_override_economy_and_immutable_floors() {
        let board = test_poe2_board();
        let mut profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        profile.pins.push(ManualPin {
            item_name: "Divine Orb".to_owned(),
            action: PinAction::AlwaysHide,
        });
        profile.pins.push(ManualPin {
            item_name: "Scroll of Wisdom".to_owned(),
            action: PinAction::AlwaysShow { tier: PinTier::S },
        });

        let doc = build_filter_document(&board, &profile).expect("compile poe2");

        let divine = SimulatedDrop::new(Game::Poe2, "Divine Orb", "Stackable Currency");
        let divine_eval = evaluate_drop(&doc, &divine);
        assert!(!divine_eval.is_shown());
        assert!(
            divine_eval
                .matched_comment
                .as_deref()
                .unwrap_or_default()
                .contains("Always Hide")
        );

        let scroll = SimulatedDrop::new(Game::Poe2, "Scroll of Wisdom", "Stackable Currency");
        let scroll_eval = evaluate_drop(&doc, &scroll);
        assert!(scroll_eval.is_shown());
        assert_eq!(scroll_eval.style.font_size, 45);
        assert!(
            scroll_eval
                .matched_comment
                .as_deref()
                .unwrap_or_default()
                .contains("Always Show (S)")
        );
    }

    #[test]
    fn quiet_rarity_blocks_tint_magic_and_normal_differently() {
        let board = test_poe2_board();
        let profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let doc = build_filter_document(&board, &profile).expect("compile poe2");
        let pal = palette(profile.theme);

        let magic_ring = SimulatedDrop::new(Game::Poe2, "Sapphire Ring", "Rings")
            .with_rarity(Rarity::Magic)
            .with_item_level(81)
            .with_area_level(81);
        let normal_ring = SimulatedDrop::new(Game::Poe2, "Sapphire Ring", "Rings")
            .with_rarity(Rarity::Normal)
            .with_item_level(81)
            .with_area_level(81);

        let magic_eval = evaluate_drop(&doc, &magic_ring);
        let normal_eval = evaluate_drop(&doc, &normal_ring);

        assert!(magic_eval.is_shown());
        assert!(normal_eval.is_shown());
        assert_eq!(magic_eval.style.text_color, pal.quiet_magic_text);
        assert_ne!(magic_eval.style.text_color, normal_eval.style.text_color);
        assert!(
            magic_eval
                .matched_comment
                .as_deref()
                .unwrap_or_default()
                .ends_with("[Magic]")
        );
        assert!(
            normal_eval
                .matched_comment
                .as_deref()
                .unwrap_or_default()
                .ends_with("[Normal]")
        );
    }

    #[test]
    fn poe2_crafting_base_mode_controls_equipment_visibility() {
        let board = test_poe2_board();
        let robe = SimulatedDrop::new(Game::Poe2, "Expert Hexer's Robe", "Body Armours")
            .with_rarity(Rarity::Normal)
            .with_item_level(82)
            .with_area_level(82);

        let mut jewellery_only = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        jewellery_only.poe2.clean_crafting_bases = Poe2CraftingBaseMode::Jewellery82Plus;
        let doc_jewellery = build_filter_document(&board, &jewellery_only).expect("compile");
        assert!(!evaluate_drop(&doc_jewellery, &robe).is_shown());

        let mut top_gear = jewellery_only;
        top_gear.poe2.clean_crafting_bases = Poe2CraftingBaseMode::TopGear82Plus;
        let doc_top_gear = build_filter_document(&board, &top_gear).expect("compile");
        assert!(evaluate_drop(&doc_top_gear, &robe).is_shown());
    }

    #[test]
    fn category_matrix_and_leveling_gate_affect_evaluation() {
        let board = test_poe1_board();
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        profile.leveling.enabled = false;
        profile.categories.insert(
            FilterCategory::Currency,
            CategoryRuleConfig {
                allow_hiding: true,
                c_tier_sound: false,
            },
        );
        let trans = SimulatedDrop::new(Game::Poe1, "Orb of Transmutation", "Stackable Currency")
            .with_area_level(83);

        let doc_hide = build_filter_document(&board, &profile).expect("compile");
        assert!(!evaluate_drop(&doc_hide, &trans).is_shown());

        profile.categories.insert(
            FilterCategory::Currency,
            CategoryRuleConfig {
                allow_hiding: false,
                c_tier_sound: true,
            },
        );
        let doc_show = build_filter_document(&board, &profile).expect("compile");
        let shown_eval = evaluate_drop(&doc_show, &trans);
        assert!(shown_eval.is_shown());
        assert!(shown_eval.style.sound.is_some());

        // Re-enable hiding and leveling: low campaign area stays shown via AreaLevel gate.
        profile.categories.insert(
            FilterCategory::Currency,
            CategoryRuleConfig {
                allow_hiding: true,
                c_tier_sound: false,
            },
        );
        profile.leveling.enabled = true;
        let doc_leveling = build_filter_document(&board, &profile).expect("compile");
        let campaign_trans =
            SimulatedDrop::new(Game::Poe1, "Orb of Transmutation", "Stackable Currency")
                .with_area_level(20);
        assert!(evaluate_drop(&doc_leveling, &campaign_trans).is_shown());
    }

    #[test]
    fn socket_color_group_influence_and_explicit_mod_conditions_match() {
        let mut doc = FilterDocument::new(Game::Poe1);
        doc.push(
            RuleBlock::show("Complex PoE 1 condition block")
                .with_condition(Condition::SocketsColor {
                    op: CompareOp::Gte,
                    pattern: "AA".to_owned(),
                })
                .with_condition(Condition::SocketGroup {
                    exact: false,
                    values: vec!["RGB".to_owned()],
                })
                .with_condition(Condition::HasInfluence {
                    exact: true,
                    values: vec!["Shaper".to_owned(), "Elder".to_owned()],
                })
                .with_condition(Condition::has_explicit_mod_count(
                    CompareOp::Gte,
                    2,
                    ["a", "e", "i", "o", "u"],
                )),
        );

        let mut matching = SimulatedDrop::new(Game::Poe1, "Stygian Vise", "Belts")
            .with_rarity(Rarity::Rare)
            .with_sockets(5);
        matching.socket_colors = "RGBAA".to_owned();
        matching.socket_groups = vec!["RRGB".to_owned()];
        matching.influences = vec!["Shaper".to_owned(), "Elder".to_owned()];
        matching.explicit_mods = vec!["of the Underground".to_owned(), "Merciless".to_owned()];

        let eval = evaluate_drop(&doc, &matching);
        assert_eq!(eval.matched_block_index, Some(0));

        matching.influences.pop();
        assert_eq!(evaluate_drop(&doc, &matching).matched_block_index, None);
    }

    #[test]
    fn poe2_board_item_lookup_builds_drops() {
        let mut poe2 = test_poe2_board();
        poe2.items.push(FilterEconomyItem {
            name: "Uncut Skill Gem".to_owned(),
            category: FilterCategory::Gem,
            item_class: Some("Uncut Skill Gems".to_owned()),
            chaos_value: None,
            exalted_value: Some(2.0),
            divine_value: Some(0.02),
            cx_traded_price: Some(2.0),
            cx_volume_24h: Some(100.0),
            cx_gold_fee: Some(5.0),
            ninja_value: Some(2.0),
            ninja_listings: Some(100),
            thin: false,
            price_source: PriceSource::CxAndNinja,
            stack_size: Some(1),
        });
        poe2.items.push(FilterEconomyItem {
            name: "Waystone (Tier 15)".to_owned(),
            category: FilterCategory::Map,
            item_class: Some("Waystones".to_owned()),
            chaos_value: None,
            exalted_value: Some(3.0),
            divine_value: Some(0.03),
            cx_traded_price: Some(3.0),
            cx_volume_24h: Some(100.0),
            cx_gold_fee: Some(5.0),
            ninja_value: Some(3.0),
            ninja_listings: Some(100),
            thin: false,
            price_source: PriceSource::CxAndNinja,
            stack_size: Some(1),
        });
        poe2.chancing_bases.push(ChancingBaseEntry {
            base_type: "Sapphire Ring".to_owned(),
            item_class: Some("Rings".to_owned()),
            top_unique_name: "Dream Fragments".to_owned(),
            top_unique_divine: 20.0,
            top_unique_base_value: 2000.0,
            thin: false,
        });
        poe2.base_catalog.push(BaseItemCatalogEntry {
            name: "Siphoning Wand".to_owned(),
            item_class_id: "Wand".to_owned(),
            item_class_name: Some("Wands".to_owned()),
            drop_level: 72,
            inventory_width: Some(1),
            inventory_height: Some(3),
            defense_archetype: None,
            weapon_archetype: Some("wand".to_owned()),
            max_sockets: Some(1),
        });

        let divine = drop_from_board_item(&poe2, "Divine Orb", 82).expect("currency");
        assert_eq!(divine.class, "Stackable Currency");
        assert_eq!(divine.rarity, Rarity::Normal);

        let uncut = drop_from_board_item(&poe2, "Uncut Skill Gem", 81).expect("uncut gem");
        assert_eq!(uncut.gem_level, 19);

        let ws = drop_from_board_item(&poe2, "Waystone (Tier 15)", 80).expect("waystone");
        assert_eq!(ws.waystone_tier, 15);

        let astra = drop_from_board_item(&poe2, "Astramentis", 82).expect("unique by name");
        assert_eq!(astra.base_type, "Stellar Amulet");
        assert_eq!(astra.rarity, Rarity::Unique);
        assert!(astra.display_name().contains("Astramentis"));

        let chance = drop_from_board_item(&poe2, "Sapphire Ring", 80).expect("chancing base");
        assert_eq!(chance.class, "Rings");
        assert_eq!(chance.rarity, Rarity::Normal);

        // Crafting base enriched with base_catalog footprint and drop_level.
        let robe = drop_from_board_item(&poe2, "Expert Hexer's Robe", 80).expect("crafting base");
        assert_eq!(robe.item_level, 82);
        assert_eq!(robe.class, "Body Armours");
        assert_eq!((robe.width, robe.height, robe.drop_level), (2, 3, 75));

        // Base-catalog-only lookup.
        let wand = drop_from_board_item(&poe2, "Siphoning Wand", 80).expect("catalog base");
        assert_eq!(wand.class, "Wands");
        assert_eq!((wand.width, wand.height, wand.drop_level), (1, 3, 72));
    }

    #[test]
    fn poe1_board_item_lookup_builds_influenced_synth_and_cluster_drops() {
        let mut poe1 = test_poe1_board();
        poe1.crafting_bases.push(CraftingBaseEntry {
            base_type: "Necrotic Armour".to_owned(),
            item_class: Some("Body Armours".to_owned()),
            min_item_level: 86,
            influence: Some("Shaper/Elder".to_owned()),
            base_value: Some(150.0),
            divine_value: Some(1.0),
            listings: Some(25),
            thin: false,
            drop_level: Some(84),
            defense_archetype: Some("dex_int".to_owned()),
            weapon_archetype: None,
            is_top_tier: true,
        });
        poe1.crafting_bases.push(CraftingBaseEntry {
            base_type: "Opal Ring".to_owned(),
            item_class: Some("Rings".to_owned()),
            min_item_level: 84,
            influence: Some("Synthesised".to_owned()),
            base_value: Some(300.0),
            divine_value: Some(2.0),
            listings: Some(15),
            thin: false,
            drop_level: Some(80),
            defense_archetype: None,
            weapon_archetype: None,
            is_top_tier: true,
        });
        poe1.cluster_jewels.push(ClusterJewelEntry {
            base_type: "Small Cluster Jewel".to_owned(),
            enchant: "Added Small Passive Skills grant: +15% to Fire Resistance".to_owned(),
            passives: None,
            min_item_level: 75,
            chaos_value: 20.0,
            divine_value: Some(0.13),
            listings: Some(20),
            thin: false,
        });

        let dual = drop_from_board_item(&poe1, "Necrotic Armour", 83).expect("dual influence");
        assert_eq!(dual.influences, vec!["Shaper", "Elder"]);
        assert!(!dual.synthesised);
        assert_eq!(dual.item_level, 86);

        let synth = drop_from_board_item(&poe1, "Opal Ring", 83).expect("synth base");
        assert!(synth.synthesised);
        assert_eq!(synth.influences, Vec::<String>::new());

        let cluster = drop_from_board_item(&poe1, "Large Cluster Jewel", 83).expect("cluster");
        assert_eq!(cluster.class, "Jewels");
        assert!(cluster.any_enchantment);
        assert_eq!(cluster.enchantment_passive_num, 8);
        assert_eq!(cluster.item_level, 84);

        let small_cluster =
            drop_from_board_item(&poe1, "Small Cluster Jewel", 83).expect("small cluster");
        assert_eq!(small_cluster.enchantment_passive_num, 3);
        assert!(small_cluster.any_enchantment);
    }

    #[test]
    fn condition_edge_cases_cover_operators_continue_and_blank_entries() {
        // SocketsColor operators require listed colors on every comparison.
        let mut s_doc = FilterDocument::new(Game::Poe1);
        s_doc.push(
            RuleBlock::show("Lte RGB").with_condition(Condition::SocketsColor {
                op: CompareOp::Lte,
                pattern: "RGB".to_owned(),
            }),
        );
        let empty_drop = SimulatedDrop::new(Game::Poe1, "Simple Robe", "Body Armours");
        assert_eq!(evaluate_drop(&s_doc, &empty_drop).matched_block_index, None);

        let mut rgb3 =
            SimulatedDrop::new(Game::Poe1, "Simple Robe", "Body Armours").with_sockets(3);
        rgb3.socket_colors = "RGB".to_owned();
        assert_eq!(evaluate_drop(&s_doc, &rgb3).matched_block_index, Some(0));

        let mut rgb4 =
            SimulatedDrop::new(Game::Poe1, "Simple Robe", "Body Armours").with_sockets(4);
        rgb4.socket_colors = "RGBR".to_owned();
        assert_eq!(evaluate_drop(&s_doc, &rgb4).matched_block_index, None);

        // Blank entries in value lists never act as wildcards.
        let mut blank_doc = FilterDocument::new(Game::Poe1);
        blank_doc.push(RuleBlock {
            comment: Some("Mixed blank".to_owned()),
            action: Action::Show,
            conditions: vec![
                Condition::BaseType {
                    exact: false,
                    values: vec!["Divine".to_owned(), String::new()],
                },
                Condition::SocketGroup {
                    exact: false,
                    values: vec![String::new()],
                },
            ],
            actions: Vec::new(),
        });
        assert_eq!(evaluate_drop(&blank_doc, &rgb3).matched_block_index, None);

        // Exact SocketGroup, HasInfluence None/OR, Rarity ordering, and single-mod dedupe.
        let mut exact_doc = FilterDocument::new(Game::Poe1);
        exact_doc.push(
            RuleBlock::show("Exact group + no influence")
                .with_condition(Condition::SocketGroup {
                    exact: true,
                    values: vec!["RGB".to_owned()],
                })
                .with_condition(Condition::HasInfluence {
                    exact: false,
                    values: vec!["None".to_owned()],
                })
                .with_condition(Condition::Rarity(CompareOp::Lt, Rarity::Unique))
                .with_condition(Condition::has_explicit_mod_count(
                    CompareOp::Gte,
                    2,
                    ["a", "e", "i", "o", "u"],
                )),
        );
        let mut one_mod =
            SimulatedDrop::new(Game::Poe1, "Iron Gauntlets", "Gloves").with_rarity(Rarity::Rare);
        one_mod.socket_groups = vec!["RGB".to_owned()];
        one_mod.explicit_mods = vec!["Merciless".to_owned()];
        assert_eq!(
            evaluate_drop(&exact_doc, &one_mod).matched_block_index,
            None
        );

        one_mod.explicit_mods.push("Flaring".to_owned());
        assert_eq!(
            evaluate_drop(&exact_doc, &one_mod).matched_block_index,
            Some(0)
        );

        // Continue followed by Hide preserves accumulated styles while hiding.
        let mut cont_hide = FilterDocument::new(Game::Poe1);
        cont_hide.push(RuleBlock {
            comment: Some("Tint".to_owned()),
            action: Action::Continue,
            conditions: vec![Condition::class_exact(["Belts"])],
            actions: vec![StyleAction::SetFontSize(40)],
        });
        cont_hide
            .push(RuleBlock::hide("Hide belt").with_condition(Condition::class_exact(["Belts"])));
        let belt = SimulatedDrop::new(Game::Poe1, "Leather Belt", "Belts");
        let eval = evaluate_drop(&cont_hide, &belt);
        assert!(!eval.is_shown());
        assert_eq!(eval.continued_block_indices, vec![0]);
        assert_eq!(eval.style.font_size, 40);
    }

    #[test]
    fn known_filter_classes_falls_back_when_empty_or_blank() {
        let empty = BTreeMap::new();
        let poe2_fallback = known_filter_classes(Game::Poe2, &empty);
        assert!(poe2_fallback.iter().any(|c| c == "Waystones"));
        assert!(poe2_fallback.iter().any(|c| c == "Stackable Currency"));

        let mut blank_only = BTreeMap::new();
        blank_only.insert("Map".to_owned(), "   ".to_owned());
        assert_eq!(known_filter_classes(Game::Poe2, &blank_only), poe2_fallback);

        let mut live = BTreeMap::new();
        live.insert("Map".to_owned(), "Waystones".to_owned());
        live.insert("Other".to_owned(), "Waystones".to_owned());
        assert_eq!(
            known_filter_classes(Game::Poe2, &live),
            vec!["Waystones".to_owned()]
        );
    }

    #[test]
    fn curated_sample_drops_evaluate_against_compiled_filters() {
        let poe1_board = test_poe1_board();
        let poe1_doc = build_filter_document(
            &poe1_board,
            &FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard),
        )
        .expect("poe1 compile");
        let poe1_samples = sample_drops(Game::Poe1, 83);
        assert!(poe1_samples.len() >= 10);
        for drop in &poe1_samples {
            let eval = evaluate_drop(&poe1_doc, drop);
            assert!(
                eval.matched_block_index.is_some(),
                "poe1 sample drop {} should match a compiled rule",
                drop.display_name()
            );
        }
        assert!(evaluate_drop(&poe1_doc, &poe1_samples[0]).is_shown());

        let poe2_board = test_poe2_board();
        let poe2_doc = build_filter_document(
            &poe2_board,
            &FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard),
        )
        .expect("poe2 compile");
        let poe2_samples = sample_drops(Game::Poe2, 82);
        assert!(poe2_samples.len() >= 10);
        for drop in &poe2_samples {
            let eval = evaluate_drop(&poe2_doc, drop);
            assert!(
                eval.matched_block_index.is_some(),
                "poe2 sample drop {} should match a compiled rule",
                drop.display_name()
            );
        }
        assert!(evaluate_drop(&poe2_doc, &poe2_samples[0]).is_shown());
    }
}

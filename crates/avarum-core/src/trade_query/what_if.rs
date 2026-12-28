//! What-If crafting simulation presets, PoE 2 Iron Rune & Artificer stat
//! projections, and upgrade material cost estimation.

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item_parser::{
    ItemFlag, ItemRarity, ModKind, ParsedItem, count_rare_affix_slots, rare_affix_cap,
};
use crate::price_check::{PriceIndexResponse, named_lookup_key, normalize_lookup_name};

use super::pseudo::{
    contributes_to_pseudo_life, contributes_to_pure_ele_res, is_excluded_from_pseudos,
    is_non_local_scope_phrase,
};
use super::smart_filters::{
    is_locked_tablet_uses, normalize_q20_u32, normalize_weapon_dps_q20, scaled_min,
};
use super::{ActiveFilters, ModFilter, TradeRarityFilter};

/// Tier of PoE 2 Iron Rune socketed by [`WhatIfPreset::Poe2ArtificerIronRunes`].
///
/// Verified from `SoulCoreStats.csv`:
/// - `Iron`: `+16%` local Weapon Physical Damage / local Armour Defences
/// - `Greater` (default): `+18%` local Weapon Physical Damage / local Armour Defences
/// - `Perfect`: `+20%` local Weapon Physical Damage / local Armour Defences
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IronRuneTier {
    /// Normal `Iron Rune` (`+16%`).
    Iron,
    /// `Greater Iron Rune` (`+18%`, default).
    #[default]
    Greater,
    /// `Perfect Iron Rune` (`+20%`).
    Perfect,
}

impl IronRuneTier {
    /// All Iron Rune tiers in ascending order.
    pub const ALL: [Self; 3] = [Self::Iron, Self::Greater, Self::Perfect];

    /// Local `%` bonus granted per socketed Iron Rune (`16`, `18`, or `20`).
    pub const fn bonus_pct(self) -> u8 {
        match self {
            Self::Iron => 16,
            Self::Greater => 18,
            Self::Perfect => 20,
        }
    }

    /// Canonical PoE 2 item name used for `PriceIndex` lookup.
    pub const fn item_name(self) -> &'static str {
        match self {
            Self::Iron => "Iron Rune",
            Self::Greater => "Greater Iron Rune",
            Self::Perfect => "Perfect Iron Rune",
        }
    }

    /// Compact selector label for the Workbench toolbar.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Iron => "Iron 16%",
            Self::Greater => "Greater 18%",
            Self::Perfect => "Perfect 20%",
        }
    }

    /// Ultra-compact selector label for narrow overlay widths.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Iron => "16%",
            Self::Greater => "18%",
            Self::Perfect => "20%",
        }
    }
}

/// One-click What-If scenario presets available in the Workbench Mod Lab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhatIfPreset {
    /// Add a hypothetical `+65` Maximum Life bench craft to the search.
    BenchCraftLife,
    /// Add a hypothetical `+35%` Elemental Resistance bench craft to the search.
    BenchCraftEleRes,
    /// Raise enabled mod mins to 90% of their tier max (or 98% of rolled value).
    DivineRoll90,
    /// Require 6 linked sockets (`min_links = Some(6)`).
    SixLink,
    /// Require uncorrupted (`corrupted = Some(false)`).
    Uncorrupted,
    /// Check identified trade listings (`identified = Some(true)`) for an unidentified unique.
    Identified,
    /// PoE 2: upgrade an eligible Armour or Martial Weapon to 20% quality.
    Poe2MaxQuality20,
    /// PoE 2: Artificer-socket an eligible Armour or Martial Weapon and fill with Iron Runes.
    Poe2ArtificerIronRunes,
}

impl WhatIfPreset {
    /// Short button label for the Workbench toolbar.
    pub const fn label(self) -> &'static str {
        match self {
            Self::BenchCraftLife => "+65 Life Craft",
            Self::BenchCraftEleRes => "+35% Res Craft",
            Self::DivineRoll90 => "Divine 90%",
            Self::SixLink => "6-Link",
            Self::Uncorrupted => "Uncorrupted",
            Self::Identified => "Identified",
            Self::Poe2MaxQuality20 => "20% Quality",
            Self::Poe2ArtificerIronRunes => "Artificer + Iron Runes",
        }
    }

    /// Returns `true` for PoE 2 material-upgrade What-If presets that compute
    /// currency upgrade cost and net flip margin.
    pub const fn is_poe2_upgrade(self) -> bool {
        matches!(self, Self::Poe2MaxQuality20 | Self::Poe2ArtificerIronRunes)
    }
}

/// Returns `true` when `item_class` is a PoE 2 Armour slot eligible for
/// `Armourer's Scrap`, `Artificer's Orb`, and `Iron Rune` local defence scaling.
pub fn is_poe2_armour_slot(item_class: &str) -> bool {
    matches!(
        item_class.trim(),
        "Body Armours"
            | "Helmets"
            | "Gloves"
            | "Boots"
            | "Shields"
            | "Tower Shields"
            | "Crest Shields"
            | "Targes"
            | "Bucklers"
    )
}

/// Returns `true` when `item_class` is a PoE 2 Martial Weapon slot eligible for
/// `Blacksmith's Whetstone`, `Artificer's Orb`, and `Iron Rune` local physical
/// damage scaling.
pub fn is_poe2_martial_weapon_slot(item_class: &str) -> bool {
    matches!(
        item_class.trim(),
        "Two Hand Swords"
            | "Two Hand Axes"
            | "Two Hand Maces"
            | "Quarterstaves"
            | "Bows"
            | "Crossbows"
            | "Talismans"
            | "One Hand Swords"
            | "Thrusting One Hand Swords"
            | "One Hand Axes"
            | "One Hand Maces"
            | "Daggers"
            | "Claws"
            | "Flails"
            | "Spears"
    )
}

/// Returns the maximum Artificer's Orb rune socket count for a PoE 2 `item_class`,
/// or `None` for ineligible classes (Wands, Staves, Sceptres, Foci, Rings,
/// Amulets, Belts, Quivers, Charms, Jewels, Tablets, Waystones).
pub fn poe2_artificer_max_sockets(item_class: &str) -> Option<u8> {
    match item_class.trim() {
        "Body Armours" | "Two Hand Swords" | "Two Hand Axes" | "Two Hand Maces"
        | "Quarterstaves" | "Bows" | "Crossbows" | "Talismans" => Some(2),
        "Helmets"
        | "Gloves"
        | "Boots"
        | "Shields"
        | "Tower Shields"
        | "Crest Shields"
        | "Targes"
        | "Bucklers"
        | "One Hand Swords"
        | "Thrusting One Hand Swords"
        | "One Hand Axes"
        | "One Hand Maces"
        | "Daggers"
        | "Claws"
        | "Flails"
        | "Spears" => Some(1),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct LocalPctSplit {
    non_rune_pct: f64,
    rune_pct: f64,
}

impl LocalPctSplit {
    fn total(self) -> f64 {
        self.non_rune_pct + self.rune_pct
    }
}

fn poe2_weapon_local_phys_pct(item: &ParsedItem) -> LocalPctSplit {
    let mut split = LocalPctSplit::default();
    for m in &item.mods {
        let lower = m.text.to_ascii_lowercase();
        if is_excluded_from_pseudos(&lower)
            || is_non_local_scope_phrase(&lower)
            || lower.contains("spell")
            || !lower.contains("% increased physical damage")
        {
            continue;
        }
        let Some(val) = m
            .values
            .first()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
        else {
            continue;
        };
        if m.kind == ModKind::Rune {
            split.rune_pct += val;
        } else {
            split.non_rune_pct += val;
        }
    }
    split
}

#[derive(Debug, Clone, Copy, Default)]
struct ArmourLocalPctSplits {
    armour: LocalPctSplit,
    evasion: LocalPctSplit,
    energy_shield: LocalPctSplit,
}

fn poe2_armour_local_defence_pcts(item: &ParsedItem) -> ArmourLocalPctSplits {
    let mut out = ArmourLocalPctSplits::default();
    for m in &item.mods {
        let lower = m.text.to_ascii_lowercase();
        if is_excluded_from_pseudos(&lower)
            || is_non_local_scope_phrase(&lower)
            || !lower.contains("% increased ")
            || lower.contains("recharge")
            || lower.contains("regeneration")
            || lower.contains("leech")
            || lower.contains("delay")
            || lower.contains("penetrat")
            || lower.contains("break")
        {
            continue;
        }
        let Some(val) = m
            .values
            .first()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
        else {
            continue;
        };
        let is_global_es = lower.contains("maximum energy shield");
        let add_to = |slot: &mut LocalPctSplit| {
            if m.kind == ModKind::Rune {
                slot.rune_pct += val;
            } else {
                slot.non_rune_pct += val;
            }
        };
        if lower.contains("armour") {
            add_to(&mut out.armour);
        }
        if lower.contains("evasion") {
            add_to(&mut out.evasion);
        }
        if lower.contains("energy shield") && !is_global_es {
            add_to(&mut out.energy_shield);
        }
    }
    out
}

fn poe2_existing_iron_rune_pct(item: &ParsedItem) -> f64 {
    if is_poe2_martial_weapon_slot(&item.item_class) {
        poe2_weapon_local_phys_pct(item).rune_pct
    } else if is_poe2_armour_slot(&item.item_class) {
        let splits = poe2_armour_local_defence_pcts(item);
        let def = item.defences.as_ref();
        let mut best = 0.0_f64;
        if def.and_then(|d| d.armour).is_some_and(|v| v > 0) {
            best = best.max(splits.armour.rune_pct);
        }
        if def.and_then(|d| d.evasion).is_some_and(|v| v > 0) {
            best = best.max(splits.evasion.rune_pct);
        }
        if def.and_then(|d| d.energy_shield).is_some_and(|v| v > 0) {
            best = best.max(splits.energy_shield.rune_pct);
        }
        best
    } else {
        0.0
    }
}

fn has_poe2_scalable_stats(item: &ParsedItem) -> bool {
    if is_poe2_armour_slot(&item.item_class) {
        item.defences.as_ref().is_some_and(|d| {
            d.armour.is_some_and(|v| v > 0)
                || d.evasion.is_some_and(|v| v > 0)
                || d.energy_shield.is_some_and(|v| v > 0)
        })
    } else {
        is_poe2_martial_weapon_slot(&item.item_class)
            && item
                .weapon
                .as_ref()
                .is_some_and(|w| w.phys_dps.is_finite() && w.phys_dps > 0.0)
    }
}

fn can_modify_poe2_equipment(item: &ParsedItem) -> bool {
    matches!(
        item.rarity,
        ItemRarity::Normal | ItemRarity::Magic | ItemRarity::Rare | ItemRarity::Unique
    ) && !item.has_flag(ItemFlag::Corrupted)
        && !item.has_flag(ItemFlag::Mirrored)
        && !item.has_flag(ItemFlag::Unidentified)
        && !item.has_flag(ItemFlag::Sanctified)
        && has_poe2_scalable_stats(item)
}

/// Extracts individual Iron Rune `(rune)` percentage rolls when PoE 2 lists
/// socketed runes on separate lines.
fn poe2_iron_rune_line_pcts(item: &ParsedItem) -> Vec<f64> {
    let is_weapon = is_poe2_martial_weapon_slot(&item.item_class);
    let is_armour = is_poe2_armour_slot(&item.item_class);
    if !is_weapon && !is_armour {
        return Vec::new();
    }
    let mut vals = Vec::new();
    for m in &item.mods {
        if m.kind != ModKind::Rune {
            continue;
        }
        let lower = m.text.to_ascii_lowercase();
        if is_excluded_from_pseudos(&lower)
            || is_non_local_scope_phrase(&lower)
            || !lower.contains("% increased ")
        {
            continue;
        }
        let matches_slot = if is_weapon {
            lower.contains("physical damage")
        } else {
            !lower.contains("recharge")
                && !lower.contains("regeneration")
                && !lower.contains("leech")
                && !lower.contains("delay")
                && !lower.contains("penetrat")
                && !lower.contains("break")
                && (lower.contains("armour")
                    || lower.contains("evasion")
                    || (lower.contains("energy shield")
                        && !lower.contains("maximum energy shield")))
        };
        if !matches_slot {
            continue;
        }
        if let Some(val) = m
            .values
            .first()
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
        {
            vals.push(val);
        }
    }
    vals
}

/// Counts how many existing sockets already hold an Iron Rune at or above `rune_tier`.
fn count_satisfied_iron_rune_sockets(
    item: &ParsedItem,
    cur_sockets: u8,
    target_sockets: u8,
    existing_rune_pct: f64,
    rune_tier: IronRuneTier,
) -> u8 {
    if cur_sockets == 0 || existing_rune_pct <= 0.5 {
        return 0;
    }
    let bonus = f64::from(rune_tier.bonus_pct());
    let individual = poe2_iron_rune_line_pcts(item);
    let satisfied = if individual.len() >= 2 {
        #[allow(clippy::cast_possible_truncation)]
        {
            individual
                .iter()
                .filter(|&&v| v + 0.5 >= bonus)
                .count()
                .min(usize::from(u8::MAX)) as u8
        }
    } else if cur_sockets == 1 || existing_rune_pct <= 20.5 {
        u8::from(existing_rune_pct + 0.5 >= bonus)
    } else {
        let capped_cur = cur_sockets.min(target_sockets);
        // Bound the assumed count of socketed Iron Runes by the 14% Lesser floor
        // so 2x combined Iron Runes inside a 3-socket Exceptional item (e.g. 36%
        // or 40%) are not misattributed across all 3 sockets.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max_iron_runes = ((existing_rune_pct + 0.5) / 14.0).floor().max(1.0) as u8;
        let active_runes = capped_cur.min(max_iron_runes);
        if existing_rune_pct + 0.5 >= f64::from(active_runes) * bonus {
            active_runes
        } else {
            // Multiple Iron Runes in a single combined `(rune)` line with sum
            // below `active_runes * bonus`: find the highest count guaranteed to
            // meet `rune_tier` even if every other socket holds `bonus - 2`.
            let prev_max = bonus - 2.0;
            let max_perfect = f64::from(IronRuneTier::Perfect.bonus_pct());
            let mut guaranteed = 0u8;
            for m in (1..active_runes).rev() {
                let max_with_fewer =
                    f64::from(m - 1) * max_perfect + f64::from(active_runes - (m - 1)) * prev_max;
                if existing_rune_pct + 0.5 >= max_with_fewer + 2.0 {
                    guaranteed = m;
                    break;
                }
            }
            guaranteed
        }
    };
    satisfied.min(cur_sockets).min(target_sockets)
}

/// Returns `true` when applying `Artificer's Orb` + `rune_tier` actually adds
/// sockets or upgrades at least one Iron Rune slot on `item`.
pub fn poe2_iron_rune_tier_upgrades_item(item: &ParsedItem, rune_tier: IronRuneTier) -> bool {
    if !can_modify_poe2_equipment(item) {
        return false;
    }
    let Some(max_sockets) = poe2_artificer_max_sockets(&item.item_class) else {
        return false;
    };
    let cur_sockets = item.sockets.as_ref().map_or(0, |s| s.rune_sockets);
    let target_sockets = max_sockets.max(cur_sockets);
    let missing_artificers = max_sockets.saturating_sub(cur_sockets);
    let existing_pct = poe2_existing_iron_rune_pct(item);
    let satisfied = count_satisfied_iron_rune_sockets(
        item,
        cur_sockets,
        target_sockets,
        existing_pct,
        rune_tier,
    );
    let needed_runes = target_sockets.saturating_sub(satisfied);
    missing_artificers > 0 || needed_runes > 0
}

/// Picks the active [`IronRuneTier`] for `item` when entering
/// [`WhatIfPreset::Poe2ArtificerIronRunes`], preserving `preferred` when it
/// performs an upgrade and otherwise promoting to the next tier that does
/// (e.g. `Greater` -> `Perfect` on an item already holding `Greater Iron Rune`s).
pub fn default_poe2_iron_rune_tier(item: &ParsedItem, preferred: IronRuneTier) -> IronRuneTier {
    if poe2_iron_rune_tier_upgrades_item(item, preferred) {
        return preferred;
    }
    if poe2_iron_rune_tier_upgrades_item(item, IronRuneTier::Greater) {
        return IronRuneTier::Greater;
    }
    IronRuneTier::ALL
        .into_iter()
        .find(|&t| poe2_iron_rune_tier_upgrades_item(item, t))
        .unwrap_or(preferred)
}

/// Returns the ordered list of [`WhatIfPreset`] options that are actually valid
/// for `item` in `game` (capped to at most four concise options so the toolbar
/// never offers impossible crafts such as bench crafting a Unique or 6-linking
/// a ring/belt).
pub fn eligible_what_if_presets(item: &ParsedItem, game: Game) -> Vec<WhatIfPreset> {
    if item.is_commodity() || item.rarity == ItemRarity::Gem {
        return Vec::new();
    }

    let mut out = Vec::new();
    let is_corrupted = item.has_flag(ItemFlag::Corrupted);
    let is_mirrored = item.has_flag(ItemFlag::Mirrored);
    let is_unidentified = item.has_flag(ItemFlag::Unidentified);
    let is_sanctified = item.has_flag(ItemFlag::Sanctified);
    let can_bench_craft = game == Game::Poe1
        && matches!(
            item.rarity,
            ItemRarity::Normal | ItemRarity::Magic | ItemRarity::Rare
        )
        && !is_corrupted
        && !is_mirrored
        && !is_unidentified
        && !is_sanctified
        && is_bench_craftable_slot(&item.item_class);

    if can_bench_craft {
        let (has_prefix_room, has_suffix_room) = if item.rarity == ItemRarity::Rare
            && item.has_advanced_mods
            && let Some(cap) = rare_affix_cap(item)
            && let Some((prefixes, suffixes, _)) = count_rare_affix_slots(item)
        {
            let has_crafted_prefix = item.mods.iter().any(|m| {
                m.kind == ModKind::Crafted
                    && m.tier
                        .as_ref()
                        .and_then(|t| t.slot)
                        .is_some_and(|s| s == crate::item_parser::AffixSlot::Prefix)
            });
            let has_crafted_suffix = item.mods.iter().any(|m| {
                m.kind == ModKind::Crafted
                    && m.tier
                        .as_ref()
                        .and_then(|t| t.slot)
                        .is_some_and(|s| s == crate::item_parser::AffixSlot::Suffix)
            });
            (
                prefixes < cap || has_crafted_prefix,
                suffixes < cap || has_crafted_suffix,
            )
        } else {
            (true, true)
        };
        let has_native_flat_life = item.mods.iter().any(|m| {
            matches!(
                m.kind,
                ModKind::Explicit | ModKind::Fractured | ModKind::Desecrated
            ) && contributes_to_pseudo_life(&m.text.to_ascii_lowercase())
        });
        if has_prefix_room && !has_native_flat_life {
            out.push(WhatIfPreset::BenchCraftLife);
        }
        if has_suffix_room {
            out.push(WhatIfPreset::BenchCraftEleRes);
        }
    }

    if game == Game::Poe2 && can_modify_poe2_equipment(item) {
        if item.quality.unwrap_or(0) < 20 {
            out.push(WhatIfPreset::Poe2MaxQuality20);
        }
        if let Some(max_sockets) = poe2_artificer_max_sockets(&item.item_class) {
            let cur_sockets = item.sockets.as_ref().map_or(0, |s| s.rune_sockets);
            let target_sockets = max_sockets.max(cur_sockets);
            let existing_pct = poe2_existing_iron_rune_pct(item);
            let max_possible_pct =
                f64::from(target_sockets) * f64::from(IronRuneTier::Perfect.bonus_pct());
            if cur_sockets < max_sockets || existing_pct + 0.5 < max_possible_pct {
                out.push(WhatIfPreset::Poe2ArtificerIronRunes);
            }
        }
    }

    if matches!(
        item.rarity,
        ItemRarity::Magic | ItemRarity::Rare | ItemRarity::Unique
    ) && !item.mods.is_empty()
        && !is_corrupted
        && !is_mirrored
        && !is_unidentified
        && !is_sanctified
    {
        out.push(WhatIfPreset::DivineRoll90);
    }

    if game == Game::Poe1
        && !is_mirrored
        && is_six_link_slot(&item.item_class)
        && item.max_links() < 6
    {
        out.push(WhatIfPreset::SixLink);
    }

    if is_unidentified && item.rarity == ItemRarity::Unique {
        out.push(WhatIfPreset::Identified);
    }

    if is_corrupted {
        out.push(WhatIfPreset::Uncorrupted);
    }

    out.truncate(4);
    out
}

fn is_bench_craftable_slot(item_class: &str) -> bool {
    matches!(
        item_class.trim(),
        "Helmets"
            | "Body Armours"
            | "Gloves"
            | "Boots"
            | "Shields"
            | "Quivers"
            | "Amulets"
            | "Rings"
            | "Belts"
    )
}

fn is_six_link_slot(item_class: &str) -> bool {
    matches!(
        item_class.trim(),
        "Body Armours"
            | "Bows"
            | "Staves"
            | "Warstaves"
            | "Two Hand Swords"
            | "Two Hand Axes"
            | "Two Hand Maces"
    )
}

/// Applies a PoE 1 bench-craft What-If modifier, broadening a `Normal` rarity
/// filter to `NonUnique` (since bench-crafting upgrades a Normal item to Magic)
/// and either incrementing an existing matching pseudo/stat filter or appending
/// a synthetic `"WI"` modifier row.
fn apply_bench_craft_what_if(
    next: &mut ActiveFilters,
    stat_id: &str,
    pseudo_prefix: &str,
    label: &str,
    amount: f64,
    disable_ele_res_constituents: bool,
) {
    if next.rarity == Some(TradeRarityFilter::Normal) {
        next.rarity = Some(TradeRarityFilter::NonUnique);
    }
    if let Some(m) = next.mods.iter_mut().find(|m| {
        m.stat_id.as_deref() == Some(stat_id)
            || (m.is_pseudo
                && m.is_searchable()
                && m.label
                    .strip_prefix(pseudo_prefix)
                    .is_some_and(|rest| rest.starts_with(" (")))
    }) {
        m.enabled = true;
        let tol = match (m.rolled_value, m.min) {
            (Some(rv), Some(lo)) if rv > 0.0 && lo > 0.0 && lo <= rv => (lo / rv).clamp(0.5, 1.0),
            _ => 1.0,
        };
        if let Some(rv) = m.rolled_value.filter(|&v| v > 0.0) {
            let new_rolled = rv + amount;
            m.rolled_value = Some(new_rolled);
            m.min = Some(scaled_min(new_rolled, tol));
        } else {
            m.min = Some(m.min.unwrap_or(0.0) + scaled_min(amount, tol));
        }
        if disable_ele_res_constituents {
            for item_mod in &mut next.mods {
                if !item_mod.is_pseudo
                    && item_mod.kind != ModKind::Fractured
                    && contributes_to_pure_ele_res(&item_mod.label.to_ascii_lowercase())
                {
                    item_mod.enabled = false;
                }
            }
        }
    } else {
        let id = next.mods.len();
        next.mods.push(ModFilter {
            id,
            stat_id: Some(stat_id.to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: label.to_owned(),
            kind: ModKind::Crafted,
            tier_badge: "WI".to_owned(),
            roll_percentile: None,
            roll_range: None,
            rolled_value: Some(amount),
            enabled: true,
            min: Some(amount),
            max: None,
            is_pseudo: true,
            weighted_terms: Vec::new(),
        });
    }
}

/// Applies a [`WhatIfPreset`] non-destructively to `base`, returning a modified
/// [`ActiveFilters`] suitable for side-by-side comparison.
///
/// PoE 1 bench-craft presets (`BenchCraftLife`, `BenchCraftEleRes`) broaden a
/// `Normal` rarity filter to `NonUnique` (since bench-crafting upgrades a Normal
/// item to Magic) and are no-ops on PoE 2 where Trade2 does not expose `pseudo.*`
/// total-life/resistance stat IDs.
pub fn apply_what_if(base: &ActiveFilters, preset: WhatIfPreset, game: Game) -> ActiveFilters {
    let mut next = base.clone();
    match preset {
        WhatIfPreset::BenchCraftLife if game == Game::Poe1 => {
            apply_bench_craft_what_if(
                &mut next,
                "pseudo.pseudo_total_life",
                "Total Life",
                "What-If: +65 maximum Life (crafted)",
                65.0,
                false,
            );
        }
        WhatIfPreset::BenchCraftEleRes if game == Game::Poe1 => {
            apply_bench_craft_what_if(
                &mut next,
                "pseudo.pseudo_total_elemental_resistance",
                "Total Ele Res",
                "What-If: +35% Ele Resistance (crafted)",
                35.0,
                true,
            );
        }
        WhatIfPreset::DivineRoll90 => {
            for m in &mut next.mods {
                let is_empty_affix = m
                    .stat_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("pseudo.pseudo_number_of_empty_"));
                if !m.enabled
                    || matches!(
                        m.kind,
                        ModKind::Enchant | ModKind::Fractured | ModKind::Implicit | ModKind::Rune
                    )
                    || is_empty_affix
                    || is_locked_tablet_uses(m)
                    || (m.min.is_some() && m.min == m.max)
                {
                    continue;
                }
                if m.min.is_none() && m.max.is_some() {
                    if let Some((lo, hi)) = m.roll_range {
                        let (min_v, max_v) = if lo <= hi { (lo, hi) } else { (hi, lo) };
                        if max_v > 0.0 {
                            // Span crosses positive values (e.g. Ventor's Gamble -25..50):
                            // divining 90% rolls toward `max_v`, not more negative.
                            m.min = Some((min_v + (max_v - min_v) * 0.90).floor());
                            m.max = None;
                        } else {
                            m.max = Some((max_v - (max_v - min_v) * 0.90).ceil());
                        }
                    } else if let Some(val) = m.rolled_value.filter(|&v| v < 0.0) {
                        m.max = Some((val * 0.98).ceil());
                    }
                    continue;
                }
                if let Some((lo, hi)) = m.roll_range {
                    let (min_v, max_v) = if lo <= hi { (lo, hi) } else { (hi, lo) };
                    let target = (min_v + (max_v - min_v) * 0.90).floor();
                    let next_min = m.min.map_or(target, |prev| prev.max(target));
                    m.min = Some(next_min);
                    if m.max.is_some_and(|hi_bound| hi_bound < next_min) {
                        m.max = None;
                    }
                } else if let Some(val) = m.rolled_value {
                    let target = scaled_min(val, 0.98);
                    let next_min = m.min.map_or(target, |prev| prev.max(target));
                    m.min = Some(next_min);
                    if m.max.is_some_and(|hi_bound| hi_bound < next_min) {
                        m.max = None;
                    }
                }
            }
        }
        WhatIfPreset::SixLink => {
            next.min_links = Some(6);
        }
        WhatIfPreset::Uncorrupted => {
            next.corrupted = Some(false);
        }
        WhatIfPreset::Identified => {
            next.identified = Some(true);
        }
        WhatIfPreset::BenchCraftLife
        | WhatIfPreset::BenchCraftEleRes
        | WhatIfPreset::Poe2MaxQuality20
        | WhatIfPreset::Poe2ArtificerIronRunes => {}
    }
    next
}

/// Recomputed finished equipment stats after applying a PoE 2 What-If upgrade.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Poe2FinishedStats {
    /// Finished local Armour rating, if present on the item.
    pub armour: Option<u32>,
    /// Finished local Evasion Rating, if present on the item.
    pub evasion: Option<u32>,
    /// Finished local Energy Shield, if present on the item.
    pub energy_shield: Option<u32>,
    /// Finished weapon Physical DPS, if present on the item.
    pub phys_dps: Option<f64>,
    /// Finished weapon Total DPS, if present on the item.
    pub total_dps: Option<f64>,
    /// Target Artificer rune socket count (`1` or `2`), when applying Artificer sockets.
    pub target_sockets: Option<u8>,
}

fn scale_u32_by_local_pct(raw: u32, split: LocalPctSplit, target_rune_pct: f64) -> u32 {
    let new_rune_pct = split.rune_pct.max(target_rune_pct);
    let cur_mult = 100.0 + split.total();
    let new_mult = 100.0 + split.non_rune_pct + new_rune_pct;
    if cur_mult <= 0.0 || new_mult <= cur_mult {
        return raw;
    }
    let scaled = (f64::from(raw) * new_mult / cur_mult).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        (scaled as u32).max(raw)
    }
}

/// Computes finished PoE 2 local defences or weapon DPS after applying
/// [`WhatIfPreset::Poe2MaxQuality20`] or [`WhatIfPreset::Poe2ArtificerIronRunes`].
pub fn compute_poe2_finished_stats(
    item: &ParsedItem,
    preset: WhatIfPreset,
    rune_tier: IronRuneTier,
) -> Option<Poe2FinishedStats> {
    if !can_modify_poe2_equipment(item) {
        return None;
    }
    match preset {
        WhatIfPreset::Poe2MaxQuality20 => {
            let cur_q = item.quality.unwrap_or(0);
            if cur_q >= 20 {
                return None;
            }
            if is_poe2_armour_slot(&item.item_class) {
                let def = item.defences.as_ref()?;
                Some(Poe2FinishedStats {
                    armour: def
                        .armour
                        .filter(|&v| v > 0)
                        .map(|v| normalize_q20_u32(v, cur_q, true).0),
                    evasion: def
                        .evasion
                        .filter(|&v| v > 0)
                        .map(|v| normalize_q20_u32(v, cur_q, true).0),
                    energy_shield: def
                        .energy_shield
                        .filter(|&v| v > 0)
                        .map(|v| normalize_q20_u32(v, cur_q, true).0),
                    phys_dps: None,
                    total_dps: None,
                    target_sockets: None,
                })
            } else if is_poe2_martial_weapon_slot(&item.item_class) {
                let weapon = item.weapon.as_ref()?;
                let norm = normalize_weapon_dps_q20(weapon, cur_q, true);
                Some(Poe2FinishedStats {
                    armour: None,
                    evasion: None,
                    energy_shield: None,
                    phys_dps: Some(norm.phys_dps),
                    total_dps: Some(norm.total_dps),
                    target_sockets: None,
                })
            } else {
                None
            }
        }
        WhatIfPreset::Poe2ArtificerIronRunes => {
            let max_sockets = poe2_artificer_max_sockets(&item.item_class)?;
            let cur_sockets = item.sockets.as_ref().map_or(0, |s| s.rune_sockets);
            let target_sockets = max_sockets.max(cur_sockets);
            let target_rune_pct = f64::from(target_sockets) * f64::from(rune_tier.bonus_pct());
            if is_poe2_armour_slot(&item.item_class) {
                let def = item.defences.as_ref()?;
                let splits = poe2_armour_local_defence_pcts(item);
                Some(Poe2FinishedStats {
                    armour: def
                        .armour
                        .filter(|&v| v > 0)
                        .map(|v| scale_u32_by_local_pct(v, splits.armour, target_rune_pct)),
                    evasion: def
                        .evasion
                        .filter(|&v| v > 0)
                        .map(|v| scale_u32_by_local_pct(v, splits.evasion, target_rune_pct)),
                    energy_shield: def
                        .energy_shield
                        .filter(|&v| v > 0)
                        .map(|v| scale_u32_by_local_pct(v, splits.energy_shield, target_rune_pct)),
                    phys_dps: None,
                    total_dps: None,
                    target_sockets: Some(target_sockets),
                })
            } else if is_poe2_martial_weapon_slot(&item.item_class) {
                let weapon = item.weapon.as_ref()?;
                let split = poe2_weapon_local_phys_pct(item);
                let new_rune_pct = split.rune_pct.max(target_rune_pct);
                let cur_mult = 100.0 + split.total();
                let new_mult = 100.0 + split.non_rune_pct + new_rune_pct;
                let phys_finished = if cur_mult > 0.0 && new_mult > cur_mult {
                    (weapon.phys_dps * new_mult / cur_mult).max(weapon.phys_dps)
                } else {
                    weapon.phys_dps
                };
                let total_finished = phys_finished + weapon.ele_dps + weapon.chaos_dps;
                Some(Poe2FinishedStats {
                    armour: None,
                    evasion: None,
                    energy_shield: None,
                    phys_dps: Some(phys_finished),
                    total_dps: Some(total_finished),
                    target_sockets: Some(target_sockets),
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Applies a [`WhatIfPreset`] non-destructively to `base` with full [`ParsedItem`]
/// context so PoE 2 Quality (`Poe2MaxQuality20`) and Artificer + Iron Runes
/// (`Poe2ArtificerIronRunes`) recompute finished equipment bounds and socket filters.
pub fn apply_what_if_for_item(
    item: &ParsedItem,
    base: &ActiveFilters,
    preset: WhatIfPreset,
    game: Game,
    roll_tolerance_pct: u8,
    rune_tier: IronRuneTier,
) -> ActiveFilters {
    if !preset.is_poe2_upgrade() {
        return apply_what_if(base, preset, game);
    }
    let mut next = base.clone();
    if game != Game::Poe2 {
        return next;
    }
    let Some(finished) = compute_poe2_finished_stats(item, preset, rune_tier) else {
        return next;
    };

    // Tighten to at least 95% of the finished upgraded figure so finished-comp
    // searches strictly clear baseline Q20-normalized smart filters (`85%`).
    // For `Poe2ArtificerIronRunes`, set bounds directly from the finished target
    // rather than clamping up to `base` (which `build_smart_filters` pre-scales
    // to Q20 even on Q0 items where Quality is not being paid for).
    let clamp_to_base = preset == WhatIfPreset::Poe2MaxQuality20;
    let tol = (f64::from(roll_tolerance_pct.clamp(50, 100)) / 100.0).max(0.95);
    let raise_defence_min = |cur: &mut Option<u32>, max_bound: &mut Option<u32>, val: u32| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let target = scaled_min(f64::from(val), tol).max(1.0) as u32;
        let updated = if clamp_to_base {
            cur.map_or(target, |prev| prev.max(target))
        } else {
            target
        };
        *cur = Some(updated);
        if max_bound.is_some_and(|hi| hi < updated) {
            *max_bound = None;
        }
    };
    let raise_dps_min = |cur: &mut Option<f64>, max_bound: &mut Option<f64>, val: f64| {
        let target = scaled_min(val, tol).max(1.0);
        let updated = if clamp_to_base {
            cur.map_or(target, |prev| prev.max(target))
        } else {
            target
        };
        *cur = Some(updated);
        if max_bound.is_some_and(|hi| hi < updated) {
            *max_bound = None;
        }
    };

    let any_defence_active =
        base.min_armour.is_some() || base.min_evasion.is_some() || base.min_es.is_some();
    if let Some(ar) = finished.armour
        && (!any_defence_active || base.min_armour.is_some())
    {
        raise_defence_min(&mut next.min_armour, &mut next.max_armour, ar);
    }
    if let Some(ev) = finished.evasion
        && (!any_defence_active || base.min_evasion.is_some())
    {
        raise_defence_min(&mut next.min_evasion, &mut next.max_evasion, ev);
    }
    if let Some(es) = finished.energy_shield
        && (!any_defence_active || base.min_es.is_some())
    {
        raise_defence_min(&mut next.min_es, &mut next.max_es, es);
    }

    let phys_dominant = match (finished.phys_dps, finished.total_dps) {
        (Some(p), Some(t)) if t > 0.0 => (p / t) >= 0.70,
        (Some(_), None) => true,
        _ => false,
    };
    if let Some(pdps) = finished.phys_dps
        && (base.min_pdps.is_some() || base.min_dps.is_none() || phys_dominant)
    {
        raise_dps_min(&mut next.min_pdps, &mut next.max_pdps, pdps);
    }
    if let Some(tdps) = finished.total_dps
        && base.min_dps.is_some()
    {
        raise_dps_min(&mut next.min_dps, &mut next.max_dps, tdps);
    }

    if let Some(target_sockets) = finished.target_sockets {
        next.min_sockets = Some(
            next.min_sockets
                .map_or(target_sockets, |prev| prev.max(target_sockets)),
        );
    }

    next
}

/// One currency or socketable material required to perform a PoE 2 What-If upgrade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Poe2UpgradeMaterial {
    /// Canonical item display name (e.g. `"Artificer's Orb"`, `"Greater Iron Rune"`).
    pub name: String,
    /// Exact quantity needed for this item.
    pub count: u8,
    /// Unit price in the league's base currency (e.g. `ex`).
    pub unit_cost_base: f64,
    /// Line total (`count * unit_cost_base`) in base currency.
    pub total_cost_base: f64,
}

/// Pure currency upgrade-cost breakdown for a PoE 2 What-If preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Poe2UpgradeEstimate {
    /// Active PoE 2 upgrade preset.
    pub preset: WhatIfPreset,
    /// Iron Rune tier priced for [`WhatIfPreset::Poe2ArtificerIronRunes`].
    pub rune_tier: IronRuneTier,
    /// Non-zero currency/rune requirements with per-unit prices.
    pub materials: Vec<Poe2UpgradeMaterial>,
    /// Total upgrade cost in base currency (`price_index.base_unit`, e.g. `"ex"`).
    pub total_cost_base: f64,
    /// Total upgrade cost in Divine Orbs when `price_index.divine_rate` is known.
    pub total_cost_div: Option<f64>,
    /// Base currency display unit from `price_index.base_unit`.
    pub base_unit: String,
}

impl Poe2UpgradeEstimate {
    /// Computes `net_flip_margin = finished_comp_median - item_price - upgrade_cost`
    /// in base currency.
    pub fn net_flip_margin_base(&self, finished_comp_median: f64, item_price: f64) -> f64 {
        finished_comp_median - item_price - self.total_cost_base
    }
}

fn lookup_material_buy_price(price_index: &PriceIndexResponse, name: &str) -> Option<f64> {
    let key = named_lookup_key(name);
    let norm = normalize_lookup_name(name);
    let entry = price_index
        .entries
        .iter()
        .find(|e| e.lookup_key == key || normalize_lookup_name(&e.display_name) == norm)?;
    entry
        .exchange_buy
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| entry.base_value.filter(|v| v.is_finite() && *v > 0.0))
}

/// Pure PoE 2 currency upgrade-cost calculator for [`WhatIfPreset::Poe2MaxQuality20`]
/// and [`WhatIfPreset::Poe2ArtificerIronRunes`].
///
/// Counts exact missing quality materials (`Armourer's Scrap` or
/// `Blacksmith's Whetstone`), missing `Artificer's Orb`s, and missing
/// `Iron Rune` / `Greater Iron Rune` / `Perfect Iron Rune` socketables priced
/// from `price_index`. Returns `None` when the preset does not apply, no
/// materials are needed, or any required material price is absent from `price_index`.
pub fn estimate_poe2_what_if_upgrade_cost(
    item: &ParsedItem,
    preset: WhatIfPreset,
    rune_tier: IronRuneTier,
    price_index: &PriceIndexResponse,
) -> Option<Poe2UpgradeEstimate> {
    if !can_modify_poe2_equipment(item) {
        return None;
    }

    let mut needed: Vec<(&'static str, u8)> = Vec::new();
    match preset {
        WhatIfPreset::Poe2MaxQuality20 => {
            let missing_q = 20u8.saturating_sub(item.quality.unwrap_or(0));
            if missing_q == 0 {
                return None;
            }
            let mat_name = if is_poe2_armour_slot(&item.item_class) {
                "Armourer's Scrap"
            } else if is_poe2_martial_weapon_slot(&item.item_class) {
                "Blacksmith's Whetstone"
            } else {
                return None;
            };
            needed.push((mat_name, missing_q));
        }
        WhatIfPreset::Poe2ArtificerIronRunes => {
            let max_sockets = poe2_artificer_max_sockets(&item.item_class)?;
            let cur_sockets = item.sockets.as_ref().map_or(0, |s| s.rune_sockets);
            let target_sockets = max_sockets.max(cur_sockets);
            let missing_artificers = max_sockets.saturating_sub(cur_sockets);
            let existing_pct = poe2_existing_iron_rune_pct(item);
            let satisfied = count_satisfied_iron_rune_sockets(
                item,
                cur_sockets,
                target_sockets,
                existing_pct,
                rune_tier,
            );
            let needed_runes = target_sockets.saturating_sub(satisfied);
            if missing_artificers == 0 && needed_runes == 0 {
                return None;
            }
            if missing_artificers > 0 {
                needed.push(("Artificer's Orb", missing_artificers));
            }
            if needed_runes > 0 {
                needed.push((rune_tier.item_name(), needed_runes));
            }
        }
        _ => return None,
    }

    let mut materials = Vec::with_capacity(needed.len());
    let mut total_cost_base = 0.0_f64;
    for (name, count) in needed {
        let unit_cost_base = lookup_material_buy_price(price_index, name)?;
        let line_total = unit_cost_base * f64::from(count);
        total_cost_base += line_total;
        materials.push(Poe2UpgradeMaterial {
            name: name.to_owned(),
            count,
            unit_cost_base,
            total_cost_base: line_total,
        });
    }

    let total_cost_div = price_index
        .divine_rate
        .filter(|r| r.is_finite() && *r > 0.0)
        .map(|rate| total_cost_base / rate);

    Some(Poe2UpgradeEstimate {
        preset,
        rune_tier,
        materials,
        total_cost_base,
        total_cost_div,
        base_unit: price_index.base_unit.clone(),
    })
}

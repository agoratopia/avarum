//! Curated, weighted-sum, and multi-source pseudo-modifier engine plus local
//! equipment defence/weapon coverage suppression.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item_parser::{ItemRarity, ModKind, ParsedItem, count_rare_affix_slots, rare_affix_cap};
use crate::poe2_triage::is_sekhema_relic_item;

use super::ModFilter;
use super::smart_filters::{is_tablet_item_class, scaled_min, scan_template_numeric_slots};
use super::stat_index::{
    MatchedStat, StatIndex, WeightedStatTerm, normalize_mod_template,
    scan_signature_numeric_tokens, template_sig_matches_mod_tokens, template_signature,
};

/// Derived aggregate pseudo-modifier computed across all mods on a [`ParsedItem`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PseudoMod {
    /// Canonical GGG pseudo stat ID (e.g. `"pseudo.pseudo_total_elemental_resistance"`).
    pub stat_id: String,
    /// Concise display label (e.g. `"Total Ele Res"`, `"Total Life"`).
    pub label: String,
    /// Computed total value across the item.
    pub value: f64,
    /// Short display suffix (`"%"` or `""`).
    pub unit: String,
}

/// Curated pseudo-stat category synthesized across an item's modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PseudoKind {
    TotalEleRes,
    TotalChaosRes,
    TotalRes,
    TotalFireRes,
    TotalColdRes,
    TotalLightningRes,
    TotalLife,
    TotalFlatEs,
    TotalMana,
    TotalRarity,
    TotalAttributes,
    TotalStrength,
    TotalDexterity,
    TotalIntelligence,
    EmptyPrefix,
    EmptySuffix,
    TotalSpellDamage,
    TotalEleDamage,
    TotalAttackSpeed,
    TotalCastSpeed,
    TotalCritMulti,
}

pub(super) fn strip_pseudo_total_word(normalized: &str) -> String {
    normalized
        .split_whitespace()
        .filter(|&w| w != "total")
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn is_count_or_slot_pseudo(id: &str) -> bool {
    id.starts_with("pseudo.pseudo_number_of_")
        || id.starts_with("pseudo.pseudo_count_")
        || matches!(
            id,
            "pseudo.pseudo_total_resistances" | "pseudo.pseudo_total_elemental_resistances"
        )
}

/// Intermediate curated pseudo-mod candidate before catalog stat-ID resolution.
#[derive(Debug, Clone)]
pub(super) struct PseudoCandidate {
    pub(super) kind: PseudoKind,
    pub(super) canonical_ids: &'static [&'static str],
    pub(super) template_keys: &'static [&'static str],
    pub(super) label: &'static str,
    pub(super) value: f64,
    pub(super) unit: &'static str,
    pub(super) auto_enable: bool,
    pub(super) exact_min: bool,
}

#[derive(Default)]
struct PseudoTotals {
    fire_res: f64,
    fire_res_count: usize,
    cold_res: f64,
    cold_res_count: usize,
    lightning_res: f64,
    lightning_res_count: usize,
    chaos_res: f64,
    max_life: f64,
    flat_es: f64,
    flat_mana: f64,
    item_rarity: f64,
    item_rarity_count: usize,
    strength: f64,
    strength_count: usize,
    dexterity: f64,
    dexterity_count: usize,
    intelligence: f64,
    intelligence_count: usize,
    spell_damage: f64,
    spell_damage_count: usize,
    ele_damage: f64,
    ele_damage_count: usize,
    attack_speed: f64,
    attack_speed_count: usize,
    cast_speed: f64,
    cast_speed_count: usize,
    crit_multi: f64,
    crit_multi_count: usize,
    used_sources: HashSet<(ModKind, &'static str)>,
}

pub(super) fn has_armour_defences(item: &ParsedItem) -> bool {
    item.defences.as_ref().is_some_and(|d| {
        d.armour.is_some() || d.evasion.is_some() || d.energy_shield.is_some() || d.ward.is_some()
    })
}

pub(super) fn is_excluded_from_pseudos(lower: &str) -> bool {
    lower.contains("minion")
        || lower.contains("totem")
        || lower.contains("enemies")
        || lower.contains("nearby")
        || lower.contains("monsters")
        || lower.contains("added small passive skills")
        || lower.contains("while ")
        || lower.contains("when ")
        || lower.starts_with("if ")
        || lower.contains(" if ")
        || lower.contains("against ")
        || lower.contains("during ")
        || lower.contains("presence")
        || lower.contains("allies")
        || lower.contains("recently")
        || lower.contains("per ")
}

pub(super) fn contributes_to_dual_ele_chaos_res(lower: &str) -> bool {
    !is_excluded_from_pseudos(lower)
        && (lower.contains("to fire and chaos resistances")
            || lower.contains("to cold and chaos resistances")
            || lower.contains("to lightning and chaos resistances"))
}

pub(super) fn contributes_to_pure_ele_res(lower: &str) -> bool {
    if is_excluded_from_pseudos(lower) {
        return false;
    }
    lower.contains("to all elemental resistances")
        || lower.contains("to fire and cold resistances")
        || lower.contains("to fire and lightning resistances")
        || lower.contains("to cold and lightning resistances")
        || lower.contains("to fire resistance")
        || lower.contains("to cold resistance")
        || lower.contains("to lightning resistance")
}

pub(super) fn contributes_to_pure_chaos_res(lower: &str) -> bool {
    !is_excluded_from_pseudos(lower) && lower.contains("to chaos resistance")
}

pub(super) fn contributes_to_pseudo_life(lower: &str) -> bool {
    !is_excluded_from_pseudos(lower) && lower.contains("to maximum life") && !lower.contains('%')
}

/// Returns `true` when every non-empty line is a standalone flat Strength
/// modifier already folded into the `Total Life` pseudo-stat.
pub(super) fn contributes_to_pure_strength(lower: &str) -> bool {
    let mut saw_line = false;
    for line in lower.lines().map(str::trim).filter(|l| !l.is_empty()) {
        saw_line = true;
        if is_excluded_from_pseudos(line)
            || line.contains('%')
            || !line.contains("to strength")
            || line.contains("to strength and dexterity")
            || line.contains("to strength and intelligence")
            || line.contains("to all attributes")
        {
            return false;
        }
    }
    saw_line
}

pub(super) fn contributes_to_pseudo_flat_es(lower: &str) -> bool {
    !is_excluded_from_pseudos(lower)
        && lower.contains("to maximum energy shield")
        && !lower.contains('%')
}

pub(super) fn contributes_to_pseudo_rarity(lower: &str) -> bool {
    if is_excluded_from_pseudos(lower) {
        return false;
    }
    let norm = normalize_mod_template(lower);
    matches!(
        norm.as_str(),
        "#% increased rarity of items found"
            | "-#% increased rarity of items found"
            | "#% reduced rarity of items found"
    )
}

pub(super) fn contributes_to_pseudo_attrs(lower: &str) -> bool {
    if is_excluded_from_pseudos(lower) {
        return false;
    }
    lower.contains("to all attributes")
        || lower.contains("to strength and dexterity")
        || lower.contains("to strength and intelligence")
        || lower.contains("to dexterity and intelligence")
        || lower.contains("to strength")
        || lower.contains("to dexterity")
        || lower.contains("to intelligence")
}

/// Bitmask of local equipment defence categories currently covered by top-level filters.
#[derive(Clone, Copy, Default)]
pub(super) struct ActiveDefenceCoverage(pub(super) u8);

impl ActiveDefenceCoverage {
    pub(super) const ENERGY_SHIELD: u8 = 1 << 0;
    pub(super) const ARMOUR: u8 = 1 << 1;
    pub(super) const EVASION: u8 = 1 << 2;
    pub(super) const WARD: u8 = 1 << 3;
    pub(super) const SPIRIT: u8 = 1 << 4;
    pub(super) const ALL_ARMOUR: u8 =
        Self::ENERGY_SHIELD | Self::ARMOUR | Self::EVASION | Self::WARD;

    pub(super) const fn has(self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }
}

pub(super) fn contains_ascii_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let wlen = word.len();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(word) {
        let abs = start + pos;
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after_idx = abs + wlen;
        let after_ok = after_idx == bytes.len() || !bytes[after_idx].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

pub(super) fn is_non_local_scope_phrase(lower: &str) -> bool {
    lower.contains("global")
        || lower.contains("recovery")
        || lower.contains("restoration")
        || lower.contains("from equipped")
        || lower.contains("over time")
        || lower.contains(" with ")
        || lower.contains("on low life")
        || lower.contains("on full life")
        || lower.contains("for ")
        || lower.contains("while ")
        || lower.contains("when ")
        || lower.starts_with("if ")
        || lower.contains(" if ")
        || lower.contains("recently")
        || lower.contains("per ")
}

pub(super) fn is_single_line_local_defence_covered(
    lower: &str,
    catalog_local: bool,
    coverage: ActiveDefenceCoverage,
) -> bool {
    if is_excluded_from_pseudos(lower) || (!catalog_local && is_non_local_scope_phrase(lower)) {
        return false;
    }
    // `#% increased maximum Energy Shield` is always global (local ES% is `#% increased Energy Shield`).
    let is_global_pct_es = lower.contains("increased") && lower.contains("maximum energy shield");
    let mentions_energy_shield = lower.contains("energy shield")
        && !is_global_pct_es
        && (lower.contains("to maximum energy shield") || lower.contains("increased"))
        && !lower.contains("recharge")
        && !lower.contains("regeneration")
        && !lower.contains("leech")
        && !lower.contains("delay");
    let mentions_armour = lower.contains("armour")
        && (lower.contains("to armour") || lower.contains("increased"))
        && !lower.contains("penetrat")
        && !lower.contains("break");
    let mentions_evasion = lower.contains("evasion")
        && (lower.contains("to evasion rating") || lower.contains("increased"));
    let mentions_ward = contains_ascii_word(lower, "ward")
        && (lower.contains("to ward") || lower.contains("increased"))
        && !lower.contains("rate");
    let mentions_spirit = contains_ascii_word(lower, "spirit")
        && (lower.contains("to spirit") || lower.contains("increased spirit"))
        && !lower.contains("reservation")
        && !lower.contains("efficiency");

    (coverage.has(ActiveDefenceCoverage::ENERGY_SHIELD) && mentions_energy_shield)
        || (coverage.has(ActiveDefenceCoverage::ARMOUR) && mentions_armour)
        || (coverage.has(ActiveDefenceCoverage::EVASION) && mentions_evasion)
        || (coverage.has(ActiveDefenceCoverage::WARD) && mentions_ward)
        || (coverage.has(ActiveDefenceCoverage::SPIRIT) && mentions_spirit)
}

/// Returns `true` when all non-empty lines of a local defence modifier are
/// already accounted for by active top-level armour/ES/evasion/ward/spirit filters.
pub(super) fn is_local_defence_mod_covered(
    item: &ParsedItem,
    lower: &str,
    matched: Option<&MatchedStat>,
    coverage: ActiveDefenceCoverage,
) -> bool {
    if item.defences.is_none()
        || matched.is_some_and(|s| s.template.to_ascii_lowercase().contains("(global)"))
    {
        return false;
    }
    let catalog_local = matched.is_some_and(|s| s.is_local);
    let mut saw_line = false;
    for line in lower.lines().map(str::trim).filter(|l| !l.is_empty()) {
        saw_line = true;
        if !is_single_line_local_defence_covered(line, catalog_local, coverage) {
            return false;
        }
    }
    saw_line
}

fn is_single_line_local_weapon_covered(lower: &str, catalog_local: bool) -> bool {
    if is_excluded_from_pseudos(lower) || (!catalog_local && is_non_local_scope_phrase(lower)) {
        return false;
    }
    lower.contains("increased physical damage")
        || lower.contains("increased attack speed")
        || (lower.starts_with("adds ")
            && lower.contains(" damage")
            && !lower.contains("to spells")
            && !lower.contains("to attacks"))
}

/// Returns `true` when all non-empty lines of a local weapon modifier are
/// already accounted for by an active top-level DPS filter.
pub(super) fn is_local_weapon_mod_covered(
    item: &ParsedItem,
    lower: &str,
    matched: Option<&MatchedStat>,
    covers_dps: bool,
) -> bool {
    if !covers_dps
        || item.weapon.is_none()
        || matched.is_some_and(|s| s.template.to_ascii_lowercase().contains("(global)"))
    {
        return false;
    }
    let catalog_local = matched.is_some_and(|s| s.is_local);
    let mut saw_line = false;
    for line in lower.lines().map(str::trim).filter(|l| !l.is_empty()) {
        saw_line = true;
        if !is_single_line_local_weapon_covered(line, catalog_local) {
            return false;
        }
    }
    saw_line
}

fn accumulate_resistance_mod(
    totals: &mut PseudoTotals,
    kind: ModKind,
    lower: &str,
    val: f64,
) -> bool {
    if lower.contains("to all elemental resistances") {
        totals.fire_res += val;
        totals.cold_res += val;
        totals.lightning_res += val;
        totals.fire_res_count += 1;
        totals.cold_res_count += 1;
        totals.lightning_res_count += 1;
        totals
            .used_sources
            .insert((kind, "+#% to all Elemental Resistances"));
    } else if lower.contains("to fire and cold resistances") {
        totals.fire_res += val;
        totals.cold_res += val;
        totals.fire_res_count += 1;
        totals.cold_res_count += 1;
        totals
            .used_sources
            .insert((kind, "+#% to Fire and Cold Resistances"));
    } else if lower.contains("to fire and lightning resistances") {
        totals.fire_res += val;
        totals.lightning_res += val;
        totals.fire_res_count += 1;
        totals.lightning_res_count += 1;
        totals
            .used_sources
            .insert((kind, "+#% to Fire and Lightning Resistances"));
    } else if lower.contains("to cold and lightning resistances") {
        totals.cold_res += val;
        totals.lightning_res += val;
        totals.cold_res_count += 1;
        totals.lightning_res_count += 1;
        totals
            .used_sources
            .insert((kind, "+#% to Cold and Lightning Resistances"));
    } else if lower.contains("to fire and chaos resistances") {
        totals.fire_res += val;
        totals.fire_res_count += 1;
        totals.chaos_res += val;
        totals
            .used_sources
            .insert((kind, "+#% to Fire and Chaos Resistances"));
    } else if lower.contains("to cold and chaos resistances") {
        totals.cold_res += val;
        totals.cold_res_count += 1;
        totals.chaos_res += val;
        totals
            .used_sources
            .insert((kind, "+#% to Cold and Chaos Resistances"));
    } else if lower.contains("to lightning and chaos resistances") {
        totals.lightning_res += val;
        totals.lightning_res_count += 1;
        totals.chaos_res += val;
        totals
            .used_sources
            .insert((kind, "+#% to Lightning and Chaos Resistances"));
    } else if lower.contains("to fire resistance") {
        totals.fire_res += val;
        totals.fire_res_count += 1;
        totals.used_sources.insert((kind, "+#% to Fire Resistance"));
    } else if lower.contains("to cold resistance") {
        totals.cold_res += val;
        totals.cold_res_count += 1;
        totals.used_sources.insert((kind, "+#% to Cold Resistance"));
    } else if lower.contains("to lightning resistance") {
        totals.lightning_res += val;
        totals.lightning_res_count += 1;
        totals
            .used_sources
            .insert((kind, "+#% to Lightning Resistance"));
    } else if lower.contains("to chaos resistance") {
        totals.chaos_res += val;
        totals
            .used_sources
            .insert((kind, "+#% to Chaos Resistance"));
    } else {
        return false;
    }
    true
}

fn accumulate_pseudo_totals(item: &ParsedItem) -> PseudoTotals {
    let mut totals = PseudoTotals::default();
    let is_armour = has_armour_defences(item);
    let is_weapon = item.weapon.is_some();

    for m in &item.mods {
        let lower = m.text.to_ascii_lowercase();
        if is_excluded_from_pseudos(&lower) {
            continue;
        }
        let Some(val) = m.values.first().copied().filter(|v| v.is_finite()) else {
            continue;
        };

        if accumulate_resistance_mod(&mut totals, m.kind, &lower, val) {
            continue;
        }
        if lower.contains("to maximum life") && !lower.contains('%') {
            totals.max_life += val;
            totals.used_sources.insert((m.kind, "+# to maximum Life"));
        } else if !is_armour && lower.contains("to maximum energy shield") && !lower.contains('%') {
            totals.flat_es += val;
            totals
                .used_sources
                .insert((m.kind, "+# to maximum Energy Shield"));
        } else if lower.contains("to maximum mana") && !lower.contains('%') {
            totals.flat_mana += val;
            totals.used_sources.insert((m.kind, "+# to maximum Mana"));
        } else if lower.contains("to all attributes") {
            totals.strength += val;
            totals.dexterity += val;
            totals.intelligence += val;
            totals.strength_count += 1;
            totals.dexterity_count += 1;
            totals.intelligence_count += 1;
            totals.used_sources.insert((m.kind, "+# to all Attributes"));
        } else if lower.contains("to strength and dexterity") {
            totals.strength += val;
            totals.dexterity += val;
            totals.strength_count += 1;
            totals.dexterity_count += 1;
            totals
                .used_sources
                .insert((m.kind, "+# to Strength and Dexterity"));
        } else if lower.contains("to strength and intelligence") {
            totals.strength += val;
            totals.intelligence += val;
            totals.strength_count += 1;
            totals.intelligence_count += 1;
            totals
                .used_sources
                .insert((m.kind, "+# to Strength and Intelligence"));
        } else if lower.contains("to dexterity and intelligence") {
            totals.dexterity += val;
            totals.intelligence += val;
            totals.dexterity_count += 1;
            totals.intelligence_count += 1;
            totals
                .used_sources
                .insert((m.kind, "+# to Dexterity and Intelligence"));
        } else if lower.contains("to strength") {
            totals.strength += val;
            totals.strength_count += 1;
            totals.used_sources.insert((m.kind, "+# to Strength"));
        } else if lower.contains("to dexterity") {
            totals.dexterity += val;
            totals.dexterity_count += 1;
            totals.used_sources.insert((m.kind, "+# to Dexterity"));
        } else if lower.contains("to intelligence") {
            totals.intelligence += val;
            totals.intelligence_count += 1;
            totals.used_sources.insert((m.kind, "+# to Intelligence"));
        } else if contributes_to_pseudo_rarity(&lower) {
            let signed_val = if lower.contains("reduced rarity of items found") {
                -val.abs()
            } else {
                val
            };
            totals.item_rarity += signed_val;
            totals.item_rarity_count += 1;
            totals
                .used_sources
                .insert((m.kind, "#% increased Rarity of Items found"));
        } else if !is_scoped_offensive_mod(&lower) {
            accumulate_offensive_pseudo_mod(&mut totals, m.kind, &lower, val, is_weapon);
        }
    }
    totals
}

fn accumulate_offensive_pseudo_mod(
    totals: &mut PseudoTotals,
    kind: ModKind,
    lower: &str,
    val: f64,
    is_weapon: bool,
) {
    let norm = normalize_mod_template(lower);
    let unsigned = norm.strip_prefix('-').unwrap_or(norm.as_str());
    match unsigned {
        "#% increased spell damage" => {
            totals.spell_damage += val;
            totals.spell_damage_count += 1;
            totals
                .used_sources
                .insert((kind, "#% increased Spell Damage"));
        }
        "#% increased elemental damage" => {
            totals.ele_damage += val;
            totals.ele_damage_count += 1;
            totals
                .used_sources
                .insert((kind, "#% increased Elemental Damage"));
        }
        "#% increased attack speed" if !is_weapon => {
            totals.attack_speed += val;
            totals.attack_speed_count += 1;
            totals
                .used_sources
                .insert((kind, "#% increased Attack Speed"));
        }
        "#% increased cast speed" => {
            totals.cast_speed += val;
            totals.cast_speed_count += 1;
            totals
                .used_sources
                .insert((kind, "#% increased Cast Speed"));
        }
        "#% to global critical strike multiplier" => {
            totals.crit_multi += val;
            totals.crit_multi_count += 1;
            totals
                .used_sources
                .insert((kind, "+#% to Global Critical Strike Multiplier"));
        }
        "#% to critical strike multiplier" => {
            totals.crit_multi += val;
            totals.crit_multi_count += 1;
            totals
                .used_sources
                .insert((kind, "+#% to Critical Strike Multiplier"));
        }
        "#% to critical damage bonus" => {
            totals.crit_multi += val;
            totals.crit_multi_count += 1;
            totals
                .used_sources
                .insert((kind, "+#% to Critical Damage Bonus"));
        }
        "#% increased critical damage bonus" => {
            totals.crit_multi += val;
            totals.crit_multi_count += 1;
            totals
                .used_sources
                .insert((kind, "#% increased Critical Damage Bonus"));
        }
        _ => {}
    }
}

fn is_scoped_offensive_mod(lower: &str) -> bool {
    lower.contains(" with ")
        || lower.contains("on low life")
        || lower.contains("on full life")
        || lower.contains("when ")
        || lower.contains("while ")
        || lower.contains("if ")
        || lower.contains("from the ")
        || lower.contains("against ")
        || lower.contains("recently")
        || lower.contains("over time")
        || lower.contains("per ")
        || lower.contains("for ")
}

/// Accumulates curated pseudo-mod candidates and tracks which `(ModKind, family)`
/// sources contributed to each candidate.
#[allow(clippy::too_many_lines)]
pub(super) fn build_pseudo_candidates(
    item: &ParsedItem,
    game: Game,
) -> (Vec<PseudoCandidate>, HashSet<(ModKind, &'static str)>) {
    let totals = accumulate_pseudo_totals(item);
    let ele_res = totals.fire_res + totals.cold_res + totals.lightning_res;
    let total_res = ele_res + totals.chaos_res;

    let life_from_str = match game {
        Game::Poe1 => (totals.strength / 2.0).floor(),
        Game::Poe2 => totals.strength * 2.0,
    };
    let mana_from_int = match game {
        Game::Poe1 => (totals.intelligence / 2.0).floor(),
        Game::Poe2 => totals.intelligence * 2.0,
    };
    let total_life = totals.max_life + life_from_str;
    let total_mana = totals.flat_mana + mana_from_int;
    let total_attrs = totals.strength + totals.dexterity + totals.intelligence;

    let mut out = Vec::new();
    if ele_res >= 20.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalEleRes,
            canonical_ids: &["pseudo.pseudo_total_elemental_resistance"],
            template_keys: &["+#% total Elemental Resistance"],
            label: "Total Ele Res",
            value: ele_res,
            unit: "%",
            auto_enable: ele_res >= 60.0,
            exact_min: false,
        });
    }
    if totals.chaos_res >= 15.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalChaosRes,
            canonical_ids: &["pseudo.pseudo_total_chaos_resistance"],
            template_keys: &["+#% total Chaos Resistance"],
            label: "Total Chaos Res",
            value: totals.chaos_res,
            unit: "%",
            auto_enable: totals.chaos_res >= 25.0,
            exact_min: false,
        });
    }
    if totals.chaos_res > 0.0 && ele_res > 0.0 && total_res > ele_res {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalRes,
            canonical_ids: &["pseudo.pseudo_total_resistance"],
            template_keys: &["+#% total Resistance"],
            label: "Total Res",
            value: total_res,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.fire_res_count >= 2 && totals.fire_res >= 30.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalFireRes,
            canonical_ids: &["pseudo.pseudo_total_fire_resistance"],
            template_keys: &["+#% total Fire Resistance"],
            label: "Total Fire Res",
            value: totals.fire_res,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.cold_res_count >= 2 && totals.cold_res >= 30.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalColdRes,
            canonical_ids: &["pseudo.pseudo_total_cold_resistance"],
            template_keys: &["+#% total Cold Resistance"],
            label: "Total Cold Res",
            value: totals.cold_res,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.lightning_res_count >= 2 && totals.lightning_res >= 30.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalLightningRes,
            canonical_ids: &["pseudo.pseudo_total_lightning_resistance"],
            template_keys: &["+#% total Lightning Resistance"],
            label: "Total Lightning Res",
            value: totals.lightning_res,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if total_life >= 25.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalLife,
            canonical_ids: &["pseudo.pseudo_total_life"],
            template_keys: &["+# total maximum Life"],
            label: "Total Life",
            value: total_life,
            unit: "",
            // In PoE 2, +33 Strength alone yields 66 Total Life; require an actual
            // flat life mod before auto-enabling so CI/ES items with Strength aren't
            // filtered on Total Life by default.
            auto_enable: total_life >= 65.0 && (game == Game::Poe1 || totals.max_life > 0.0),
            exact_min: false,
        });
    }
    if !has_armour_defences(item) && totals.flat_es >= 20.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalFlatEs,
            canonical_ids: &["pseudo.pseudo_total_energy_shield"],
            template_keys: &["+# total maximum Energy Shield"],
            label: "Total Flat ES",
            value: totals.flat_es,
            unit: "",
            auto_enable: totals.flat_es >= 35.0,
            exact_min: false,
        });
    }
    if totals.flat_mana > 0.0 && total_mana >= 60.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalMana,
            canonical_ids: &["pseudo.pseudo_total_mana"],
            template_keys: &["+# total maximum Mana"],
            label: "Total Mana",
            value: total_mana,
            unit: "",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.item_rarity >= 15.0 || (totals.item_rarity_count >= 2 && totals.item_rarity > 0.0) {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalRarity,
            canonical_ids: &[
                "pseudo.pseudo_increased_rarity",
                "pseudo.pseudo_total_rarity",
            ],
            template_keys: &[
                "#% increased Rarity of Items found",
                "+#% total Increased Item Rarity",
                "#% total increased Rarity of Items found",
            ],
            label: "Total Rarity",
            value: totals.item_rarity,
            unit: "%",
            auto_enable: totals.item_rarity >= 25.0,
            exact_min: false,
        });
    }
    if total_attrs >= 30.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalAttributes,
            canonical_ids: &["pseudo.pseudo_total_attributes"],
            template_keys: &["+# total Attributes"],
            label: "Total Attrs",
            value: total_attrs,
            unit: "",
            auto_enable: total_attrs >= 90.0,
            exact_min: false,
        });
    }
    if totals.strength >= 35.0 || (totals.strength_count >= 2 && totals.strength >= 25.0) {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalStrength,
            canonical_ids: &["pseudo.pseudo_total_strength"],
            template_keys: &["+# total to Strength"],
            label: "Total Str",
            value: totals.strength,
            unit: "",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.dexterity >= 35.0 || (totals.dexterity_count >= 2 && totals.dexterity >= 25.0) {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalDexterity,
            canonical_ids: &["pseudo.pseudo_total_dexterity"],
            template_keys: &["+# total to Dexterity"],
            label: "Total Dex",
            value: totals.dexterity,
            unit: "",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.intelligence >= 35.0
        || (totals.intelligence_count >= 2 && totals.intelligence >= 25.0)
    {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalIntelligence,
            canonical_ids: &["pseudo.pseudo_total_intelligence"],
            template_keys: &["+# total to Intelligence"],
            label: "Total Int",
            value: totals.intelligence,
            unit: "",
            auto_enable: false,
            exact_min: false,
        });
    }
    if item.has_advanced_mods
        && let Some(cap) = rare_affix_cap(item)
        && let Some((prefixes, suffixes, _)) = count_rare_affix_slots(item)
    {
        let empty_p = cap.saturating_sub(prefixes);
        let empty_s = cap.saturating_sub(suffixes);
        if empty_p > 0 {
            #[allow(clippy::cast_precision_loss)]
            out.push(PseudoCandidate {
                kind: PseudoKind::EmptyPrefix,
                canonical_ids: &["pseudo.pseudo_number_of_empty_prefix_mods"],
                template_keys: &["# Empty Prefix Modifiers"],
                label: "Empty Prefix",
                value: empty_p as f64,
                unit: "",
                auto_enable: false,
                exact_min: true,
            });
        }
        if empty_s > 0 {
            #[allow(clippy::cast_precision_loss)]
            out.push(PseudoCandidate {
                kind: PseudoKind::EmptySuffix,
                canonical_ids: &["pseudo.pseudo_number_of_empty_suffix_mods"],
                template_keys: &["# Empty Suffix Modifiers"],
                label: "Empty Suffix",
                value: empty_s as f64,
                unit: "",
                auto_enable: false,
                exact_min: true,
            });
        }
    }
    if totals.spell_damage_count >= 2 && totals.spell_damage >= 30.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalSpellDamage,
            canonical_ids: &[
                "pseudo.pseudo_increased_spell_damage",
                "pseudo.pseudo_total_spell_damage",
            ],
            template_keys: &["#% total increased Spell Damage"],
            label: "Total Spell Dmg",
            value: totals.spell_damage,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.ele_damage_count >= 2 && totals.ele_damage >= 25.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalEleDamage,
            canonical_ids: &["pseudo.pseudo_total_elemental_damage"],
            template_keys: &["#% total increased Elemental Damage"],
            label: "Total Ele Dmg",
            value: totals.ele_damage,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.attack_speed_count >= 2 && totals.attack_speed >= 10.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalAttackSpeed,
            canonical_ids: &["pseudo.pseudo_total_attack_speed"],
            template_keys: &["#% total increased Attack Speed"],
            label: "Total Attack Speed",
            value: totals.attack_speed,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.cast_speed_count >= 2 && totals.cast_speed >= 12.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalCastSpeed,
            canonical_ids: &["pseudo.pseudo_total_cast_speed"],
            template_keys: &["#% total increased Cast Speed"],
            label: "Total Cast Speed",
            value: totals.cast_speed,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }
    if totals.crit_multi_count >= 2 && totals.crit_multi >= 20.0 {
        out.push(PseudoCandidate {
            kind: PseudoKind::TotalCritMulti,
            canonical_ids: &[
                "pseudo.pseudo_global_critical_strike_multiplier",
                "pseudo.pseudo_total_critical_strike_multiplier",
            ],
            template_keys: &[
                "+#% total to Global Critical Strike Multiplier",
                "+#% total to Critical Damage Bonus",
            ],
            label: "Total Crit Multi",
            value: totals.crit_multi,
            unit: "%",
            auto_enable: false,
            exact_min: false,
        });
    }

    (out, totals.used_sources)
}

#[allow(clippy::too_many_lines)]
fn weighted_templates_for_pseudo(kind: PseudoKind, game: Game) -> &'static [(&'static str, f64)] {
    match kind {
        PseudoKind::TotalEleRes => &[
            ("+#% to all Elemental Resistances", 3.0),
            ("+#% to Fire and Cold Resistances", 2.0),
            ("+#% to Fire and Lightning Resistances", 2.0),
            ("+#% to Cold and Lightning Resistances", 2.0),
            ("+#% to Fire and Chaos Resistances", 1.0),
            ("+#% to Cold and Chaos Resistances", 1.0),
            ("+#% to Lightning and Chaos Resistances", 1.0),
            ("+#% to Fire Resistance", 1.0),
            ("+#% to Cold Resistance", 1.0),
            ("+#% to Lightning Resistance", 1.0),
        ],
        PseudoKind::TotalChaosRes => &[
            ("+#% to Chaos Resistance", 1.0),
            ("+#% to Fire and Chaos Resistances", 1.0),
            ("+#% to Cold and Chaos Resistances", 1.0),
            ("+#% to Lightning and Chaos Resistances", 1.0),
        ],
        PseudoKind::TotalRes => &[
            ("+#% to all Elemental Resistances", 3.0),
            ("+#% to Fire and Cold Resistances", 2.0),
            ("+#% to Fire and Lightning Resistances", 2.0),
            ("+#% to Cold and Lightning Resistances", 2.0),
            ("+#% to Fire and Chaos Resistances", 2.0),
            ("+#% to Cold and Chaos Resistances", 2.0),
            ("+#% to Lightning and Chaos Resistances", 2.0),
            ("+#% to Fire Resistance", 1.0),
            ("+#% to Cold Resistance", 1.0),
            ("+#% to Lightning Resistance", 1.0),
            ("+#% to Chaos Resistance", 1.0),
        ],
        PseudoKind::TotalFireRes => &[
            ("+#% to all Elemental Resistances", 1.0),
            ("+#% to Fire and Cold Resistances", 1.0),
            ("+#% to Fire and Lightning Resistances", 1.0),
            ("+#% to Fire and Chaos Resistances", 1.0),
            ("+#% to Fire Resistance", 1.0),
        ],
        PseudoKind::TotalColdRes => &[
            ("+#% to all Elemental Resistances", 1.0),
            ("+#% to Fire and Cold Resistances", 1.0),
            ("+#% to Cold and Lightning Resistances", 1.0),
            ("+#% to Cold and Chaos Resistances", 1.0),
            ("+#% to Cold Resistance", 1.0),
        ],
        PseudoKind::TotalLightningRes => &[
            ("+#% to all Elemental Resistances", 1.0),
            ("+#% to Fire and Lightning Resistances", 1.0),
            ("+#% to Cold and Lightning Resistances", 1.0),
            ("+#% to Lightning and Chaos Resistances", 1.0),
            ("+#% to Lightning Resistance", 1.0),
        ],
        PseudoKind::TotalLife => match game {
            Game::Poe1 => &[
                ("+# to maximum Life", 1.0),
                ("+# to all Attributes", 0.5),
                ("+# to Strength and Dexterity", 0.5),
                ("+# to Strength and Intelligence", 0.5),
                ("+# to Strength", 0.5),
            ],
            Game::Poe2 => &[
                ("+# to maximum Life", 1.0),
                ("+# to all Attributes", 2.0),
                ("+# to Strength and Dexterity", 2.0),
                ("+# to Strength and Intelligence", 2.0),
                ("+# to Strength", 2.0),
            ],
        },
        PseudoKind::TotalFlatEs => &[("+# to maximum Energy Shield", 1.0)],
        PseudoKind::TotalMana => match game {
            Game::Poe1 => &[
                ("+# to maximum Mana", 1.0),
                ("+# to all Attributes", 0.5),
                ("+# to Strength and Intelligence", 0.5),
                ("+# to Dexterity and Intelligence", 0.5),
                ("+# to Intelligence", 0.5),
            ],
            Game::Poe2 => &[
                ("+# to maximum Mana", 1.0),
                ("+# to all Attributes", 2.0),
                ("+# to Strength and Intelligence", 2.0),
                ("+# to Dexterity and Intelligence", 2.0),
                ("+# to Intelligence", 2.0),
            ],
        },
        PseudoKind::TotalRarity => &[("#% increased Rarity of Items found", 1.0)],
        PseudoKind::TotalAttributes => &[
            ("+# to all Attributes", 3.0),
            ("+# to Strength and Dexterity", 2.0),
            ("+# to Strength and Intelligence", 2.0),
            ("+# to Dexterity and Intelligence", 2.0),
            ("+# to Strength", 1.0),
            ("+# to Dexterity", 1.0),
            ("+# to Intelligence", 1.0),
        ],
        PseudoKind::TotalStrength => &[
            ("+# to all Attributes", 1.0),
            ("+# to Strength and Dexterity", 1.0),
            ("+# to Strength and Intelligence", 1.0),
            ("+# to Strength", 1.0),
        ],
        PseudoKind::TotalDexterity => &[
            ("+# to all Attributes", 1.0),
            ("+# to Strength and Dexterity", 1.0),
            ("+# to Dexterity and Intelligence", 1.0),
            ("+# to Dexterity", 1.0),
        ],
        PseudoKind::TotalIntelligence => &[
            ("+# to all Attributes", 1.0),
            ("+# to Strength and Intelligence", 1.0),
            ("+# to Dexterity and Intelligence", 1.0),
            ("+# to Intelligence", 1.0),
        ],
        PseudoKind::TotalSpellDamage => &[("#% increased Spell Damage", 1.0)],
        PseudoKind::TotalEleDamage => &[("#% increased Elemental Damage", 1.0)],
        PseudoKind::TotalAttackSpeed => &[("#% increased Attack Speed", 1.0)],
        PseudoKind::TotalCastSpeed => &[("#% increased Cast Speed", 1.0)],
        PseudoKind::TotalCritMulti => match game {
            Game::Poe1 => &[
                ("+#% to Global Critical Strike Multiplier", 1.0),
                ("+#% to Critical Strike Multiplier", 1.0),
            ],
            Game::Poe2 => &[
                ("+#% to Critical Damage Bonus", 1.0),
                ("#% increased Critical Damage Bonus", 1.0),
                ("+#% to Global Critical Strike Multiplier", 1.0),
            ],
        },
        PseudoKind::EmptyPrefix | PseudoKind::EmptySuffix => &[],
    }
}

const fn weighted_pseudo_stat_types(game: Game) -> &'static [&'static str] {
    match game {
        Game::Poe1 => &[
            "explicit",
            "implicit",
            "crafted",
            "fractured",
            "enchant",
            "scourge",
        ],
        Game::Poe2 => &[
            "explicit",
            "implicit",
            "rune",
            "augment",
            "desecrated",
            "fractured",
            "enchant",
        ],
    }
}

const fn weighted_multi_source_stat_types(game: Game) -> &'static [&'static str] {
    match game {
        Game::Poe1 => &["explicit", "implicit", "crafted", "fractured", "scourge"],
        Game::Poe2 => &[
            "explicit",
            "implicit",
            "rune",
            "augment",
            "desecrated",
            "fractured",
        ],
    }
}

const fn weighted_kind_stat_types(kind: ModKind, game: Game) -> &'static [&'static str] {
    match kind {
        ModKind::Explicit => &["explicit"],
        ModKind::Implicit => &["implicit"],
        ModKind::Crafted => &["crafted"],
        ModKind::Fractured => &["fractured"],
        ModKind::Enchant => &["enchant"],
        ModKind::Scourge => &["scourge"],
        ModKind::Desecrated => &["desecrated"],
        ModKind::Rune => match game {
            Game::Poe2 => &["rune", "augment"],
            Game::Poe1 => &["enchant", "explicit"],
        },
    }
}

fn is_jewellery_rarity_implicit_slot(item: &ParsedItem) -> bool {
    matches!(item.item_class.as_str(), "Rings" | "Amulets")
}

/// Selects only the stat types that can plausibly contribute to a weighted-sum
/// pseudo for `item`, omitting dead `enchant` (corrupted Vaal enchants unless
/// the item itself has one) and non-jewellery `implicit` rarity lines to keep
/// GGG trade queries well below complexity limits.
fn weighted_stat_types_for_candidate(
    item: &ParsedItem,
    cand: &PseudoCandidate,
    templates: &[(&str, f64)],
    used_sources: &HashSet<(ModKind, &'static str)>,
    game: Game,
) -> Vec<&'static str> {
    let has_source_kind = |target: ModKind| {
        templates
            .iter()
            .any(|&(tmpl, _)| used_sources.contains(&(target, tmpl)))
    };
    let include_enchant =
        has_source_kind(ModKind::Enchant) || (game == Game::Poe1 && has_source_kind(ModKind::Rune));
    let include_implicit = match (game, cand.kind) {
        (Game::Poe2, PseudoKind::TotalRarity) => {
            is_jewellery_rarity_implicit_slot(item) || has_source_kind(ModKind::Implicit)
        }
        _ => true,
    };
    weighted_pseudo_stat_types(game)
        .iter()
        .copied()
        .filter(|&ty| match ty {
            "enchant" => include_enchant,
            "implicit" => include_implicit,
            _ => true,
        })
        .collect()
}

/// Resolves a curated pseudo candidate to either a native catalog `pseudo.*` ID
/// or a PoE 2 weighted-sum term set when native pseudos are absent.
pub(super) fn resolve_pseudo_target(
    item: &ParsedItem,
    cand: &PseudoCandidate,
    used_sources: &HashSet<(ModKind, &'static str)>,
    stat_index: &StatIndex,
    game: Game,
) -> Option<(Option<String>, Vec<WeightedStatTerm>)> {
    if let Some(native_id) = stat_index.resolve_pseudo(cand.canonical_ids, cand.template_keys) {
        return Some((Some(native_id), Vec::new()));
    }
    if !stat_index.has_pseudo_stats() && game == Game::Poe1 {
        return cand
            .canonical_ids
            .first()
            .map(|id| (Some((*id).to_owned()), Vec::new()));
    }
    let templates = weighted_templates_for_pseudo(cand.kind, game);
    if !templates.is_empty() && !stat_index.is_empty() {
        let stat_types =
            weighted_stat_types_for_candidate(item, cand, templates, used_sources, game);
        let terms = stat_index.resolve_weighted_terms(templates, &stat_types);
        if terms.is_empty() {
            return None;
        }
        let term_ids: HashSet<&str> = terms.iter().map(|t| t.stat_id.as_str()).collect();
        // Fail closed if any `(ModKind, template)` that actually contributed to
        // `cand.value` on this item failed to resolve into `terms`, so a partial
        // `weight` group never excludes the item itself with an unreachable `min`.
        let missing_contributor = templates.iter().any(|&(tmpl, weight)| {
            used_sources
                .iter()
                .filter(|&&(_, used_tmpl)| used_tmpl == tmpl)
                .any(|&(kind, _)| {
                    let kind_terms = stat_index.resolve_weighted_terms(
                        &[(tmpl, weight)],
                        weighted_kind_stat_types(kind, game),
                    );
                    kind_terms.is_empty()
                        || !kind_terms
                            .iter()
                            .any(|t| term_ids.contains(t.stat_id.as_str()))
                })
        });
        if missing_contributor {
            return None;
        }
        return Some((None, terms));
    }
    None
}

/// Computes aggregate pseudo-modifiers (resistances, life, jewellery flat ES,
/// mana, item rarity, attributes, open affixes, and multi-source offensive totals)
/// for a [`ParsedItem`].
pub fn compute_pseudo_mods(item: &ParsedItem, game: Game) -> Vec<PseudoMod> {
    build_pseudo_candidates(item, game)
        .0
        .into_iter()
        .map(|cand| PseudoMod {
            stat_id: cand.canonical_ids[0].to_owned(),
            label: cand.label.to_owned(),
            value: cand.value,
            unit: cand.unit.to_owned(),
        })
        .collect()
}

fn is_curated_pseudo_family(item: &ParsedItem, lower: &str) -> bool {
    if is_excluded_from_pseudos(lower) {
        return false;
    }
    if contributes_to_pure_ele_res(lower)
        || contributes_to_pure_chaos_res(lower)
        || contributes_to_dual_ele_chaos_res(lower)
        || contributes_to_pseudo_life(lower)
        || (!has_armour_defences(item) && contributes_to_pseudo_flat_es(lower))
        || (lower.contains("to maximum mana") && !lower.contains('%'))
        || contributes_to_pseudo_attrs(lower)
        || contributes_to_pseudo_rarity(lower)
    {
        return true;
    }
    if !is_scoped_offensive_mod(lower) {
        let norm = normalize_mod_template(lower);
        let unsigned = norm.strip_prefix('-').unwrap_or(norm.as_str());
        return match unsigned {
            "#% increased spell damage"
            | "#% increased elemental damage"
            | "#% increased cast speed"
            | "#% to global critical strike multiplier"
            | "#% to critical strike multiplier"
            | "#% to critical damage bonus"
            | "#% increased critical damage bonus" => true,
            "#% increased attack speed" => item.weapon.is_none(),
            _ => false,
        };
    }
    false
}

fn is_local_item_stat(item: &ParsedItem, lower: &str, matched: Option<&MatchedStat>) -> bool {
    if matched.is_some_and(|s| s.is_local) {
        return true;
    }
    let mut mask = 0u8;
    if let Some(def) = item.defences.as_ref() {
        if def.energy_shield.is_some_and(|v| v > 0) {
            mask |= ActiveDefenceCoverage::ENERGY_SHIELD;
        }
        if def.armour.is_some_and(|v| v > 0) {
            mask |= ActiveDefenceCoverage::ARMOUR;
        }
        if def.evasion.is_some_and(|v| v > 0) {
            mask |= ActiveDefenceCoverage::EVASION;
        }
        if def.ward.is_some_and(|v| v > 0) {
            mask |= ActiveDefenceCoverage::WARD;
        }
        if def.spirit.is_some_and(|v| v > 0) {
            mask |= ActiveDefenceCoverage::SPIRIT;
        }
    }
    let all_defences = ActiveDefenceCoverage(mask);
    if is_local_defence_mod_covered(item, lower, matched, all_defences)
        || is_local_weapon_mod_covered(item, lower, matched, true)
    {
        return true;
    }
    if item.weapon.is_some()
        && (((lower.contains("critical strike chance") || lower.contains("critical hit chance"))
            && !lower.contains("global")
            && !lower.contains("spell"))
            || (lower.contains("accuracy rating") && !lower.contains("global"))
            || lower.contains("physical attack damage leeched as life")
            || lower.contains("physical attack damage leeched as mana")
            || lower.contains("chance to poison on hit"))
    {
        return true;
    }
    if item
        .defences
        .as_ref()
        .is_some_and(|d| d.block_chance.is_some())
        && (lower.contains("chance to block") || lower.contains("block chance"))
        && !lower.contains("spell")
    {
        return true;
    }
    false
}

fn is_non_additive_generic_pseudo(lower: &str) -> bool {
    lower.contains(" more ")
        || lower.contains(" less ")
        || lower.starts_with("every ")
        || lower.contains(" every ")
        || lower.contains("cooldown")
}

fn template_has_summable_placeholder(template: &str) -> bool {
    let slots = scan_template_numeric_slots(template);
    let placeholder_count = slots.iter().filter(|&&is_ph| is_ph).count();
    placeholder_count == 1 || (placeholder_count == 2 && template.contains("# to #"))
}

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn format_auto_pseudo_label(template: &str, value: f64) -> String {
    let cleaned = template
        .trim()
        .replace("(Local)", "")
        .replace("(Global)", "");
    let unit = if cleaned.contains("#%") { "%" } else { "" };
    let without_placeholders = cleaned
        .replace("# to #", "")
        .replace("+#% of ", "")
        .replace("#% of ", "")
        .replace("+#%", "")
        .replace("-#%", "")
        .replace("#%", "")
        .replace("+#", "")
        .replace("-#", "")
        .replace('#', "");
    let collapsed = without_placeholders
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let stripped = strip_ascii_prefix_ci(&collapsed, "to ")
        .or_else(|| strip_ascii_prefix_ci(&collapsed, "increased "))
        .unwrap_or(collapsed.as_str())
        .trim();
    let phrase = if stripped.is_empty() {
        cleaned.trim()
    } else {
        stripped
    };
    let val_str = if (value - value.round()).abs() < 1e-6 {
        format!("{:.0}", value.round())
    } else {
        format!("{value:.1}")
    };
    format!("Total {phrase} ({val_str}{unit})")
}

/// Per-row matching metadata captured alongside each resolved individual
/// [`ModFilter`] so multi-source pseudo detection can validate local/option/sign
/// eligibility without re-matching against [`StatIndex`].
pub(super) struct IndividualModMeta {
    pub(super) lower: String,
    pub(super) is_multiline: bool,
    pub(super) matched: Option<MatchedStat>,
    pub(super) raw_rolled_value: Option<f64>,
    pub(super) has_neg_placeholder: bool,
}

/// Ordered accumulation bucket for non-local additive modifier lines sharing
/// the exact same normalized template and digit-preserving signature.
struct MultiSourcePseudoGroup {
    norm_key: String,
    template_sig: String,
    canonical_template: String,
    count: usize,
    total: f64,
    row_indices: Vec<usize>,
    contributor_stat_ids: Vec<String>,
    has_auto_enabled_constituent: bool,
}

/// Groups eligible non-curated, non-local, non-enchant single-line modifiers by
/// `(normalized_template, template_signature)`.
///
/// Any eligible line that fails catalog matching, resolves to an option stat,
/// uses a negated placeholder, has non-summable placeholder arity, or rolls a
/// negative value poisons both its raw normalized key and its matched template
/// key so [`detect_multi_source_pseudos`] fails closed rather than emitting an
/// inflated partial total.
fn collect_multi_source_groups(
    item: &ParsedItem,
    regular_mods: &[ModFilter],
    metas: &[IndividualModMeta],
) -> (Vec<MultiSourcePseudoGroup>, HashSet<String>) {
    let mut groups: Vec<MultiSourcePseudoGroup> = Vec::new();
    let mut group_index: HashMap<(String, String), usize> = HashMap::new();
    let mut poisoned_norm_keys: HashSet<String> = HashSet::new();

    for (row_idx, (mf, meta)) in regular_mods.iter().zip(metas.iter()).enumerate() {
        if mf.kind == ModKind::Enchant
            || meta.is_multiline
            || is_curated_pseudo_family(item, &meta.lower)
            || is_local_item_stat(item, &meta.lower, meta.matched.as_ref())
            || is_non_additive_generic_pseudo(&meta.lower)
        {
            continue;
        }
        let mod_norm_key = normalize_mod_template(&meta.lower);
        if mod_norm_key.is_empty() {
            continue;
        }
        let Some(hit) = meta.matched.as_ref() else {
            poisoned_norm_keys.insert(mod_norm_key);
            continue;
        };
        let tmpl_key = normalize_mod_template(&hit.template);
        let poison_both = |poisoned: &mut HashSet<String>| {
            poisoned.insert(mod_norm_key.clone());
            if !tmpl_key.is_empty() {
                poisoned.insert(tmpl_key.clone());
            }
        };
        let tmpl_sig = template_signature(&hit.template);
        let mod_tokens = scan_signature_numeric_tokens(&meta.lower);
        if hit.option_id.is_some()
            || hit.inverted
            || meta.has_neg_placeholder
            || !template_has_summable_placeholder(&hit.template)
            || !template_sig_matches_mod_tokens(&tmpl_sig, &mod_tokens)
        {
            poison_both(&mut poisoned_norm_keys);
            continue;
        }
        let Some(val) = meta.raw_rolled_value.filter(|v| v.is_finite() && *v >= 0.0) else {
            poison_both(&mut poisoned_norm_keys);
            continue;
        };

        if tmpl_key.is_empty() {
            continue;
        }
        let lookup = (tmpl_key.clone(), tmpl_sig.clone());
        let idx = *group_index.entry(lookup).or_insert_with(|| {
            let next = groups.len();
            groups.push(MultiSourcePseudoGroup {
                norm_key: tmpl_key,
                template_sig: tmpl_sig,
                canonical_template: hit.template.clone(),
                count: 0,
                total: 0.0,
                row_indices: Vec::new(),
                contributor_stat_ids: Vec::new(),
                has_auto_enabled_constituent: false,
            });
            next
        });
        let g = &mut groups[idx];
        g.count += 1;
        g.total += val;
        g.row_indices.push(row_idx);
        g.contributor_stat_ids.push(hit.stat_id.clone());
        if !matches!(mf.kind, ModKind::Fractured | ModKind::Enchant) && mf.enabled {
            g.has_auto_enabled_constituent = true;
        }
    }
    (groups, poisoned_norm_keys)
}

/// Synthesizes catalog-validated pseudo filters for any non-curated, non-local
/// modifier stacked across two or more lines on a Rare/Magic non-map, non-tablet
/// item.
///
/// Resolves a native `pseudo.*` ID when [`StatIndex`] exposes an exact/stripped
/// numeric match; otherwise emits a `weight` group across non-enchant stat types
/// and fails closed if any contributing stat ID is absent from the resolved
/// terms. When any non-fractured constituent would have auto-enabled, promotes
/// auto-enable to the pseudo and disables those constituent rows to avoid
/// duplicate `and` filters.
pub(super) fn detect_multi_source_pseudos(
    item: &ParsedItem,
    regular_mods: &mut [ModFilter],
    metas: &[IndividualModMeta],
    stat_index: &StatIndex,
    game: Game,
    tolerance: f64,
) -> Vec<ModFilter> {
    if !matches!(item.rarity, ItemRarity::Rare | ItemRarity::Magic)
        || crate::map_danger::is_map_or_waystone(item)
        || is_tablet_item_class(&item.item_class)
        || (game == Game::Poe2 && is_sekhema_relic_item(&item.item_class, &item.base_type))
        || stat_index.is_empty()
    {
        return Vec::new();
    }

    let (groups, poisoned_norm_keys) = collect_multi_source_groups(item, regular_mods, metas);
    let stat_types = weighted_multi_source_stat_types(game);
    let mut out = Vec::new();
    for g in groups {
        if g.count < 2 || g.total <= 0.0 || poisoned_norm_keys.contains(&g.norm_key) {
            continue;
        }
        let (stat_id, weighted_terms) = if let Some(native_id) =
            stat_index.resolve_pseudo_for_mod_template(&g.norm_key, &g.template_sig)
        {
            (Some(native_id), Vec::new())
        } else {
            let terms = stat_index
                .resolve_weighted_terms(&[(g.canonical_template.as_str(), 1.0)], stat_types);
            let term_ids: HashSet<&str> = terms.iter().map(|t| t.stat_id.as_str()).collect();
            let all_covered = !terms.is_empty()
                && g.contributor_stat_ids
                    .iter()
                    .all(|id| term_ids.contains(id.as_str()));
            if !all_covered {
                continue;
            }
            (None, terms)
        };

        if g.has_auto_enabled_constituent {
            for &row_idx in &g.row_indices {
                if !matches!(
                    regular_mods[row_idx].kind,
                    ModKind::Fractured | ModKind::Enchant
                ) {
                    regular_mods[row_idx].enabled = false;
                }
            }
        }

        out.push(ModFilter {
            id: 0,
            stat_id,
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: format_auto_pseudo_label(&g.canonical_template, g.total),
            kind: ModKind::Explicit,
            tier_badge: "PS".to_owned(),
            roll_percentile: None,
            roll_range: None,
            rolled_value: Some(g.total),
            enabled: g.has_auto_enabled_constituent,
            min: Some(scaled_min(g.total, tolerance)),
            max: None,
            is_pseudo: true,
            weighted_terms,
        });
    }
    out
}

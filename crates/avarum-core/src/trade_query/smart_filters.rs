//! Q20 equipment normalization, equipment filter specifications, and smart
//! initial [`ActiveFilters`] construction.

use crate::Game;
use crate::item_parser::{ItemFlag, ItemRarity, ModKind, ParsedItem, ParsedMod, WeaponStats};
use crate::poe2_triage::{
    is_sekhema_relic_item, relic_mod_priority_rank, tablet_mod_priority_rank,
};

use super::desirability::{ModDesirability, gear_mod_desirability};
use super::payload::map_item_class_to_trade_category;
use super::pseudo::{
    ActiveDefenceCoverage, IndividualModMeta, PseudoKind, build_pseudo_candidates,
    contains_ascii_word, contributes_to_dual_ele_chaos_res, contributes_to_pseudo_attrs,
    contributes_to_pseudo_flat_es, contributes_to_pseudo_life, contributes_to_pseudo_rarity,
    contributes_to_pure_chaos_res, contributes_to_pure_ele_res, contributes_to_pure_strength,
    detect_multi_source_pseudos, has_armour_defences, is_local_defence_mod_covered,
    is_local_weapon_mod_covered, is_non_local_scope_phrase, resolve_pseudo_target,
};
use super::relax::default_price_currency_for_game;
use super::stat_index::{StatIndex, normalize_mod_template, skip_number};
use super::{
    ActiveFilters, EquipmentStatKind, EquipmentStatSpec, ModFilter, NormalizedWeaponDps,
    TradeRarityFilter, TradeStatus,
};

/// Returns `true` when `item` can be improved to 20% quality via currency
/// (uncorrupted, non-mirrored, identified, and currently below 20% quality).
pub fn can_normalize_q20(item: &ParsedItem) -> bool {
    !item.has_flag(ItemFlag::Corrupted)
        && !item.has_flag(ItemFlag::Mirrored)
        && !item.has_flag(ItemFlag::Unidentified)
        && !item.has_flag(ItemFlag::Sanctified)
        && item.quality.unwrap_or(0) < 20
}

/// Normalizes a local armour defence value (`Armour`, `Evasion`, `Energy Shield`,
/// `Ward`) to 20% quality using multiplicative quality scaling (PoE 1 3.25+ & PoE 2).
///
/// Items already at `>= 20%` quality, corrupted, or mirrored keep their printed value.
/// Returns `(normalized_value, was_normalized)`.
pub fn normalize_q20_u32(value: u32, current_quality: u8, eligible: bool) -> (u32, bool) {
    if !eligible || current_quality >= 20 || value == 0 {
        return (value, false);
    }
    let q_mult = 1.0 + f64::from(current_quality) / 100.0;
    let scaled = (f64::from(value) * 1.20 / q_mult).round();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let normalized = (scaled as u32).max(value);
    (normalized, normalized != value)
}

/// Normalizes weapon Physical DPS (and thus Total DPS) to 20% quality using
/// multiplicative quality scaling while leaving Elemental and Chaos DPS unchanged.
pub fn normalize_weapon_dps_q20(
    weapon: &WeaponStats,
    current_quality: u8,
    eligible: bool,
) -> NormalizedWeaponDps {
    if !eligible || current_quality >= 20 || weapon.phys_dps <= 0.0 {
        return NormalizedWeaponDps {
            phys_dps: weapon.phys_dps,
            ele_dps: weapon.ele_dps,
            total_dps: weapon.total_dps,
            q20_normalized: false,
        };
    }
    let q_mult = 1.0 + f64::from(current_quality) / 100.0;
    let phys_q20 = (weapon.phys_dps * 1.20 / q_mult).max(weapon.phys_dps);
    let total_q20 = phys_q20 + weapon.ele_dps + weapon.chaos_dps;
    NormalizedWeaponDps {
        phys_dps: phys_q20,
        ele_dps: weapon.ele_dps,
        total_dps: total_q20,
        q20_normalized: (phys_q20 - weapon.phys_dps).abs() >= 0.5,
    }
}

fn push_q20_u32_spec(
    specs: &mut Vec<EquipmentStatSpec>,
    kind: EquipmentStatKind,
    raw: Option<u32>,
    cur_q: u8,
    eligible_q20: bool,
    tolerance: f64,
) {
    let Some(val) = raw.filter(|&v| v > 0) else {
        return;
    };
    let (eff, q20) = normalize_q20_u32(val, cur_q, eligible_q20);
    specs.push(EquipmentStatSpec {
        kind,
        raw_value: f64::from(val),
        effective_value: f64::from(eff),
        q20_normalized: q20,
        default_min: scaled_min(f64::from(eff), tolerance).max(1.0),
    });
}

/// Computes the ordered list of editable equipment-total filter specs (`ES`,
/// `Armour`, `Evasion`, `Ward`, `Block`, `Spirit`, `Total/Phys/Ele DPS`)
/// applicable to `item` in `game`, normalized to 20% quality when eligible.
pub fn equipment_filter_specs(
    item: &ParsedItem,
    game: Game,
    roll_tolerance_pct: u8,
) -> Vec<EquipmentStatSpec> {
    let tolerance = f64::from(roll_tolerance_pct.clamp(50, 100)) / 100.0;
    let cur_q = item.quality.unwrap_or(0);
    let eligible_q20 = can_normalize_q20(item);
    let mut specs = Vec::new();

    if let Some(def) = item.defences.as_ref() {
        push_q20_u32_spec(
            &mut specs,
            EquipmentStatKind::EnergyShield,
            def.energy_shield,
            cur_q,
            eligible_q20,
            tolerance,
        );
        push_q20_u32_spec(
            &mut specs,
            EquipmentStatKind::Armour,
            def.armour,
            cur_q,
            eligible_q20,
            tolerance,
        );
        push_q20_u32_spec(
            &mut specs,
            EquipmentStatKind::Evasion,
            def.evasion,
            cur_q,
            eligible_q20,
            tolerance,
        );
        if game == Game::Poe1 {
            push_q20_u32_spec(
                &mut specs,
                EquipmentStatKind::Ward,
                def.ward,
                cur_q,
                eligible_q20,
                tolerance,
            );
        }
        if let Some(block) = def.block_chance.filter(|&v| v > 0) {
            let val = f64::from(block);
            specs.push(EquipmentStatSpec {
                kind: EquipmentStatKind::Block,
                raw_value: val,
                effective_value: val,
                q20_normalized: false,
                default_min: scaled_min(val, tolerance).max(1.0),
            });
        }
        if game == Game::Poe2
            && let Some(spirit) = def.spirit.filter(|&v| v > 0)
        {
            let val = f64::from(spirit);
            specs.push(EquipmentStatSpec {
                kind: EquipmentStatKind::Spirit,
                raw_value: val,
                effective_value: val,
                q20_normalized: false,
                default_min: scaled_min(val, tolerance).max(1.0),
            });
        }
    }

    if let Some(weapon) = item.weapon.as_ref() {
        let norm = normalize_weapon_dps_q20(weapon, cur_q, eligible_q20);
        for (kind, raw, eff, q20) in [
            (
                EquipmentStatKind::TotalDps,
                weapon.total_dps,
                norm.total_dps,
                norm.q20_normalized,
            ),
            (
                EquipmentStatKind::PhysDps,
                weapon.phys_dps,
                norm.phys_dps,
                norm.q20_normalized,
            ),
            (
                EquipmentStatKind::EleDps,
                weapon.ele_dps,
                norm.ele_dps,
                false,
            ),
        ] {
            if eff > 0.0 {
                specs.push(EquipmentStatSpec {
                    kind,
                    raw_value: raw,
                    effective_value: eff,
                    q20_normalized: q20,
                    default_min: scaled_min(eff, tolerance).max(1.0),
                });
            }
        }
    }

    specs
}

fn slot_es_threshold(item_class: &str) -> u32 {
    match item_class.trim() {
        "Body Armours" => 350,
        "Gloves" | "Boots" => 120,
        _ => 200,
    }
}

fn slot_ar_ev_threshold(item_class: &str) -> u32 {
    match item_class.trim() {
        "Body Armours" => 1_200,
        "Gloves" | "Boots" => 350,
        _ => 500,
    }
}

fn slot_ward_threshold(item_class: &str) -> u32 {
    match item_class.trim() {
        "Body Armours" => 300,
        _ => 150,
    }
}

/// Returns the normal (non-exceptional) maximum rune socket count for a PoE 2
/// `item_class`, or `None` for item classes that do not carry equipment rune
/// sockets (gems, flasks, charms, jewels, waystones, tablets, currencies).
///
/// Mirrors the PoE 2 Exceptional loot-filter slot caps (`3+` on 2-socket slots,
/// `2+` on 1-socket slots, `1+` on 0-socket jewellery and quivers).
pub fn poe2_normal_max_rune_sockets(item_class: &str) -> Option<u8> {
    match item_class.trim() {
        "Body Armours" | "Two Hand Swords" | "Two Hand Axes" | "Two Hand Maces"
        | "Quarterstaves" | "Staves" | "Warstaves" | "Bows" | "Crossbows" | "Talismans" => Some(2),
        "Helmets"
        | "Gloves"
        | "Boots"
        | "Shields"
        | "Tower Shields"
        | "Crest Shields"
        | "Targes"
        | "Bucklers"
        | "Foci"
        | "Focus"
        | "One Hand Swords"
        | "Thrusting One Hand Swords"
        | "One Hand Axes"
        | "One Hand Maces"
        | "Daggers"
        | "Claws"
        | "Flails"
        | "Spears"
        | "Wands"
        | "Sceptres" => Some(1),
        "Amulets" | "Rings" | "Belts" | "Quivers" => Some(0),
        _ => None,
    }
}

pub(super) fn is_ilvl_crafting_base(item: &ParsedItem) -> bool {
    item.rarity == ItemRarity::Normal
        || (matches!(item.rarity, ItemRarity::Rare | ItemRarity::Magic)
            && (item.has_flag(ItemFlag::Fractured)
                || item.has_flag(ItemFlag::Synthesised)
                || !item.influences.is_empty()
                || item.base_type.contains("Cluster Jewel")))
}

/// Builds deterministic, transparent initial [`ActiveFilters`] for a [`ParsedItem`].
#[allow(clippy::too_many_lines)]
pub fn build_smart_filters(
    item: &ParsedItem,
    stat_index: &StatIndex,
    game: Game,
    roll_tolerance_pct: u8,
) -> ActiveFilters {
    let tolerance = f64::from(roll_tolerance_pct.clamp(50, 100)) / 100.0;
    let category = if game == Game::Poe1
        && item.item_class == "Jewels"
        && (item.base_type.contains("Cluster Jewel") || item.cluster_passives.is_some())
    {
        Some("jewel.cluster".to_owned())
    } else {
        map_item_class_to_trade_category(&item.item_class, game)
    };
    let is_boots = item.item_class.eq_ignore_ascii_case("Boots");

    // 1. Q20-normalized equipment totals (computed first so local defence/weapon
    //    explicit mods can be suppressed when covered by an active total filter).
    let eq_specs = equipment_filter_specs(item, game, roll_tolerance_pct);
    let mut min_dps = None;
    let mut min_phys_dps = None;
    let mut min_armour = None;
    let mut min_evasion = None;
    let mut min_es = None;
    let mut min_ward = None;
    let mut min_spirit = None;

    let total_dps_spec = eq_specs
        .iter()
        .find(|s| s.kind == EquipmentStatKind::TotalDps);
    let phys_dps_spec = eq_specs
        .iter()
        .find(|s| s.kind == EquipmentStatKind::PhysDps);
    let is_phys_dominant_weapon = match (phys_dps_spec, total_dps_spec) {
        (Some(p), Some(t)) if t.effective_value > 0.0 => {
            p.effective_value >= 250.0 && (p.effective_value / t.effective_value) >= 0.70
        }
        _ => false,
    };

    if item.rarity == ItemRarity::Rare {
        for spec in &eq_specs {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let eff_u32 = spec.effective_value.round() as u32;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let def_u32 = spec.default_min.round().max(1.0) as u32;
            match spec.kind {
                EquipmentStatKind::EnergyShield
                    if eff_u32 >= slot_es_threshold(&item.item_class) =>
                {
                    min_es = Some(def_u32);
                }
                EquipmentStatKind::Armour if eff_u32 >= slot_ar_ev_threshold(&item.item_class) => {
                    min_armour = Some(def_u32);
                }
                EquipmentStatKind::Evasion if eff_u32 >= slot_ar_ev_threshold(&item.item_class) => {
                    min_evasion = Some(def_u32);
                }
                EquipmentStatKind::Ward
                    if game == Game::Poe1 && eff_u32 >= slot_ward_threshold(&item.item_class) =>
                {
                    min_ward = Some(def_u32);
                }
                EquipmentStatKind::Spirit if game == Game::Poe2 && eff_u32 >= 40 => {
                    min_spirit = Some(def_u32);
                }
                EquipmentStatKind::PhysDps if is_phys_dominant_weapon => {
                    min_phys_dps = Some(spec.default_min);
                }
                EquipmentStatKind::TotalDps
                    if !is_phys_dominant_weapon && spec.effective_value >= 300.0 =>
                {
                    min_dps = Some(spec.default_min);
                }
                _ => {}
            }
        }
    }

    let mut pseudo_mods = Vec::new();

    // 2. Catalog-validated pseudo-mods (PoE 1 & PoE 2 native `pseudo.*`, with
    //    `weight` fallback when a game's catalog lacks a native pseudo entry).
    let mut pseudo_covers_ele_res = false;
    let mut pseudo_covers_chaos_res = false;
    let mut pseudo_covers_life = false;
    let mut pseudo_covers_flat_es = false;
    let mut pseudo_covers_rarity = false;
    let mut pseudo_covers_attrs = false;
    if matches!(item.rarity, ItemRarity::Rare | ItemRarity::Magic)
        && item.map.is_none()
        && !item.base_type.contains("Cluster Jewel")
        && item.cluster_passives.is_none()
    {
        let (candidates, used_templates) = build_pseudo_candidates(item, game);
        for cand in candidates {
            let Some((stat_id, weighted_terms)) =
                resolve_pseudo_target(item, &cand, &used_templates, stat_index, game)
            else {
                continue;
            };
            if cand.auto_enable {
                match cand.kind {
                    PseudoKind::TotalEleRes => pseudo_covers_ele_res = true,
                    PseudoKind::TotalChaosRes => pseudo_covers_chaos_res = true,
                    PseudoKind::TotalLife => pseudo_covers_life = true,
                    PseudoKind::TotalFlatEs => pseudo_covers_flat_es = true,
                    PseudoKind::TotalRarity => pseudo_covers_rarity = true,
                    PseudoKind::TotalAttributes => pseudo_covers_attrs = true,
                    _ => {}
                }
            }
            let min = if cand.exact_min {
                Some(cand.value)
            } else {
                Some(scaled_min(cand.value, tolerance))
            };
            pseudo_mods.push(ModFilter {
                id: 0,
                stat_id,
                alt_stat_ids: Vec::new(),
                option_id: None,
                label: format!("{} ({:.0}{})", cand.label, cand.value, cand.unit),
                kind: ModKind::Explicit,
                tier_badge: "PS".to_owned(),
                roll_percentile: None,
                roll_range: None,
                rolled_value: Some(cand.value),
                enabled: cand.auto_enable,
                min,
                max: None,
                is_pseudo: true,
                weighted_terms,
            });
        }
    }

    // 3. Individual item modifiers (merging adjacent lines that form one multi-line GGG stat).
    let mut regular_mods = Vec::new();
    let mut regular_metas = Vec::new();
    let mut mod_idx = 0usize;
    while mod_idx < item.mods.len() {
        let m = &item.mods[mod_idx];
        let lower_single = m.text.to_ascii_lowercase();
        let prefer_local_single = should_prefer_local_stat(item, &lower_single);
        let single_match = stat_index.match_mod(m, prefer_local_single);

        let mut merged_mod: Option<ParsedMod> = None;
        let mut matched = single_match;
        if mod_idx + 1 < item.mods.len() {
            let next = &item.mods[mod_idx + 1];
            let kinds_compatible = next.kind == m.kind
                || (m.kind == ModKind::Explicit
                    && matches!(
                        next.kind,
                        ModKind::Crafted
                            | ModKind::Implicit
                            | ModKind::Enchant
                            | ModKind::Fractured
                            | ModKind::Scourge
                            | ModKind::Rune
                            | ModKind::Desecrated
                    ));
            if kinds_compatible {
                let next_lower = next.text.to_ascii_lowercase();
                let next_matches_alone = matched.is_some()
                    && !is_tablet_uses_remaining_mod(&next_lower)
                    && stat_index
                        .match_mod(next, should_prefer_local_stat(item, &next_lower))
                        .is_some_and(|hit| !hit.stat_id.starts_with("pseudo."));
                if !next_matches_alone {
                    let mut combined_values = m.values.clone();
                    combined_values.extend_from_slice(&next.values);
                    let combined = ParsedMod {
                        kind: next.kind,
                        text: format!("{}\n{}", m.text, next.text),
                        values: combined_values,
                        tier: merge_mod_tiers(m.tier.as_ref(), next.tier.as_ref()),
                    };
                    let combined_lower = combined.text.to_ascii_lowercase();
                    let prefer_local_combined = should_prefer_local_stat(item, &combined_lower);
                    if let Some(hit) = stat_index.match_mod(&combined, prefer_local_combined) {
                        matched = Some(hit);
                        merged_mod = Some(combined);
                        mod_idx += 1;
                    }
                }
            }
        }

        let active_mod = merged_mod.as_ref().unwrap_or(m);
        let lower = active_mod.text.to_ascii_lowercase();
        let ranges_slice = active_mod
            .tier
            .as_ref()
            .map_or(&[][..], |t| t.ranges.as_slice());
        let (raw_rolled_value, raw_roll_range) = extract_stat_value_and_range(
            &active_mod.text,
            &active_mod.values,
            ranges_slice,
            matched.as_ref().map(|s| s.template.as_str()),
        );
        let has_neg_placeholder = matched
            .as_ref()
            .is_some_and(|s| template_has_neg_placeholder(&s.template));
        let is_inverted = matched.as_ref().is_some_and(|s| s.inverted);
        let rolled_value = raw_rolled_value.map(|v| {
            if is_inverted {
                -v.abs()
            } else if has_neg_placeholder {
                v.abs()
            } else {
                v
            }
        });
        let roll_range = raw_roll_range.map(|(lo, hi)| {
            if is_inverted {
                if lo >= 0.0 && hi >= 0.0 {
                    let a = -hi;
                    let b = -lo;
                    if a <= b { (a, b) } else { (b, a) }
                } else if lo <= hi {
                    (lo, hi)
                } else {
                    (hi, lo)
                }
            } else if has_neg_placeholder {
                let a = lo.abs();
                let b = hi.abs();
                if a <= b { (a, b) } else { (b, a) }
            } else {
                (lo, hi)
            }
        });

        let tier_badge = active_mod
            .tier
            .as_ref()
            .and_then(crate::item_parser::ModTier::badge_label)
            .unwrap_or_else(|| active_mod.kind.short_code().to_owned());
        let roll_percentile = active_mod.tier.as_ref().and_then(|t| t.roll_percentile);

        let armour_defences = item.defences.as_ref();
        let is_rare_armour = item.rarity == ItemRarity::Rare && armour_defences.is_some();
        let defence_coverage = ActiveDefenceCoverage(
            if min_es.is_some()
                || (is_rare_armour
                    && armour_defences.is_some_and(|d| d.energy_shield.is_some_and(|v| v > 0)))
            {
                ActiveDefenceCoverage::ENERGY_SHIELD
            } else {
                0
            } | if min_armour.is_some()
                || (is_rare_armour
                    && armour_defences.is_some_and(|d| d.armour.is_some_and(|v| v > 0)))
            {
                ActiveDefenceCoverage::ARMOUR
            } else {
                0
            } | if min_evasion.is_some()
                || (is_rare_armour
                    && armour_defences.is_some_and(|d| d.evasion.is_some_and(|v| v > 0)))
            {
                ActiveDefenceCoverage::EVASION
            } else {
                0
            } | if min_ward.is_some()
                || (is_rare_armour
                    && armour_defences.is_some_and(|d| d.ward.is_some_and(|v| v > 0)))
            {
                ActiveDefenceCoverage::WARD
            } else {
                0
            } | if min_spirit.is_some() {
                ActiveDefenceCoverage::SPIRIT
            } else {
                0
            },
        );

        let covered_by_aggregate = (pseudo_covers_ele_res && contributes_to_pure_ele_res(&lower))
            || (pseudo_covers_chaos_res && contributes_to_pure_chaos_res(&lower))
            || (pseudo_covers_ele_res
                && pseudo_covers_chaos_res
                && contributes_to_dual_ele_chaos_res(&lower))
            || (pseudo_covers_life
                && (contributes_to_pseudo_life(&lower) || contributes_to_pure_strength(&lower)))
            || (pseudo_covers_flat_es && contributes_to_pseudo_flat_es(&lower))
            || (pseudo_covers_rarity && contributes_to_pseudo_rarity(&lower))
            || (pseudo_covers_attrs && contributes_to_pseudo_attrs(&lower))
            || is_local_defence_mod_covered(item, &lower, matched.as_ref(), defence_coverage)
            || is_local_weapon_mod_covered(
                item,
                &lower,
                matched.as_ref(),
                min_dps.is_some() || min_phys_dps.is_some(),
            );

        let enabled = matched.is_some()
            && should_auto_enable_mod(
                item,
                game,
                active_mod,
                &lower,
                is_boots,
                covered_by_aggregate,
            );

        let (min, max) = if matched.as_ref().is_some_and(|s| s.option_id.is_some()) {
            (None, None)
        } else {
            compute_mod_filter_bounds(
                active_mod.kind,
                &lower,
                rolled_value,
                roll_range,
                item.rarity != ItemRarity::Unique,
                has_neg_placeholder,
                tolerance,
                is_tablet_item_class(&item.item_class)
                    || (game == Game::Poe2
                        && is_sekhema_relic_item(&item.item_class, &item.base_type)),
            )
        };

        let is_multiline = active_mod.text.contains('\n');
        regular_mods.push(ModFilter {
            id: 0,
            stat_id: matched.as_ref().map(|s| s.stat_id.clone()),
            alt_stat_ids: matched
                .as_ref()
                .map_or_else(Vec::new, |s| s.alt_stat_ids.clone()),
            option_id: matched.as_ref().and_then(|s| s.option_id),
            label: active_mod.text.clone(),
            kind: active_mod.kind,
            tier_badge,
            roll_percentile,
            roll_range,
            rolled_value,
            enabled,
            min,
            max,
            is_pseudo: false,
            weighted_terms: Vec::new(),
        });
        regular_metas.push(IndividualModMeta {
            lower,
            is_multiline,
            matched,
            raw_rolled_value,
            has_neg_placeholder,
        });
        mod_idx += 1;
    }

    // 4. Auto-detected multi-source pseudos for any other stacked non-local stat (2+ lines).
    let auto_pseudos = detect_multi_source_pseudos(
        item,
        &mut regular_mods,
        &regular_metas,
        stat_index,
        game,
        tolerance,
    );
    pseudo_mods.extend(auto_pseudos);

    let mut mods = Vec::with_capacity(pseudo_mods.len() + regular_mods.len());
    for (id, mut mf) in pseudo_mods.into_iter().chain(regular_mods).enumerate() {
        mf.id = id;
        mods.push(mf);
    }

    let min_links = (item.max_links() >= 5).then_some(item.max_links());
    let min_sockets =
        (game == Game::Poe2 && item.rarity != ItemRarity::Gem && !item.is_commodity())
            .then(|| {
                let normal_max = poe2_normal_max_rune_sockets(&item.item_class)?;
                let rune_sockets = item.sockets.as_ref()?.rune_sockets;
                (rune_sockets > normal_max).then_some(rune_sockets)
            })
            .flatten();
    let min_quality =
        (game == Game::Poe2 && item.rarity != ItemRarity::Gem && !item.is_commodity())
            .then(|| item.quality.filter(|&q| q > 20))
            .flatten();
    let min_ilvl = if is_ilvl_crafting_base(item)
        && item.item_level.is_some_and(|lvl| lvl >= 84)
        && !item.is_commodity()
    {
        item.item_level
    } else {
        None
    };

    let (min_gem_level, min_gem_quality) = match item.gem.as_ref() {
        Some(g) => (Some(g.level), (g.quality >= 15).then_some(g.quality)),
        None => (None, None),
    };
    let min_gem_sockets = (game == Game::Poe2 && item.rarity == ItemRarity::Gem)
        .then(|| item.sockets.as_ref().map(|s| s.count).filter(|&c| c >= 3))
        .flatten();

    let is_identified_magic =
        item.rarity == ItemRarity::Magic && !item.has_flag(ItemFlag::Unidentified);
    let (resolved_base_type, gem_discriminator) = if item.rarity == ItemRarity::Gem {
        match stat_index.resolve_gem_type(&item.name) {
            Some((base_opt, disc)) => (Some(base_opt.to_owned()), Some(disc.to_owned())),
            None => (None, None),
        }
    } else if is_identified_magic {
        let resolved = if item.has_clean_base_type() {
            Some(item.base_type.clone())
        } else {
            stat_index
                .resolve_base_type(&item.base_type)
                .map(str::to_owned)
        };
        (resolved, None)
    } else {
        (None, None)
    };
    let effective_base = resolved_base_type.as_deref().or_else(|| {
        (!is_identified_magic && !item.base_type.is_empty()).then_some(&item.base_type)
    });
    let is_identity_base = effective_base.is_some_and(|b| b.contains("Cluster Jewel"))
        || item.item_class.ends_with("Flasks")
        || is_tablet_item_class(&item.item_class)
        || (game == Game::Poe2 && is_sekhema_relic_item(&item.item_class, &item.base_type))
        || matches!(
            item.item_class.as_str(),
            "Tinctures" | "Charms" | "Maps" | "Waystones" | "Captured Beasts"
        );
    let match_base_type = effective_base.is_some()
        && (matches!(item.rarity, ItemRarity::Unique | ItemRarity::Normal)
            || is_identity_base
            || (category.is_none() && !item.is_commodity() && item.rarity != ItemRarity::Gem));

    let map_tier = (item.rarity != ItemRarity::Unique)
        .then(|| {
            item.map.as_ref().and_then(|m| match game {
                Game::Poe1 => m.map_tier,
                Game::Poe2 => m.waystone_tier,
            })
        })
        .flatten();
    let map_blighted = (game == Game::Poe1 && item.has_flag(ItemFlag::Blighted)).then_some(true);
    let map_uberblighted =
        (game == Game::Poe1 && item.has_flag(ItemFlag::BlightRavaged)).then_some(true);

    let rarity = if item.is_commodity() {
        None
    } else {
        match item.rarity {
            ItemRarity::Normal => Some(TradeRarityFilter::Normal),
            ItemRarity::Magic => Some(TradeRarityFilter::Magic),
            ItemRarity::Rare => Some(TradeRarityFilter::NonUnique),
            _ => None,
        }
    };
    let corrupted = if item.has_flag(ItemFlag::Corrupted) {
        Some(true)
    } else if !item.is_commodity()
        && matches!(
            item.rarity,
            ItemRarity::Normal
                | ItemRarity::Magic
                | ItemRarity::Rare
                | ItemRarity::Unique
                | ItemRarity::Gem
        )
    {
        Some(false)
    } else {
        None
    };

    let is_unid_unique = item.rarity == ItemRarity::Unique && item.has_flag(ItemFlag::Unidentified);
    let catalog_uniques = if is_unid_unique && !item.base_type.is_empty() {
        stat_index.uniques_for_base(&item.base_type)
    } else {
        &[]
    };
    let selected_unique_name = if catalog_uniques.len() == 1 {
        Some(catalog_uniques[0].clone())
    } else {
        None
    };
    let (min_ilvl, max_ilvl) = if let Some(ref uname) = selected_unique_name {
        crate::unid_unique::ilvl_bounds_for_unid_unique(game, uname, item.item_level)
    } else {
        (min_ilvl, None)
    };
    let identified = item.has_flag(ItemFlag::Unidentified).then_some(false);
    let auto_search = !item.is_commodity()
        && item.gem.as_ref().is_none_or(|g| g.imbued_support.is_none())
        && !(is_unid_unique && catalog_uniques.len() != 1)
        && matches!(
            item.rarity,
            ItemRarity::Normal
                | ItemRarity::Magic
                | ItemRarity::Rare
                | ItemRarity::Unique
                | ItemRarity::Gem
        );

    ActiveFilters {
        match_base_type,
        rarity,
        resolved_base_type,
        gem_discriminator,
        category,
        map_tier,
        map_blighted,
        map_uberblighted,
        selected_unique_name,
        identified,
        min_ilvl,
        max_ilvl,
        min_links,
        min_sockets,
        min_quality,
        corrupted,
        fractured: item.has_flag(ItemFlag::Fractured).then_some(true),
        synthesised: item.has_flag(ItemFlag::Synthesised).then_some(true),
        min_gem_level,
        min_gem_quality,
        min_gem_sockets,
        min_dps,
        max_dps: None,
        min_pdps: min_phys_dps,
        max_pdps: None,
        min_edps: None,
        max_edps: None,
        min_armour,
        max_armour: None,
        min_evasion,
        max_evasion: None,
        min_es,
        max_es: None,
        min_ward,
        max_ward: None,
        min_block: None,
        max_block: None,
        min_spirit,
        max_spirit: None,
        status: TradeStatus::InstantBuyout,
        price_currency: default_price_currency_for_game(game).map(str::to_owned),
        auto_search,
        mods,
    }
}

pub(super) fn is_tablet_item_class(item_class: &str) -> bool {
    matches!(item_class, "Precursor Tablets" | "Tablets" | "Tablet")
}

fn is_tablet_uses_remaining_mod(lower: &str) -> bool {
    lower.contains("uses remaining") || lower.contains("use remaining")
}

pub(super) fn is_locked_tablet_uses(m: &ModFilter) -> bool {
    m.kind == ModKind::Implicit && is_tablet_uses_remaining_mod(&m.label.to_ascii_lowercase())
}

fn is_high_value_tablet_explicit_mod(lower: &str) -> bool {
    tablet_mod_priority_rank(lower) < 2
}

fn should_auto_enable_mod(
    item: &ParsedItem,
    game: Game,
    m: &ParsedMod,
    lower: &str,
    is_boots: bool,
    covered_by_aggregate: bool,
) -> bool {
    if m.kind == ModKind::Implicit && is_tablet_uses_remaining_mod(lower) {
        return true;
    }
    if matches!(item.rarity, ItemRarity::Rare | ItemRarity::Magic)
        && (m.kind == ModKind::Fractured || m.kind == ModKind::Enchant)
    {
        return true;
    }
    if covered_by_aggregate {
        return false;
    }
    match item.rarity {
        ItemRarity::Unique => {
            if item.has_flag(ItemFlag::Corrupted) && m.kind == ModKind::Implicit {
                return true;
            }
            m.tier
                .as_ref()
                .and_then(|t| t.roll_percentile)
                .is_some_and(|p| p >= 0.75)
        }
        ItemRarity::Rare | ItemRarity::Magic => {
            if m.kind == ModKind::Crafted {
                return false;
            }
            if is_tablet_item_class(&item.item_class) && m.kind == ModKind::Explicit {
                return is_high_value_tablet_explicit_mod(lower);
            }
            if game == Game::Poe2
                && is_sekhema_relic_item(&item.item_class, &item.base_type)
                && m.kind == ModKind::Explicit
            {
                return relic_mod_priority_rank(lower) < 2;
            }
            if is_boots && lower.contains("movement speed") {
                return true;
            }
            if item.base_type.contains("Cluster Jewel")
                && m.text.starts_with("1 Added Passive Skill is ")
            {
                return true;
            }
            let tier = m.tier.as_ref().and_then(|t| t.tier);
            match gear_mod_desirability(item, lower) {
                ModDesirability::High => tier.is_some_and(|t| t <= 2),
                ModDesirability::Standard => tier.is_some_and(|t| t <= 1),
                ModDesirability::Low => false,
            }
        }
        _ => false,
    }
}

fn merge_mod_tiers(
    first: Option<&crate::item_parser::ModTier>,
    second: Option<&crate::item_parser::ModTier>,
) -> Option<crate::item_parser::ModTier> {
    match (first, second) {
        (Some(a), Some(b)) => {
            let mut ranges = a.ranges.clone();
            ranges.extend_from_slice(&b.ranges);
            let roll_percentile = match (a.roll_percentile, b.roll_percentile) {
                (Some(p1), Some(p2)) => Some(f64::midpoint(p1, p2)),
                (Some(p), None) | (None, Some(p)) => Some(p),
                (None, None) => None,
            };
            Some(crate::item_parser::ModTier {
                slot: a.slot.or(b.slot),
                tier: a.tier.or(b.tier),
                name: a.name.clone().or_else(|| b.name.clone()),
                tags: if a.tags.is_empty() {
                    b.tags.clone()
                } else {
                    a.tags.clone()
                },
                ranges,
                roll_percentile,
                group: a.group.or(b.group),
            })
        }
        (Some(t), None) | (None, Some(t)) => Some(t.clone()),
        (None, None) => None,
    }
}

fn template_has_neg_placeholder(template: &str) -> bool {
    let bytes = template.as_bytes();
    bytes
        .windows(2)
        .enumerate()
        .any(|(i, w)| w == b"-#" && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()))
}

/// Scans `template` for numeric tokens, returning `true` for `#` placeholders
/// and `false` for fixed numeric constants (e.g. `15`, `4`, `30`).
pub(super) fn scan_template_numeric_slots(template: &str) -> Vec<bool> {
    let trimmed = template.trim().replace("(Local)", "");
    let bytes = trimmed.as_bytes();
    let mut slots = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let is_signed = (bytes[i] == b'+' || bytes[i] == b'-')
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_digit() || bytes[i + 1] == b'#')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());

        if is_signed {
            i += 1;
            if bytes[i] == b'#' {
                slots.push(true);
                i += 1;
            } else {
                skip_number(bytes, &mut i);
                slots.push(false);
            }
            continue;
        }

        if bytes[i] == b'#' {
            slots.push(true);
            i += 1;
            continue;
        }

        if bytes[i].is_ascii_digit() {
            skip_number(bytes, &mut i);
            slots.push(false);
            continue;
        }

        let ch = trimmed[i..].chars().next().unwrap_or('\0');
        i += ch.len_utf8();
    }
    slots
}

fn extract_stat_value_and_range(
    mod_text: &str,
    values: &[f64],
    ranges: &[(f64, f64)],
    template: Option<&str>,
) -> (Option<f64>, Option<(f64, f64)>) {
    if let Some(tmpl) = template {
        let slots = scan_template_numeric_slots(tmpl);
        let placeholder_count = slots.iter().filter(|&&is_ph| is_ph).count();
        if placeholder_count == 0 {
            return (None, None);
        }
        let is_range_tmpl = tmpl.contains("# to #");
        let ph_vals: Vec<f64> = if slots.len() == values.len() {
            values
                .iter()
                .zip(slots.iter())
                .filter_map(|(&v, &is_ph)| is_ph.then_some(v))
                .collect()
        } else {
            values.to_vec()
        };
        let rolled_value = if ph_vals.is_empty() {
            None
        } else if is_range_tmpl && ph_vals.len() >= 2 {
            Some(f64::midpoint(ph_vals[0], ph_vals[1]))
        } else {
            ph_vals.first().copied()
        };
        let roll_range = if is_range_tmpl && ranges.len() >= 2 {
            Some((
                f64::midpoint(ranges[0].0, ranges[1].0),
                f64::midpoint(ranges[0].1, ranges[1].1),
            ))
        } else if is_range_tmpl && ranges.len() == 1 && ph_vals.len() >= 2 {
            let (lo, hi) = ranges[0];
            let (min_r, max_r) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            let v0_in = ph_vals[0] >= min_r - 1e-6 && ph_vals[0] <= max_r + 1e-6;
            let v1_in = ph_vals[1] >= min_r - 1e-6 && ph_vals[1] <= max_r + 1e-6;
            if v1_in && !v0_in {
                Some((
                    f64::midpoint(ph_vals[0], min_r),
                    f64::midpoint(ph_vals[0], max_r),
                ))
            } else if v0_in && !v1_in {
                Some((
                    f64::midpoint(min_r, ph_vals[1]),
                    f64::midpoint(max_r, ph_vals[1]),
                ))
            } else {
                Some((min_r, max_r))
            }
        } else {
            ranges.first().copied()
        };
        return (rolled_value, roll_range);
    }

    let is_range_text = normalize_mod_template(mod_text).contains("# to #");
    let rolled_value = if is_range_text && values.len() >= 2 {
        Some(f64::midpoint(values[0], values[1]))
    } else {
        values.first().copied()
    };
    let roll_range = if is_range_text && ranges.len() >= 2 {
        Some((
            f64::midpoint(ranges[0].0, ranges[1].0),
            f64::midpoint(ranges[0].1, ranges[1].1),
        ))
    } else {
        ranges.first().copied()
    };
    (rolled_value, roll_range)
}

pub(super) fn is_discrete_tier_mod(lower: &str) -> bool {
    lower.contains("to level of ")
        || lower.contains("additional arrow")
        || lower.contains("additional projectile")
        || lower.contains("additional curse")
        || lower.contains("additional target")
        || lower.contains("to maximum ")
            && (lower.contains("charge") || lower.contains("resistance"))
        || lower.contains("abyssal socket")
        || lower.contains("chain ")
        || lower.contains("pierce ")
}

fn tier_floor_for_positive(roll_range: Option<(f64, f64)>, abs_val: f64) -> Option<f64> {
    let (r0, r1) = roll_range?;
    let (min_r, max_r) = (r0.min(r1), r0.max(r1));
    (min_r.is_finite()
        && max_r.is_finite()
        && min_r > 0.0
        && min_r <= abs_val + 1e-6
        && abs_val <= max_r + 1e-6)
        .then(|| min_r.min(abs_val))
}

fn tier_ceiling_for_negative(roll_range: Option<(f64, f64)>, val: f64) -> Option<f64> {
    let (r0, r1) = roll_range?;
    let (min_r, max_r) = (r0.min(r1), r0.max(r1));
    (min_r.is_finite()
        && max_r.is_finite()
        && max_r < 0.0
        && min_r - 1e-6 <= val
        && val <= max_r + 1e-6)
        .then(|| max_r.max(val))
}

/// Computes initial `(min, max)` trade filter bounds for a modifier roll.
///
/// For non-unique items carrying a parsed tier roll bracket (`roll_range`),
/// defaults to the bracket floor (or bracket ceiling for negative `+#` rolls)
/// when the rolled value falls within the bracket, avoiding flat percentage
/// downgrades into lower tiers while falling back to percentage `tolerance`
/// for uniques, pseudo-mods, out-of-bracket rolls (such as Sanctified or
/// Reflecting Mist items), and copies without tier ranges.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_mod_filter_bounds(
    kind: ModKind,
    lower: &str,
    rolled_value: Option<f64>,
    roll_range: Option<(f64, f64)>,
    use_tier_floor: bool,
    has_neg_placeholder: bool,
    tolerance: f64,
    is_tablet: bool,
) -> (Option<f64>, Option<f64>) {
    let Some(val) = rolled_value else {
        return (None, None);
    };
    if kind == ModKind::Implicit && is_tablet_uses_remaining_mod(lower) {
        return (Some(val), None);
    }
    if kind == ModKind::Enchant {
        if lower.starts_with("adds ") && lower.contains(" passive skill") {
            return (Some(val), Some(val));
        }
        if lower.contains("added passive skill") && lower.contains("jewel socket") {
            return (Some(val), None);
        }
    }
    if has_neg_placeholder || val >= 0.0 {
        let abs_val = val.abs();
        let is_whole = (abs_val - abs_val.round()).abs() < 1e-6;
        let lo = if is_whole && (abs_val <= 3.0 || (abs_val <= 10.0 && is_discrete_tier_mod(lower)))
        {
            abs_val.round()
        } else if use_tier_floor
            && let Some(mut floor_val) = tier_floor_for_positive(roll_range, abs_val)
        {
            if is_tablet && abs_val >= 1.0 {
                floor_val = floor_val.max(1.0);
            }
            floor_val
        } else if abs_val > 0.0 && abs_val < 1.0 {
            ((abs_val * tolerance * 10.0).floor() / 10.0)
                .max(0.1)
                .min(abs_val)
        } else {
            let mut scaled = scaled_min(abs_val, tolerance);
            if is_tablet && abs_val >= 1.0 {
                scaled = scaled.max(1.0);
            }
            scaled
        };
        (Some(lo), None)
    } else {
        // Negative roll on a `+#` stat (e.g. Kalandra reflected ring or Ventor's Gamble):
        // bound with `max` so searches match equally or more negative rolls instead of positive ones.
        let hi =
            if use_tier_floor && let Some(ceil_val) = tier_ceiling_for_negative(roll_range, val) {
                ceil_val
            } else {
                (val * tolerance).ceil()
            };
        (None, Some(hi))
    }
}

/// Returns `true` when a modifier on `item` should prefer `(local)` stat catalog
/// entries over global equivalents.
pub(super) fn should_prefer_local_stat(item: &ParsedItem, lower_mod: &str) -> bool {
    if lower_mod.contains("global") || is_non_local_scope_phrase(lower_mod) {
        return false;
    }
    if item.weapon.is_some()
        && (lower_mod.contains("physical damage")
            || lower_mod.contains("attack speed")
            || lower_mod.contains("critical strike chance")
            || lower_mod.contains("critical hit chance")
            || lower_mod.contains("accuracy rating")
            || lower_mod.contains("physical attack damage leeched as life")
            || lower_mod.contains("physical attack damage leeched as mana")
            || lower_mod.contains("chance to poison on hit")
            || (lower_mod.starts_with("adds ")
                && lower_mod.contains(" damage")
                && !lower_mod.contains("to spells")
                && !lower_mod.contains("to attacks")))
    {
        return true;
    }
    let is_global_pct_es =
        lower_mod.contains("increased") && lower_mod.contains("maximum energy shield");
    if has_armour_defences(item)
        && !is_global_pct_es
        && (lower_mod.contains("armour")
            || lower_mod.contains("evasion")
            || lower_mod.contains("energy shield")
            || lower_mod.contains("ward"))
    {
        return true;
    }
    if let Some(def) = item.defences.as_ref() {
        if def.block_chance.is_some()
            && (lower_mod.contains("chance to block") || lower_mod.contains("block chance"))
        {
            return true;
        }
        if def.spirit.is_some()
            && contains_ascii_word(lower_mod, "spirit")
            && !lower_mod.contains("reservation")
            && !lower_mod.contains("efficiency")
        {
            return true;
        }
    }
    false
}

pub(super) fn scaled_min(value: f64, tolerance: f64) -> f64 {
    if value >= 0.0 {
        (value * tolerance).floor()
    } else {
        (value / tolerance).floor()
    }
}

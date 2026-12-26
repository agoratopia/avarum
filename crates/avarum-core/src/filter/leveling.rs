//! Data-driven RePoE campaign leveling compiler for Path of Exile 1 and Path of Exile 2.
//!
//! Generates `AreaLevel` progression bands dynamically from [`FilterEconomyBoard::base_catalog`]
//! (`drop_level`, `item_class_id`, `defense_archetype`, `weapon_archetype`) and [`ClassResolver`]
//! with zero hand-maintained per-act item lists. Every emitted rule is strictly bounded below
//! the endgame area gate (`AreaLevel < 68` for PoE 1, `AreaLevel < 65` for PoE 2) so leveling
//! cleanly hands off into endgame mapping/waystones.

use std::collections::{BTreeMap, BTreeSet};

use crate::Game;
use crate::filter_economy::{BaseItemCatalogEntry, FilterEconomyBoard};
use crate::filter_profile::{FilterProfile, normalize_socket_colours};

use crate::filter::class_map::ClassResolver;
use crate::filter::ir::{CompareOp, Condition, FilterDocument, Rarity, RuleBlock};
use crate::filter::themes::ThemePalette;
use crate::filter_economy::{is_dev_placeholder_name, is_poe2_verisium_base_name};

fn is_excluded_catalog_name(game: Game, name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || is_dev_placeholder_name(trimmed)
        || (game == Game::Poe2
            && (is_poe2_verisium_base_name(trimmed) || trimmed.eq_ignore_ascii_case("Ring")))
}

/// Number of area levels a campaign base tier stays visible after the next tier unlocks.
const BAND_OVERLAP_LEVELS: u16 = 6;

/// Early Act 1 safety area threshold where starter drops stay visible regardless of archetype.
const EARLY_ACT1_AREA_LEVEL: u16 = 12;

/// PoE 1 identified movement-speed boot prefix names.
const POE1_MOVEMENT_SPEED_MODS: &[&str] = &[
    "Runner's",
    "Sprinter's",
    "Stallion's",
    "Gazelle's",
    "Cheetah's",
];

/// Armour classes driven by `defense_archetype` (excluding Boots, which are always shown as rares).
const ARMOUR_NON_BOOT_CLASSES: &[&str] = &["Body Armour", "Helmet", "Gloves"];

/// All four wearable armour slot class IDs.
const ARMOUR_SLOTS: &[&str] = &["Body Armour", "Helmet", "Gloves", "Boots"];

/// Defensive offhand classes for `game` that carry both `weapon_archetype` and `defense_archetype`.
const fn defensive_offhand_classes(game: Game) -> &'static [&'static str] {
    match game {
        Game::Poe1 => &["Shield"],
        Game::Poe2 => &["TowerShield", "CrestShield", "Targe", "Buckler", "Focus"],
    }
}

/// Pure PoE 1 weapon/offhand classes (all weapon archetypes plus Shield/Quiver).
const POE1_WEAPON_CLASS_IDS: &[&str] = &[
    "Bow",
    "Claw",
    "Dagger",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Quiver",
    "Rune Dagger",
    "Sceptre",
    "Shield",
    "Staff",
    "Thrusting One Hand Sword",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "Wand",
    "Warstaff",
];

/// Pure PoE 2 weapon/offhand classes matching selectable PoE 2 leveling weapon archetypes.
const POE2_WEAPON_CLASS_IDS: &[&str] = &[
    "Bow",
    "Buckler",
    "CrestShield",
    "Crossbow",
    "Flail",
    "Focus",
    "One Hand Mace",
    "Quiver",
    "Sceptre",
    "Spear",
    "Staff",
    "Talisman",
    "Targe",
    "TowerShield",
    "Two Hand Mace",
    "Wand",
    "Warstaff",
];

/// Game-specific class slices and endgame area gate passed to the leveling emitters.
#[derive(Debug, Clone, Copy)]
pub struct LevelingScope<'a> {
    /// Endgame area level threshold (`68` for PoE 1, `65` for PoE 2).
    pub area_gate: u16,
    /// Wearable/wieldable armour and weapon class IDs (used for PoE 2 salvage).
    pub armour_weapon_classes: &'a [&'a str],
    /// Hideable gear class IDs covered by Act 1 safety and campaign cleanup.
    pub hideable_gear_classes: &'a [&'a str],
    /// Non-gear progression class IDs kept visible below `area_gate`.
    pub extra_campaign_classes: &'a [&'a str],
}

/// Emits PoE 1 campaign leveling rules (`AreaLevel < scope.area_gate`) before Step 11.
///
/// Only called when `profile.leveling.enabled` is `true`.
pub fn emit_poe1_leveling(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
    scope: LevelingScope<'_>,
) {
    let selected_weapons = normalized_slug_set(&profile.leveling.weapon_archetypes);
    let selected_defenses = normalized_slug_set(&profile.leveling.defense_archetypes);
    let area_gate = scope.area_gate;

    // 1. PoE 1 links & socket colours (5L/6S/preferred colours/4L/3L/RGB) precede campaign
    //    Uniques so 5-Link Uniques keep their prominent A-tier highlight and alert sound.
    emit_poe1_links_and_sockets(doc, profile, pal, area_gate);

    // 2. Campaign non-gear essentials (Gold, Currency/Scrolls, Uniques, Gems/Cards/Maps).
    emit_campaign_non_gear(doc, classes, pal, area_gate, scope.extra_campaign_classes);

    // 3. Movement-speed boots + early Normal/Magic boots + RePoE-driven flask progression.
    emit_poe1_boots_and_flasks(doc, board, classes, pal, area_gate);

    // 4. Campaign Rares: always Boots/Rings/Amulets/Belts + matching weapons & armour.
    emit_campaign_rares(
        doc,
        board,
        classes,
        pal,
        Game::Poe1,
        area_gate,
        &selected_weapons,
        &selected_defenses,
        POE1_WEAPON_CLASS_IDS,
    );

    // 5. Data-driven RePoE AreaLevel progression bands for Normal & Magic gear.
    emit_catalog_gear_bands(
        doc,
        board,
        classes,
        pal,
        Game::Poe1,
        area_gate,
        &selected_weapons,
        &selected_defenses,
        POE1_WEAPON_CLASS_IDS,
    );

    // 6. Act 1 starter safety + campaign gear cleanup (keeps outdated/off-archetype clutter
    //    from falling through to Step 11 Safety Catch-All).
    emit_campaign_safety_and_cleanup(doc, classes, pal, area_gate, scope.hideable_gear_classes);
}

/// Emits PoE 2 campaign leveling rules (`AreaLevel < scope.area_gate`) before Step 11.
///
/// Only called when `profile.leveling.enabled` is `true`. Emits zero PoE 1 keywords.
pub fn emit_poe2_leveling(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
    scope: LevelingScope<'_>,
) {
    let selected_weapons = normalized_slug_set(&profile.leveling.weapon_archetypes);
    let selected_defenses = normalized_slug_set(&profile.leveling.defense_archetypes);
    let area_gate = scope.area_gate;

    // 1. Campaign non-gear essentials + dedicated Uncut Skill/Support/Spirit Gem progression.
    emit_poe2_campaign_uncut_gems(doc, classes, pal, area_gate);
    emit_campaign_non_gear(doc, classes, pal, area_gate, scope.extra_campaign_classes);

    // 2. PoE 2 campaign socket/quality salvage gear (regardless of endgame SalvageMode).
    emit_poe2_campaign_salvage(doc, classes, pal, area_gate, scope.armour_weapon_classes);

    // 3. Early campaign boots + RePoE-driven Life/Mana flasks & Charms.
    emit_poe2_boots_flasks_charms(doc, board, classes, pal, area_gate);

    // 4. Campaign Rares: always Boots/Rings/Amulets/Belts + matching weapons & armour.
    emit_campaign_rares(
        doc,
        board,
        classes,
        pal,
        Game::Poe2,
        area_gate,
        &selected_weapons,
        &selected_defenses,
        POE2_WEAPON_CLASS_IDS,
    );

    // 5. Data-driven RePoE AreaLevel progression bands for Normal & Magic gear.
    emit_catalog_gear_bands(
        doc,
        board,
        classes,
        pal,
        Game::Poe2,
        area_gate,
        &selected_weapons,
        &selected_defenses,
        POE2_WEAPON_CLASS_IDS,
    );

    // 6. Act 1 starter safety + campaign gear cleanup.
    emit_campaign_safety_and_cleanup(doc, classes, pal, area_gate, scope.hideable_gear_classes);
}

fn emit_campaign_non_gear(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
    area_gate: u16,
    extra_campaign_classes: &[&str],
) {
    doc.push(
        RuleBlock::show(format!("10b. Leveling — Gold (AreaLevel < {area_gate})"))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::base_type_exact(["Gold"]))
            .with_styles(pal.gold.to_actions(false)),
    );

    if let Some(curr) = classes.get("StackableCurrency") {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Currency & Scrolls (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::class_exact([curr]))
            .with_styles(pal.c_low.to_actions(false)),
        );
    }

    let extras = classes.resolve_many(extra_campaign_classes);
    if !extras.is_empty() {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Progression Drops (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::class_exact(extras))
            .with_styles(pal.c_low.to_actions(false)),
        );
    }

    doc.push(
        RuleBlock::show(format!("10b. Leveling — Uniques (AreaLevel < {area_gate})"))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_styles(pal.uniques.c.to_actions(false)),
    );
}

fn emit_poe2_campaign_uncut_gems(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
    area_gate: u16,
) {
    let uncut = classes.resolve_many(&[
        "UncutSkillGemStackable",
        "UncutReservationGemStackable",
        "UncutSupportGemStackable",
    ]);
    if !uncut.is_empty() {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Uncut Skill, Spirit & Support Gems (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::class_exact(uncut))
            .with_styles(pal.gems.b.to_actions(false)),
        );
    }
}

fn emit_poe1_links_and_sockets(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    pal: &ThemePalette,
    area_gate: u16,
) {
    let last_area = area_gate.saturating_sub(1);
    doc.push(
        RuleBlock::show(format!(
            "10b. Leveling — 5-Link Gear (AreaLevel < {area_gate})"
        ))
        .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Unique))
        .with_condition(Condition::LinkedSockets(CompareOp::Gte, 5))
        .with_styles(pal.gear.a.to_actions(true)),
    );

    doc.push(
        RuleBlock::show(format!(
            "10b. Leveling — 6-Socket Gear (AreaLevel < {area_gate})"
        ))
        .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
        .with_condition(Condition::Sockets(CompareOp::Gte, 6))
        .with_styles(pal.gear_utility.to_actions(false)),
    );

    if let Ok(colours) = normalize_socket_colours(&profile.leveling.socket_colours)
        && !colours.is_empty()
    {
        let min_links = u8::try_from(colours.len()).unwrap_or(2).clamp(2, 4);
        let (area_cond, with_sound) = match min_links {
            2 => (
                Condition::AreaLevel(CompareOp::Lte, 24.min(last_area)),
                false,
            ),
            3 => (
                Condition::AreaLevel(CompareOp::Lte, 45.min(last_area)),
                true,
            ),
            _ => (Condition::AreaLevel(CompareOp::Lt, area_gate), true),
        };
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Preferred Socket Colours ({colours})"
            ))
            .with_condition(area_cond)
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::LinkedSockets(CompareOp::Gte, min_links))
            .with_condition(Condition::SocketGroup {
                exact: false,
                values: vec![colours],
            })
            .with_styles(pal.gear_base.to_actions(with_sound)),
        );
    }

    doc.push(
        RuleBlock::show("10b. Leveling — 4-Link Gear (Acts 3-10)")
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::LinkedSockets(CompareOp::Gte, 4))
            .with_styles(pal.gear_base.to_actions(false)),
    );

    doc.push(
        RuleBlock::show("10b. Leveling — 3-Link Gear (Acts 1-3)")
            .with_condition(Condition::AreaLevel(CompareOp::Lte, 35.min(last_area)))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::LinkedSockets(CompareOp::Gte, 3))
            .with_styles(pal.gear_utility.to_actions(false)),
    );

    doc.push(
        RuleBlock::show("10b. Leveling — Chromatic RGB Links")
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::SocketGroup {
                exact: false,
                values: vec!["RGB".to_owned()],
            })
            .with_styles(pal.gear_utility.to_actions(false)),
    );
}

fn emit_poe2_campaign_salvage(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
    area_gate: u16,
    armour_weapon_classes: &[&str],
) {
    let gear_classes = classes.resolve_many(armour_weapon_classes);
    if !gear_classes.is_empty() {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Socketed Salvage Gear (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(gear_classes.iter().cloned()))
            .with_condition(Condition::Sockets(CompareOp::Gt, 0))
            .with_styles(pal.gear_utility.to_actions(false)),
        );
    }

    let mut quality_classes = gear_classes;
    quality_classes.extend(classes.resolve_many(&["LifeFlask", "ManaFlask", "UtilityFlask"]));
    if !quality_classes.is_empty() {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Quality Salvage Gear, Flasks & Charms (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(quality_classes))
            .with_condition(Condition::Quality(CompareOp::Gt, 0))
            .with_styles(pal.gear_utility.to_actions(false)),
        );
    }
}

fn emit_poe1_boots_and_flasks(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    classes: &ClassResolver,
    pal: &ThemePalette,
    area_gate: u16,
) {
    if let Some(boots) = classes.get("Boots") {
        doc.push(
            RuleBlock::show("10b. Leveling — Identified Movement-Speed Boots")
                .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
                .with_condition(Condition::class_exact([boots]))
                .with_condition(Condition::Identified(true))
                .with_condition(Condition::HasExplicitMod(
                    POE1_MOVEMENT_SPEED_MODS
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect(),
                ))
                .with_styles(pal.gear_base.to_actions(false)),
        );
        doc.push(
            RuleBlock::show("10b. Leveling — Early Normal & Magic Boots")
                .with_condition(Condition::AreaLevel(
                    CompareOp::Lte,
                    35.min(area_gate.saturating_sub(1)),
                ))
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Magic))
                .with_condition(Condition::class_exact([boots]))
                .with_styles(pal.gear_utility.to_actions(false)),
        );
    }

    emit_flask_progression(
        doc,
        board,
        classes,
        pal,
        area_gate,
        &["LifeFlask", "ManaFlask", "HybridFlask"],
    );

    if let Some(utility) = classes.get("UtilityFlask") {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Quicksilver Flask (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::class_exact([utility]))
            .with_condition(Condition::base_type_exact(["Quicksilver Flask"]))
            .with_styles(pal.gear_base.to_actions(true)),
        );
        doc.push(
            RuleBlock::show("10b. Leveling — Early Utility & Quicksilver Flasks (Acts 1-5)")
                .with_condition(Condition::AreaLevel(
                    CompareOp::Lte,
                    40.min(area_gate.saturating_sub(1)),
                ))
                .with_condition(Condition::class_exact([utility]))
                .with_styles(pal.gear_base.to_actions(false)),
        );
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Utility Flasks (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::class_exact([utility]))
            .with_styles(pal.gear_utility.to_actions(false)),
        );
    }

    if let Some(tincture) = classes.get("Tincture") {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Tinctures (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Magic))
            .with_condition(Condition::class_exact([tincture]))
            .with_styles(pal.gear_utility.to_actions(false)),
        );
    }
}

fn emit_poe2_boots_flasks_charms(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    classes: &ClassResolver,
    pal: &ThemePalette,
    area_gate: u16,
) {
    if let Some(boots) = classes.get("Boots") {
        doc.push(
            RuleBlock::show("10b. Leveling — Early Normal & Magic Boots")
                .with_condition(Condition::AreaLevel(
                    CompareOp::Lte,
                    30.min(area_gate.saturating_sub(1)),
                ))
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Magic))
                .with_condition(Condition::class_exact([boots]))
                .with_styles(pal.gear_utility.to_actions(false)),
        );
    }

    emit_flask_progression(
        doc,
        board,
        classes,
        pal,
        area_gate,
        &["LifeFlask", "ManaFlask"],
    );

    if let Some(charms) = classes.get("UtilityFlask") {
        doc.push(
            RuleBlock::show(format!("10b. Leveling — Charms (AreaLevel < {area_gate})"))
                .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
                .with_condition(Condition::class_exact([charms]))
                .with_styles(pal.gear_utility.to_actions(false)),
        );
    }
}

fn emit_flask_progression(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    classes: &ClassResolver,
    pal: &ThemePalette,
    area_gate: u16,
    flask_class_ids: &[&str],
) {
    let mut missing_class_ids: Vec<&str> = Vec::new();
    let mut grouped: BTreeMap<(String, u16), BTreeSet<String>> = BTreeMap::new();

    for &class_id in flask_class_ids {
        let entries: Vec<&BaseItemCatalogEntry> = board
            .base_catalog
            .iter()
            .filter(|e| {
                e.drop_level > 0
                    && e.item_class_id == class_id
                    && !is_excluded_catalog_name(board.game, &e.name)
            })
            .collect();
        if entries.is_empty() {
            missing_class_ids.push(class_id);
            continue;
        }
        let Some(class_name) = resolve_class_name(class_id, entries.first().copied(), classes)
        else {
            continue;
        };
        let bands = compute_progression_bands(&entries, area_gate);
        if bands.is_empty() {
            missing_class_ids.push(class_id);
            continue;
        }
        for (max_area, names) in bands {
            grouped
                .entry((class_name.clone(), max_area))
                .or_default()
                .extend(names);
        }
    }

    for ((class_name, max_area), names) in grouped {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — {class_name} Progression (AreaLevel <= {max_area})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lte, max_area))
            .with_condition(Condition::class_exact([class_name]))
            .with_condition(Condition::base_type_exact(names))
            .with_styles(pal.c_low.to_actions(false)),
        );
    }

    if missing_class_ids.is_empty() {
        return;
    }

    // Cold-start fallback for flask classes absent from base_catalog: scale by AreaLevel & DropLevel.
    let flask_classes = classes.resolve_many(&missing_class_ids);
    if flask_classes.is_empty() {
        return;
    }
    let last_area = area_gate.saturating_sub(1);
    for (max_area, min_drop) in [(24u16, 0u16), (48u16, 18u16), (last_area, 36u16)] {
        let clamped_area = max_area.min(last_area);
        let mut block = RuleBlock::show(format!(
            "10b. Leveling — Flasks Progression Fallback (AreaLevel <= {clamped_area})"
        ))
        .with_condition(Condition::AreaLevel(CompareOp::Lte, clamped_area))
        .with_condition(Condition::class_exact(flask_classes.iter().cloned()));
        if min_drop > 0 {
            block = block.with_condition(Condition::DropLevel(CompareOp::Gte, min_drop));
        }
        doc.push(block.with_styles(pal.c_low.to_actions(false)));
    }
}

#[expect(clippy::too_many_arguments)]
fn emit_campaign_rares(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    classes: &ClassResolver,
    pal: &ThemePalette,
    game: Game,
    area_gate: u16,
    selected_weapons: &BTreeSet<String>,
    selected_defenses: &BTreeSet<String>,
    all_weapon_class_ids: &[&str],
) {
    // Keep all campaign Jewels (including Magic Jewels in PoE 2) visible below endgame,
    // and keep early Normal/Magic Rings, Amulets, and Belts visible through mid-campaign.
    let jewel_classes = classes.resolve_many(&["Jewel", "AbyssJewel"]);
    if !jewel_classes.is_empty() {
        doc.push(
            RuleBlock::show(format!("10b. Leveling — Jewels (AreaLevel < {area_gate})"))
                .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::class_exact(jewel_classes))
                .with_styles(pal.gear_jewel_low.to_actions(false)),
        );
    }
    let early_jewellery = classes.resolve_many(&["Ring", "Amulet", "Belt"]);
    if !early_jewellery.is_empty() {
        doc.push(
            RuleBlock::show("10b. Leveling — Early Normal & Magic Jewellery")
                .with_condition(Condition::AreaLevel(
                    CompareOp::Lte,
                    35.min(area_gate.saturating_sub(1)),
                ))
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Magic))
                .with_condition(Condition::class_exact(early_jewellery))
                .with_styles(pal.c_low.to_actions(false)),
        );
    }

    // Owner-decided invariant: rare Boots, Rings, Amulets, and Belts (plus Jewels) ALWAYS
    // stay visible automatically below endgame regardless of selected weapon/defense archetypes.
    let always_rare_classes =
        classes.resolve_many(&["Boots", "Ring", "Amulet", "Belt", "Jewel", "AbyssJewel"]);
    if !always_rare_classes.is_empty() {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Rare Boots & Jewellery (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
            .with_condition(Condition::class_exact(always_rare_classes))
            .with_styles(pal.gear_rare.to_actions(false)),
        );
    }

    // Matching-archetype Rare Weapons & Offhands.
    // When selected_weapons is empty, exclude Shield/Buckler/Focus here so
    // emit_campaign_rare_armour can filter defensive offhands by defense_archetypes.
    let defensive_offhands = defensive_offhand_classes(game);
    let mut weapon_class_ids =
        resolve_selected_weapon_class_ids(game, selected_weapons, all_weapon_class_ids);
    if selected_weapons.is_empty() {
        weapon_class_ids.retain(|id| !defensive_offhands.contains(id));
    }
    let weapon_class_names = classes.resolve_many(&weapon_class_ids);
    if !weapon_class_names.is_empty() {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — Rare Weapons (AreaLevel < {area_gate})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
            .with_condition(Condition::class_exact(weapon_class_names))
            .with_styles(pal.gear_rare.to_actions(false)),
        );
    }

    // Matching-archetype Rare Armour.
    emit_campaign_rare_armour(
        doc,
        board,
        classes,
        pal,
        game,
        area_gate,
        selected_weapons.is_empty(),
        selected_defenses,
    );
}

#[expect(clippy::too_many_arguments)]
fn emit_campaign_rare_armour(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    classes: &ClassResolver,
    pal: &ThemePalette,
    game: Game,
    area_gate: u16,
    include_offhands_by_defense: bool,
    selected_defenses: &BTreeSet<String>,
) {
    let defensive_offhands = defensive_offhand_classes(game);
    if selected_defenses.is_empty() {
        let mut armour_ids: Vec<&str> = ARMOUR_NON_BOOT_CLASSES.to_vec();
        if include_offhands_by_defense {
            armour_ids.extend_from_slice(defensive_offhands);
        }
        let armour_names = classes.resolve_many(&armour_ids);
        if !armour_names.is_empty() {
            doc.push(
                RuleBlock::show(format!(
                    "10b. Leveling — Rare Armour (AreaLevel < {area_gate})"
                ))
                .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                .with_condition(Condition::class_exact(armour_names))
                .with_styles(pal.gear_rare.to_actions(false)),
            );
        }
        return;
    }

    let mut rare_armour_by_class: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for entry in &board.base_catalog {
        if entry.drop_level == 0 || u16::from(entry.drop_level) >= area_gate {
            continue;
        }
        let is_target_slot = ARMOUR_NON_BOOT_CLASSES.contains(&entry.item_class_id.as_str())
            || (include_offhands_by_defense
                && defensive_offhands.contains(&entry.item_class_id.as_str()));
        if !is_target_slot {
            continue;
        }
        let matches_def = entry
            .defense_archetype
            .as_deref()
            .is_some_and(|slug| selected_defenses.contains(slug));
        if !matches_def {
            continue;
        }
        let name = entry.name.trim();
        if is_excluded_catalog_name(board.game, name) {
            continue;
        }
        if let Some(class_name) = resolve_class_name(&entry.item_class_id, Some(entry), classes) {
            rare_armour_by_class
                .entry(class_name)
                .or_default()
                .insert(name.to_owned());
        }
    }

    if rare_armour_by_class.is_empty() {
        // Cold-start fallback when base_catalog has no matching armour entries yet.
        let mut fallback_ids: Vec<&str> = ARMOUR_NON_BOOT_CLASSES.to_vec();
        if include_offhands_by_defense {
            fallback_ids.extend_from_slice(defensive_offhands);
        }
        let armour_names = classes.resolve_many(&fallback_ids);
        if !armour_names.is_empty() {
            doc.push(
                RuleBlock::show(format!(
                    "10b. Leveling — Rare Armour Fallback (AreaLevel < {area_gate})"
                ))
                .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                .with_condition(Condition::class_exact(armour_names))
                .with_styles(pal.gear_rare.to_actions(false)),
            );
        }
    } else {
        for (class_name, bases) in rare_armour_by_class {
            doc.push(
                RuleBlock::show(format!(
                    "10b. Leveling — Matching Rare {class_name} (AreaLevel < {area_gate})"
                ))
                .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                .with_condition(Condition::class_exact([class_name]))
                .with_condition(Condition::base_type_exact(bases))
                .with_styles(pal.gear_rare.to_actions(false)),
            );
        }
    }
}

#[expect(clippy::too_many_arguments)]
fn emit_catalog_gear_bands(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    classes: &ClassResolver,
    pal: &ThemePalette,
    game: Game,
    area_gate: u16,
    selected_weapons: &BTreeSet<String>,
    selected_defenses: &BTreeSet<String>,
    all_weapon_class_ids: &[&str],
) {
    let tracks = collect_catalog_gear_tracks(
        board,
        game,
        area_gate,
        selected_weapons,
        selected_defenses,
        all_weapon_class_ids,
    );

    let mut grouped_bands: BTreeMap<(String, u16), BTreeSet<String>> = BTreeMap::new();
    for ((class_id, _), entries) in &tracks {
        let Some(class_name) = resolve_class_name(class_id, entries.first().copied(), classes)
        else {
            continue;
        };
        for (max_area, names) in compute_progression_bands(entries, area_gate) {
            grouped_bands
                .entry((class_name.clone(), max_area))
                .or_default()
                .extend(names);
        }
    }

    for ((class_name, max_area), names) in grouped_bands {
        doc.push(
            RuleBlock::show(format!(
                "10b. Leveling — {class_name} Bases (AreaLevel <= {max_area})"
            ))
            .with_condition(Condition::AreaLevel(CompareOp::Lte, max_area))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Magic))
            .with_condition(Condition::class_exact([class_name]))
            .with_condition(Condition::base_type_exact(names))
            .with_styles(pal.c_low.to_actions(false)),
        );
    }

    // Cold-start / partial-catalog fallback for selected gear classes absent from base_catalog.
    let catalog_classes: BTreeSet<&str> = board
        .base_catalog
        .iter()
        .filter(|e| {
            e.drop_level > 0
                && u16::from(e.drop_level) < area_gate
                && !is_excluded_catalog_name(game, &e.name)
        })
        .map(|e| e.item_class_id.as_str())
        .collect();
    let mut fallback_class_ids =
        resolve_selected_weapon_class_ids(game, selected_weapons, all_weapon_class_ids);
    fallback_class_ids.extend_from_slice(ARMOUR_SLOTS);
    fallback_class_ids.retain(|id| !catalog_classes.contains(id));
    let fallback_classes = classes.resolve_many(&fallback_class_ids);
    if fallback_classes.is_empty() {
        return;
    }
    let last_area = area_gate.saturating_sub(1);
    for (max_area, min_drop) in [
        (16u16, 0u16),
        (34u16, 12u16),
        (52u16, 28u16),
        (last_area, 44u16),
    ] {
        let clamped_area = max_area.min(last_area);
        let mut block = RuleBlock::show(format!(
            "10b. Leveling — Gear Progression Fallback (AreaLevel <= {clamped_area})"
        ))
        .with_condition(Condition::AreaLevel(CompareOp::Lte, clamped_area))
        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Magic))
        .with_condition(Condition::class_exact(fallback_classes.iter().cloned()));
        if min_drop > 0 {
            block = block.with_condition(Condition::DropLevel(CompareOp::Gte, min_drop));
        }
        doc.push(block.with_styles(pal.c_low.to_actions(false)));
    }
}

fn collect_catalog_gear_tracks<'a>(
    board: &'a FilterEconomyBoard,
    game: Game,
    area_gate: u16,
    selected_weapons: &BTreeSet<String>,
    selected_defenses: &BTreeSet<String>,
    all_weapon_class_ids: &[&str],
) -> BTreeMap<(&'a str, Option<&'a str>), Vec<&'a BaseItemCatalogEntry>> {
    // Group campaign-eligible weapon & armour bases from RePoE base_catalog by
    // progression track: `(item_class_id, track_key)` so each weapon class and each
    // `(armour_slot, defense_archetype)` computes independent DropLevel upgrade bands.
    let defensive_offhands = defensive_offhand_classes(game);
    let mut tracks: BTreeMap<(&'a str, Option<&'a str>), Vec<&'a BaseItemCatalogEntry>> =
        BTreeMap::new();

    for entry in &board.base_catalog {
        if entry.drop_level == 0
            || u16::from(entry.drop_level) >= area_gate
            || is_excluded_catalog_name(game, &entry.name)
        {
            continue;
        }
        let class_id = entry.item_class_id.as_str();
        if ARMOUR_SLOTS.contains(&class_id) {
            let matches_def = selected_defenses.is_empty()
                || entry
                    .defense_archetype
                    .as_deref()
                    .is_some_and(|slug| selected_defenses.contains(slug));
            if matches_def {
                tracks
                    .entry((class_id, entry.defense_archetype.as_deref()))
                    .or_default()
                    .push(entry);
            }
        } else if defensive_offhands.contains(&class_id) {
            let matches_weapon = entry
                .weapon_archetype
                .as_deref()
                .is_some_and(|slug| selected_weapons.contains(slug));
            let matches_def_only = selected_weapons.is_empty()
                && (selected_defenses.is_empty()
                    || entry
                        .defense_archetype
                        .as_deref()
                        .is_some_and(|slug| selected_defenses.contains(slug)));
            if matches_weapon || matches_def_only {
                tracks
                    .entry((class_id, entry.defense_archetype.as_deref()))
                    .or_default()
                    .push(entry);
            }
        } else if all_weapon_class_ids.contains(&class_id) {
            let matches_weapon = selected_weapons.is_empty()
                || entry
                    .weapon_archetype
                    .as_deref()
                    .is_some_and(|slug| selected_weapons.contains(slug));
            if matches_weapon {
                tracks.entry((class_id, None)).or_default().push(entry);
            }
        }
    }

    tracks
}

fn emit_campaign_safety_and_cleanup(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
    area_gate: u16,
    hideable_gear_classes: &[&str],
) {
    let gear_classes = classes.resolve_many(hideable_gear_classes);
    if gear_classes.is_empty() {
        return;
    }
    doc.push(
        RuleBlock::show(format!(
            "10b. Leveling — Early Act 1 Starter Gear (AreaLevel <= {EARLY_ACT1_AREA_LEVEL})"
        ))
        .with_condition(Condition::AreaLevel(
            CompareOp::Lte,
            EARLY_ACT1_AREA_LEVEL.min(area_gate.saturating_sub(1)),
        ))
        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
        .with_condition(Condition::class_exact(gear_classes.iter().cloned()))
        .with_styles(pal.c_low.to_actions(false)),
    );
    doc.push(
        RuleBlock::hide(format!(
            "10b. Leveling — Hide Outdated / Off-Archetype Campaign Gear (AreaLevel < {area_gate})"
        ))
        .with_condition(Condition::AreaLevel(CompareOp::Lt, area_gate))
        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
        .with_condition(Condition::class_exact(gear_classes)),
    );
}

/// Computes `(max_area_level, base_names)` progression bands from RePoE `base_catalog`
/// entries belonging to one progression track.
///
/// Each `drop_level` tier stays visible until `next_drop_level + BAND_OVERLAP_LEVELS`
/// (capped at `area_gate - 1`); the highest campaign tier stays visible through
/// `area_gate - 1`.
#[must_use]
pub fn compute_progression_bands(
    entries: &[&BaseItemCatalogEntry],
    area_gate: u16,
) -> Vec<(u16, Vec<String>)> {
    let max_campaign_area = area_gate.saturating_sub(1);
    if max_campaign_area == 0 {
        return Vec::new();
    }

    let mut by_drop_level: BTreeMap<u16, BTreeSet<String>> = BTreeMap::new();
    for entry in entries {
        let name = entry.name.trim();
        let dl = u16::from(entry.drop_level);
        if name.is_empty() || dl >= area_gate {
            continue;
        }
        by_drop_level.entry(dl).or_default().insert(name.to_owned());
    }

    let tiers: Vec<(u16, BTreeSet<String>)> = by_drop_level.into_iter().collect();
    if tiers.is_empty() {
        return Vec::new();
    }

    let mut merged: BTreeMap<u16, BTreeSet<String>> = BTreeMap::new();
    for (idx, (_, names)) in tiers.iter().enumerate() {
        let max_area = if let Some((next_dl, _)) = tiers.get(idx + 1) {
            next_dl
                .saturating_add(BAND_OVERLAP_LEVELS)
                .min(max_campaign_area)
        } else {
            max_campaign_area
        };
        merged
            .entry(max_area)
            .or_default()
            .extend(names.iter().cloned());
    }

    merged
        .into_iter()
        .map(|(max_area, names)| (max_area, names.into_iter().collect()))
        .collect()
}

fn normalized_slug_set(slugs: &[String]) -> BTreeSet<String> {
    slugs
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn resolve_class_name(
    class_id: &str,
    sample: Option<&BaseItemCatalogEntry>,
    classes: &ClassResolver,
) -> Option<String> {
    if let Some(name) = classes.get(class_id) {
        return Some(name.to_owned());
    }
    sample
        .and_then(|e| e.item_class_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn weapon_archetype_for_class_id(game: Game, class_id: &str) -> Option<&'static str> {
    match class_id {
        "Bow" => Some("bow"),
        "Crossbow" => Some("crossbow"),
        "Wand" => Some("wand"),
        "Staff" => Some("staff"),
        "Warstaff" => Some(match game {
            Game::Poe1 => "warstaff",
            Game::Poe2 => "quarterstaff",
        }),
        "Sceptre" => Some("sceptre"),
        "Claw" => Some("claw"),
        "Dagger" => Some("dagger"),
        "Rune Dagger" => Some("rune_dagger"),
        "One Hand Sword" | "Thrusting One Hand Sword" => Some("one_hand_sword"),
        "Two Hand Sword" => Some("two_hand_sword"),
        "One Hand Axe" => Some("one_hand_axe"),
        "Two Hand Axe" => Some("two_hand_axe"),
        "One Hand Mace" => Some("one_hand_mace"),
        "Two Hand Mace" => Some("two_hand_mace"),
        "Spear" => Some("spear"),
        "Flail" => Some("flail"),
        "Talisman" => Some("talisman"),
        "Quiver" => Some("quiver"),
        "Shield" | "TowerShield" | "CrestShield" | "Targe" => Some("shield"),
        "Buckler" => Some("buckler"),
        "Focus" => Some("focus"),
        _ => None,
    }
}

fn resolve_selected_weapon_class_ids<'a>(
    game: Game,
    selected_weapons: &BTreeSet<String>,
    all_weapon_class_ids: &[&'a str],
) -> Vec<&'a str> {
    if selected_weapons.is_empty() {
        return all_weapon_class_ids.to_vec();
    }
    all_weapon_class_ids
        .iter()
        .copied()
        .filter(|class_id| {
            weapon_archetype_for_class_id(game, class_id)
                .is_some_and(|slug| selected_weapons.contains(slug))
        })
        .collect()
}

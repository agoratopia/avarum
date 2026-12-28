//! Path of Exile 1 endgame `.filter` compiler implementing the 11-step
//! canonical precedence order, immutable currency floors, PoE 1 crafting bases,
//! Cluster Jewels, Memory Strands, Maps, and fail-open safeguards.

use std::collections::{BTreeMap, BTreeSet};

use crate::Game;
use crate::filter_economy::{
    FilterCategory, FilterEconomyBoard, is_dev_placeholder_name,
    is_placeholder_map_or_waystone_base,
};
use crate::filter_profile::{FilterProfile, FilterStrictness, PlainRareMode, Poe1CraftingBaseMode};

use crate::filter::class_map::ClassResolver;
use crate::filter::common::{
    emit_b_tier_and_uniques, emit_c_tier_economy, emit_economy_hides, emit_gold_and_scroll_show,
    emit_manual_pins, emit_s_and_a_economy, emit_unpriced_low_shards, emit_utility_stacks,
    gate_endgame_hide, push_quiet_rarity_rules,
};
use crate::filter::economy::{
    EffectiveThresholds, POE1_A_FLOOR_CURRENCY, POE1_B_FLOOR_CURRENCY, POE1_PROTECTED_KEYS,
    POE1_S_FLOOR_CURRENCY, classify_economy,
};
use crate::filter::ir::{
    CompareOp, Condition, FilterDocument, POE1_VALID_INFLUENCES, Rarity, RuleBlock,
};
use crate::filter::leveling::{LevelingScope, emit_poe1_leveling};
use crate::filter::themes::{ThemePalette, palette};

/// Endgame `AreaLevel` gate applied to all PoE 1 endgame `Hide` rules when leveling is enabled.
pub const POE1_ENDGAME_AREA_LEVEL: u16 = 68;

/// Scroll base names for PoE 1.
const POE1_SCROLL_NAMES: &[&str] = &["Portal Scroll", "Scroll of Wisdom"];

/// PoE 1 Scroll Fragment base name (always hidden in endgame maps).
const POE1_SCROLL_FRAGMENT: &str = "Scroll Fragment";

/// PoE 1 low-value currency shards explicitly handled when absent from CX/poe.ninja
/// so they never fall through to Step 11 Loud Safety Catch-All.
const POE1_LOW_CURRENCY_SHARDS: &[&str] = &[
    "Alchemy Shard",
    "Alteration Shard",
    "Binding Shard",
    "Engineer's Shard",
    "Horizon Shard",
    "Regal Shard",
    "Transmutation Shard",
];

/// PoE 1 special high-value map base types protected above all Step 5 tier hides.
const POE1_SPECIAL_MAP_BASES: &[&str] = &[
    "Nightmare Map",
    "Shaper Guardian Map",
    "Vaal Temple Map",
    "Valdo Map",
];

/// Drop-only / temple / delve / veiled explicit modifiers protected in Step 4.
const POE1_DROP_ONLY_MODS: &[&str] = &[
    "Catarina's Veiled",
    "Elreon's Veiled",
    "Subterranean",
    "Tora's Veiled",
    "Veiled",
    "Vorici's Veiled",
    "of Citaqualotl",
    "of Guatelitzi",
    "of Matatl",
    "of Puhuarte",
    "of Tacati",
    "of Xopec",
    "of the Underground",
];

/// Exceptional PoE 1 support gems always highlighted regardless of level/quality.
const POE1_EXCEPTIONAL_GEMS: &[&str] = &["Empower Support", "Enhance Support", "Enlighten Support"];

/// Equipment classes hidden in Step 10 after all protected/crafting/plain-rare rules.
const POE1_HIDEABLE_GEAR_CLASSES: &[&str] = &[
    "AbyssJewel",
    "Amulet",
    "Belt",
    "Body Armour",
    "Boots",
    "Bow",
    "Claw",
    "Dagger",
    "Gloves",
    "Helmet",
    "HybridFlask",
    "Jewel",
    "LifeFlask",
    "ManaFlask",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Quiver",
    "Ring",
    "Rune Dagger",
    "Sceptre",
    "Shield",
    "Staff",
    "Thrusting One Hand Sword",
    "Tincture",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "UtilityFlask",
    "Wand",
    "Warstaff",
];

/// PoE 1 flask classes (Life, Mana, Hybrid, Utility).
const POE1_FLASK_CLASSES: &[&str] = &["HybridFlask", "LifeFlask", "ManaFlask", "UtilityFlask"];

/// PoE 1 over-quality (`> 20%`) protected classes: armour, weapons, flasks, and tinctures.
const POE1_OVER_QUALITY_CLASSES: &[&str] = &[
    "Body Armour",
    "Boots",
    "Bow",
    "Claw",
    "Dagger",
    "Gloves",
    "Helmet",
    "HybridFlask",
    "LifeFlask",
    "ManaFlask",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Quiver",
    "Rune Dagger",
    "Sceptre",
    "Shield",
    "Staff",
    "Thrusting One Hand Sword",
    "Tincture",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "UtilityFlask",
    "Wand",
    "Warstaff",
];

/// PoE 1 classes whose enchantments signal Blight anoints or Heist crafting enchants
/// (excludes Jewels/Cluster Jewels and Maps, which have dedicated rules).
const POE1_ENCHANTABLE_GEAR_CLASSES: &[&str] = &[
    "Amulet",
    "Body Armour",
    "Bow",
    "Claw",
    "Dagger",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Ring",
    "Rune Dagger",
    "Sceptre",
    "Staff",
    "Thrusting One Hand Sword",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "Wand",
    "Warstaff",
];

/// PoE 1 Heist Rogue equipment classes.
const POE1_HEIST_ROGUE_CLASSES: &[&str] = &[
    "HeistEquipmentReward",
    "HeistEquipmentTool",
    "HeistEquipmentUtility",
    "HeistEquipmentWeapon",
];

/// Top PoE 1 endgame life/mana flask bases highlighted on League Start.
const POE1_TOP_LIFE_MANA_FLASKS: &[&str] = &[
    "Divine Life Flask",
    "Eternal Life Flask",
    "Eternal Mana Flask",
];

const POE1_ARMOUR_WEAPON_CLASSES: &[&str] = &[
    "Body Armour",
    "Boots",
    "Bow",
    "Claw",
    "Dagger",
    "Gloves",
    "Helmet",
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

/// Campaign-visible non-gear classes kept out of Safety Catch-All when leveling is enabled.
const POE1_CAMPAIGN_EXTRA_CLASSES: &[&str] = &[
    "DivinationCard",
    "HeistContract",
    "Map",
    "MapFragment",
    "Active Skill Gem",
    "Support Skill Gem",
];

/// Parsed `CraftingBaseEntry::influence` variant for PoE 1 `.filter` emission.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum CraftingVariant {
    None,
    Synthesised,
    Influences(Vec<String>),
}

fn parse_crafting_variant(raw: Option<&str>) -> Option<CraftingVariant> {
    let Some(s) = raw else {
        return Some(CraftingVariant::None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Some(CraftingVariant::None);
    }
    if trimmed.eq_ignore_ascii_case("synthesised") || trimmed.eq_ignore_ascii_case("synthesized") {
        return Some(CraftingVariant::Synthesised);
    }
    let mut parsed = Vec::new();
    for part in trimmed.split('/') {
        let tok = part.trim();
        let canonical = POE1_VALID_INFLUENCES
            .iter()
            .copied()
            .find(|c| c.eq_ignore_ascii_case(tok))?;
        if !parsed.iter().any(|existing: &String| existing == canonical) {
            parsed.push(canonical.to_owned());
        }
    }
    if parsed.is_empty() {
        None
    } else {
        parsed.sort();
        Some(CraftingVariant::Influences(parsed))
    }
}

/// Builds a complete PoE 1 endgame [`FilterDocument`] in canonical 11-step order.
#[must_use]
pub fn build_poe1_document(board: &FilterEconomyBoard, profile: &FilterProfile) -> FilterDocument {
    let pal = palette(profile.theme);
    let classes = ClassResolver::new(Game::Poe1, &board.item_classes);
    let mut doc = FilterDocument::new(Game::Poe1);

    doc.push_header(format!(
        "Avarum standalone filter — PoE 1 | League: {} | Preset: {} | Theme: {}",
        board.league,
        profile.strictness.label(),
        profile.theme.label()
    ));
    if !board.is_fresh {
        doc.push_header(format!(
            "FAIL-OPEN MODE: Economy hiding disabled ({})",
            board.stale_reason.as_deref().unwrap_or("stale_data")
        ));
    }

    // 1. User manual pins (Always Show / Always Hide).
    let pinned_names = emit_manual_pins(&mut doc, profile, &pal);

    // Classify live economy items and unique bases.
    let buckets = classify_economy(board, profile, &classes, &pinned_names);

    // 2. Protected static jackpots.
    emit_static_jackpots(&mut doc, &classes, &pal);

    // 3. Immutable A-floor currencies + Economy S-tier & A-tier across all categories.
    emit_s_and_a_economy(&mut doc, &classes, &pal, &buckets, POE1_A_FLOOR_CURRENCY);

    // 4. PoE 1 protected gear, crafting bases, cluster jewels, and gems.
    emit_protected_gear_and_crafting(&mut doc, board, profile, &classes, &pal);

    // 5. Maps & Atlas progression.
    emit_maps(&mut doc, profile, &classes, &pal);

    // 6. B-tier economy families & Ambiguous Unique bases.
    emit_b_tier_and_uniques(&mut doc, &classes, &pal, &buckets, POE1_B_FLOOR_CURRENCY);

    // 7. Utility currency StackSize >= N rules (ALWAYS emitted above Step 9 hides).
    emit_utility_stacks(
        &mut doc,
        profile,
        &classes,
        &pal,
        &buckets,
        POE1_SCROLL_NAMES,
    );

    // 8. C-tier visible economy items + 5L/6-Sockets / RGB / Flasks / Tinctures / Heist Gear / Gold / Scrolls.
    emit_c_tier_economy(&mut doc, profile, &pal, &buckets);
    emit_poe1_utilities(&mut doc, profile, &classes, &pal);
    emit_gold_and_scroll_show(
        &mut doc,
        profile,
        &classes,
        &pal,
        POE1_SCROLL_NAMES,
        POE1_ENDGAME_AREA_LEVEL,
    );

    // 9. Economy Hide rules (fail-open guarded + leveling AreaLevel gated) + unpriced low shards.
    emit_economy_hides(
        &mut doc,
        board,
        profile,
        &classes,
        &buckets,
        POE1_SCROLL_NAMES,
        POE1_ENDGAME_AREA_LEVEL,
    );
    emit_poe1_unpriced_shards(&mut doc, board, profile, &classes, &pal, &pinned_names);

    // 10. Plain Rares & endgame plain gear hide.
    emit_plain_rares_and_gear_hide(&mut doc, board, profile, &classes, &pal);

    // 10b. Data-driven RePoE leveling rules below AreaLevel 68 when leveling is enabled.
    if profile.leveling.enabled {
        emit_poe1_leveling(
            &mut doc,
            board,
            profile,
            &classes,
            &pal,
            LevelingScope {
                area_gate: POE1_ENDGAME_AREA_LEVEL,
                armour_weapon_classes: POE1_ARMOUR_WEAPON_CLASSES,
                hideable_gear_classes: POE1_HIDEABLE_GEAR_CLASSES,
                extra_campaign_classes: POE1_CAMPAIGN_EXTRA_CLASSES,
            },
        );
    }

    // 11. Loud Safety Catch-All at the bottom for any unrecognized class or new-league drop.
    doc.push(
        RuleBlock::show("11. Safety Catch-All — unrecognized or new-league items")
            .with_styles(pal.catch_all.to_actions(true)),
    );

    doc
}

fn emit_static_jackpots(doc: &mut FilterDocument, classes: &ClassResolver, pal: &ThemePalette) {
    if let Some(curr) = classes.get("StackableCurrency") {
        doc.push(
            RuleBlock::show("2. Protected Jackpot — Immutable S-Floor Currency")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact(
                    POE1_S_FLOOR_CURRENCY.iter().copied(),
                ))
                .with_styles(pal.currency.s.to_actions(true)),
        );
    }

    doc.push(
        RuleBlock::show("2. Protected Jackpot — Foil Unique")
            .with_condition(Condition::FoilUnique(true))
            .with_styles(pal.uniques.s.to_actions(true)),
    );

    // Corrupted and uncorrupted 6-Link Uniques and 3+ Abyss Uniques protected across all strictness levels.
    doc.push(
        RuleBlock::show("2. Protected Jackpot — 6-Link Unique")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::LinkedSockets(CompareOp::Gte, 6))
            .with_styles(pal.uniques.s.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("2. Protected Jackpot — Multi-Abyss Uniques (3+ Abyss Sockets)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::SocketsColor {
                op: CompareOp::Gte,
                pattern: "AAA".to_owned(),
            })
            .with_styles(pal.uniques.s.to_actions(true)),
    );

    doc.push(
        RuleBlock::show("2. Protected Jackpot — 6-Link Gear")
            .with_condition(Condition::LinkedSockets(CompareOp::Gte, 6))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    if let Some(quest) = classes.get("QuestItem") {
        doc.push(
            RuleBlock::show("2. Protected — Quest Items")
                .with_condition(Condition::class_exact([quest]))
                .with_styles(pal.quest.to_actions(true)),
        );
    }

    if let Some(vault) = classes.get("VaultKey") {
        doc.push(
            RuleBlock::show("2. Protected Jackpot — Vault Keys")
                .with_condition(Condition::class_exact([vault]))
                .with_styles(pal.fragments.s.to_actions(true)),
        );
    }

    doc.push(
        RuleBlock::show("2. Protected Jackpot — Pinnacle & Boss Keys")
            .with_condition(Condition::base_type_exact(
                POE1_PROTECTED_KEYS.iter().copied(),
            ))
            .with_styles(pal.fragments.a.to_actions(true)),
    );
}

fn emit_protected_gear_and_crafting(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    // Ordered strictly by descending visual plate tier (S -> A -> unique_special -> gear subtypes)
    // so higher-tier protections (3+ Abyss, Double-Corrupted, Tier 5 Unidentified) are never downgraded.
    emit_poe1_protected_uniques(doc, classes, pal);

    // Over-quality gear, flasks & tinctures (> 20%).
    let over_quality_classes = classes.resolve_many(POE1_OVER_QUALITY_CLASSES);
    doc.push(
        RuleBlock::show("4. Protected Gear — Over-Quality (> 20%)")
            .with_condition(Condition::class_exact(over_quality_classes))
            .with_condition(Condition::Quality(CompareOp::Gt, 20))
            .with_styles(pal.gear_fractured.to_actions(true)),
    );

    // Memory Strands.
    if profile.poe1.min_memory_strands > 0 {
        doc.push(
            RuleBlock::show(format!(
                "4. Protected Gear — Memory Strands (>= {})",
                profile.poe1.min_memory_strands
            ))
            .with_condition(Condition::MemoryStrands(
                CompareOp::Gte,
                u16::from(profile.poe1.min_memory_strands),
            ))
            .with_styles(pal.gear_fractured.to_actions(true)),
        );
    }

    // Fractured, Synthesised, Eldritch-Implicit, and Enchanted/Anointed gear (incl. Unique anointed jewellery).
    doc.push(
        RuleBlock::show("4. Protected Gear — Fractured")
            .with_condition(Condition::FracturedItem(true))
            .with_styles(pal.gear_fractured.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected Gear — Synthesised")
            .with_condition(Condition::SynthesisedItem(true))
            .with_styles(pal.gear_influenced.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected Gear — Searing Exarch Implicit")
            .with_condition(Condition::HasSearingExarchImplicit(CompareOp::Gte, 1))
            .with_styles(pal.gear_influenced.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected Gear — Eater of Worlds Implicit")
            .with_condition(Condition::HasEaterOfWorldsImplicit(CompareOp::Gte, 1))
            .with_styles(pal.gear_influenced.to_actions(true)),
    );
    let enchantable_classes = classes.resolve_many(POE1_ENCHANTABLE_GEAR_CLASSES);
    doc.push(
        RuleBlock::show("4. Protected Gear — Anointed Jewellery & Enchanted Gear")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Unique))
            .with_condition(Condition::class_exact(enchantable_classes))
            .with_condition(Condition::AnyEnchantment(true))
            .with_styles(pal.gear_influenced.to_actions(true)),
    );

    // Tiered unidentified rare/magic drops (`UnidentifiedItemTier` in PoE 1; Tier 5 emitted above crafting rules).
    doc.push(
        RuleBlock::show("4. Protected Gear — Tier 4+ Unidentified Drop")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::UnidentifiedItemTier(CompareOp::Gte, 4))
            .with_styles(pal.gear_influenced.to_actions(true)),
    );
    if matches!(
        profile.strictness,
        FilterStrictness::LeagueStart | FilterStrictness::Standard
    ) {
        doc.push(
            RuleBlock::show("4. Protected Gear — Tier 3+ Unidentified Drop")
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::UnidentifiedItemTier(CompareOp::Gte, 3))
                .with_styles(pal.gear_influenced.to_actions(false)),
        );
    }

    // Drop-only / temple / delve / veiled mods.
    doc.push(
        RuleBlock::show("4. Protected Gear — Drop-Only Explicit Mods")
            .with_condition(Condition::Identified(true))
            .with_condition(Condition::HasExplicitMod(
                POE1_DROP_ONLY_MODS
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
            ))
            .with_styles(pal.gear_fractured.to_actions(true)),
    );

    // Cluster Jewels, Abyss Jewels & Base Jewels (decoupled from PlainRareMode::Hide).
    emit_cluster_jewels(doc, board, profile, pal);
    emit_poe1_jewels(doc, profile, classes, pal);

    // Priced PoE 1 Crafting Bases + Stygian Vise + Influenced gear protection.
    emit_poe1_crafting_bases(doc, board, profile, pal);
    emit_poe1_influenced_and_stygian(doc, profile, classes, pal);

    // Gems (A-high and sound-bearing gem tiers; silent Vaal & GCP recipe tiers emit in Step 8
    // below Step 6 B · Gems so quality/Vaal B-tier gems never downgrade).
    emit_poe1_gems(doc, classes, pal);
}

fn emit_poe1_protected_uniques(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    // Emitted in descending visual-tier order (A -> unique_special),
    // below Step 3 S/A economy so chase uniques keep S/A tink.
    doc.push(
        RuleBlock::show("4. Protected Gear — Double-Corrupted (2+ Implicits)")
            .with_condition(Condition::CorruptedMods(CompareOp::Gte, 2))
            .with_styles(pal.gear.a.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Multi-Abyss Uniques (2+ Abyss Sockets)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::SocketsColor {
                op: CompareOp::Gte,
                pattern: "AA".to_owned(),
            })
            .with_styles(pal.uniques.a.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — High-Quality Uniques (>= 27%)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::Quality(CompareOp::Gte, 27))
            .with_styles(pal.uniques.a.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected Gear — Tier 5 Unidentified Drop (Elevated)")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::UnidentifiedItemTier(CompareOp::Gte, 5))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    let jewels = classes.resolve_many(&["Jewel", "AbyssJewel"]);
    doc.push(
        RuleBlock::show("4. Protected — Corrupted Unique Jewels")
            .with_condition(Condition::class_exact(jewels))
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::Corrupted(true))
            .with_styles(pal.unique_special.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Replica Uniques")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::Replica(true))
            .with_styles(pal.unique_special.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Foulborn Uniques")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::Foulborn(true))
            .with_styles(pal.unique_special.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Vestigial Uniques")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::Vestigial(true))
            .with_styles(pal.unique_special.to_actions(true)),
    );
}

fn emit_poe1_jewels(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    if let Some(abyss) = classes.get("AbyssJewel") {
        let min_abyss_ilvl = match profile.strictness {
            FilterStrictness::LeagueStart | FilterStrictness::Standard => 82,
            FilterStrictness::Strict => 84,
            FilterStrictness::Uber => 86,
        };
        doc.push(
            RuleBlock::show(format!("4. Jewels — Abyss Jewels (ilvl {min_abyss_ilvl}+)"))
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::class_exact([abyss]))
                .with_condition(Condition::ItemLevel(CompareOp::Gte, min_abyss_ilvl))
                .with_styles(pal.gear_jewel.to_actions(false)),
        );
    }

    let all_jewels = classes.resolve_many(&["AbyssJewel", "Jewel"]);
    let corrupted_rarity = match profile.strictness {
        FilterStrictness::Uber => Condition::Rarity(CompareOp::Exact, Rarity::Rare),
        _ => Condition::Rarity(CompareOp::Lte, Rarity::Rare),
    };
    doc.push(
        RuleBlock::show("4. Jewels — Corrupted Jewels")
            .with_condition(corrupted_rarity)
            .with_condition(Condition::class_exact(all_jewels.iter().cloned()))
            .with_condition(Condition::Corrupted(true))
            .with_styles(pal.gear_jewel.to_actions(false)),
    );

    if !matches!(profile.strictness, FilterStrictness::Uber) {
        doc.push(
            RuleBlock::show("4. Jewels — Rare Jewels & Abyss Jewels")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                .with_condition(Condition::class_exact(all_jewels))
                .with_styles(pal.gear_jewel.to_actions(false)),
        );
    }

    if profile.strictness == FilterStrictness::LeagueStart
        && let Some(base_jewel) = classes.get("Jewel")
    {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("4. Jewels — Normal & Magic Jewels (League Start)")
                .with_condition(Condition::class_exact([base_jewel])),
            pal.gear_jewel_low.with_text(pal.gear_base_low.text),
            pal,
            Rarity::Magic,
        );
    }
}

fn emit_poe1_influenced_and_stygian(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    // Stygian Vise (Abyssal Belt) crafting base.
    match profile.strictness {
        FilterStrictness::LeagueStart | FilterStrictness::Standard => {
            doc.push(
                RuleBlock::show("4. Protected Gear — Stygian Vise")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::base_type_exact(["Stygian Vise"]))
                    .with_styles(pal.gear_base.to_actions(false)),
            );
        }
        FilterStrictness::Strict => {
            doc.push(
                RuleBlock::show("4. Protected Gear — Stygian Vise (ilvl 84+)")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::base_type_exact(["Stygian Vise"]))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 84))
                    .with_styles(pal.gear_base.to_actions(false)),
            );
        }
        FilterStrictness::Uber => {
            doc.push(
                RuleBlock::show("4. Protected Gear — Stygian Vise (ilvl 86+)")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::base_type_exact(["Stygian Vise"]))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 86))
                    .with_styles(pal.gear_base.to_actions(true)),
            );
        }
    }

    let all_influences: Vec<String> = POE1_VALID_INFLUENCES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let jewellery = classes.resolve_many(&["Amulet", "Belt", "Ring"]);

    match profile.strictness {
        FilterStrictness::LeagueStart | FilterStrictness::Standard => {
            doc.push(
                RuleBlock::show("4. Protected Gear — Influenced Jewellery")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::class_exact(jewellery))
                    .with_condition(Condition::HasInfluence {
                        exact: false,
                        values: all_influences.clone(),
                    })
                    .with_styles(pal.gear_influenced.to_actions(false)),
            );
            let armour_weapons = classes.resolve_many(POE1_ARMOUR_WEAPON_CLASSES);
            doc.push(
                RuleBlock::show("4. Protected Gear — Influenced Bases (ilvl 84+)")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::class_exact(armour_weapons))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 84))
                    .with_condition(Condition::HasInfluence {
                        exact: false,
                        values: all_influences,
                    })
                    .with_styles(pal.gear_influenced.to_actions(false)),
            );
        }
        FilterStrictness::Strict => {
            doc.push(
                RuleBlock::show("4. Protected Gear — Influenced Jewellery (ilvl 82+)")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::class_exact(jewellery))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 82))
                    .with_condition(Condition::HasInfluence {
                        exact: false,
                        values: all_influences,
                    })
                    .with_styles(pal.gear_influenced.to_actions(false)),
            );
        }
        FilterStrictness::Uber => {}
    }
}

fn emit_poe1_gems(doc: &mut FilterDocument, classes: &ClassResolver, pal: &ThemePalette) {
    // Ordered strictly by descending visual plate tier (gem_prestige -> gems.b)
    // so 21/20, 20q, and Enchanted/Imbued gems never downgrade into lower gem rules.
    let gem_classes = classes.resolve_many(&["Active Skill Gem", "Support Skill Gem"]);
    doc.push(
        RuleBlock::show("4. Protected — Exceptional Support Gems")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::base_type_exact(
                POE1_EXCEPTIONAL_GEMS.iter().copied(),
            ))
            .with_styles(pal.gem_prestige.to_actions(true)),
    );
    if let Some(support) = classes.get("Support Skill Gem") {
        doc.push(
            RuleBlock::show("4. Protected — Awakened Support Gems")
                .with_condition(Condition::class_exact([support]))
                .with_condition(Condition::base_type_contains(["Awakened"]))
                .with_styles(pal.gem_prestige.to_actions(true)),
        );
    }
    doc.push(
        RuleBlock::show("4. Protected — Imbued Gems")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::Imbued(true))
            .with_styles(pal.gem_prestige.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Enchanted / Imbued Gems")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::AnyEnchantment(true))
            .with_styles(pal.gem_prestige.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Level 21+ Gems")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::GemLevel(CompareOp::Gte, 21))
            .with_styles(pal.gem_prestige.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Max Quality Gems (>= 20%)")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::Quality(CompareOp::Gte, 20))
            .with_styles(pal.gem_prestige.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Transfigured Gems")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::TransfiguredGem(true))
            .with_styles(pal.gems.b.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Trarthan Gems")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::base_type_contains(["of Trarthus"]))
            .with_styles(pal.gems.b.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — High Level / Quality Gems")
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::GemLevel(CompareOp::Gte, 20))
            .with_styles(pal.gems.b.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Quality Gems (>= 15%)")
            .with_condition(Condition::class_exact(gem_classes))
            .with_condition(Condition::Quality(CompareOp::Gte, 15))
            .with_styles(pal.gems.b.to_actions(true)),
    );
}

fn emit_cluster_jewels(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    pal: &ThemePalette,
) {
    let thresholds = EffectiveThresholds::from_profile(profile);
    // poe.ninja enchant prose differs from in-game `EnchantmentPassiveNode` tokens,
    // so we match exact `(BaseType, ItemLevel, EnchantmentPassiveNum ==)` and cap
    // node-unfiltered priced cluster jewels at `pal.gear_jewel` (never `S · Tink`
    // or `A · High`) to avoid false jackpot alarms on cheap enchants.
    let mut best_sound: BTreeMap<(String, u8, Option<u8>), bool> = BTreeMap::new();
    let mut has_valid_cluster_jewels = false;

    for entry in &board.cluster_jewels {
        let base = entry.base_type.trim();
        if base.is_empty() || base == "Cluster Jewel" || is_dev_placeholder_name(base) {
            continue;
        }
        has_valid_cluster_jewels = true;
        let thin_capped = profile.thin_listing_guard && entry.thin;
        let is_high = !thin_capped
            && (thresholds.is_s(
                Some(entry.chaos_value),
                entry.divine_value,
                board.divine_rate,
            ) || thresholds.is_a(
                Game::Poe1,
                Some(entry.chaos_value),
                entry.divine_value,
                board.divine_rate,
            ));
        if !is_high && !thresholds.is_b(Some(entry.chaos_value)) {
            continue;
        }
        best_sound
            .entry((base.to_owned(), entry.min_item_level, entry.passives))
            .and_modify(|cur| *cur = *cur || is_high)
            .or_insert(is_high);
    }

    let mut sound_grouped: BTreeMap<(u8, Option<u8>), BTreeSet<String>> = BTreeMap::new();
    let mut silent_grouped: BTreeMap<(u8, Option<u8>), BTreeSet<String>> = BTreeMap::new();
    for ((base, min_ilvl, passives), with_sound) in best_sound {
        let target = if with_sound {
            &mut sound_grouped
        } else {
            &mut silent_grouped
        };
        target.entry((min_ilvl, passives)).or_default().insert(base);
    }

    // Emit sound-bearing priced rules, then sound-bearing ilvl 84+ fallbacks, then silent
    // priced rules, then silent remaining fallbacks so silent B-tier / thin-capped rules
    // never strip alert sounds from optimal ilvl 84+ cluster drops.
    emit_priced_cluster_blocks(doc, sound_grouped, pal, true);
    emit_cluster_jewel_ilvl84_fallbacks(doc, profile, pal);
    emit_priced_cluster_blocks(doc, silent_grouped, pal, false);
    emit_cluster_jewel_remaining_fallbacks(doc, board, profile, pal, has_valid_cluster_jewels);
}

fn emit_priced_cluster_blocks(
    doc: &mut FilterDocument,
    grouped: BTreeMap<(u8, Option<u8>), BTreeSet<String>>,
    pal: &ThemePalette,
    with_sound: bool,
) {
    for ((min_ilvl, passives), bases) in grouped {
        let mut block = RuleBlock::show(format!("4. Cluster Jewels — ilvl {min_ilvl}+"))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::base_type_exact(bases))
            .with_condition(Condition::ItemLevel(CompareOp::Gte, u16::from(min_ilvl)));
        if let Some(p) = passives {
            block = block.with_condition(Condition::EnchantmentPassiveNum(CompareOp::Exact, p));
        }
        block = block.with_styles(pal.gear_jewel.to_actions(with_sound));
        doc.push(block);
    }
}

fn emit_cluster_jewel_ilvl84_fallbacks(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    pal: &ThemePalette,
) {
    match profile.strictness {
        FilterStrictness::LeagueStart | FilterStrictness::Standard => {
            doc.push(
                RuleBlock::show("4. Cluster Jewels — ilvl 84+ Fallback")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::base_type_exact([
                        "Large Cluster Jewel",
                        "Medium Cluster Jewel",
                        "Small Cluster Jewel",
                    ]))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 84))
                    .with_styles(pal.gear_jewel.to_actions(true)),
            );
        }
        FilterStrictness::Strict | FilterStrictness::Uber => {
            for (label, base, op, passives) in [
                (
                    "Large (<= 8 Passives)",
                    "Large Cluster Jewel",
                    CompareOp::Lte,
                    8u8,
                ),
                (
                    "Large (12 Passives)",
                    "Large Cluster Jewel",
                    CompareOp::Exact,
                    12u8,
                ),
                (
                    "Medium (<= 5 Passives)",
                    "Medium Cluster Jewel",
                    CompareOp::Lte,
                    5u8,
                ),
                (
                    "Small (<= 3 Passives)",
                    "Small Cluster Jewel",
                    CompareOp::Lte,
                    3u8,
                ),
            ] {
                doc.push(
                    RuleBlock::show(format!("4. Cluster Jewels — Optimal {label} (ilvl 84+)"))
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::base_type_exact([base]))
                        .with_condition(Condition::ItemLevel(CompareOp::Gte, 84))
                        .with_condition(Condition::EnchantmentPassiveNum(op, passives))
                        .with_styles(pal.gear_jewel.to_actions(true)),
                );
            }
        }
    }
}

fn emit_cluster_jewel_remaining_fallbacks(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    pal: &ThemePalette,
    has_valid_cluster_jewels: bool,
) {
    match profile.strictness {
        FilterStrictness::LeagueStart | FilterStrictness::Standard => {
            doc.push(
                RuleBlock::show("4. Cluster Jewels — All Remaining")
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::base_type_exact([
                        "Large Cluster Jewel",
                        "Medium Cluster Jewel",
                        "Small Cluster Jewel",
                    ]))
                    .with_styles(pal.gear_jewel.to_actions(false)),
            );
        }
        FilterStrictness::Strict | FilterStrictness::Uber => {
            for (label, base, op, passives) in [
                (
                    "Large (8 Passives)",
                    "Large Cluster Jewel",
                    CompareOp::Exact,
                    8u8,
                ),
                (
                    "Medium (<= 5 Passives)",
                    "Medium Cluster Jewel",
                    CompareOp::Lte,
                    5u8,
                ),
                (
                    "Small (<= 3 Passives)",
                    "Small Cluster Jewel",
                    CompareOp::Lte,
                    3u8,
                ),
            ] {
                doc.push(
                    RuleBlock::show(format!("4. Cluster Jewels — Optimal {label} (ilvl 68+)"))
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::base_type_exact([base]))
                        .with_condition(Condition::ItemLevel(CompareOp::Gte, 68))
                        .with_condition(Condition::EnchantmentPassiveNum(op, passives))
                        .with_styles(pal.gear_jewel.to_actions(false)),
                );
            }
            // Hide remaining suboptimal Cluster Jewels before generic `Jewels` rules so
            // low-ilvl / off-passive Rare or Corrupted Cluster Jewels don't bypass passive filtering,
            // guarded by fresh cluster pricing data so fail-open never hides unpriced clusters.
            if board.is_fresh && has_valid_cluster_jewels {
                doc.push(gate_endgame_hide(
                    RuleBlock::hide(
                        "4. Cluster Jewels — Hide Suboptimal Remaining (Strict / Uber)",
                    )
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::base_type_exact([
                        "Large Cluster Jewel",
                        "Medium Cluster Jewel",
                        "Small Cluster Jewel",
                    ])),
                    profile.leveling.enabled,
                    POE1_ENDGAME_AREA_LEVEL,
                ));
            }
        }
    }
}

fn emit_poe1_crafting_bases(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    pal: &ThemePalette,
) {
    let (min_ilvl_floor, high_only) = match profile.poe1.crafting_bases {
        Poe1CraftingBaseMode::Ilvl84Plus => (84u8, false),
        Poe1CraftingBaseMode::Ilvl86Priced => (86u8, false),
        Poe1CraftingBaseMode::Ilvl86HighOnly => (86u8, true),
        Poe1CraftingBaseMode::Off => return,
    };

    let thresholds = EffectiveThresholds::from_profile(profile);
    let mut grouped: BTreeMap<(u8, u8, CraftingVariant), BTreeSet<String>> = BTreeMap::new();

    for entry in &board.crafting_bases {
        let base = entry.base_type.trim();
        if base.is_empty()
            || is_dev_placeholder_name(base)
            || is_placeholder_map_or_waystone_base(base)
        {
            continue;
        }
        let Some(variant) = parse_crafting_variant(entry.influence.as_deref()) else {
            continue;
        };
        let ilvl = entry.min_item_level.max(min_ilvl_floor);
        let thin_capped = profile.thin_listing_guard && entry.thin;
        let tier = if !thin_capped
            && thresholds.is_s(entry.base_value, entry.divine_value, board.divine_rate)
        {
            0
        } else if !thin_capped
            && thresholds.is_a(
                Game::Poe1,
                entry.base_value,
                entry.divine_value,
                board.divine_rate,
            )
        {
            1
        } else if !high_only && thresholds.is_b(entry.base_value) {
            2
        } else {
            continue;
        };
        grouped
            .entry((tier, ilvl, variant))
            .or_default()
            .insert(base.to_owned());
    }

    for ((tier, ilvl, variant), bases) in grouped {
        let plate = match tier {
            0 => pal.gear.s,
            1 => pal.gear.a,
            _ => match variant {
                CraftingVariant::None => pal.gear_base,
                CraftingVariant::Synthesised | CraftingVariant::Influences(_) => {
                    pal.gear_influenced
                }
            },
        };
        let mut block = RuleBlock::show(format!("4. PoE 1 Crafting Bases — ilvl {ilvl}+"))
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::ItemLevel(CompareOp::Gte, u16::from(ilvl)))
            .with_condition(Condition::base_type_exact(bases));
        match variant {
            CraftingVariant::None => {}
            CraftingVariant::Synthesised => {
                block = block.with_condition(Condition::SynthesisedItem(true));
            }
            CraftingVariant::Influences(tokens) => {
                let exact = tokens.len() > 1;
                block = block.with_condition(Condition::HasInfluence {
                    exact,
                    values: tokens,
                });
            }
        }
        block = block.with_styles(plate.to_actions(true));
        doc.push(block);
    }
}

fn emit_maps(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    if let Some(maps) = classes.get("Map") {
        emit_protected_special_maps(doc, profile, maps, pal);

        if profile.poe1.t17_and_8mod_only {
            emit_uber_maps(doc, maps, profile.leveling.enabled, pal);
        } else if profile.poe1.min_map_tier <= 1 {
            doc.push(
                RuleBlock::show("5. Maps — Red Maps (T11+)")
                    .with_condition(Condition::class_exact([maps]))
                    .with_condition(Condition::MapTier(CompareOp::Gte, 11))
                    .with_styles(pal.maps.b.to_actions(true)),
            );
            doc.push(
                RuleBlock::show("5. Maps — Yellow Maps (T6-T10)")
                    .with_condition(Condition::class_exact([maps]))
                    .with_condition(Condition::MapTier(CompareOp::Gte, 6))
                    .with_styles(
                        pal.maps
                            .b
                            .to_actions(profile.strictness == FilterStrictness::LeagueStart),
                    ),
            );
            doc.push(
                RuleBlock::show("5. Maps — White Maps (T1-T5)")
                    .with_condition(Condition::class_exact([maps]))
                    .with_condition(Condition::MapTier(CompareOp::Gte, 1))
                    .with_styles(pal.maps.c.to_actions(false)),
            );
        } else {
            let min_tier = profile.poe1.min_map_tier;
            doc.push(
                RuleBlock::show(format!("5. Maps — Tier {min_tier}+"))
                    .with_condition(Condition::class_exact([maps]))
                    .with_condition(Condition::MapTier(CompareOp::Gte, min_tier))
                    .with_styles(pal.maps.b.to_actions(true)),
            );
            doc.push(gate_endgame_hide(
                RuleBlock::hide(format!("5. Maps — Hide Below Tier {min_tier}"))
                    .with_condition(Condition::class_exact([maps]))
                    .with_condition(Condition::MapTier(CompareOp::Lt, min_tier)),
                profile.leveling.enabled,
                POE1_ENDGAME_AREA_LEVEL,
            ));
        }
    }

    let atlas_extras = classes.resolve_many(&[
        "ExpeditionLogbook",
        "HeistBlueprint",
        "ItemisedSanctum",
        "MiscMapItem",
        "AtlasUpgradeItem",
        "Relic",
        "Trinket",
    ]);
    doc.push(
        RuleBlock::show("5. Maps — Logbooks, Heist, Sanctum & Misc Map Items")
            .with_condition(Condition::class_exact(atlas_extras))
            .with_styles(pal.map_special.to_actions(true)),
    );

    emit_poe1_contracts(doc, profile, classes, pal);
}

fn emit_poe1_contracts(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let Some(contracts) = classes.get("HeistContract") else {
        return;
    };
    doc.push(
        RuleBlock::show("5. Maps — Unique Contracts")
            .with_condition(Condition::class_exact([contracts]))
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_styles(pal.unique_ambig.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Enchanted Contracts")
            .with_condition(Condition::class_exact([contracts]))
            .with_condition(Condition::AnyEnchantment(true))
            .with_styles(pal.map_special.to_actions(true)),
    );
    match profile.strictness {
        FilterStrictness::LeagueStart | FilterStrictness::Standard => {
            doc.push(
                RuleBlock::show("5. Maps — Contracts")
                    .with_condition(Condition::class_exact([contracts]))
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_styles(pal.maps.c.to_actions(false)),
            );
        }
        FilterStrictness::Strict => {
            doc.push(
                RuleBlock::show("5. Maps — Contracts (ilvl 83+)")
                    .with_condition(Condition::class_exact([contracts]))
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 83))
                    .with_styles(pal.maps.c.to_actions(false)),
            );
            doc.push(gate_endgame_hide(
                RuleBlock::hide("5. Maps — Hide Low Contracts (< ilvl 83)")
                    .with_condition(Condition::class_exact([contracts]))
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::ItemLevel(CompareOp::Lt, 83)),
                profile.leveling.enabled,
                POE1_ENDGAME_AREA_LEVEL,
            ));
        }
        FilterStrictness::Uber => {
            doc.push(gate_endgame_hide(
                RuleBlock::hide("5. Maps — Hide Ordinary Contracts (Uber)")
                    .with_condition(Condition::class_exact([contracts]))
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare)),
                profile.leveling.enabled,
                POE1_ENDGAME_AREA_LEVEL,
            ));
        }
    }
}

fn emit_protected_special_maps(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    maps: &str,
    pal: &ThemePalette,
) {
    doc.push(
        RuleBlock::show("5. Maps — Unique Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_styles(pal.unique_ambig.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Zana Memory Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::ZanaMemory(true))
            .with_styles(pal.map_pinnacle.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Valdo, Nightmare, Shaper Guardian & Vaal Temple Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::base_type_exact(
                POE1_SPECIAL_MAP_BASES.iter().copied(),
            ))
            .with_styles(pal.map_pinnacle.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Blight-Ravaged Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::UberBlightedMap(true))
            .with_styles(pal.map_pinnacle.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Blighted Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::BlightedMap(true))
            .with_styles(pal.map_special.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Tier 17")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::MapTier(CompareOp::Gte, 17))
            .with_styles(pal.map_pinnacle.to_actions(true)),
    );
    // Protect Guardian, Conqueror, and Enchanted/Delirium maps above ALL tier hides
    // (including Strict min_map_tier = 16 and Uber).
    doc.push(
        RuleBlock::show("5. Maps — Shaped Guardian Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::ShapedMap(true))
            .with_styles(pal.map_pinnacle.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Elder Guardian Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::ElderMap(true))
            .with_styles(pal.map_pinnacle.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("5. Maps — Conqueror Influenced Maps")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::HasInfluence {
                exact: false,
                values: vec![
                    "Crusader".to_owned(),
                    "Hunter".to_owned(),
                    "Redeemer".to_owned(),
                    "Warlord".to_owned(),
                ],
            })
            .with_styles(pal.map_pinnacle.to_actions(true)),
    );
    let mut enchanted_maps = RuleBlock::show("5. Maps — Enchanted & Delirium Maps")
        .with_condition(Condition::class_exact([maps]))
        .with_condition(Condition::AnyEnchantment(true));
    if profile.strictness == FilterStrictness::Uber {
        enchanted_maps = enchanted_maps.with_condition(Condition::MapTier(CompareOp::Gte, 14));
    }
    doc.push(enchanted_maps.with_styles(pal.map_special.to_actions(true)));
}

fn emit_uber_maps(
    doc: &mut FilterDocument,
    maps: &str,
    leveling_enabled: bool,
    pal: &ThemePalette,
) {
    doc.push(
        RuleBlock::show("5. Maps — Corrupted T16 (8-Mod Candidates)")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::MapTier(CompareOp::Gte, 16))
            .with_condition(Condition::Corrupted(true))
            .with_styles(pal.maps.b.to_actions(true)),
    );
    doc.push(gate_endgame_hide(
        RuleBlock::hide("5. Maps — Hide Non-T17 / Uncorrupted Maps (Uber)")
            .with_condition(Condition::class_exact([maps]))
            .with_condition(Condition::MapTier(CompareOp::Lt, 17)),
        leveling_enabled,
        POE1_ENDGAME_AREA_LEVEL,
    ));
}

fn gate_endgame_rule(block: RuleBlock, leveling_enabled: bool) -> RuleBlock {
    gate_endgame_hide(block, leveling_enabled, POE1_ENDGAME_AREA_LEVEL)
}

fn emit_poe1_utilities(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let lvl = profile.leveling.enabled;
    if profile.strictness == FilterStrictness::LeagueStart {
        push_quiet_rarity_rules(
            doc,
            gate_endgame_rule(
                RuleBlock::show("8. Utility — 5-Link Gear (League Start)")
                    .with_condition(Condition::LinkedSockets(CompareOp::Exact, 5)),
                lvl,
            ),
            pal.gear_utility,
            pal,
            Rarity::Unique,
        );
    }
    if profile.poe1.show_six_sockets {
        push_quiet_rarity_rules(
            doc,
            gate_endgame_rule(
                RuleBlock::show("8. Utility — 6-Socket Gear")
                    .with_condition(Condition::Sockets(CompareOp::Gte, 6)),
                lvl,
            ),
            pal.gear_utility,
            pal,
            Rarity::Rare,
        );
    }
    if profile.poe1.show_rgb {
        push_quiet_rarity_rules(
            doc,
            gate_endgame_rule(
                RuleBlock::show("8. Utility — Chromatic RGB Links").with_condition(
                    Condition::SocketGroup {
                        exact: false,
                        values: vec!["RGB".to_owned()],
                    },
                ),
                lvl,
            ),
            pal.gear_utility,
            pal,
            Rarity::Rare,
        );
    }

    let gem_classes = classes.resolve_many(&["Active Skill Gem", "Support Skill Gem"]);
    if matches!(
        profile.strictness,
        FilterStrictness::LeagueStart | FilterStrictness::Standard
    ) {
        if let Some(active) = classes.get("Active Skill Gem") {
            doc.push(
                RuleBlock::show("8. Utility — Vaal Skill Gems")
                    .with_condition(Condition::class_exact([active]))
                    .with_condition(Condition::Corrupted(true))
                    .with_condition(Condition::base_type_contains(["Vaal"]))
                    .with_styles(pal.gem_vaal.to_actions(false)),
            );
        }
        doc.push(
            RuleBlock::show("8. Utility — Leveled Gems (GemLevel >= 18)")
                .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
                .with_condition(Condition::GemLevel(CompareOp::Gte, 18))
                .with_styles(pal.gems.b.to_actions(false)),
        );
        let gcp_min_quality = match profile.strictness {
            FilterStrictness::LeagueStart => 5,
            _ => 10,
        };
        doc.push(
            RuleBlock::show(format!(
                "8. Utility — GCP Recipe Quality Gems (>= {gcp_min_quality}%)"
            ))
            .with_condition(Condition::class_exact(gem_classes.iter().cloned()))
            .with_condition(Condition::Quality(CompareOp::Gte, gcp_min_quality))
            .with_styles(pal.gems.c.to_actions(false)),
        );
        if profile.strictness == FilterStrictness::LeagueStart {
            doc.push(
                RuleBlock::show("8. Utility — Any Quality Gems (>= 1%)")
                    .with_condition(Condition::class_exact(gem_classes))
                    .with_condition(Condition::Quality(CompareOp::Gte, 1))
                    .with_styles(pal.c_low.to_actions(false)),
            );
        }
    } else if profile.strictness == FilterStrictness::Strict {
        doc.push(
            RuleBlock::show("8. Utility — GCP Recipe Quality Gems (>= 13%)")
                .with_condition(Condition::class_exact(gem_classes))
                .with_condition(Condition::Quality(CompareOp::Gte, 13))
                .with_styles(pal.gems.c.to_actions(false)),
        );
    }

    emit_poe1_flasks_tinctures_and_heist(doc, profile, classes, pal);
}

fn emit_poe1_flasks_tinctures_and_heist(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let heist_rogue = classes.resolve_many(POE1_HEIST_ROGUE_CLASSES);
    if profile.strictness == FilterStrictness::Uber {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("8. Utility — Top Heist Rogue Gear (ilvl 84+)")
                .with_condition(Condition::class_exact(heist_rogue))
                .with_condition(Condition::ItemLevel(CompareOp::Gte, 84)),
            pal.gear_utility,
            pal,
            Rarity::Rare,
        );
    } else {
        if let Some(utility) = classes.get("UtilityFlask") {
            push_quiet_rarity_rules(
                doc,
                RuleBlock::show("8. Utility — Utility Flasks (ilvl 84+)")
                    .with_condition(Condition::class_exact([utility]))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 84)),
                pal.gear_utility,
                pal,
                Rarity::Magic,
            );
        }
        if let Some(tincture) = classes.get("Tincture") {
            let min_tincture_ilvl = match profile.strictness {
                FilterStrictness::LeagueStart | FilterStrictness::Standard => 82,
                _ => 85,
            };
            push_quiet_rarity_rules(
                doc,
                RuleBlock::show(format!(
                    "8. Utility — Tinctures (ilvl {min_tincture_ilvl}+)"
                ))
                .with_condition(Condition::class_exact([tincture]))
                .with_condition(Condition::ItemLevel(CompareOp::Gte, min_tincture_ilvl)),
                pal.gear_utility,
                pal,
                Rarity::Magic,
            );
        }
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("8. Utility — Heist Rogue Gear (ilvl 83+)")
                .with_condition(Condition::class_exact(heist_rogue))
                .with_condition(Condition::ItemLevel(CompareOp::Gte, 83)),
            pal.gear_utility,
            pal,
            Rarity::Rare,
        );
    }

    emit_poe1_strictness_flasks_and_tinctures(doc, profile, classes, pal);
}

fn emit_poe1_strictness_flasks_and_tinctures(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let all_flasks = classes.resolve_many(POE1_FLASK_CLASSES);
    let lvl = profile.leveling.enabled;
    match profile.strictness {
        FilterStrictness::LeagueStart => {
            push_quiet_rarity_rules(
                doc,
                gate_endgame_rule(
                    RuleBlock::show("8. Utility — Quality Flasks (Bauble Recipe, >= 10%)")
                        .with_condition(Condition::class_exact(all_flasks.iter().cloned()))
                        .with_condition(Condition::Quality(CompareOp::Gte, 10)),
                    lvl,
                ),
                pal.gear_utility,
                pal,
                Rarity::Magic,
            );
            if let Some(utility) = classes.get("UtilityFlask") {
                push_quiet_rarity_rules(
                    doc,
                    gate_endgame_rule(
                        RuleBlock::show("8. Utility — Utility Flasks (League Start)")
                            .with_condition(Condition::class_exact([utility])),
                        lvl,
                    ),
                    pal.c_low,
                    pal,
                    Rarity::Magic,
                );
            }
            push_quiet_rarity_rules(
                doc,
                gate_endgame_rule(
                    RuleBlock::show("8. Utility — Top Life & Mana Flasks (League Start)")
                        .with_condition(Condition::class_exact(all_flasks))
                        .with_condition(Condition::base_type_exact(
                            POE1_TOP_LIFE_MANA_FLASKS.iter().copied(),
                        )),
                    lvl,
                ),
                pal.c_low,
                pal,
                Rarity::Magic,
            );
            if let Some(tincture) = classes.get("Tincture") {
                push_quiet_rarity_rules(
                    doc,
                    gate_endgame_rule(
                        RuleBlock::show("8. Utility — Tinctures (League Start)")
                            .with_condition(Condition::class_exact([tincture])),
                        lvl,
                    ),
                    pal.c_low,
                    pal,
                    Rarity::Magic,
                );
            }
        }
        FilterStrictness::Standard => {
            push_quiet_rarity_rules(
                doc,
                gate_endgame_rule(
                    RuleBlock::show("8. Utility — Quality Flasks (Bauble Recipe, >= 15%)")
                        .with_condition(Condition::class_exact(all_flasks))
                        .with_condition(Condition::Quality(CompareOp::Gte, 15)),
                    lvl,
                ),
                pal.gear_utility,
                pal,
                Rarity::Magic,
            );
        }
        FilterStrictness::Strict | FilterStrictness::Uber => {}
    }
}

fn emit_poe1_unpriced_shards(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
    pinned_names: &BTreeSet<String>,
) {
    if !pinned_names.contains(POE1_SCROLL_FRAGMENT)
        && let Some(curr) = classes.get("StackableCurrency")
    {
        doc.push(gate_endgame_hide(
            RuleBlock::hide("9. Utility — Hide Scroll Fragments")
                .with_condition(Condition::class_exact([curr]))
                .with_condition(Condition::base_type_exact([POE1_SCROLL_FRAGMENT])),
            profile.leveling.enabled,
            POE1_ENDGAME_AREA_LEVEL,
        ));
    }

    emit_unpriced_low_shards(
        doc,
        board,
        profile,
        classes,
        pal,
        pinned_names,
        POE1_LOW_CURRENCY_SHARDS,
        POE1_ENDGAME_AREA_LEVEL,
    );
}

fn emit_poe1_top_rares(
    doc: &mut FilterDocument,
    comment: &str,
    min_ilvl: Option<u16>,
    top_bases: Vec<String>,
    armour_weapons: Vec<String>,
    pal: &ThemePalette,
) {
    let mut block =
        RuleBlock::show(comment).with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare));
    if let Some(ilvl) = min_ilvl {
        block = block.with_condition(Condition::ItemLevel(CompareOp::Gte, ilvl));
    }
    if top_bases.is_empty() {
        block = block.with_condition(Condition::class_exact(armour_weapons));
    } else {
        block = block.with_condition(Condition::base_type_exact(top_bases));
    }
    doc.push(block.with_styles(pal.gear_rare.to_actions(false)));
}

fn emit_poe1_corrupted_mirrored_rare_hides(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    armour_weapons: &[String],
    jewellery: &[String],
) {
    let mut plain_rare_classes = armour_weapons.to_vec();
    plain_rare_classes.extend(jewellery.iter().cloned());
    doc.push(gate_endgame_hide(
        RuleBlock::hide("10. Plain Rares — Hide Unidentified Corrupted (0-Implicit)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
            .with_condition(Condition::class_exact(plain_rare_classes.iter().cloned()))
            .with_condition(Condition::Corrupted(true))
            .with_condition(Condition::Identified(false))
            .with_condition(Condition::CorruptedMods(CompareOp::Exact, 0)),
        profile.leveling.enabled,
        POE1_ENDGAME_AREA_LEVEL,
    ));
    doc.push(gate_endgame_hide(
        RuleBlock::hide("10. Plain Rares — Hide Unidentified Mirrored (0-Implicit)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
            .with_condition(Condition::class_exact(plain_rare_classes))
            .with_condition(Condition::Mirrored(true))
            .with_condition(Condition::Identified(false))
            .with_condition(Condition::CorruptedMods(CompareOp::Exact, 0)),
        profile.leveling.enabled,
        POE1_ENDGAME_AREA_LEVEL,
    ));
}

fn emit_plain_rares_and_gear_hide(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let jewellery = classes.resolve_many(&["Ring", "Amulet", "Belt"]);
    let armour_weapons = classes.resolve_many(POE1_ARMOUR_WEAPON_CLASSES);
    let top_bases = collect_poe1_top_rare_bases(board, &armour_weapons);

    if profile.plain_rares != PlainRareMode::Hide {
        emit_poe1_corrupted_mirrored_rare_hides(doc, profile, &armour_weapons, &jewellery);
    }

    match profile.plain_rares {
        PlainRareMode::TopAndJewellery => {
            doc.push(
                RuleBlock::show("10. Plain Rares — Jewellery")
                    .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                    .with_condition(Condition::class_exact(jewellery))
                    .with_styles(pal.gear_rare.to_actions(false)),
            );
            let fallback_ilvl = top_bases.is_empty().then_some(75);
            let mut top_doc = FilterDocument::new(Game::Poe1);
            emit_poe1_top_rares(
                &mut top_doc,
                "10. Plain Rares — Top Endgame Bases",
                fallback_ilvl,
                top_bases,
                armour_weapons,
                pal,
            );
            for mut block in top_doc.blocks {
                if profile.leveling.enabled && fallback_ilvl.is_none() {
                    block.conditions.push(Condition::AreaLevel(
                        CompareOp::Gte,
                        POE1_ENDGAME_AREA_LEVEL,
                    ));
                }
                doc.push(block);
            }
        }
        PlainRareMode::JewelleryAndTop => {
            doc.push(
                RuleBlock::show("10. Plain Rares — Jewellery (ilvl 82+)")
                    .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                    .with_condition(Condition::class_exact(jewellery))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 82))
                    .with_styles(pal.gear_rare.to_actions(false)),
            );
            emit_poe1_top_rares(
                doc,
                "10. Plain Rares — Top Bases (ilvl 84+)",
                Some(84),
                top_bases,
                armour_weapons,
                pal,
            );
        }
        PlainRareMode::JewelsAndTop => {
            emit_poe1_top_rares(
                doc,
                "10. Plain Rares — Top Bases (ilvl 84+)",
                Some(84),
                top_bases,
                armour_weapons,
                pal,
            );
        }
        PlainRareMode::Hide => {}
    }

    let hide_classes = classes.resolve_many(POE1_HIDEABLE_GEAR_CLASSES);
    doc.push(gate_endgame_hide(
        RuleBlock::hide("10. Endgame — Hide Remaining Plain Normal/Magic/Rare Gear")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(hide_classes)),
        profile.leveling.enabled,
        POE1_ENDGAME_AREA_LEVEL,
    ));

    if board.is_fresh
        && board
            .items
            .iter()
            .any(|i| i.category == FilterCategory::Gem)
    {
        let gem_classes = classes.resolve_many(&["Active Skill Gem", "Support Skill Gem"]);
        doc.push(gate_endgame_hide(
            RuleBlock::hide("10. Endgame — Hide Low-Level / Zero-Quality Gems")
                .with_condition(Condition::class_exact(gem_classes)),
            profile.leveling.enabled,
            POE1_ENDGAME_AREA_LEVEL,
        ));
    }

    let heist_rogue = classes.resolve_many(POE1_HEIST_ROGUE_CLASSES);
    doc.push(gate_endgame_hide(
        RuleBlock::hide("10. Endgame — Hide Low Heist Rogue Gear")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(heist_rogue)),
        profile.leveling.enabled,
        POE1_ENDGAME_AREA_LEVEL,
    ));
}

fn collect_poe1_top_rare_bases(
    board: &FilterEconomyBoard,
    armour_weapon_names: &[String],
) -> Vec<String> {
    let allowed_names: BTreeSet<&str> = armour_weapon_names.iter().map(String::as_str).collect();
    let mut set = BTreeSet::new();
    for entry in &board.crafting_bases {
        let is_gear = entry
            .item_class
            .as_deref()
            .is_some_and(|c| allowed_names.contains(c));
        let name = entry.base_type.trim();
        if entry.is_top_tier && is_gear && !name.is_empty() && !is_dev_placeholder_name(name) {
            set.insert(name.to_owned());
        }
    }
    for entry in &board.base_catalog {
        let name = entry.name.trim();
        if entry.drop_level >= 68
            && POE1_ARMOUR_WEAPON_CLASSES.contains(&entry.item_class_id.as_str())
            && !name.is_empty()
            && !is_dev_placeholder_name(name)
        {
            set.insert(name.to_owned());
        }
    }
    set.into_iter().collect()
}

//! Path of Exile 2 endgame `.filter` compiler implementing the 11-step
//! canonical precedence order with idiomatic PoE 2 mechanics: Divine-anchored
//! A-tier, Exceptional extra-socket & over-quality drops, auto-derived Chancing
//! white bases, clean ilvl 80/81/82+ Normal/Magic crafting bases, Breach Rings,
//! Tiered Unidentified Rares (`UnidentifiedItemTier`), Salvage gear, Uncut Gems,
//! Waystones & Precursor Tablets, and zero PoE 1 keywords.

use std::collections::{BTreeMap, BTreeSet};

use crate::Game;
use crate::filter_economy::FilterEconomyBoard;
use crate::filter_profile::{
    FilterProfile, FilterStrictness, PlainRareMode, Poe2CraftingBaseMode, SalvageMode,
};

use crate::filter::class_map::ClassResolver;
use crate::filter::common::{
    emit_b_tier_and_uniques, emit_c_tier_economy, emit_economy_hides, emit_gold_and_scroll_show,
    emit_manual_pins, emit_s_and_a_economy, emit_unpriced_low_shards, emit_utility_stacks,
    gate_endgame_hide, push_quiet_rarity_rules,
};
use crate::filter::economy::{
    POE2_A_FLOOR_CURRENCY, POE2_B_FLOOR_CURRENCY, POE2_S_FLOOR_CURRENCY, classify_economy,
};
use crate::filter::ir::{CompareOp, Condition, FilterDocument, Rarity, RuleBlock};
use crate::filter::leveling::{LevelingScope, emit_poe2_leveling};
use crate::filter::themes::{ThemePalette, palette};
use crate::filter_economy::{
    is_dev_placeholder_name, is_poe2_implicit_driven_class, is_poe2_verisium_base_name,
};

fn is_excluded_poe2_equipment_base(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || is_dev_placeholder_name(trimmed)
        || is_poe2_verisium_base_name(trimmed)
        || trimmed.eq_ignore_ascii_case("Ring")
}

/// Endgame `AreaLevel` gate applied to all PoE 2 endgame `Hide` rules when leveling is enabled.
pub const POE2_ENDGAME_AREA_LEVEL: u16 = 65;

/// Scroll base names for PoE 2.
const POE2_SCROLL_NAMES: &[&str] = &["Scroll of Wisdom"];

/// PoE 2 low-value currency shards explicitly handled when absent from CX/poe.ninja
/// so they never fall through to Step 11 Loud Safety Catch-All.
const POE2_LOW_CURRENCY_SHARDS: &[&str] = &[
    "Alchemy Shard",
    "Artificer's Shard",
    "Regal Shard",
    "Transmutation Shard",
];

/// Vowel tokens used with `HasExplicitMod >= N` to count explicit modifiers on PoE 2 drops.
const EXPLICIT_MOD_COUNT_VOWELS: &[&str] = &["a", "e", "i", "o", "u", "y"];

/// PoE 2 Kalandra & exotic crafting bases protected above Step 10 gear hides.
const POE2_EXOTIC_BASES: &[&str] = &[
    "Absent Amulet",
    "Dusk Amulet",
    "Dusk Ring",
    "Gloam Amulet",
    "Gloam Ring",
    "Grasping Mail",
    "Penumbra Amulet",
    "Penumbra Ring",
    "Refined Breach Ring",
    "Tenebrous Amulet",
    "Tenebrous Ring",
];

/// PoE 2 equipment classes whose normal maximum socket count is 2 (`Sockets >= 3` is exceptional).
const POE2_TWO_SOCKET_CLASSES: &[&str] = &[
    "Body Armour",
    "Bow",
    "Crossbow",
    "Staff",
    "Talisman",
    "TrapTool",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "Warstaff",
];

/// PoE 2 equipment classes whose normal maximum socket count is 1 (`Sockets >= 2` is exceptional).
const POE2_ONE_SOCKET_CLASSES: &[&str] = &[
    "Boots",
    "Buckler",
    "Claw",
    "CrestShield",
    "Dagger",
    "Flail",
    "Focus",
    "Gloves",
    "Helmet",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Sceptre",
    "Spear",
    "Targe",
    "TowerShield",
    "Wand",
];

/// PoE 2 equipment classes whose normal socket count is 0 (`Sockets >= 1` is exceptional).
const POE2_ZERO_SOCKET_CLASSES: &[&str] = &["Amulet", "Belt", "Quiver", "Ring"];

/// PoE 2 Time-Lost Jewels always protected regardless of strictness.
const POE2_TIME_LOST_JEWELS: &[&str] = &[
    "Time-Lost Diamond",
    "Time-Lost Emerald",
    "Time-Lost Ruby",
    "Time-Lost Sapphire",
];

/// PoE 2 marquee non-Breach jewellery bases kept visible as both clean and Rare drops
/// across all strictness presets (including Strict and Uber).
const POE2_MARQUEE_JEWELLERY_BASES: &[&str] = &[
    "Amethyst Ring",
    "Gold Ring",
    "Heavy Belt",
    "Prismatic Ring",
    "Sapphire Ring",
    "Solar Amulet",
    "Stellar Amulet",
    "Utility Belt",
];

/// PoE 2 desirable Charm bases kept visible across `LeagueStart`, Standard, and Strict.
const POE2_MARQUEE_CHARMS: &[&str] = &[
    "Amethyst Charm",
    "Golden Charm",
    "Silver Charm",
    "Stone Charm",
    "Thawing Charm",
];

/// PoE 2 top endgame Life/Mana Flask bases.
const POE2_TOP_FLASKS: &[&str] = &["Ultimate Life Flask", "Ultimate Mana Flask"];

/// PoE 2 weapon archetypes whose endgame viability is driven by per-base implicits/skills
/// rather than `drop_level` tiers (`Quivers`, `Wands`, `Sceptres`, `Staves`).
const POE2_IMPLICIT_DRIVEN_ARCHETYPES: &[&str] = &["quiver", "sceptre", "staff", "wand"];

/// All PoE 2 equipment/flask/charm classes hidden in Step 10 after protected & rare rules.
const POE2_HIDEABLE_GEAR_CLASSES: &[&str] = &[
    "Amulet",
    "Belt",
    "Body Armour",
    "Boots",
    "Bow",
    "Buckler",
    "Claw",
    "CrestShield",
    "Crossbow",
    "Dagger",
    "Flail",
    "Focus",
    "Gloves",
    "Helmet",
    "Jewel",
    "LifeFlask",
    "ManaFlask",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Quiver",
    "Ring",
    "Sceptre",
    "Spear",
    "Staff",
    "Talisman",
    "Targe",
    "TowerShield",
    "TrapTool",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "UtilityFlask",
    "Wand",
    "Warstaff",
];

const POE2_ARMOUR_WEAPON_CLASSES: &[&str] = &[
    "Body Armour",
    "Boots",
    "Bow",
    "Buckler",
    "Claw",
    "CrestShield",
    "Crossbow",
    "Dagger",
    "Flail",
    "Focus",
    "Gloves",
    "Helmet",
    "One Hand Axe",
    "One Hand Mace",
    "One Hand Sword",
    "Quiver",
    "Sceptre",
    "Spear",
    "Staff",
    "Talisman",
    "Targe",
    "TowerShield",
    "TrapTool",
    "Two Hand Axe",
    "Two Hand Mace",
    "Two Hand Sword",
    "Wand",
    "Warstaff",
];

/// PoE 2 defensive/ranged offhand classes highlighted in `TopAndJewellery` rare mode.
const POE2_OFFHAND_CLASSES: &[&str] = &[
    "Buckler",
    "CrestShield",
    "Focus",
    "Quiver",
    "Targe",
    "TowerShield",
];

/// Campaign-visible non-gear classes kept out of Safety Catch-All when leveling is enabled.
const POE2_CAMPAIGN_EXTRA_CLASSES: &[&str] = &[
    "Active Skill Gem",
    "ItemisedSanctum",
    "Map",
    "MapFragment",
    "Omen",
    "SoulCore",
    "Support Skill Gem",
    "UltimatumKey",
    "UncutReservationGemStackable",
    "UncutSkillGemStackable",
    "UncutSupportGemStackable",
];

/// Builds a complete PoE 2 endgame [`FilterDocument`] in canonical 11-step order.
#[must_use]
pub fn build_poe2_document(board: &FilterEconomyBoard, profile: &FilterProfile) -> FilterDocument {
    let pal = palette(profile.theme);
    let classes = ClassResolver::new(Game::Poe2, &board.item_classes);
    let mut doc = FilterDocument::new(Game::Poe2);

    doc.push_header(format!(
        "Avarum standalone filter — PoE 2 | League: {} | Preset: {} | Theme: {}",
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

    // 2. Protected static jackpots & PoE 2 Exceptional drops (including corrupted uniques).
    emit_static_jackpots(&mut doc, &classes, &pal);

    // 3. Immutable A-floor currencies + Economy S-tier & A-tier across all categories.
    emit_s_and_a_economy(&mut doc, &classes, &pal, &buckets, POE2_A_FLOOR_CURRENCY);
    doc.push(
        RuleBlock::show("3. Protected — Time-Lost Jewels")
            .with_condition(Condition::base_type_exact(
                POE2_TIME_LOST_JEWELS.iter().copied(),
            ))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    // 4. PoE 2 protected gear, Tiered Unid Rares, Chancing White Bases, Clean Crafting Bases, Uncut Gems.
    emit_protected_gear_and_crafting(&mut doc, board, profile, &classes, &pal);

    // 5. Waystones, Precursor Tablets & Endgame Keys.
    emit_waystones_and_tablets(&mut doc, profile, &classes, &pal);

    // 6. B-tier economy families & Ambiguous Unique bases.
    emit_b_tier_and_uniques(&mut doc, &classes, &pal, &buckets, POE2_B_FLOOR_CURRENCY);

    // 7. Utility currency StackSize >= N rules (ALWAYS emitted above Step 9 hides).
    emit_utility_stacks(
        &mut doc,
        profile,
        &classes,
        &pal,
        &buckets,
        POE2_SCROLL_NAMES,
    );

    // 8. C-tier visible economy items + Unique Rings + High-Quality Charms + Salvage Gear + Cut/Lineage Gems + Flasks/Charms + Gold + Scrolls.
    emit_c_tier_economy(&mut doc, profile, &pal, &buckets);
    emit_poe2_pre_salvage_protections(&mut doc, &classes, &pal, &buckets);
    emit_poe2_salvage(&mut doc, profile, &classes, &pal);
    emit_poe2_flasks_charms_and_cut_gems(&mut doc, profile, &classes, &pal);
    emit_gold_and_scroll_show(
        &mut doc,
        profile,
        &classes,
        &pal,
        POE2_SCROLL_NAMES,
        POE2_ENDGAME_AREA_LEVEL,
    );

    // 9. Economy Hide rules (fail-open guarded + leveling AreaLevel gated) + unpriced low shards.
    emit_economy_hides(
        &mut doc,
        board,
        profile,
        &classes,
        &buckets,
        POE2_SCROLL_NAMES,
        POE2_ENDGAME_AREA_LEVEL,
    );
    emit_unpriced_low_shards(
        &mut doc,
        board,
        profile,
        &classes,
        &pal,
        &pinned_names,
        POE2_LOW_CURRENCY_SHARDS,
        POE2_ENDGAME_AREA_LEVEL,
    );

    // 10. Plain Rares, endgame plain gear hide, and unpriced endgame fallbacks.
    emit_plain_rares_and_gear_hide(&mut doc, board, profile, &classes, &pal);
    emit_poe2_unpriced_fallbacks(&mut doc, &classes, &pal);

    // 10b. Data-driven RePoE leveling rules below AreaLevel 65 when leveling is enabled.
    if profile.leveling.enabled {
        emit_poe2_leveling(
            &mut doc,
            board,
            profile,
            &classes,
            &pal,
            LevelingScope {
                area_gate: POE2_ENDGAME_AREA_LEVEL,
                armour_weapon_classes: POE2_ARMOUR_WEAPON_CLASSES,
                hideable_gear_classes: POE2_HIDEABLE_GEAR_CLASSES,
                extra_campaign_classes: POE2_CAMPAIGN_EXTRA_CLASSES,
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
                    POE2_S_FLOOR_CURRENCY.iter().copied(),
                ))
                .with_styles(pal.currency.s.to_actions(true)),
        );
    }

    if let Some(quest) = classes.get("QuestItem") {
        doc.push(
            RuleBlock::show("2. Protected — Quest Items")
                .with_condition(Condition::class_exact([quest]))
                .with_styles(pal.quest.to_actions(true)),
        );
    }

    if let Some(local) = classes.get("InstanceLocalItem") {
        doc.push(
            RuleBlock::show("2. Protected — Instance Local Items")
                .with_condition(Condition::class_exact([local]))
                .with_styles(pal.quest.to_actions(false)),
        );
    }

    if let Some(fishing) = classes.get("FishingRod") {
        doc.push(
            RuleBlock::show("2. Protected Jackpot — Fishing Rods")
                .with_condition(Condition::class_exact([fishing]))
                .with_styles(pal.gear.s.to_actions(true)),
        );
    }

    let keys = classes.resolve_many(&["PinnacleKeyStackable", "VaultKey"]);
    doc.push(
        RuleBlock::show("2. Protected Jackpot — Pinnacle & Vault Keys")
            .with_condition(Condition::class_exact(keys))
            .with_styles(pal.fragments.s.to_actions(true)),
    );

    // PoE 2 Exceptional non-unique drops (`Rarity <= Rare`); Unique exceptional drops are emitted
    // at the top of Step 4 below Step 3 `S · Tink Uniques` so chase uniques keep their S-tier tink.
    doc.push(
        RuleBlock::show("2. Protected Exceptional — Over-Quality (> 20%)")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::Quality(CompareOp::Gt, 20))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    let two_sock = classes.resolve_many(POE2_TWO_SOCKET_CLASSES);
    doc.push(
        RuleBlock::show("2. Protected Exceptional — Extra Sockets (3+ on 2-Socket Slots)")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(two_sock))
            .with_condition(Condition::Sockets(CompareOp::Gte, 3))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    let one_sock = classes.resolve_many(POE2_ONE_SOCKET_CLASSES);
    doc.push(
        RuleBlock::show("2. Protected Exceptional — Extra Sockets (2+ on 1-Socket Slots)")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(one_sock))
            .with_condition(Condition::Sockets(CompareOp::Gte, 2))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    let zero_sock = classes.resolve_many(POE2_ZERO_SOCKET_CLASSES);
    doc.push(
        RuleBlock::show("2. Protected Exceptional — Socketed Jewellery & Quivers (1+ Socket)")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(zero_sock))
            .with_condition(Condition::Sockets(CompareOp::Gte, 1))
            .with_styles(pal.gear.a.to_actions(true)),
    );
}

fn emit_protected_gear_and_crafting(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    // Engine-flagged AlwaysShow items and Twice-Corrupted drops (all rarities: gear, uniques,
    // jewels, cut gems) sit below Step 3 `S · Tink` economy so chase S-tier drops keep S-tier tink.
    doc.push(
        RuleBlock::show("4. Protected — Always Show Items")
            .with_condition(Condition::AlwaysShow(true))
            .with_styles(pal.currency.a.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected Exceptional — Twice-Corrupted Drops")
            .with_condition(Condition::TwiceCorrupted(true))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    // Exceptional Unique drops (placed below Step 3 `S · Tink Uniques` so chase uniques keep S-tier
    // while lower-tier over-quality / extra-socket / Vaal / corrupted uniques stay protected above Step 9).
    emit_poe2_exceptional_uniques(doc, classes, pal);

    // Tiered Unidentified Rares (`UnidentifiedItemTier`): Tier 5 elevated A-tier precedes crafting rules.
    let min_tier = profile.poe2.min_unid_item_tier.clamp(2, 5);
    doc.push(
        RuleBlock::show("4. Protected Gear — Tier 5 Unidentified Rare (Elevated)")
            .with_condition(Condition::UnidentifiedItemTier(CompareOp::Gte, 5))
            .with_styles(pal.gear.a.to_actions(true)),
    );

    // Corrupted enchanted and 5+ mod Jewels (`gear.a`) precede subtype crafting rules (e.g. Fractured).
    if let Some(jewels) = classes.get("Jewel") {
        doc.push(
            RuleBlock::show("4. Jewels — Corrupted Enchanted Jewels")
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::class_exact([jewels]))
                .with_condition(Condition::AnyEnchantment(true))
                .with_condition(Condition::Corrupted(true))
                .with_styles(pal.gear.a.to_actions(true)),
        );
        doc.push(
            RuleBlock::show("4. Jewels — Corrupted 5+ Mod Jewels")
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::class_exact([jewels]))
                .with_condition(Condition::Corrupted(true))
                .with_condition(Condition::has_explicit_mod_count(
                    CompareOp::Gte,
                    5,
                    EXPLICIT_MOD_COUNT_VOWELS.iter().copied(),
                ))
                .with_styles(pal.gear.a.to_actions(true)),
        );
    }

    doc.push(
        RuleBlock::show("4. Protected Gear — Fractured")
            .with_condition(Condition::FracturedItem(true))
            .with_styles(pal.gear_fractured.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected Gear — Exotic & Kalandra Bases")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::base_type_exact(
                POE2_EXOTIC_BASES.iter().copied(),
            ))
            .with_styles(pal.gear_base.to_actions(true)),
    );

    if min_tier < 5 {
        doc.push(
            RuleBlock::show(format!(
                "4. Protected Gear — Tiered Unidentified Rare (Tier {min_tier}+)"
            ))
            .with_condition(Condition::UnidentifiedItemTier(CompareOp::Gte, min_tier))
            .with_styles(pal.gear_influenced.to_actions(true)),
        );
    }

    // Auto-derived Chancing White Bases (`Rarity Normal`, `Corrupted False`).
    if let Some(min_div) = profile
        .poe2
        .chancing_min_divine
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        let chancing_bases: Vec<String> = board
            .chancing_bases
            .iter()
            .filter(|entry| {
                entry.top_unique_divine >= min_div
                    && (!profile.thin_listing_guard || !entry.thin)
                    && !is_excluded_poe2_equipment_base(&entry.base_type)
            })
            .map(|entry| entry.base_type.trim().to_owned())
            .collect();
        doc.push(
            RuleBlock::show(format!(
                "4. PoE 2 Chancing White Bases (>= {min_div:.1}d unique)"
            ))
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Normal))
            .with_condition(Condition::Corrupted(false))
            .with_condition(Condition::base_type_exact(chancing_bases))
            .with_styles(pal.gear_base.to_actions(true)),
        );
    }

    // Dedicated PoE 2 Jewels (decoupled from PlainRareMode::Hide).
    emit_poe2_jewels(doc, profile, classes, pal);

    // Clean Crafting Bases (`Rarity <= Magic`, `Corrupted False`), Breach Rings & Rare Marquee Jewellery.
    emit_poe2_clean_crafting_bases(doc, board, profile, classes, pal);

    // Uncut Gems & Skill/Support Gems.
    emit_poe2_gems(doc, profile, classes, pal);
}

fn emit_poe2_exceptional_uniques(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    doc.push(
        RuleBlock::show("4. Protected Exceptional — Vaal-Modded Uniques")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::HasVaalUniqueMod(true))
            .with_styles(pal.uniques.a.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected Exceptional — Unique Over-Quality (> 20%)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::Quality(CompareOp::Gt, 20))
            .with_styles(pal.uniques.a.to_actions(true)),
    );
    let two_sock = classes.resolve_many(POE2_TWO_SOCKET_CLASSES);
    doc.push(
        RuleBlock::show("4. Protected Exceptional — Unique Extra Sockets (3+ on 2-Socket Slots)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::class_exact(two_sock))
            .with_condition(Condition::Sockets(CompareOp::Gte, 3))
            .with_styles(pal.uniques.a.to_actions(true)),
    );
    let one_sock = classes.resolve_many(POE2_ONE_SOCKET_CLASSES);
    doc.push(
        RuleBlock::show("4. Protected Exceptional — Unique Extra Sockets (2+ on 1-Socket Slots)")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::class_exact(one_sock))
            .with_condition(Condition::Sockets(CompareOp::Gte, 2))
            .with_styles(pal.uniques.a.to_actions(true)),
    );
    let zero_sock = classes.resolve_many(POE2_ZERO_SOCKET_CLASSES);
    doc.push(
        RuleBlock::show(
            "4. Protected Exceptional — Unique Socketed Jewellery & Quivers (1+ Socket)",
        )
        .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
        .with_condition(Condition::class_exact(zero_sock))
        .with_condition(Condition::Sockets(CompareOp::Gte, 1))
        .with_styles(pal.uniques.a.to_actions(true)),
    );
    if let Some(jewels) = classes.get("Jewel") {
        doc.push(
            RuleBlock::show("4. Protected — Corrupted Unique Jewels")
                .with_condition(Condition::class_exact([jewels]))
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::Corrupted(true))
                .with_styles(pal.unique_special.to_actions(true)),
        );
    }
    doc.push(
        RuleBlock::show("4. Protected — Vaal Uniques")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::IsVaalUnique(true))
            .with_styles(pal.unique_special.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Protected — Corrupted Enchanted Uniques")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
            .with_condition(Condition::AnyEnchantment(true))
            .with_condition(Condition::Corrupted(true))
            .with_styles(pal.unique_special.to_actions(true)),
    );
}

fn emit_poe2_jewels(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let Some(jewels) = classes.get("Jewel") else {
        return;
    };

    // Rare Jewels always show prominently across every strictness preset (including Uber).
    doc.push(
        RuleBlock::show("4. Jewels — Rare Jewels")
            .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
            .with_condition(Condition::class_exact([jewels]))
            .with_styles(pal.gear_jewel.to_actions(true)),
    );

    let quiet_jewel = pal.gear_jewel_low.with_text(pal.gear_base_low.text);
    match profile.strictness {
        FilterStrictness::LeagueStart | FilterStrictness::Standard | FilterStrictness::Strict => {
            push_quiet_rarity_rules(
                doc,
                RuleBlock::show("4. Jewels — Normal & Magic Jewels")
                    .with_condition(Condition::class_exact([jewels])),
                quiet_jewel,
                pal,
                Rarity::Magic,
            );
        }
        FilterStrictness::Uber => {
            push_quiet_rarity_rules(
                doc,
                RuleBlock::show("4. Jewels — Corrupted Magic Jewels")
                    .with_condition(Condition::class_exact([jewels]))
                    .with_condition(Condition::Corrupted(true)),
                quiet_jewel,
                pal,
                Rarity::Magic,
            );
        }
    }
}

#[derive(Clone, Copy)]
enum Poe2CleanBaseScope {
    /// Broad top equipment bases plus marquee jewellery.
    AllEquipment,
    /// Marquee jewellery only.
    JewelleryOnly,
    /// Top drop-level equipment bases per `(class, defense_archetype)` plus implicit-driven classes and marquee jewellery.
    TopEquipment,
}

fn emit_poe2_clean_crafting_bases(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let (min_ilvl, scope) = match profile.poe2.clean_crafting_bases {
        Poe2CraftingBaseMode::All80Plus => (80u16, Poe2CleanBaseScope::AllEquipment),
        Poe2CraftingBaseMode::Jewellery81Plus => (81u16, Poe2CleanBaseScope::JewelleryOnly),
        Poe2CraftingBaseMode::Jewellery82Plus => (82u16, Poe2CleanBaseScope::JewelleryOnly),
        Poe2CraftingBaseMode::TopGear82Plus => (82u16, Poe2CleanBaseScope::TopEquipment),
        Poe2CraftingBaseMode::Off => return,
    };

    // Always highlight Breach Rings (`ilvl >= min_ilvl`), `ilvl 75+` on LeagueStart/Standard/Strict,
    // and keep all lower-ilvl Breach Rings visible on LeagueStart/Standard.
    doc.push(
        RuleBlock::show(format!(
            "4. PoE 2 Crafting — Breach Rings (ilvl {min_ilvl}+)"
        ))
        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
        .with_condition(Condition::ItemLevel(CompareOp::Gte, min_ilvl))
        .with_condition(Condition::base_type_exact(["Breach Ring"]))
        .with_styles(pal.gear_base.to_actions(true)),
    );
    let quiet_breach = pal.gear.c.with_text(pal.gear_base_low.text);
    if !matches!(profile.strictness, FilterStrictness::Uber) && min_ilvl > 75 {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("4. PoE 2 Crafting — Breach Rings (ilvl 75+)")
                .with_condition(Condition::ItemLevel(CompareOp::Gte, 75))
                .with_condition(Condition::base_type_exact(["Breach Ring"])),
            quiet_breach,
            pal,
            Rarity::Rare,
        );
    }
    if matches!(
        profile.strictness,
        FilterStrictness::LeagueStart | FilterStrictness::Standard
    ) {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("4. PoE 2 Crafting — Breach Rings (All Remaining)")
                .with_condition(Condition::base_type_exact(["Breach Ring"])),
            quiet_breach,
            pal,
            Rarity::Rare,
        );
    }

    // Keep Rare marquee jewellery visible alongside Normal/Magic crafting bases across Strict & Uber.
    doc.push(
        RuleBlock::show(format!(
            "4. PoE 2 Crafting — Rare Marquee Jewellery (ilvl {min_ilvl}+)"
        ))
        .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
        .with_condition(Condition::ItemLevel(CompareOp::Gte, min_ilvl))
        .with_condition(Condition::base_type_exact(
            POE2_MARQUEE_JEWELLERY_BASES.iter().copied(),
        ))
        .with_styles(pal.gear_base.to_actions(false)),
    );

    let bases_by_ilvl = select_poe2_clean_crafting_bases(board, classes, min_ilvl, scope);

    for (slot_ilvl, bases) in bases_by_ilvl.into_iter().rev() {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show(format!(
                "4. PoE 2 Clean Crafting Bases (Normal/Magic, ilvl {slot_ilvl}+)"
            ))
            .with_condition(Condition::Corrupted(false))
            .with_condition(Condition::ItemLevel(CompareOp::Gte, slot_ilvl))
            .with_condition(Condition::base_type_exact(bases)),
            pal.gear_base_low,
            pal,
            Rarity::Magic,
        );
    }
}

/// Selects PoE 2 clean crafting bases grouped by effective `ItemLevel` threshold
/// (excluding `Breach Ring`, which is already emitted by the preceding `Rarity <= Rare`
/// Breach Ring rule, and any `[DNT]` dev placeholders).
///
/// `JewelleryOnly` (`Jewellery81Plus` / `Jewellery82Plus`) emits only marquee
/// jewellery bases at `mode_min_ilvl`. `AllEquipment` (`All80Plus`) includes all
/// non-excluded `board.crafting_bases` plus marquee jewellery at `mode_min_ilvl`.
/// `TopEquipment` (`TopGear82Plus`) keeps marquee jewellery, implicit-driven
/// classes (`Quiver`, `Sceptre`, `Staff`, `Wand`), and the single highest
/// `drop_level` base(s) in each `(item_class, defense_archetype)` group while
/// honoring `mode_min_ilvl.max(entry.min_item_level)`.
fn select_poe2_clean_crafting_bases(
    board: &FilterEconomyBoard,
    classes: &ClassResolver,
    mode_min_ilvl: u16,
    scope: Poe2CleanBaseScope,
) -> BTreeMap<u16, Vec<String>> {
    if matches!(scope, Poe2CleanBaseScope::JewelleryOnly) {
        let mut grouped: BTreeMap<u16, Vec<String>> = BTreeMap::new();
        grouped.insert(
            mode_min_ilvl,
            POE2_MARQUEE_JEWELLERY_BASES
                .iter()
                .map(|&name| name.to_owned())
                .collect(),
        );
        return grouped;
    }

    let top_only = matches!(scope, Poe2CleanBaseScope::TopEquipment);
    let honor_slot_min_ilvl = top_only;
    let implicit_class_names: BTreeSet<String> = if top_only {
        classes
            .resolve_many(&["Quiver", "Sceptre", "Staff", "Wand"])
            .into_iter()
            .collect()
    } else {
        BTreeSet::new()
    };

    let mut max_drop_by_group: BTreeMap<(Option<&str>, Option<&str>), u8> = BTreeMap::new();
    if top_only {
        for entry in &board.crafting_bases {
            if is_excluded_poe2_equipment_base(&entry.base_type) || entry.drop_level == Some(0) {
                continue;
            }
            if let Some(dl) = entry.drop_level {
                let key = (
                    entry.item_class.as_deref(),
                    entry.defense_archetype.as_deref(),
                );
                let cur = max_drop_by_group.entry(key).or_insert(0);
                if dl > *cur {
                    *cur = dl;
                }
            }
        }
    }

    // Deduplicate by base name, keeping the lowest effective ilvl if duplicates occur.
    let mut base_to_ilvl: BTreeMap<String, u16> = BTreeMap::new();
    for entry in &board.crafting_bases {
        let name = entry.base_type.trim();
        if name == "Breach Ring"
            || is_excluded_poe2_equipment_base(name)
            || entry.drop_level == Some(0)
        {
            continue;
        }
        if top_only {
            let is_implicit_driven = entry
                .weapon_archetype
                .as_deref()
                .is_some_and(|a| POE2_IMPLICIT_DRIVEN_ARCHETYPES.contains(&a))
                || entry
                    .item_class
                    .as_deref()
                    .is_some_and(|c| implicit_class_names.contains(c));
            let is_group_max = entry.drop_level.is_some_and(|dl| {
                let key = (
                    entry.item_class.as_deref(),
                    entry.defense_archetype.as_deref(),
                );
                max_drop_by_group.get(&key).copied() == Some(dl)
            });
            if !POE2_MARQUEE_JEWELLERY_BASES.contains(&name) && !is_implicit_driven && !is_group_max
            {
                continue;
            }
        }
        let effective_ilvl = if honor_slot_min_ilvl {
            mode_min_ilvl.max(u16::from(entry.min_item_level))
        } else {
            mode_min_ilvl
        };
        base_to_ilvl
            .entry(name.to_owned())
            .and_modify(|cur| *cur = (*cur).min(effective_ilvl))
            .or_insert(effective_ilvl);
    }

    // Seed any marquee jewellery absent from a sparse or cold-start board without clamping
    // board-provided per-slot min_item_level thresholds.
    for &name in POE2_MARQUEE_JEWELLERY_BASES {
        base_to_ilvl.entry(name.to_owned()).or_insert(mode_min_ilvl);
    }

    let mut grouped: BTreeMap<u16, Vec<String>> = BTreeMap::new();
    for (base, ilvl) in base_to_ilvl {
        grouped.entry(ilvl).or_default().push(base);
    }
    grouped
}

fn emit_poe2_gems(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let uncut_skill_spirit =
        classes.resolve_many(&["UncutSkillGemStackable", "UncutReservationGemStackable"]);
    let min_level = profile.poe2.min_uncut_gem_level.clamp(1, 20);

    doc.push(
        RuleBlock::show("4. Gems — Level 20 Uncut Skill & Spirit Gems")
            .with_condition(Condition::class_exact(uncut_skill_spirit.iter().cloned()))
            .with_condition(Condition::GemLevel(CompareOp::Gte, 20))
            .with_styles(pal.gem_prestige.to_actions(true)),
    );

    if min_level < 20 {
        doc.push(
            RuleBlock::show(format!(
                "4. Gems — Uncut Skill & Spirit Gems (Level {min_level}+)"
            ))
            .with_condition(Condition::class_exact(uncut_skill_spirit.iter().cloned()))
            .with_condition(Condition::GemLevel(CompareOp::Gte, min_level))
            .with_styles(pal.gems.b.to_actions(true)),
        );
    }

    if min_level > 1 {
        if profile.strictness == FilterStrictness::Uber {
            doc.push(gate_endgame_hide(
                RuleBlock::hide(format!(
                    "4. Gems — Hide Low Uncut Skill & Spirit Gems (< {min_level})"
                ))
                .with_condition(Condition::class_exact(uncut_skill_spirit))
                .with_condition(Condition::GemLevel(CompareOp::Lt, min_level)),
                profile.leveling.enabled,
                POE2_ENDGAME_AREA_LEVEL,
            ));
        } else {
            if let Some(uncut_spirit) = classes.get("UncutReservationGemStackable") {
                doc.push(
                    RuleBlock::show("4. Gems — Uncut Spirit Gems")
                        .with_condition(Condition::class_exact([uncut_spirit]))
                        .with_styles(pal.gems.c.to_actions(false)),
                );
            }
            if let Some(uncut_skill) = classes.get("UncutSkillGemStackable") {
                doc.push(gate_endgame_hide(
                    RuleBlock::hide(format!(
                        "4. Gems — Hide Low Uncut Skill Gems (< {min_level})"
                    ))
                    .with_condition(Condition::class_exact([uncut_skill]))
                    .with_condition(Condition::GemLevel(CompareOp::Lt, min_level)),
                    profile.leveling.enabled,
                    POE2_ENDGAME_AREA_LEVEL,
                ));
            }
        }
    }

    if let Some(uncut_support) = classes.get("UncutSupportGemStackable") {
        if profile.strictness == FilterStrictness::Uber && min_level > 1 {
            doc.push(
                RuleBlock::show("4. Gems — High-Tier Uncut Support Gems")
                    .with_condition(Condition::class_exact([uncut_support]))
                    .with_condition(Condition::GemLevel(CompareOp::Gte, 3))
                    .with_styles(pal.gems.b.to_actions(false)),
            );
            doc.push(gate_endgame_hide(
                RuleBlock::hide("4. Gems — Hide Low Uncut Support Gems (Uber)")
                    .with_condition(Condition::class_exact([uncut_support]))
                    .with_condition(Condition::GemLevel(CompareOp::Lt, 3)),
                profile.leveling.enabled,
                POE2_ENDGAME_AREA_LEVEL,
            ));
        } else {
            doc.push(
                RuleBlock::show("4. Gems — Uncut Support Gems")
                    .with_condition(Condition::class_exact([uncut_support]))
                    .with_styles(pal.gems.c.to_actions(false)),
            );
        }
    }

    let cut_gems = classes.resolve_many(&["Active Skill Gem", "Support Skill Gem"]);
    doc.push(
        RuleBlock::show("4. Gems — High Level / Quality Cut Gems")
            .with_condition(Condition::class_exact(cut_gems.iter().cloned()))
            .with_condition(Condition::GemLevel(CompareOp::Gte, 19))
            .with_styles(pal.gems.b.to_actions(true)),
    );
    doc.push(
        RuleBlock::show("4. Gems — Quality Cut Gems (>= 10%)")
            .with_condition(Condition::class_exact(cut_gems))
            .with_condition(Condition::Quality(CompareOp::Gte, 10))
            .with_styles(pal.gems.b.to_actions(true)),
    );
}

fn emit_waystones_and_tablets(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    if let Some(waystones) = classes.get("Map") {
        doc.push(
            RuleBlock::show("5. Waystones — Unique Waystones")
                .with_condition(Condition::class_exact([waystones]))
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_styles(pal.unique_ambig.to_actions(true)),
        );
        let mut corrupted_7mod = RuleBlock::show("5. Waystones — Corrupted 7+ Mod Waystones")
            .with_condition(Condition::class_exact([waystones]))
            .with_condition(Condition::Corrupted(true))
            .with_condition(Condition::has_explicit_mod_count(
                CompareOp::Gte,
                7,
                EXPLICIT_MOD_COUNT_VOWELS.iter().copied(),
            ));
        if profile.strictness == FilterStrictness::Uber {
            corrupted_7mod =
                corrupted_7mod.with_condition(Condition::WaystoneTier(CompareOp::Gte, 14));
        }
        doc.push(corrupted_7mod.with_styles(pal.map_pinnacle.to_actions(true)));

        let mut enchanted_ws = RuleBlock::show("5. Waystones — Enchanted / Delirium Waystones")
            .with_condition(Condition::class_exact([waystones]))
            .with_condition(Condition::AnyEnchantment(true));
        if profile.strictness == FilterStrictness::Uber {
            enchanted_ws = enchanted_ws.with_condition(Condition::WaystoneTier(CompareOp::Gte, 14));
        }
        doc.push(enchanted_ws.with_styles(pal.map_pinnacle.to_actions(true)));

        doc.push(
            RuleBlock::show("5. Waystones — Tier 16+ (Corrupted Top Endgame)")
                .with_condition(Condition::class_exact([waystones]))
                .with_condition(Condition::WaystoneTier(CompareOp::Gte, 16))
                .with_styles(pal.map_pinnacle.to_actions(true)),
        );
        doc.push(
            RuleBlock::show("5. Waystones — Tier 15+ (Top Endgame)")
                .with_condition(Condition::class_exact([waystones]))
                .with_condition(Condition::WaystoneTier(CompareOp::Gte, 15))
                .with_styles(pal.maps.b.to_actions(true)),
        );

        let min_tier = profile.poe2.min_waystone_tier.clamp(1, 15);
        if min_tier <= 1 {
            doc.push(
                RuleBlock::show("5. Waystones — Tier 11-14")
                    .with_condition(Condition::class_exact([waystones]))
                    .with_condition(Condition::WaystoneTier(CompareOp::Gte, 11))
                    .with_styles(pal.maps.b.to_actions(true)),
            );
            doc.push(
                RuleBlock::show("5. Waystones — Tier 1-10")
                    .with_condition(Condition::class_exact([waystones]))
                    .with_condition(Condition::WaystoneTier(CompareOp::Gte, 1))
                    .with_styles(pal.maps.c.to_actions(false)),
            );
        } else {
            if min_tier < 15 {
                doc.push(
                    RuleBlock::show(format!("5. Waystones — Tier {min_tier}+"))
                        .with_condition(Condition::class_exact([waystones]))
                        .with_condition(Condition::WaystoneTier(CompareOp::Gte, min_tier))
                        .with_styles(pal.maps.b.to_actions(true)),
                );
            }
            doc.push(gate_endgame_hide(
                RuleBlock::hide(format!("5. Waystones — Hide Below Tier {min_tier}"))
                    .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                    .with_condition(Condition::class_exact([waystones]))
                    .with_condition(Condition::WaystoneTier(CompareOp::Lt, min_tier)),
                profile.leveling.enabled,
                POE2_ENDGAME_AREA_LEVEL,
            ));
        }
    }

    emit_poe2_endgame_keys_and_relics(doc, profile, classes, pal);
}

fn emit_poe2_endgame_keys_and_relics(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    if let Some(tablets) = classes.get("TowerAugmentation") {
        doc.push(
            RuleBlock::show("5. Endgame — Unique Precursor Tablets")
                .with_condition(Condition::class_exact([tablets]))
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_styles(pal.unique_ambig.to_actions(true)),
        );
    }

    if let Some(logbooks) = classes.get("Expedition2Logbooks") {
        doc.push(
            RuleBlock::show("5. Endgame — Expedition Logbooks")
                .with_condition(Condition::class_exact([logbooks]))
                .with_styles(pal.map_special.to_actions(true)),
        );
    }

    let trial_keys = classes.resolve_many(&["ItemisedSanctum", "UltimatumKey"]);
    if !trial_keys.is_empty() {
        match profile.strictness {
            FilterStrictness::LeagueStart | FilterStrictness::Standard => {
                doc.push(
                    RuleBlock::show("5. Endgame — Trial Keys (ilvl 75+)")
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::class_exact(trial_keys.iter().cloned()))
                        .with_condition(Condition::ItemLevel(CompareOp::Gte, 75))
                        .with_styles(pal.map_special.to_actions(true)),
                );
                doc.push(
                    RuleBlock::show("5. Endgame — Low Trial Keys (< ilvl 75)")
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::class_exact(trial_keys))
                        .with_styles(pal.maps.c.to_actions(false)),
                );
            }
            FilterStrictness::Strict => {
                doc.push(
                    RuleBlock::show("5. Endgame — Trial Keys (ilvl 80+)")
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::class_exact(trial_keys.iter().cloned()))
                        .with_condition(Condition::ItemLevel(CompareOp::Gte, 80))
                        .with_styles(pal.map_special.to_actions(true)),
                );
                doc.push(
                    RuleBlock::show("5. Endgame — Trial Keys (ilvl 75+)")
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::class_exact(trial_keys.iter().cloned()))
                        .with_condition(Condition::ItemLevel(CompareOp::Gte, 75))
                        .with_styles(pal.maps.c.to_actions(false)),
                );
                doc.push(gate_endgame_hide(
                    RuleBlock::hide("5. Endgame — Hide Low Trial Keys (< ilvl 75)")
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::class_exact(trial_keys))
                        .with_condition(Condition::ItemLevel(CompareOp::Lt, 75)),
                    profile.leveling.enabled,
                    POE2_ENDGAME_AREA_LEVEL,
                ));
            }
            FilterStrictness::Uber => {
                doc.push(
                    RuleBlock::show("5. Endgame — Trial Keys (ilvl 80+)")
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::class_exact(trial_keys.iter().cloned()))
                        .with_condition(Condition::ItemLevel(CompareOp::Gte, 80))
                        .with_styles(pal.map_special.to_actions(true)),
                );
                doc.push(gate_endgame_hide(
                    RuleBlock::hide("5. Endgame — Hide Low Trial Keys (< ilvl 80)")
                        .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                        .with_condition(Condition::class_exact(trial_keys))
                        .with_condition(Condition::ItemLevel(CompareOp::Lt, 80)),
                    profile.leveling.enabled,
                    POE2_ENDGAME_AREA_LEVEL,
                ));
            }
        }
    }

    if let Some(relics) = classes.get("Relic") {
        doc.push(
            RuleBlock::show("5. Endgame — Relics")
                .with_condition(Condition::class_exact([relics]))
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_styles(pal.maps.c.to_actions(false)),
        );
    }

    if let Some(coin) = classes.get("AssassinCoin") {
        doc.push(
            RuleBlock::show("5. Endgame — Assassin Coins")
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::class_exact([coin]))
                .with_styles(pal.map_special.to_actions(true)),
        );
    }
}

fn emit_poe2_pre_salvage_protections(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
    buckets: &crate::filter::economy::EconomyBuckets,
) {
    if !buckets.unique_hide.is_empty()
        && let Some(rings) = classes.get("Ring")
    {
        // Scoped to `buckets.unique_hide` so cheap unique rings missing `item_class` are rescued
        // above Step 9 `unique_hide` while cold-start/new-league unique rings still reach Step 11 Catch-All.
        doc.push(
            RuleBlock::show("8. Protected — Unique Rings (Loreweave)")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Unique))
                .with_condition(Condition::class_exact([rings]))
                .with_condition(Condition::base_type_exact(
                    buckets.unique_hide.iter().cloned(),
                ))
                .with_styles(pal.uniques.c.to_actions(false)),
        );
    }
    if let Some(charms) = classes.get("UtilityFlask") {
        // Emitted above Quality Salvage so 18%+ quality charms keep `pal.gear_base` instead of
        // downgrading to `pal.gear_utility` when Salvage is enabled.
        doc.push(
            RuleBlock::show("8. Utility — High-Quality Charms (>= 18%)")
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::class_exact([charms]))
                .with_condition(Condition::Quality(CompareOp::Gte, 18))
                .with_styles(pal.gear_base.to_actions(false)),
        );
    }
}

fn emit_poe2_salvage(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let socket_salvage_classes = classes.resolve_many(POE2_ARMOUR_WEAPON_CLASSES);
    let mut quality_salvage_classes = socket_salvage_classes.clone();
    quality_salvage_classes.extend(classes.resolve_many(&[
        "LifeFlask",
        "ManaFlask",
        "UtilityFlask",
    ]));
    match profile.poe2.salvage {
        SalvageMode::Show => {
            push_quiet_rarity_rules(
                doc,
                RuleBlock::show("8. Salvage — Socketed Gear")
                    .with_condition(Condition::class_exact(socket_salvage_classes))
                    .with_condition(Condition::Sockets(CompareOp::Gt, 0)),
                pal.gear_utility,
                pal,
                Rarity::Rare,
            );
            push_quiet_rarity_rules(
                doc,
                RuleBlock::show("8. Salvage — Quality Gear, Flasks & Charms")
                    .with_condition(Condition::class_exact(quality_salvage_classes))
                    .with_condition(Condition::Quality(CompareOp::Gt, 0)),
                pal.gear_utility,
                pal,
                Rarity::Rare,
            );
        }
        SalvageMode::SmallFootprint => {
            // Compact <= 2x2 gear (gloves, boots, helmets, bucklers, foci) + 1x4 gear (wands, sceptres, spears, flasks, charms).
            for (label, max_w, max_h) in [("<= 2x2", 2u8, 2u8), ("1x4", 1u8, 4u8)] {
                push_quiet_rarity_rules(
                    doc,
                    RuleBlock::show(format!(
                        "8. Salvage — Small-Footprint Socketed Gear ({label})"
                    ))
                    .with_condition(Condition::class_exact(
                        socket_salvage_classes.iter().cloned(),
                    ))
                    .with_condition(Condition::Sockets(CompareOp::Gt, 0))
                    .with_condition(Condition::Width(CompareOp::Lte, max_w))
                    .with_condition(Condition::Height(CompareOp::Lte, max_h)),
                    pal.gear_utility,
                    pal,
                    Rarity::Rare,
                );
                push_quiet_rarity_rules(
                    doc,
                    RuleBlock::show(format!(
                        "8. Salvage — Small-Footprint Quality Gear ({label})"
                    ))
                    .with_condition(Condition::class_exact(
                        quality_salvage_classes.iter().cloned(),
                    ))
                    .with_condition(Condition::Quality(CompareOp::Gt, 0))
                    .with_condition(Condition::Width(CompareOp::Lte, max_w))
                    .with_condition(Condition::Height(CompareOp::Lte, max_h)),
                    pal.gear_utility,
                    pal,
                    Rarity::Rare,
                );
            }
        }
        SalvageMode::Hide => {}
    }
}

fn emit_poe2_flasks_charms_and_cut_gems(
    doc: &mut FilterDocument,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    // Remaining cut / Lineage Support Gems (below S/A Step 3, high-level/quality Step 4, and B-tier Step 6)
    // render with a clean Gems plate instead of hitting Step 11 Safety Catch-All.
    let cut_gems = classes.resolve_many(&["Active Skill Gem", "Support Skill Gem"]);
    doc.push(
        RuleBlock::show("8. Gems — Cut & Lineage Support Gems")
            .with_condition(Condition::class_exact(cut_gems))
            .with_styles(pal.gems.c.to_actions(false)),
    );

    if matches!(profile.strictness, FilterStrictness::Uber) {
        return;
    }

    let life_mana = classes.resolve_many(&["LifeFlask", "ManaFlask"]);
    push_quiet_rarity_rules(
        doc,
        RuleBlock::show("8. Utility — Top Endgame Flasks (ilvl 83+)")
            .with_condition(Condition::class_exact(life_mana.iter().cloned()))
            .with_condition(Condition::ItemLevel(CompareOp::Gte, 83))
            .with_condition(Condition::base_type_exact(POE2_TOP_FLASKS.iter().copied())),
        pal.gear_utility,
        pal,
        Rarity::Magic,
    );

    if let Some(charms) = classes.get("UtilityFlask") {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("8. Utility — Endgame Charms (ilvl 83+)")
                .with_condition(Condition::class_exact([charms]))
                .with_condition(Condition::ItemLevel(CompareOp::Gte, 83)),
            pal.gear_utility,
            pal,
            Rarity::Magic,
        );
    }

    let flask_charm_classes = classes.resolve_many(&["LifeFlask", "ManaFlask", "UtilityFlask"]);
    push_quiet_rarity_rules(
        doc,
        RuleBlock::show("8. Utility — Quality Flasks & Charms (>= 15%)")
            .with_condition(Condition::class_exact(flask_charm_classes))
            .with_condition(Condition::Quality(CompareOp::Gte, 15)),
        pal.gear_utility,
        pal,
        Rarity::Magic,
    );

    if let Some(charms) = classes.get("UtilityFlask") {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("8. Utility — Marquee Charms")
                .with_condition(Condition::class_exact([charms]))
                .with_condition(Condition::base_type_exact(
                    POE2_MARQUEE_CHARMS.iter().copied(),
                )),
            pal.gear_utility,
            pal,
            Rarity::Magic,
        );
    }

    if matches!(
        profile.strictness,
        FilterStrictness::LeagueStart | FilterStrictness::Standard
    ) {
        push_quiet_rarity_rules(
            doc,
            RuleBlock::show("8. Utility — Top Endgame Flasks (ilvl 81+)")
                .with_condition(Condition::class_exact(life_mana.iter().cloned()))
                .with_condition(Condition::ItemLevel(CompareOp::Gte, 81))
                .with_condition(Condition::base_type_exact(POE2_TOP_FLASKS.iter().copied())),
            pal.gear_utility,
            pal,
            Rarity::Magic,
        );

        if profile.strictness == FilterStrictness::LeagueStart {
            if let Some(charms) = classes.get("UtilityFlask") {
                push_quiet_rarity_rules(
                    doc,
                    RuleBlock::show("8. Utility — Charms (League Start)")
                        .with_condition(Condition::class_exact([charms])),
                    pal.c_low,
                    pal,
                    Rarity::Magic,
                );
            }
            push_quiet_rarity_rules(
                doc,
                RuleBlock::show("8. Utility — Top Life & Mana Flasks (League Start)")
                    .with_condition(Condition::class_exact(life_mana))
                    .with_condition(Condition::base_type_exact(POE2_TOP_FLASKS.iter().copied())),
                pal.c_low,
                pal,
                Rarity::Magic,
            );
        }
    }
}

fn emit_poe2_top_rares(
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

fn emit_plain_rares_and_gear_hide(
    doc: &mut FilterDocument,
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    let jewellery = classes.resolve_many(&["Ring", "Amulet", "Belt"]);
    let offhands = classes.resolve_many(POE2_OFFHAND_CLASSES);
    let armour_weapons = classes.resolve_many(POE2_ARMOUR_WEAPON_CLASSES);
    let top_bases = collect_poe2_top_rare_bases(board, &armour_weapons);

    match profile.plain_rares {
        PlainRareMode::TopAndJewellery => {
            doc.push(
                RuleBlock::show("10. Plain Rares — Jewellery")
                    .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                    .with_condition(Condition::class_exact(jewellery))
                    .with_styles(pal.gear_rare.to_actions(false)),
            );
            let mut offhand_block = RuleBlock::show("10. Plain Rares — Offhands")
                .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                .with_condition(Condition::class_exact(offhands))
                .with_styles(pal.gear_rare.to_actions(false));
            if profile.leveling.enabled {
                offhand_block.conditions.push(Condition::AreaLevel(
                    CompareOp::Gte,
                    POE2_ENDGAME_AREA_LEVEL,
                ));
            }
            doc.push(offhand_block);
            let fallback_ilvl = top_bases.is_empty().then_some(65);
            let mut top_doc = FilterDocument::new(Game::Poe2);
            emit_poe2_top_rares(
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
                        POE2_ENDGAME_AREA_LEVEL,
                    ));
                }
                doc.push(block);
            }
        }
        PlainRareMode::JewelleryAndTop => {
            doc.push(
                RuleBlock::show("10. Plain Rares — Jewellery (ilvl 78+)")
                    .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                    .with_condition(Condition::class_exact(jewellery))
                    .with_condition(Condition::ItemLevel(CompareOp::Gte, 78))
                    .with_styles(pal.gear_rare.to_actions(false)),
            );
            emit_poe2_top_rares(
                doc,
                "10. Plain Rares — Top Bases (ilvl 81+)",
                Some(81),
                top_bases,
                armour_weapons,
                pal,
            );
        }
        PlainRareMode::JewelsAndTop => {
            doc.push(
                RuleBlock::show("10. Plain Rares — Top Jewellery")
                    .with_condition(Condition::Rarity(CompareOp::Exact, Rarity::Rare))
                    .with_condition(Condition::base_type_exact(
                        POE2_MARQUEE_JEWELLERY_BASES.iter().copied(),
                    ))
                    .with_styles(pal.gear_rare.to_actions(false)),
            );
            emit_poe2_top_rares(
                doc,
                "10. Plain Rares — Top Bases (ilvl 82+)",
                Some(82),
                top_bases,
                armour_weapons,
                pal,
            );
        }
        PlainRareMode::Hide => {}
    }

    let hide_classes = classes.resolve_many(POE2_HIDEABLE_GEAR_CLASSES);
    doc.push(gate_endgame_hide(
        RuleBlock::hide("10. Endgame — Hide Remaining Plain Normal/Magic/Rare Gear")
            .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            .with_condition(Condition::class_exact(hide_classes)),
        profile.leveling.enabled,
        POE2_ENDGAME_AREA_LEVEL,
    ));
}

fn emit_poe2_unpriced_fallbacks(
    doc: &mut FilterDocument,
    classes: &ClassResolver,
    pal: &ThemePalette,
) {
    // Emitted AFTER Step 9 economy hides so user-configured hides work while unpriced
    // drops skip Step 11 Loud Safety Catch-All.
    if let Some(tablets) = classes.get("TowerAugmentation") {
        doc.push(
            RuleBlock::show("10. Endgame — Unpriced Precursor Tablets")
                .with_condition(Condition::Rarity(CompareOp::Lte, Rarity::Rare))
                .with_condition(Condition::class_exact([tablets]))
                .with_styles(pal.map_special.to_actions(true)),
        );
    }
    let quiet_fallback_classes = classes.resolve_many(&["BrequelFruit", "IncubatorStackable"]);
    doc.push(
        RuleBlock::show("10. Endgame — Unpriced Wombgifts & Incubators")
            .with_condition(Condition::class_exact(quiet_fallback_classes))
            .with_styles(pal.c_low.to_actions(false)),
    );
}

fn collect_poe2_top_rare_bases(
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
        if entry.is_top_tier
            && is_gear
            && entry.drop_level != Some(0)
            && !is_excluded_poe2_equipment_base(name)
        {
            set.insert(name.to_owned());
        }
    }
    for entry in &board.base_catalog {
        let name = entry.name.trim();
        let eligible_level = entry.drop_level > 0
            && (entry.drop_level >= 60 || is_poe2_implicit_driven_class(&entry.item_class_id));
        if eligible_level
            && POE2_ARMOUR_WEAPON_CLASSES.contains(&entry.item_class_id.as_str())
            && !is_excluded_poe2_equipment_base(name)
        {
            set.insert(name.to_owned());
        }
    }
    set.into_iter().collect()
}

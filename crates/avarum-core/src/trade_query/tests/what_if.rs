//! Tests for What-If crafting simulation presets, PoE 2 Artificer/Iron Rune
//! projections, and upgrade material cost estimation.

use serde_json::json;

use crate::Game;
use crate::item_parser::{ItemFlag, ModKind, parse_item_text};
use crate::price_check::{
    PriceIndexResponse, TradeCatalogResponse, TradeStatEntry, TradeStatGroup,
};
use crate::trade_query::*;

use super::{sample_catalog, sample_poe2_upgrade_price_index};

#[test]
fn eligible_what_if_presets_gate_by_slot_rarity_and_corruption() {
    let rare_helm = parse_item_text(
        "Item Class: Helmets\nRarity: Rare\nBramble Crown\nHubris Circlet\n--------\nItem Level: 86\n--------\n+30% to Fire Resistance\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&rare_helm, Game::Poe1),
        vec![
            WhatIfPreset::BenchCraftLife,
            WhatIfPreset::BenchCraftEleRes,
            WhatIfPreset::DivineRoll90,
        ]
    );
    // Rare helm that already has native flat Life must not offer BenchCraftLife.
    let rare_helm_with_life = parse_item_text(
        "Item Class: Helmets\nRarity: Rare\nBramble Crown\nHubris Circlet\n--------\nItem Level: 86\n--------\n+90 to maximum Life\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&rare_helm_with_life, Game::Poe1),
        vec![WhatIfPreset::BenchCraftEleRes, WhatIfPreset::DivineRoll90]
    );
    // PoE 2 never offers PoE 1 pseudo bench crafts or 6-link.
    assert_eq!(
        eligible_what_if_presets(&rare_helm, Game::Poe2),
        vec![WhatIfPreset::DivineRoll90]
    );

    // Unique 4-link body armour: Divine + SixLink only (never bench crafts).
    let unique_body = parse_item_text(
        "Item Class: Body Armours\nRarity: Unique\nLoreweave\nElegant Ringmail\n--------\nSockets: R-G-B-W R B\n--------\nItem Level: 70\n--------\n+48 to maximum Life\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&unique_body, Game::Poe1),
        vec![WhatIfPreset::DivineRoll90, WhatIfPreset::SixLink]
    );

    // Corrupted unique belt: Uncorrupted only (cannot bench craft, divine, or 6-link).
    let corr_belt = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nMageblood\nHeavy Belt\n--------\nItem Level: 85\n--------\n+44 to Dexterity\n--------\nCorrupted\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&corr_belt, Game::Poe1),
        vec![WhatIfPreset::Uncorrupted]
    );

    // Commodity: no What-If presets.
    let currency = parse_item_text(
        "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20\n",
    )
    .unwrap();
    assert_eq!(eligible_what_if_presets(&currency, Game::Poe1), Vec::new());

    // PoE 1 weapons cannot bench-craft Life or Ele Res, and already-6L 2H bows skip SixLink.
    let bow_6l = parse_item_text(
        "Item Class: Bows\nRarity: Rare\nWind Splitter\nSpine Bow\n--------\nSockets: G-G-G-G-G-G\n--------\nItem Level: 86\n--------\n160% increased Physical Damage\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&bow_6l, Game::Poe1),
        vec![WhatIfPreset::DivineRoll90]
    );

    // Unidentified rare armour cannot bench-craft or divine.
    let unid_body = parse_item_text(
        "Item Class: Body Armours\nRarity: Rare\nVaal Regalia\n--------\nItem Level: 86\n--------\nUnidentified\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&unid_body, Game::Poe1),
        vec![WhatIfPreset::SixLink]
    );

    // Mirrored items and Skill Gems never offer What-If crafts.
    let mirrored_ring = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nSoul Coil\nAmethyst Ring\n--------\nItem Level: 85\n--------\n+70 to maximum Life\n--------\nMirrored\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&mirrored_ring, Game::Poe1),
        Vec::new()
    );
    let gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nLightning Arrow\n--------\nLevel: 20\nQuality: +20%\n",
    )
    .unwrap();
    assert_eq!(eligible_what_if_presets(&gem, Game::Poe1), Vec::new());
}

#[test]
fn what_if_bench_craft_broadens_normal_rarity_and_magic_cluster_relaxes_rarity_before_dropping_mod()
{
    let mut catalog = sample_catalog();
    catalog.stats.push(TradeStatGroup {
        label: "Enchant".to_owned(),
        entries: vec![TradeStatEntry {
            id: "enchant.stat_3086156145".to_owned(),
            text: "Adds # Passive Skills".to_owned(),
            stat_type: "enchant".to_owned(),
            options: Vec::new(),
        }],
    });
    catalog.stats.push(TradeStatGroup {
        label: "Explicit".to_owned(),
        entries: vec![TradeStatEntry {
            id: "explicit.stat_notable_sadist".to_owned(),
            text: "1 Added Passive Skill is Sadist".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        }],
    });
    catalog.items.push(crate::price_check::TradeItemEntry {
        base_type: "Large Cluster Jewel".to_owned(),
        name: None,
        category: "Jewels".to_owned(),
        unique: false,
        disc: None,
    });
    let idx = StatIndex::from_catalog(&catalog);

    // PoE 1 Normal base with What-If bench craft must broaden Normal -> Non-Unique
    //    so crafted Magic/Rare comps match; PoE 2 no-op preserves Normal rarity.
    let white_belt = parse_item_text(
        "Item Class: Belts\nRarity: Normal\nHeavy Belt\n--------\nItem Level: 84\n",
    )
    .unwrap();
    let poe1_base = build_smart_filters(&white_belt, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(poe1_base.rarity, Some(TradeRarityFilter::Normal));
    let life_wi = apply_what_if(&poe1_base, WhatIfPreset::BenchCraftLife, Game::Poe1);
    assert_eq!(life_wi.rarity, Some(TradeRarityFilter::NonUnique));
    let res_wi = apply_what_if(&poe1_base, WhatIfPreset::BenchCraftEleRes, Game::Poe1);
    assert_eq!(res_wi.rarity, Some(TradeRarityFilter::NonUnique));
    let poe2_noop = apply_what_if(&poe1_base, WhatIfPreset::BenchCraftLife, Game::Poe2);
    assert_eq!(poe2_noop.rarity, Some(TradeRarityFilter::Normal));

    // Magic Cluster Jewel with locked exact passive-count enchant + notable must
    //    broaden Magic -> Non-Unique on 0-result relax WITHOUT dropping its notable.
    let magic_cluster = parse_item_text(
        "\
Item Class: Jewels
Rarity: Magic
Large Cluster Jewel of the Sadist
--------
Item Level: 84
--------
Adds 8 Passive Skills (enchant)
--------
1 Added Passive Skill is Sadist",
    )
    .unwrap();
    let mut cluster_filters =
        build_smart_filters(&magic_cluster, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    // Enable the locked exact passive-count enchant alongside the auto-enabled notable.
    cluster_filters.mods[0].enabled = true;
    assert_eq!(cluster_filters.rarity, Some(TradeRarityFilter::Magic));
    assert!(cluster_filters.mods[1].enabled);

    let relaxed = relax_filters_for_empty_search(&magic_cluster, &cluster_filters)
        .expect("Magic Cluster Jewel should broaden rarity to Non-Unique");
    assert_eq!(relaxed.rarity, Some(TradeRarityFilter::NonUnique));
    assert!(relaxed.mods[0].enabled);
    assert!(
        relaxed.mods[1].enabled,
        "defining notable must stay enabled when broadening Magic -> Non-Unique"
    );
}

#[test]
fn poe2_artificer_max_sockets_and_what_if_eligibility_enforce_verified_slot_rules() {
    // 2-socket classes: Body Armours + Two-Handed Martial Weapons (incl. Talismans).
    for cls in [
        "Body Armours",
        "Two Hand Swords",
        "Two Hand Axes",
        "Two Hand Maces",
        "Quarterstaves",
        "Bows",
        "Crossbows",
        "Talismans",
    ] {
        assert_eq!(poe2_artificer_max_sockets(cls), Some(2), "{cls}");
    }
    // 1-socket classes: Helmets, Gloves, Boots, Shields (incl. PoE 2 split shield classes), Bucklers, One-Handed Martial Weapons.
    for cls in [
        "Helmets",
        "Gloves",
        "Boots",
        "Shields",
        "Tower Shields",
        "Crest Shields",
        "Targes",
        "Bucklers",
        "One Hand Swords",
        "One Hand Axes",
        "One Hand Maces",
        "Daggers",
        "Claws",
        "Flails",
        "Spears",
    ] {
        assert_eq!(poe2_artificer_max_sockets(cls), Some(1), "{cls}");
    }
    // Ineligible classes: Wands, Staves, Sceptres, Foci, Rings, Amulets, Belts, Quivers, Charms, Jewels, Tablets, Waystones.
    for cls in [
        "Wands",
        "Staves",
        "Sceptres",
        "Foci",
        "Focus",
        "Rings",
        "Amulets",
        "Belts",
        "Quivers",
        "Charms",
        "Jewels",
        "Precursor Tablets",
        "Tablet",
        "Waystones",
    ] {
        assert_eq!(poe2_artificer_max_sockets(cls), None, "{cls}");
    }
}

#[test]
fn poe2_what_if_eligibility_gates_on_quality_sockets_corruption_and_slot() {
    // Eligible uncorrupted Q0 0-socket PoE 2 Body Armour gets 20% Quality + Artificer + Iron Runes + Divine 90%.
    let rare_body = parse_item_text(
        "Item Class: Body Armours\nRarity: Rare\nDread Shroud\nExpert Hexer's Robe\n--------\nEnergy Shield: 400\n--------\nItem Level: 82\n--------\n100% increased Energy Shield\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&rare_body, Game::Poe2),
        vec![
            WhatIfPreset::Poe2MaxQuality20,
            WhatIfPreset::Poe2ArtificerIronRunes,
            WhatIfPreset::DivineRoll90,
        ]
    );
    // Never leak PoE 2 upgrade presets into PoE 1.
    assert!(
        !eligible_what_if_presets(&rare_body, Game::Poe1)
            .iter()
            .any(|p| p.is_poe2_upgrade())
    );

    // Eligible PoE 2 Spear (1H Martial Weapon) with Q20 skips 20% Quality, keeps Artificer + Iron Runes.
    let q20_spear = parse_item_text(
        "Item Class: Spears\nRarity: Rare\nStorm Pike\nHunting Spear\n--------\nQuality: +20%\nPhysical Damage: 120-200\nAttacks per Second: 1.50\n--------\nItem Level: 80\n--------\n120% increased Physical Damage\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&q20_spear, Game::Poe2),
        vec![
            WhatIfPreset::Poe2ArtificerIronRunes,
            WhatIfPreset::DivineRoll90,
        ]
    );

    // Already Q20 + 2 sockets + 40% (2x Perfect) Iron Runes skips both PoE 2 upgrade presets.
    let maxed_staff = parse_item_text(include_str!(
        "../../../../../fixtures/clipboard/poe2/rare_quarterstaff_advanced.txt"
    ))
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&maxed_staff, Game::Poe2),
        vec![WhatIfPreset::DivineRoll90]
    );

    // Corrupted, Mirrored, Unidentified, and Wands/Foci/Staves never offer PoE 2 Quality/Artificer presets.
    let corrupted_body = parse_item_text(
        "Item Class: Body Armours\nRarity: Rare\nDread Shroud\nExpert Hexer's Robe\n--------\nEnergy Shield: 400\n--------\nItem Level: 82\n--------\n100% increased Energy Shield\n--------\nCorrupted\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&corrupted_body, Game::Poe2),
        vec![WhatIfPreset::Uncorrupted]
    );
    let wand = parse_item_text(
        "Item Class: Wands\nRarity: Rare\nBane Wand\nAttuned Wand\n--------\nItem Level: 82\n--------\n80% increased Spell Damage\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&wand, Game::Poe2),
        vec![WhatIfPreset::DivineRoll90]
    );
    let focus = parse_item_text(
        "Item Class: Foci\nRarity: Rare\nOmen Focus\nCrystal Focus\n--------\nEnergy Shield: 180\n--------\nItem Level: 82\n--------\n80% increased Energy Shield\n",
    )
    .unwrap();
    assert_eq!(
        eligible_what_if_presets(&focus, Game::Poe2),
        vec![WhatIfPreset::DivineRoll90]
    );
}

#[test]
fn poe2_what_if_recomputes_quality_and_iron_rune_tiers_and_emits_rune_sockets() {
    // Body Armour: 0% quality, 0 sockets, 400 ES with 100% increased ES explicit.
    let body = parse_item_text(
        "Item Class: Body Armours\nRarity: Rare\nDread Shroud\nExpert Hexer's Robe\n--------\nEnergy Shield: 400\n--------\nItem Level: 82\n--------\n100% increased Energy Shield\n",
    )
    .unwrap();
    let base = build_smart_filters(&body, &StatIndex::default(), Game::Poe2, 85);
    assert_eq!(base.min_es, Some(408)); // Q20 480 * 0.85 = 408
    assert_eq!(base.min_sockets, None);

    // 20% Quality: 400 * 1.20 = 480 -> tight finished min (480 * 0.95 = 456), no socket filter.
    let q20_stats =
        compute_poe2_finished_stats(&body, WhatIfPreset::Poe2MaxQuality20, IronRuneTier::Greater)
            .unwrap();
    assert_eq!(q20_stats.energy_shield, Some(480));
    let q20_f = apply_what_if_for_item(
        &body,
        &base,
        WhatIfPreset::Poe2MaxQuality20,
        Game::Poe2,
        85,
        IronRuneTier::Greater,
    );
    assert_eq!(q20_f.min_es, Some(456));
    assert_eq!(q20_f.min_sockets, None);

    // Artificer + 2x Iron Runes (16% / 18% / 20%): additive with existing 100% inc ES.
    let iron_s = compute_poe2_finished_stats(
        &body,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Iron,
    )
    .unwrap();
    let greater_s = compute_poe2_finished_stats(
        &body,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Greater,
    )
    .unwrap();
    let perfect_s = compute_poe2_finished_stats(
        &body,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Perfect,
    )
    .unwrap();
    assert_eq!(iron_s.energy_shield, Some(464)); // 400 * 232 / 200
    assert_eq!(greater_s.energy_shield, Some(472)); // 400 * 236 / 200
    assert_eq!(perfect_s.energy_shield, Some(480)); // 400 * 240 / 200
    assert_eq!(greater_s.target_sockets, Some(2));

    let rune_f = apply_what_if_for_item(
        &body,
        &base,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        85,
        IronRuneTier::Greater,
    );
    assert_eq!(rune_f.min_es, Some(448)); // floor(472 * 0.95)
    assert_eq!(rune_f.min_sockets, Some(2));
    let payload = build_trade_search_payload(&body, &rune_f, Game::Poe2);
    assert_eq!(
        payload["query"]["filters"]["equipment_filters"]["filters"]["rune_sockets"]["min"],
        2
    );
    assert_eq!(
        payload["query"]["filters"]["equipment_filters"]["filters"]["es"]["min"],
        448
    );

    // Two-Handed Quarterstaff with existing 1 socket + 16% Iron Rune + 168% explicit phys,
    //    upgrading to 2x Perfect Iron Runes (+40% total rune phys vs existing +16%).
    let staff = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm Pillar\nExpert Gothic Quarterstaff\n--------\nQuality: +10%\nPhysical Damage: 160-240\nElemental Damage: 50-100\nAttacks per Second: 1.50\n--------\nSockets: S \n--------\nItem Level: 82\n--------\n16% increased Physical Damage (rune)\n--------\n168% increased Physical Damage\n",
    )
    .unwrap();
    // Current pDPS = 200 * 1.50 = 300.0; eDPS = 75 * 1.50 = 112.5; total = 412.5.
    // Current local phys% = 168 + 16 = 184 (mult 2.84).
    // With 2x Perfect Iron Rune (40%): mult = 1 + (168 + 40)/100 = 3.08.
    // Finished pDPS = 300.0 * 3.08 / 2.84 = 325.3521...
    let staff_perf = compute_poe2_finished_stats(
        &staff,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Perfect,
    )
    .unwrap();
    assert!((staff_perf.phys_dps.unwrap() - (300.0 * 308.0 / 284.0)).abs() < 1e-6);
    assert!((staff_perf.total_dps.unwrap() - (300.0 * 308.0 / 284.0 + 112.5)).abs() < 1e-6);
    assert_eq!(staff_perf.target_sockets, Some(2));

    let staff_base = build_smart_filters(&staff, &StatIndex::default(), Game::Poe2, 85);
    let staff_f = apply_what_if_for_item(
        &staff,
        &staff_base,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        85,
        IronRuneTier::Perfect,
    );
    assert_eq!(staff_f.min_sockets, Some(2));
    assert!(staff_f.min_pdps.unwrap() >= 309.0);
    assert!(staff_f.min_pdps.unwrap() > staff_base.min_pdps.unwrap());
}

#[test]
fn poe2_artificer_what_if_q0_one_socket_tiers_do_not_clamp_to_q20() {
    // Q0 1-socket Helmet with 150% increased ES: Artificer + Iron Runes must not
    // clamp up to build_smart_filters' Q20-normalized ES min across Iron/Greater/Perfect.
    let q0_helm = parse_item_text(
        "Item Class: Helmets\nRarity: Rare\nWoe Crown\nExpert Kamasan Tiara\n--------\nEnergy Shield: 300\n--------\nItem Level: 82\n--------\n150% increased Energy Shield\n",
    )
    .unwrap();
    let helm_base_85 = build_smart_filters(&q0_helm, &StatIndex::default(), Game::Poe2, 85);
    assert_eq!(helm_base_85.min_es, Some(306)); // Q20 360 * 0.85
    let helm_iron = apply_what_if_for_item(
        &q0_helm,
        &helm_base_85,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        85,
        IronRuneTier::Iron,
    );
    let helm_greater = apply_what_if_for_item(
        &q0_helm,
        &helm_base_85,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        85,
        IronRuneTier::Greater,
    );
    let helm_perfect = apply_what_if_for_item(
        &q0_helm,
        &helm_base_85,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        85,
        IronRuneTier::Perfect,
    );
    assert_eq!(helm_iron.min_es, Some(303)); // floor(319 * 0.95)
    assert_eq!(helm_greater.min_es, Some(305)); // floor(322 * 0.95)
    assert_eq!(helm_perfect.min_es, Some(307)); // floor(324 * 0.95)
    assert_eq!(helm_iron.min_sockets, Some(1));

    // Even at 95% tolerance (base.min_es = 342), Artificer + Iron Runes targets the Q0 upgraded ES.
    let helm_base_95 = build_smart_filters(&q0_helm, &StatIndex::default(), Game::Poe2, 95);
    assert_eq!(helm_base_95.min_es, Some(342));
    let helm_greater_95 = apply_what_if_for_item(
        &q0_helm,
        &helm_base_95,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        95,
        IronRuneTier::Greater,
    );
    assert_eq!(helm_greater_95.min_es, Some(305));

    // Q0 1H Spear (300 pDPS -> Q20 360 >= 300 threshold): distinct pDPS/DPS bounds
    // per Iron Rune tier without clamping up to Q20-normalized `spear_base.min_dps`.
    let q0_spear = parse_item_text(
        "Item Class: Spears\nRarity: Rare\nRift Spike\nHunting Spear\n--------\nPhysical Damage: 160-240\nAttacks per Second: 1.50\n--------\nItem Level: 80\n--------\n150% increased Physical Damage\n",
    )
    .unwrap();
    let spear_base = build_smart_filters(&q0_spear, &StatIndex::default(), Game::Poe2, 95);
    let spear_iron = apply_what_if_for_item(
        &q0_spear,
        &spear_base,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        95,
        IronRuneTier::Iron,
    );
    let spear_greater = apply_what_if_for_item(
        &q0_spear,
        &spear_base,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        95,
        IronRuneTier::Greater,
    );
    let spear_perfect = apply_what_if_for_item(
        &q0_spear,
        &spear_base,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        95,
        IronRuneTier::Perfect,
    );
    assert!(spear_iron.min_pdps.unwrap() < spear_greater.min_pdps.unwrap());
    assert!(spear_greater.min_pdps.unwrap() < spear_perfect.min_pdps.unwrap());
    assert!(spear_greater.min_pdps.unwrap() < spear_base.min_pdps.unwrap());
}

#[test]
fn poe2_upgrade_cost_estimator_counts_exact_materials_and_net_flip_margin() {
    let index = sample_poe2_upgrade_price_index();

    // Q8 Body Armour (0 sockets) -> 20% Quality needs 12x Armourer's Scrap = 6 ex (0.06 div).
    let body = parse_item_text(
        "Item Class: Body Armours\nRarity: Rare\nDread Shroud\nExpert Hexer's Robe\n--------\nQuality: +8%\nEnergy Shield: 400\n--------\nItem Level: 82\n",
    )
    .unwrap();
    let q_est = estimate_poe2_what_if_upgrade_cost(
        &body,
        WhatIfPreset::Poe2MaxQuality20,
        IronRuneTier::Greater,
        &index,
    )
    .unwrap();
    assert_eq!(q_est.materials.len(), 1);
    assert_eq!(q_est.materials[0].name, "Armourer's Scrap");
    assert_eq!(q_est.materials[0].count, 12);
    assert!((q_est.total_cost_base - 6.0).abs() < 1e-6);
    assert!((q_est.total_cost_div.unwrap() - 0.06).abs() < 1e-6);
    // Net flip margin = finished (150) - item_price (120) - upgrade_cost (6) = +24 ex.
    assert!((q_est.net_flip_margin_base(150.0, 120.0) - 24.0).abs() < 1e-6);

    // Artificer + Greater Iron Runes on 0-socket Body Armour: 2x Artificer (16) + 2x Greater (24) = 40 ex.
    let art_est = estimate_poe2_what_if_upgrade_cost(
        &body,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Greater,
        &index,
    )
    .unwrap();
    assert_eq!(art_est.materials.len(), 2);
    assert_eq!(art_est.materials[0].name, "Artificer's Orb");
    assert_eq!(art_est.materials[0].count, 2);
    assert_eq!(art_est.materials[1].name, "Greater Iron Rune");
    assert_eq!(art_est.materials[1].count, 2);
    assert!((art_est.total_cost_base - 40.0).abs() < 1e-6);
    assert!((art_est.total_cost_div.unwrap() - 0.40).abs() < 1e-6);
    assert!((art_est.net_flip_margin_base(150.0, 120.0) - (-10.0)).abs() < 1e-6);

    // 1-socket Quarterstaff already holding 1x Greater Iron Rune (18%) targeting Greater:
    // needs 1x Artificer (8) + 1x Greater Iron Rune (12) = 20 ex.
    let staff_1s = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm Pillar\nExpert Gothic Quarterstaff\n--------\nPhysical Damage: 160-240\nAttacks per Second: 1.50\n--------\nSockets: S \n--------\nItem Level: 82\n--------\n18% increased Physical Damage (rune)\n",
    )
    .unwrap();
    let staff_est = estimate_poe2_what_if_upgrade_cost(
        &staff_1s,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Greater,
        &index,
    )
    .unwrap();
    assert_eq!(staff_est.materials[0].count, 1);
    assert_eq!(staff_est.materials[1].count, 1);
    assert!((staff_est.total_cost_base - 20.0).abs() < 1e-6);

    // 2-socket Quarterstaff holding 2x Normal Iron Rune (32%) targeting Perfect (20%):
    // needs 0 Artificers + 2x Perfect Iron Rune (80 ex).
    let staff_2s_normal = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm Pillar\nExpert Gothic Quarterstaff\n--------\nPhysical Damage: 160-240\nAttacks per Second: 1.50\n--------\nSockets: S S \n--------\nItem Level: 82\n--------\n32% increased Physical Damage (rune)\n",
    )
    .unwrap();
    let perf_est = estimate_poe2_what_if_upgrade_cost(
        &staff_2s_normal,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Perfect,
        &index,
    )
    .unwrap();
    assert_eq!(perf_est.materials.len(), 1);
    assert_eq!(perf_est.materials[0].name, "Perfect Iron Rune");
    assert_eq!(perf_est.materials[0].count, 2);
    assert!((perf_est.total_cost_base - 80.0).abs() < 1e-6);

    // 20% Quality on 0% Martial Weapon uses 20x Blacksmith's Whetstone = 20 ex.
    let whet_est = estimate_poe2_what_if_upgrade_cost(
        &staff_1s,
        WhatIfPreset::Poe2MaxQuality20,
        IronRuneTier::Greater,
        &index,
    )
    .unwrap();
    assert_eq!(whet_est.materials[0].name, "Blacksmith's Whetstone");
    assert_eq!(whet_est.materials[0].count, 20);
    assert!((whet_est.total_cost_base - 20.0).abs() < 1e-6);

    // Missing material price returns None instead of fabricating 0 ex.
    let empty_index = PriceIndexResponse {
        entries: Vec::new(),
        ..index
    };
    assert!(
        estimate_poe2_what_if_upgrade_cost(
            &body,
            WhatIfPreset::Poe2MaxQuality20,
            IronRuneTier::Greater,
            &empty_index,
        )
        .is_none()
    );
}

#[test]
fn poe2_iron_rune_tier_counts_lesser_runes_and_promotes_satisfied_tier() {
    let index = sample_poe2_upgrade_price_index();

    // Two Lesser Iron Runes (28%) targeting Normal Iron Rune (16%) needs 2 runes;
    // Lesser + Normal (30%) targeting Normal Iron Rune needs 1 rune.
    let staff_2s_lesser = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm Pillar\nExpert Gothic Quarterstaff\n--------\nPhysical Damage: 160-240\nAttacks per Second: 1.50\n--------\nSockets: S S \n--------\nItem Level: 82\n--------\n28% increased Physical Damage (rune)\n",
    )
    .unwrap();
    let lesser_est = estimate_poe2_what_if_upgrade_cost(
        &staff_2s_lesser,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Iron,
        &index,
    )
    .unwrap();
    assert_eq!(lesser_est.materials.len(), 1);
    assert_eq!(lesser_est.materials[0].name, "Iron Rune");
    assert_eq!(lesser_est.materials[0].count, 2);

    let staff_2s_mixed = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm Pillar\nExpert Gothic Quarterstaff\n--------\nPhysical Damage: 160-240\nAttacks per Second: 1.50\n--------\nSockets: S S \n--------\nItem Level: 82\n--------\n30% increased Physical Damage (rune)\n",
    )
    .unwrap();
    let mixed_est = estimate_poe2_what_if_upgrade_cost(
        &staff_2s_mixed,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Iron,
        &index,
    )
    .unwrap();
    assert_eq!(mixed_est.materials.len(), 1);
    assert_eq!(mixed_est.materials[0].name, "Iron Rune");
    assert_eq!(mixed_est.materials[0].count, 1);

    // 2-socket item already holding 2x Greater Iron Rune (36%) promotes default tier to Perfect
    // and marks Iron/Greater as already satisfied.
    let staff_2s_greater = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm Pillar\nExpert Gothic Quarterstaff\n--------\nPhysical Damage: 160-240\nAttacks per Second: 1.50\n--------\nSockets: S S \n--------\nItem Level: 82\n--------\n36% increased Physical Damage (rune)\n",
    )
    .unwrap();
    assert!(!poe2_iron_rune_tier_upgrades_item(
        &staff_2s_greater,
        IronRuneTier::Iron
    ));
    assert!(!poe2_iron_rune_tier_upgrades_item(
        &staff_2s_greater,
        IronRuneTier::Greater
    ));
    assert!(poe2_iron_rune_tier_upgrades_item(
        &staff_2s_greater,
        IronRuneTier::Perfect
    ));
    assert_eq!(
        default_poe2_iron_rune_tier(&staff_2s_greater, IronRuneTier::Greater),
        IronRuneTier::Perfect
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn unidentified_unique_disambiguation_ilvl_bounds_and_what_if_identified() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: Some(1_734_500_000),
        stats: Vec::new(),
        items: vec![
            crate::price_check::TradeItemEntry {
                base_type: "Prismatic Jewel".to_owned(),
                name: Some("Watcher's Eye".to_owned()),
                category: "Jewels".to_owned(),
                unique: true,
                disc: None,
            },
            crate::price_check::TradeItemEntry {
                base_type: "Prismatic Jewel".to_owned(),
                name: Some("Sublime Vision".to_owned()),
                category: "Jewels".to_owned(),
                unique: true,
                disc: None,
            },
            crate::price_check::TradeItemEntry {
                base_type: "Large Cluster Jewel".to_owned(),
                name: Some("Voices".to_owned()),
                category: "Jewels".to_owned(),
                unique: true,
                disc: None,
            },
        ],
        currencies: Vec::new(),
    };
    let stat_idx = StatIndex::from_catalog(&catalog);

    // Single-unique base auto-resolves and keeps auto_search enabled.
    let unid_voices = parse_item_text(
        "Item Class: Jewels\nRarity: Unique\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nUnidentified",
    )
    .unwrap();
    let vf = build_smart_filters(&unid_voices, &stat_idx, Game::Poe1, 85);
    assert_eq!(vf.selected_unique_name.as_deref(), Some("Voices"));
    assert_eq!(vf.identified, Some(false));
    assert!(vf.auto_search);
    let vp = build_trade_search_payload(&unid_voices, &vf, Game::Poe1);
    assert_eq!(vp["query"]["name"], "Voices");
    assert_eq!(vp["query"]["type"], "Large Cluster Jewel");
    assert_eq!(
        vp["query"]["filters"]["misc_filters"]["filters"]["identified"]["option"],
        "false"
    );

    // Multi-unique base suppresses auto_search until the player selects a unique.
    let unid_prismatic = parse_item_text(
        "Item Class: Jewels\nRarity: Unique\nPrismatic Jewel\n--------\nItem Level: 85\n--------\nUnidentified",
    )
    .unwrap();
    let mut pf = build_smart_filters(&unid_prismatic, &stat_idx, Game::Poe1, 85);
    assert_eq!(pf.selected_unique_name, None);
    assert!(!pf.auto_search);

    // Selecting Watcher's Eye at ilvl 85 pins exact 85..=85 bounds and compound currency.
    crate::unid_unique::apply_unid_unique_selection(
        &unid_prismatic,
        Game::Poe1,
        "Watcher's Eye",
        &mut pf,
        None,
    );
    assert_eq!(pf.selected_unique_name.as_deref(), Some("Watcher's Eye"));
    assert_eq!(pf.min_ilvl, Some(85));
    assert_eq!(pf.max_ilvl, Some(85));
    assert_eq!(pf.price_currency.as_deref(), Some("chaos_divine"));
    let pp = build_trade_search_payload(&unid_prismatic, &pf, Game::Poe1);
    assert_eq!(pp["query"]["name"], "Watcher's Eye");
    assert_eq!(
        pp["query"]["filters"]["misc_filters"]["filters"]["ilvl"],
        json!({ "min": 85, "max": 85 })
    );

    // WhatIfPreset::Identified switches identified filter to "true" while preserving ilvl bounds.
    assert!(
        eligible_what_if_presets(&unid_prismatic, Game::Poe1).contains(&WhatIfPreset::Identified)
    );
    let id_filters = apply_what_if(&pf, WhatIfPreset::Identified, Game::Poe1);
    assert_eq!(id_filters.identified, Some(true));
    let id_payload = build_trade_search_payload(&unid_prismatic, &id_filters, Game::Poe1);
    assert_eq!(
        id_payload["query"]["filters"]["misc_filters"]["filters"]["identified"]["option"],
        "true"
    );
    assert_eq!(
        id_payload["query"]["filters"]["misc_filters"]["filters"]["ilvl"],
        json!({ "min": 85, "max": 85 })
    );

    // `identified = None` ("ID: Any") must omit `misc_filters.filters.identified`.
    let mut any_id_filters = pf.clone();
    any_id_filters.identified = None;
    let any_id_payload = build_trade_search_payload(&unid_prismatic, &any_id_filters, Game::Poe1);
    assert!(
        any_id_payload["query"]["filters"]["misc_filters"]["filters"]
            .get("identified")
            .is_none()
    );

    // Unidentified unique with empty catalog disables auto_search instead of firing a nameless query.
    let empty_f = build_smart_filters(&unid_prismatic, &StatIndex::default(), Game::Poe1, 85);
    assert!(!empty_f.auto_search);
    assert_eq!(empty_f.selected_unique_name, None);

    // PoE 2 serializes `min_ilvl` / `max_ilvl` under `type_filters.filters.ilvl`.
    let mut poe2_f = pf.clone();
    poe2_f.min_ilvl = Some(80);
    poe2_f.max_ilvl = Some(82);
    let poe2_payload = build_trade_search_payload(&unid_prismatic, &poe2_f, Game::Poe2);
    assert_eq!(
        poe2_payload["query"]["filters"]["type_filters"]["filters"]["ilvl"],
        json!({ "min": 80, "max": 82 })
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn divine_roll_90_bench_slots_sanctified_mixed_runes_and_compare_mods() {
    let foil = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nMageblood\nHeavy Belt\n--------\nItem Level: 85\n--------\nFoil Unique (Voidborn)",
    )
    .unwrap();
    // DivineRoll90 skips Fractured/Implicit/Rune mods and divines Ventor's Gamble positive.
    let mut wi_base = build_smart_filters(
        &foil,
        &StatIndex::default(),
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    wi_base.mods = vec![
        ModFilter {
            id: 0,
            stat_id: Some("fractured.stat_life".to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: "+80 to maximum Life".to_owned(),
            kind: ModKind::Fractured,
            tier_badge: "F".to_owned(),
            roll_percentile: None,
            roll_range: Some((70.0, 99.0)),
            rolled_value: Some(80.0),
            enabled: true,
            min: Some(68.0),
            max: None,
            is_pseudo: false,
            weighted_terms: Vec::new(),
        },
        ModFilter {
            id: 1,
            stat_id: Some("explicit.stat_fire".to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: "-12% to Fire Resistance".to_owned(),
            kind: ModKind::Explicit,
            tier_badge: "E".to_owned(),
            roll_percentile: None,
            roll_range: Some((-25.0, 50.0)),
            rolled_value: Some(-12.0),
            enabled: true,
            min: None,
            max: Some(-10.0),
            is_pseudo: false,
            weighted_terms: Vec::new(),
        },
    ];
    let divined = apply_what_if(&wi_base, WhatIfPreset::DivineRoll90, Game::Poe1);
    assert_eq!(
        divined.mods[0].min,
        Some(68.0),
        "Fractured mod must not be divined"
    );
    assert_eq!(
        divined.mods[1].min,
        Some(42.0),
        "Ventor's -25..50 must divine toward positive"
    );
    assert_eq!(divined.mods[1].max, None);

    // Full 3P/3S Rare & Sanctified items gate What-If presets properly.
    let full_rare = parse_item_text(
        "\
Item Class: Helmets
Rarity: Rare
Full Crown
Hubris Circlet
--------
Item Level: 86
--------
{ Prefix Modifier \"P1\" (Tier: 1) }
+50 to Armour
{ Prefix Modifier \"P2\" (Tier: 1) }
+50 to Evasion Rating
{ Prefix Modifier \"P3\" (Tier: 1) }
+50 to maximum Mana
{ Suffix Modifier \"S1\" (Tier: 1) }
+40% to Fire Resistance
{ Suffix Modifier \"S2\" (Tier: 1) }
+40% to Cold Resistance
{ Suffix Modifier \"S3\" (Tier: 1) }
+40% to Lightning Resistance",
    )
    .unwrap();
    let full_presets = eligible_what_if_presets(&full_rare, Game::Poe1);
    assert!(!full_presets.contains(&WhatIfPreset::BenchCraftLife));
    assert!(!full_presets.contains(&WhatIfPreset::BenchCraftEleRes));

    let sanctified = parse_item_text(
        "Item Class: Helmets\nRarity: Rare\nHoly Crown\nExpert Kamasan Tiara\n--------\nEnergy Shield: 300\n--------\nItem Level: 82\n--------\n150% increased Energy Shield\n--------\nSanctified",
    )
    .unwrap();
    assert!(sanctified.has_flag(ItemFlag::Sanctified));
    assert_eq!(
        eligible_what_if_presets(&sanctified, Game::Poe2),
        Vec::<WhatIfPreset>::new()
    );

    // Separate multi-line Iron Runes (20% + 16%) charge only 1 Perfect Iron Rune.
    let mixed_runes = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm Pillar\nExpert Gothic Quarterstaff\n--------\nPhysical Damage: 160-240\nAttacks per Second: 1.50\n--------\nSockets: S S \n--------\nItem Level: 82\n--------\n20% increased Physical Damage (rune)\n16% increased Physical Damage (rune)\n--------\n168% increased Physical Damage",
    )
    .unwrap();
    let est = estimate_poe2_what_if_upgrade_cost(
        &mixed_runes,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Perfect,
        &sample_poe2_upgrade_price_index(),
    )
    .expect("mixed rune estimate");
    assert_eq!(est.materials.len(), 1);
    assert_eq!(est.materials[0].name, "Perfect Iron Rune");
    assert_eq!(est.materials[0].count, 1);

    // compare_listing_mods ignores fixed constants like `Every 4 seconds`.
    let your_mod = parse_item_text(
        "Item Class: Belts\nRarity: Rare\nViper Belt\nLeather Belt\n--------\nItem Level: 84\n--------\nEvery 4 seconds, Regenerate 12% of Life",
    )
    .unwrap();
    let comp_listing = TradeListing {
        id: "cmp1".to_owned(),
        price_amount: 10.0,
        price_currency: "chaos".to_owned(),
        normalized_base: Some(10.0),
        seller_account: "seller".to_owned(),
        seller_listing_count: 1,
        indexed_at: 1_700_000_000,
        age_label: "1m".to_owned(),
        item_level: Some(84),
        corrupted: false,
        links: 0,
        key_mods: vec!["Every 4 seconds, Regenerate 18% of Life".to_owned()],
        mod_details: Vec::new(),
        equipment: ListingEquipmentStats::default(),
        suspect_outlier: false,
        whisper: None,
        hideout_token: None,
        open_affix_hint: None,
    };
    let cmp = compare_listing_mods(&your_mod, &comp_listing);
    assert_eq!(cmp.len(), 1);
    assert!((cmp[0].delta.as_ref().unwrap().diff - 6.0).abs() < 1e-6);
}

#[test]
fn poe2_what_if_respects_extra_exceptional_rune_sockets() {
    let sword = parse_item_text(
        "\
Item Class: Two Hand Swords
Rarity: Normal
Exceptional Holy Longsword
--------
Physical Damage: 79-131
Critical Hit Chance: 5.00%
Attacks per Second: 1.25
--------
Requires: Level 75, 95 Str, 67 Dex
--------
Sockets: S S S 
--------
Item Level: 82
--------
{ Implicit Modifier }
Purifies on Killing Blow",
    )
    .unwrap();

    let est = estimate_poe2_what_if_upgrade_cost(
        &sword,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Greater,
        &sample_poe2_upgrade_price_index(),
    )
    .expect("exceptional 3-socket rune estimate");
    assert_eq!(est.materials.len(), 1);
    assert_eq!(est.materials[0].name, "Greater Iron Rune");
    assert_eq!(est.materials[0].count, 3);

    let finished = compute_poe2_finished_stats(
        &sword,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Greater,
    )
    .expect("finished stats");
    assert_eq!(finished.target_sockets, Some(3));
    let expected_pdps = sword.weapon.as_ref().unwrap().phys_dps * 1.54;
    assert!((finished.phys_dps.unwrap() - expected_pdps).abs() < 0.05);

    let idx = StatIndex::from_catalog(&sample_catalog());
    let base = build_smart_filters(&sword, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(base.min_sockets, Some(3));
    let upgraded = apply_what_if_for_item(
        &sword,
        &base,
        WhatIfPreset::Poe2ArtificerIronRunes,
        Game::Poe2,
        DEFAULT_ROLL_TOLERANCE_PCT,
        IronRuneTier::Greater,
    );
    assert_eq!(upgraded.min_sockets, Some(3));

    // Combined `(rune)` lines on 3-socket Exceptional weapons bound active Iron
    // Rune count by the 14% Lesser floor so 2x Greater (36%) or 2x Perfect (40%)
    // only charge for the 1 remaining socket, and 2x Perfect + 1x Greater (58%)
    // charges 1 Perfect.
    for (rune_pct, tier, expected_needed) in [
        (36, IronRuneTier::Greater, 1),
        (40, IronRuneTier::Perfect, 1),
        (58, IronRuneTier::Perfect, 1),
    ] {
        let partial = parse_item_text(&format!(
            "Item Class: Two Hand Swords\nRarity: Normal\nExceptional Holy Longsword\n--------\nPhysical Damage: 120-200\nAttacks per Second: 1.25\n--------\nSockets: S S S \n--------\nItem Level: 82\n--------\n{rune_pct}% increased Physical Damage (rune)"
        ))
        .unwrap();
        let partial_est = estimate_poe2_what_if_upgrade_cost(
            &partial,
            WhatIfPreset::Poe2ArtificerIronRunes,
            tier,
            &sample_poe2_upgrade_price_index(),
        )
        .expect("partial exceptional rune estimate");
        assert_eq!(partial_est.materials.len(), 1);
        assert_eq!(partial_est.materials[0].name, tier.item_name());
        assert_eq!(
            partial_est.materials[0].count, expected_needed,
            "rune_pct={rune_pct}, tier={tier:?}"
        );
    }
}

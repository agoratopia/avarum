//! Tests for curated, weighted-sum, and generic multi-source pseudo-mod
//! computation and exclusion guards.

use crate::Game;
use crate::item_parser::{ModKind, parse_item_text};
use crate::price_check::{TradeCatalogResponse, TradeStatEntry, TradeStatGroup};
use crate::trade_query::relax::is_identity_base_for_relax;
use crate::trade_query::smart_filters::{compute_mod_filter_bounds, should_prefer_local_stat};
use crate::trade_query::*;

use super::{
    mk_stat_entry, multi_source_test_index, poe2_rarity_test_index, sample_catalog,
    sample_poe2_upgrade_price_index,
};

#[test]
fn guards_minion_pseudos_gloves_global_stats_waystone_base_and_ranges() {
    // Minion resistance must not inflate player pseudo ele res.
    let minion_ring = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nBone Loop\nBone Ring\n--------\nItem Level: 84\n--------\nMinions have +20% to all Elemental Resistances\n+15% to Fire Resistance",
    )
    .unwrap();
    assert_eq!(compute_pseudo_mods(&minion_ring, Game::Poe1), Vec::new());

    // Gloves rolling global Attack Speed must NOT select weapon (Local) Attack Speed.
    let cat = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: None,
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                TradeStatEntry {
                    id: "explicit.stat_local_ias".to_owned(),
                    text: "#% increased Attack Speed (Local)".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_global_ias".to_owned(),
                    text: "#% increased Attack Speed".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let stat_idx = StatIndex::from_catalog(&cat);
    let gloves = parse_item_text(
        "Item Class: Gloves\nRarity: Rare\nGrip\nSorcerer Gloves\n--------\nEnergy Shield: 80\n--------\nItem Level: 85\n--------\n14% increased Attack Speed",
    )
    .unwrap();
    let glove_filters = build_smart_filters(&gloves, &stat_idx, Game::Poe1, 85);
    assert_eq!(
        glove_filters.mods[0].stat_id.as_deref(),
        Some("explicit.stat_global_ias")
    );

    // Rare Waystone emits base_type ("Waystone (Tier 15)"), not rare name ("Ruin Path").
    let waystone = parse_item_text(
        "Item Class: Waystones\nRarity: Rare\nRuin Path\nWaystone (Tier 15)\n--------\nWaystone Tier: 15\n--------\nItem Level: 80",
    )
    .unwrap();
    let ws_filters = build_smart_filters(&waystone, &stat_idx, Game::Poe2, 85);
    let ws_payload = build_trade_search_payload(&waystone, &ws_filters, Game::Poe2);
    assert_eq!(ws_payload["query"]["type"], "Waystone (Tier 15)");

    // Two-number weapon damage range averages both ranges for DivineRoll90.
    let staff = parse_item_text(
        "Item Class: Quarterstaves\nRarity: Rare\nStorm\nGothic Quarterstaff\n--------\nPhysical Damage: 120-200\nAttacks per Second: 1.50\n--------\nItem Level: 82\n--------\n{ Prefix Modifier \"Electro\" (Tier: 1) }\nAdds 18(14-24) to 340(310-360) Lightning Damage",
    )
    .unwrap();
    let staff_filters = build_smart_filters(&staff, &stat_idx, Game::Poe2, 85);
    assert_eq!(staff_filters.mods[0].roll_range, Some((162.0, 192.0)));
}

#[allow(clippy::too_many_lines)]
#[test]
fn resolves_poe2_native_pseudos_and_weighted_sum_fallback() {
    let raw_ring = "\
Item Class: Rings
Rarity: Rare
Viper Loop
Amethyst Ring
--------
Item Level: 82
--------
+22% to Chaos Resistance (implicit)
--------
+38% to Fire Resistance
+34% to Cold Resistance
+42 to maximum Energy Shield
+52 to Strength";
    let ring = parse_item_text(raw_ring).unwrap();

    // PoE 2 catalog WITH native `pseudo` stats resolves native `pseudo.*` IDs directly.
    let poe2_native_cat = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Pseudo".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "pseudo.pseudo_total_elemental_resistance".to_owned(),
                        text: "+#% total Elemental Resistance".to_owned(),
                        stat_type: "pseudo".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "pseudo.pseudo_total_chaos_resistance".to_owned(),
                        text: "+#% total Chaos Resistance".to_owned(),
                        stat_type: "pseudo".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "pseudo.pseudo_total_life".to_owned(),
                        text: "+# total maximum Life".to_owned(),
                        stat_type: "pseudo".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "pseudo.pseudo_total_energy_shield".to_owned(),
                        text: "+# total maximum Energy Shield".to_owned(),
                        stat_type: "pseudo".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_fire".to_owned(),
                        text: "+#% to Fire Resistance".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_cold".to_owned(),
                        text: "+#% to Cold Resistance".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_es".to_owned(),
                        text: "+# to maximum Energy Shield".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let native_idx = StatIndex::from_catalog(&poe2_native_cat);
    let native_filters =
        build_smart_filters(&ring, &native_idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let ele = native_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_elemental_resistance"))
        .expect("PoE 2 native pseudo ele res");
    assert!(ele.enabled);
    assert_eq!(ele.min, Some(61.0)); // floor(72 * 0.85)
    // Jewellery flat ES pseudo appears on rings (`item.defences.is_none()`) and auto-enables (>= 35).
    let ring_es = native_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_energy_shield"))
        .expect("ring flat ES pseudo");
    assert!(ring_es.enabled);
    assert_eq!(ring_es.min, Some(35.0)); // floor(42 * 0.85)
    // PoE 2 Str grants 2 life per point -> 52 Str = 104 Total Life, available as a
    // pseudo candidate but NOT auto-enabled when the item has no native flat life mod.
    let life = native_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_life"))
        .expect("PoE 2 total life from Str");
    assert!(!life.enabled);
    assert_eq!(life.rolled_value, Some(104.0));

    // PoE 2 catalog WITHOUT `pseudo` stats falls back cleanly to `weighted_sum` groups.
    let poe2_no_pseudo_cat = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                TradeStatEntry {
                    id: "explicit.stat_fire".to_owned(),
                    text: "+#% to Fire Resistance".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_cold".to_owned(),
                    text: "+#% to Cold Resistance".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_all_res".to_owned(),
                    text: "+#% to all Elemental Resistances".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let fallback_idx = StatIndex::from_catalog(&poe2_no_pseudo_cat);
    let fallback_filters =
        build_smart_filters(&ring, &fallback_idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let ws_ele = fallback_filters
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label.starts_with("Total Ele Res"))
        .expect("weighted_sum ele res fallback");
    assert!(ws_ele.stat_id.is_none());
    assert!(ws_ele.is_searchable());
    assert!(ws_ele.enabled);
    assert_eq!(ws_ele.weighted_terms.len(), 3);

    let payload = build_trade_search_payload(&ring, &fallback_filters, Game::Poe2);
    let stats_arr = payload["query"]["stats"].as_array().expect("stats array");
    assert_eq!(stats_arr.len(), 2);
    assert_eq!(stats_arr[1]["type"], "weight");
    assert_eq!(stats_arr[1]["value"]["min"], 61.0);
    assert_eq!(stats_arr[1]["filters"].as_array().unwrap().len(), 3);

    // Loosening must also relax weighted_sum pseudos.
    assert!(has_loosable_bounds(&fallback_filters));
    let loosened = loosen_filter_bounds(&fallback_filters, 0.10);
    let loosened_ele = loosened
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label.starts_with("Total Ele Res"))
        .unwrap();
    assert_eq!(loosened_ele.min, Some(54.0));

    // What-If BenchCraftEleRes updates an existing weighted_sum pseudo in place instead of duplicating.
    let what_if = apply_what_if(
        &fallback_filters,
        WhatIfPreset::BenchCraftEleRes,
        Game::Poe1,
    );
    let ele_matches: Vec<_> = what_if
        .mods
        .iter()
        .filter(|m| m.is_pseudo && m.label.starts_with("Total Ele Res"))
        .collect();
    assert_eq!(ele_matches.len(), 1);
    assert_eq!(ele_matches[0].min, Some(90.0));

    // Partial catalog (missing a contributing Fire/Cold template) must fail closed
    //    rather than emitting an unreachable partial `weighted_sum`, and local ES must
    //    never resolve for jewellery `TotalFlatEs`.
    let partial_cat = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                TradeStatEntry {
                    id: "explicit.stat_fire".to_owned(),
                    text: "+#% to Fire Resistance".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_local_es".to_owned(),
                    text: "+# to maximum Energy Shield (Local)".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let partial_idx = StatIndex::from_catalog(&partial_cat);
    let partial_filters =
        build_smart_filters(&ring, &partial_idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        !partial_filters
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.starts_with("Total Ele Res")),
        "partial weighted_sum missing Cold Res must fail closed"
    );
    assert!(
        !partial_filters
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.starts_with("Total Flat ES")),
        "local ES entry must not bind jewellery TotalFlatEs weighted_sum"
    );
}

#[test]
fn computes_expanded_pseudos_and_excludes_scoped_offensive_lines() {
    let amulet = parse_item_text(
        "\
Item Class: Amulets
Rarity: Rare
Blight Choker
Onyx Amulet
--------
Item Level: 85
--------
+16 to all Attributes (implicit)
--------
+60 to maximum Mana
+42 to Intelligence
+36% to Fire Resistance
+14% to all Elemental Resistances
+30% to Global Critical Strike Multiplier
+25% to Global Critical Strike Multiplier
+40% to Critical Strike Multiplier with Fire Skills
28% increased Spell Damage
24% increased Spell Damage
35% increased Spell Damage while Dual Wielding",
    )
    .unwrap();
    let pseudos = compute_pseudo_mods(&amulet, Game::Poe1);
    let find_p = |id: &str| pseudos.iter().find(|p| p.stat_id == id);

    // Total Mana = 60 + floor((16 + 42) / 2) = 89.
    assert_eq!(find_p("pseudo.pseudo_total_mana").unwrap().value, 89.0);
    // Multi-source Fire Res = 36 + 14 = 50.
    assert_eq!(
        find_p("pseudo.pseudo_total_fire_resistance").unwrap().value,
        50.0
    );
    // Total Int = 16 + 42 = 58.
    assert_eq!(
        find_p("pseudo.pseudo_total_intelligence").unwrap().value,
        58.0
    );
    // Total Attrs uses `pseudo.pseudo_total_attributes` (16*3 + 42 = 90), NOT `all_attributes`.
    assert_eq!(
        find_p("pseudo.pseudo_total_attributes").unwrap().value,
        90.0
    );
    assert!(find_p("pseudo.pseudo_total_all_attributes").is_none());
    // Scoped `with Fire Skills` and `while Dual Wielding` must NOT inflate offensive pseudos.
    assert_eq!(
        find_p("pseudo.pseudo_global_critical_strike_multiplier")
            .unwrap()
            .value,
        55.0
    );
    assert_eq!(
        find_p("pseudo.pseudo_increased_spell_damage")
            .unwrap()
            .value,
        52.0
    );
}

#[test]
fn computes_ele_dmg_attack_cast_speed_pseudos_and_preserves_uncovered_dual_chaos_res() {
    let gloves = parse_item_text(
        "\
Item Class: Gloves
Rarity: Rare
Storm Grips
Fingerless Silk Gloves
--------
Item Level: 85
--------
18% increased Elemental Damage
14% increased Elemental Damage
12% increased Attack Speed
8% increased Attack Speed
10% increased Cast Speed
9% increased Cast Speed",
    )
    .unwrap();
    let gp = compute_pseudo_mods(&gloves, Game::Poe1);
    assert_eq!(
        gp.iter()
            .find(|p| p.stat_id == "pseudo.pseudo_total_elemental_damage")
            .unwrap()
            .value,
        32.0
    );
    assert_eq!(
        gp.iter()
            .find(|p| p.stat_id == "pseudo.pseudo_total_attack_speed")
            .unwrap()
            .value,
        20.0
    );
    assert_eq!(
        gp.iter()
            .find(|p| p.stat_id == "pseudo.pseudo_total_cast_speed")
            .unwrap()
            .value,
        19.0
    );

    // Weapons must NOT emit global `TotalAttackSpeed` from local attack speed mods.
    let sword = parse_item_text(
        "\
Item Class: One Hand Swords
Rarity: Rare
Fast Blade
Jewelled Foil
--------
Physical Damage: 50-100
Attacks per Second: 1.80
--------
15% increased Attack Speed
12% increased Attack Speed",
    )
    .unwrap();
    assert!(
        !compute_pseudo_mods(&sword, Game::Poe1)
            .iter()
            .any(|p| p.stat_id == "pseudo.pseudo_total_attack_speed")
    );

    // Dual Fire+Chaos res must NOT be suppressed when only Total Chaos Res is active
    // (Total Ele Res < 60% and unchecked).
    let mut cat = sample_catalog();
    cat.stats[0].entries.push(TradeStatEntry {
        id: "explicit.stat_fire_chaos".to_owned(),
        text: "+#% to Fire and Chaos Resistances".to_owned(),
        stat_type: "explicit".to_owned(),
        options: Vec::new(),
    });
    let idx = StatIndex::from_catalog(&cat);
    let ring = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Dusk Band
Amethyst Ring
--------
Item Level: 84
--------
+15% to Chaos Resistance (implicit)
--------
{ Suffix Modifier \"of Craft\" (Tier: 1) }
+15(13-16)% to Fire and Chaos Resistances",
    )
    .unwrap();
    let ring_filters = build_smart_filters(&ring, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    let dual_mod = ring_filters
        .mods
        .iter()
        .find(|m| !m.is_pseudo && m.label.contains("Fire and Chaos"))
        .expect("dual fire+chaos mod");
    assert!(
        dual_mod.enabled,
        "dual Fire+Chaos mod must stay enabled when Total Ele Res is not active"
    );
}

#[test]
fn total_rarity_pseudo_covers_dual_poe2_rolls_and_native_poe1_pseudo() {
    let helmet = parse_item_text(
        "\
Item Class: Helmets
Rarity: Rare
Hate Guardian
Feathered Tiara
--------
Energy Shield: 181
--------
Item Level: 70
--------
{ Prefix Modifier \"Shining\" (Tier: 1) }
+43(40-45) to maximum Energy Shield
87% increased Energy Shield
{ Prefix Modifier \"Dragon's\" (Tier: 2) }
10(10-14)% increased Rarity of Items found
30% reduced Attribute Requirements
19% increased Energy Shield Recharge Rate
{ Suffix Modifier \"of Excavation\" (Tier: 2) }
18(15-20)% increased Rarity of Items found",
    )
    .unwrap();

    let poe2_idx = poe2_rarity_test_index();
    let filters = build_smart_filters(&helmet, &poe2_idx, Game::Poe2, 85);

    let rarity_pseudos: Vec<&ModFilter> = filters
        .mods
        .iter()
        .filter(|m| m.is_pseudo && m.label.starts_with("Total Rarity"))
        .collect();
    assert_eq!(rarity_pseudos.len(), 1);
    let rp = rarity_pseudos[0];
    assert!(rp.stat_id.is_none());
    // Helmet without implicit rarity omits `implicit`, keeping `explicit` + `augment`.
    assert_eq!(rp.weighted_terms.len(), 2);
    assert!(
        !rp.weighted_terms
            .iter()
            .any(|t| t.stat_id.starts_with("implicit."))
    );
    assert_eq!(rp.rolled_value, Some(28.0));
    assert_eq!(rp.min, Some(23.0)); // floor(28 * 0.85)
    assert!(rp.enabled);

    // Both T2 individual rarity rows must be suppressed because Total Rarity is active.
    assert!(
        filters
            .mods
            .iter()
            .filter(|m| !m.is_pseudo && m.label.contains("Rarity of Items found"))
            .all(|m| !m.enabled)
    );
    // Must not emit a duplicate generic pseudo for rarity.
    assert_eq!(filters.mods.iter().filter(|m| m.is_pseudo).count(), 1);

    // Serialized PoE 2 payload must use GGG's `"weight"` stat group type (never `"weighted_sum"`).
    let poe2_payload = build_trade_search_payload(&helmet, &filters, Game::Poe2);
    let poe2_stats = poe2_payload["query"]["stats"]
        .as_array()
        .expect("stats array");
    assert_eq!(poe2_stats.len(), 2);
    assert_eq!(poe2_stats[1]["type"], "weight");
    assert_eq!(poe2_stats[1]["value"]["min"], 23.0);
    assert_eq!(poe2_stats[1]["filters"].as_array().unwrap().len(), 2);
    assert!(
        poe2_stats[1]["filters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["value"]["weight"] == 1.0)
    );

    // PoE 1 catalog with native `pseudo.pseudo_increased_rarity` resolves native ID directly.
    let poe1_idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Pseudo".to_owned(),
                entries: vec![mk_stat_entry(
                    "pseudo.pseudo_increased_rarity",
                    "+#% total Increased Item Rarity",
                    "pseudo",
                )],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![mk_stat_entry(
                    "explicit.stat_3917489142",
                    "#% increased Rarity of Items found",
                    "explicit",
                )],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    });
    let poe1_f = build_smart_filters(&helmet, &poe1_idx, Game::Poe1, 85);
    let native_rp = poe1_f
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_increased_rarity"))
        .expect("native PoE 1 rarity pseudo");
    assert_eq!(native_rp.weighted_terms, Vec::new());
    assert!(native_rp.enabled);
    assert_eq!(native_rp.rolled_value, Some(28.0));
}

#[test]
fn poe2_weighted_pseudos_trim_irrelevant_enchant_and_non_jewellery_implicit() {
    let groups = [
        ("Explicit", "explicit", "explicit.stat_3917489142"),
        ("Implicit", "implicit", "implicit.stat_3917489142"),
        ("Augment", "rune", "rune.stat_3917489142"),
        ("Desecrated", "desecrated", "desecrated.stat_3917489142"),
        ("Fractured", "fractured", "fractured.stat_3917489142"),
        ("Enchant", "enchant", "enchant.stat_3917489142"),
    ]
    .into_iter()
    .map(|(label, stat_type, id)| TradeStatGroup {
        label: label.to_owned(),
        entries: vec![mk_stat_entry(
            id,
            "#% increased Rarity of Items found",
            stat_type,
        )],
    })
    .collect();
    let idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: groups,
        items: Vec::new(),
        currencies: Vec::new(),
    });

    let rarity_ids_for = |clipboard: &str| -> Vec<String> {
        let item = parse_item_text(clipboard).unwrap();
        let filters = build_smart_filters(&item, &idx, Game::Poe2, 85);
        filters
            .mods
            .into_iter()
            .find(|m| m.is_pseudo && m.label.starts_with("Total Rarity"))
            .expect("Total Rarity pseudo")
            .weighted_terms
            .into_iter()
            .map(|t| t.stat_id)
            .collect()
    };

    let helmet_ids = rarity_ids_for(
        "Item Class: Helmets\nRarity: Rare\nRage Veil\nGuardian Greathelm\n--------\nArmour: 404\n--------\nItem Level: 82\n--------\n19% increased Rarity of Items found",
    );
    assert_eq!(
        helmet_ids,
        vec![
            "explicit.stat_3917489142",
            "rune.stat_3917489142",
            "desecrated.stat_3917489142",
            "fractured.stat_3917489142",
        ]
    );

    // Explicit-only Rings and Amulets keep `implicit` rarity via jewellery slot detection.
    for (slot_class, base) in [("Rings", "Ruby Ring"), ("Amulets", "Amber Amulet")] {
        let jewellery_ids = rarity_ids_for(&format!(
            "Item Class: {slot_class}\nRarity: Rare\nBrimstone Loop\n{base}\n--------\nItem Level: 82\n--------\n16% increased Rarity of Items found"
        ));
        assert!(
            jewellery_ids
                .iter()
                .any(|id| id == "implicit.stat_3917489142")
        );
        assert!(
            !jewellery_ids
                .iter()
                .any(|id| id == "enchant.stat_3917489142")
        );
        assert_eq!(jewellery_ids.len(), 5);
    }

    let ench_ids = rarity_ids_for(
        "Item Class: Helmets\nRarity: Rare\nVaal Crown\nGuardian Greathelm\n--------\nItem Level: 82\n--------\n10% increased Rarity of Items found (enchant)\n--------\n19% increased Rarity of Items found\n--------\nCorrupted",
    );
    assert!(ench_ids.iter().any(|id| id == "enchant.stat_3917489142"));
    assert!(!ench_ids.iter().any(|id| id == "implicit.stat_3917489142"));

    let imp_ids = rarity_ids_for(
        "Item Class: Helmets\nRarity: Rare\nVaal Mask\nGuardian Greathelm\n--------\nItem Level: 82\n--------\n10% increased Rarity of Items found (implicit)\n--------\n19% increased Rarity of Items found\n--------\nCorrupted",
    );
    assert!(imp_ids.iter().any(|id| id == "implicit.stat_3917489142"));
    assert!(!imp_ids.iter().any(|id| id == "enchant.stat_3917489142"));
}

#[test]
fn poe2_non_rarity_weighted_pseudo_retains_implicit_and_drops_enchant() {
    let res_idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: [
            ("Explicit", "explicit", "explicit.stat_fire"),
            ("Implicit", "implicit", "implicit.stat_fire"),
            ("Enchant", "enchant", "enchant.stat_fire"),
        ]
        .into_iter()
        .map(|(label, stat_type, id)| TradeStatGroup {
            label: label.to_owned(),
            entries: vec![mk_stat_entry(id, "+#% to Fire Resistance", stat_type)],
        })
        .collect(),
        items: Vec::new(),
        currencies: Vec::new(),
    });
    let res_helmet = parse_item_text(
        "Item Class: Helmets\nRarity: Rare\nAsh Crest\nGuardian Greathelm\n--------\nItem Level: 82\n--------\n+35% to Fire Resistance",
    )
    .unwrap();
    let res_filters = build_smart_filters(&res_helmet, &res_idx, Game::Poe2, 85);
    let ele_ids: Vec<&str> = res_filters
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label.starts_with("Total Ele Res"))
        .expect("Total Ele Res fallback")
        .weighted_terms
        .iter()
        .map(|t| t.stat_id.as_str())
        .collect();
    assert_eq!(ele_ids, vec!["explicit.stat_fire", "implicit.stat_fire"]);
}

#[test]
fn total_rarity_pseudo_respects_thresholds_and_excludes_area_rarity() {
    let poe2_idx = poe2_rarity_test_index();

    let single_14 = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nA\nGold Ring\n--------\n14% increased Rarity of Items found",
    )
    .unwrap();
    assert_eq!(compute_pseudo_mods(&single_14, Game::Poe2), Vec::new());

    let single_18 = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nA\nGold Ring\n--------\n18% increased Rarity of Items found",
    )
    .unwrap();
    let f18 = build_smart_filters(&single_18, &poe2_idx, Game::Poe2, 85);
    let p18 = f18
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Rarity (18%)")
        .expect("single 18% rarity pseudo");
    assert!(!p18.enabled);

    let single_25 = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nA\nGold Ring\n--------\n25% increased Rarity of Items found",
    )
    .unwrap();
    let f25 = build_smart_filters(&single_25, &poe2_idx, Game::Poe2, 85);
    let p25 = f25
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Rarity (25%)")
        .expect("single 25% rarity pseudo");
    assert!(p25.enabled);

    let dual_13 = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nA\nGold Ring\n--------\n6% increased Rarity of Items found (implicit)\n--------\n7% increased Rarity of Items found",
    )
    .unwrap();
    let f13 = build_smart_filters(&dual_13, &poe2_idx, Game::Poe2, 85);
    let p13 = f13
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Rarity (13%)")
        .expect("dual 6%+7% rarity pseudo");
    assert!(!p13.enabled);

    let waystone = parse_item_text(
        "\
Item Class: Waystones
Rarity: Rare
Dread Path
Waystone (Tier 15)
--------
Waystone Tier: 15
--------
45% increased Rarity of Items found in this Area
30% increased Rarity of Items found in your Maps
25% increased Rarity of Items Dropped by Slain Rare or Unique Enemies
20% increased Rarity of Items found while on Full Life",
    )
    .unwrap();
    assert_eq!(compute_pseudo_mods(&waystone, Game::Poe2), Vec::new());
}

#[test]
fn offensive_pseudos_resolve_weighted_sum_on_poe2_without_native_pseudos() {
    let idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    mk_stat_entry(
                        "explicit.stat_spell",
                        "#% increased Spell Damage",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_ele",
                        "#% increased Elemental Damage",
                        "explicit",
                    ),
                    mk_stat_entry("explicit.stat_as", "#% increased Attack Speed", "explicit"),
                    mk_stat_entry("explicit.stat_cs", "#% increased Cast Speed", "explicit"),
                    mk_stat_entry(
                        "explicit.stat_cdb",
                        "+#% to Critical Damage Bonus",
                        "explicit",
                    ),
                ],
            },
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![
                    mk_stat_entry(
                        "implicit.stat_spell",
                        "#% increased Spell Damage",
                        "implicit",
                    ),
                    mk_stat_entry(
                        "implicit.stat_cdb",
                        "+#% to Critical Damage Bonus",
                        "implicit",
                    ),
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    });
    let gloves = parse_item_text(
        "\
Item Class: Gloves
Rarity: Rare
Mind Grasp
Velvet Gloves
--------
Item Level: 82
--------
20% increased Spell Damage (implicit)
+15% to Critical Damage Bonus (implicit)
--------
25% increased Spell Damage
16% increased Elemental Damage
14% increased Elemental Damage
8% increased Attack Speed
7% increased Attack Speed
9% increased Cast Speed
8% increased Cast Speed
+20% to Critical Damage Bonus",
    )
    .unwrap();

    let filters = build_smart_filters(&gloves, &idx, Game::Poe2, 85);
    for (prefix, expected_val, expected_terms) in [
        ("Total Spell Dmg", 45.0, 2usize),
        ("Total Ele Dmg", 30.0, 1usize),
        ("Total Attack Speed", 15.0, 1usize),
        ("Total Cast Speed", 17.0, 1usize),
        ("Total Crit Multi", 35.0, 2usize),
    ] {
        let p = filters
            .mods
            .iter()
            .find(|m| m.is_pseudo && m.label.starts_with(prefix))
            .unwrap_or_else(|| panic!("expected PoE 2 weighted_sum pseudo {prefix}"));
        assert!(p.stat_id.is_none());
        assert_eq!(p.weighted_terms.len(), expected_terms);
        assert_eq!(p.rolled_value, Some(expected_val));
    }
}

#[test]
fn generic_multi_source_pseudo_handles_spirit_native_accuracy_ranges_regen_and_exclusions() {
    let idx = multi_source_test_index();
    let amulet = parse_item_text(
        "\
Item Class: Amulets
Rarity: Rare
Sol Collar
Solar Amulet
--------
Item Level: 82
--------
+15 to Spirit (implicit)
Adds 10 to 20 Fire Damage to Attacks (implicit)
Regenerate 15 Life per second (implicit)
--------
+42 to Spirit
+150 to Accuracy Rating
+120 to Accuracy Rating
Adds 14 to 26 Fire Damage to Attacks
Regenerate 25 Life per second
10% more Spell Damage
12% more Spell Damage
1% increased Damage per 15 Intelligence
1% increased Damage per 10 Intelligence",
    )
    .unwrap();
    let am_f = build_smart_filters(&amulet, &idx, Game::Poe2, 85);

    let spirit_p = am_f
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Spirit (57)")
        .expect("Solar Amulet Total Spirit pseudo");
    assert!(spirit_p.stat_id.is_none());
    assert_eq!(spirit_p.weighted_terms.len(), 2);
    assert!(!spirit_p.enabled);

    let acc_p = am_f
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_accuracy_rating"))
        .expect("native stripped-template Accuracy pseudo");
    assert_eq!(acc_p.label, "Total Accuracy Rating (270)");
    assert_eq!(acc_p.weighted_terms, Vec::new());

    let fire_p = am_f
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Adds Fire Damage to Attacks (35)")
        .expect("range midpoint sum pseudo");
    assert_eq!(fire_p.weighted_terms.len(), 2);

    let regen_p = am_f
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Regenerate Life per second (40)")
        .expect("additive per-second regen pseudo");
    assert_eq!(regen_p.weighted_terms.len(), 2);

    assert!(
        !am_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.contains("more Spell Damage"))
    );
    assert!(
        !am_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.contains("Intelligence"))
    );
}

#[test]
fn generic_multi_source_pseudo_auto_enables_boots_ms_skips_local_and_fails_closed() {
    let idx = multi_source_test_index();

    let boots = parse_item_text(
        "\
Item Class: Boots
Rarity: Rare
Wind Stride
Expert Lizardscale Boots
--------
Evasion Rating: 180
--------
Item Level: 82
--------
5% increased Movement Speed (rune)
--------
30% increased Movement Speed",
    )
    .unwrap();
    let boots_f = build_smart_filters(&boots, &idx, Game::Poe2, 85);
    let ms_p = boots_f
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Movement Speed (35%)")
        .expect("Boots Total Movement Speed pseudo");
    assert!(ms_p.enabled);
    assert_eq!(ms_p.min, Some(29.0)); // floor(35 * 0.85)
    assert_eq!(ms_p.weighted_terms.len(), 2);
    assert!(
        boots_f
            .mods
            .iter()
            .filter(|m| !m.is_pseudo && m.label.contains("Movement Speed"))
            .all(|m| !m.enabled)
    );

    let helm = parse_item_text(
        "\
Item Class: Helmets
Rarity: Rare
Mind Crown
Feathered Tiara
--------
Energy Shield: 200
--------
Item Level: 80
--------
87% increased Energy Shield
32% increased Energy Shield",
    )
    .unwrap();
    let helm_f = build_smart_filters(&helm, &idx, Game::Poe2, 85);
    assert!(helm_f.mods.iter().all(|m| !m.is_pseudo));

    // Fail closed when catalog only has local stat (cannot cover non-local weighted_sum).
    let partial_idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![mk_stat_entry(
                "explicit.stat_spirit",
                "+# to Spirit (Local)",
                "explicit",
            )],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    });
    let amulet = parse_item_text(
        "Item Class: Amulets\nRarity: Rare\nSol Collar\nSolar Amulet\n--------\n+15 to Spirit (implicit)\n--------\n+42 to Spirit",
    )
    .unwrap();
    let partial_f = build_smart_filters(&amulet, &partial_idx, Game::Poe2, 85);
    assert!(
        !partial_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.contains("Spirit"))
    );
}

#[test]
fn curated_weighted_sum_fails_closed_when_contributing_mod_kind_is_missing() {
    // Catalog has only explicit rarity & spell damage (no implicit.* entries).
    let explicit_only_idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                mk_stat_entry(
                    "explicit.stat_rarity",
                    "#% increased Rarity of Items found",
                    "explicit",
                ),
                mk_stat_entry(
                    "explicit.stat_spell",
                    "#% increased Spell Damage",
                    "explicit",
                ),
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    });

    let ring = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Gilded Loop
Gold Ring
--------
Item Level: 82
--------
15% increased Rarity of Items found (implicit)
20% increased Spell Damage (implicit)
--------
{ Suffix Modifier \"of Excavation\" (Tier: 2) }
15(14-18)% increased Rarity of Items found
25% increased Spell Damage",
    )
    .unwrap();

    let filters = build_smart_filters(&ring, &explicit_only_idx, Game::Poe2, 85);
    // Neither Total Rarity nor Total Spell Dmg may emit a partial explicit-only weighted_sum.
    assert!(
        !filters
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.starts_with("Total Rarity"))
    );
    assert!(
        !filters
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.starts_with("Total Spell Dmg"))
    );
    // Because Total Rarity failed closed, the T2 explicit rarity row must remain auto-enabled.
    let explicit_rarity = filters
        .mods
        .iter()
        .find(|m| !m.is_pseudo && m.kind == ModKind::Explicit && m.label.contains("Rarity"))
        .expect("explicit rarity row");
    assert!(explicit_rarity.enabled);
}

#[test]
fn multi_source_negative_roll_poisons_group_and_enchant_is_excluded_from_weighted_sum() {
    let idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    mk_stat_entry("explicit.stat_acc", "+# to Accuracy Rating", "explicit"),
                    mk_stat_entry("explicit.stat_spirit", "+# to Spirit", "explicit"),
                ],
            },
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![mk_stat_entry(
                    "implicit.stat_spirit",
                    "+# to Spirit",
                    "implicit",
                )],
            },
            TradeStatGroup {
                label: "Enchant".to_owned(),
                entries: vec![mk_stat_entry(
                    "enchant.stat_spirit",
                    "+# to Spirit",
                    "enchant",
                )],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    });

    let reflected = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Mirror Band
Iron Ring
--------
Item Level: 82
--------
-20 to Accuracy Rating
+40 to Accuracy Rating
+30 to Accuracy Rating",
    )
    .unwrap();
    let ref_f = build_smart_filters(&reflected, &idx, Game::Poe1, 85);
    assert!(
        !ref_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.contains("Accuracy"))
    );

    let enchanted = parse_item_text(
        "\
Item Class: Amulets
Rarity: Rare
Sol Collar
Solar Amulet
--------
Item Level: 82
--------
+10 to Spirit (enchant)
--------
+15 to Spirit (implicit)
--------
+42 to Spirit",
    )
    .unwrap();
    let ench_f = build_smart_filters(&enchanted, &idx, Game::Poe1, 85);
    let spirit_p = ench_f
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Spirit (57)")
        .expect("Total Spirit pseudo");
    assert!(
        spirit_p
            .weighted_terms
            .iter()
            .all(|t| !t.stat_id.starts_with("enchant."))
    );
    assert_eq!(spirit_p.weighted_terms.len(), 2);
}

#[test]
fn bench_craft_life_does_not_collide_with_auto_detected_life_pseudo() {
    let idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![mk_stat_entry(
                    "explicit.stat_life_on_kill",
                    "+# Life gained on Kill",
                    "explicit",
                )],
            },
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![mk_stat_entry(
                    "implicit.stat_life_on_kill",
                    "+# Life gained on Kill",
                    "implicit",
                )],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    });

    let lok_ring = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Leech Loop
Coral Ring
--------
Item Level: 82
--------
+4 Life gained on Kill (implicit)
--------
+6 Life gained on Kill",
    )
    .unwrap();
    let base_f = build_smart_filters(&lok_ring, &idx, Game::Poe1, 85);
    assert!(
        base_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label == "Total Life gained on Kill (10)")
    );
    let crafted_f = apply_what_if(&base_f, WhatIfPreset::BenchCraftLife, Game::Poe1);
    let lok_p = crafted_f
        .mods
        .iter()
        .find(|m| m.is_pseudo && m.label == "Total Life gained on Kill (10)")
        .expect("original auto pseudo intact");
    assert!(!lok_p.enabled);
    assert_eq!(lok_p.min, Some(8.0));
    let wi_life = crafted_f
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_life"))
        .expect("synthetic What-If Life row added");
    assert!(wi_life.enabled);
    assert_eq!(wi_life.min, Some(65.0));
}

#[test]
fn negative_offensive_roll_subtracts_single_constant_fallback_poisons_and_weapon_local_skipped() {
    // Negative roll on a curated offensive stat must subtract instead of inflating the total.
    let reflected_amulet = parse_item_text(
        "\
Item Class: Amulets
Rarity: Rare
Mirror Choker
Onyx Amulet
--------
Item Level: 85
--------
+30% to Global Critical Strike Multiplier
+25% to Global Critical Strike Multiplier
-20% to Global Critical Strike Multiplier",
    )
    .unwrap();
    let pseudos = compute_pseudo_mods(&reflected_amulet, Game::Poe1);
    let crit = pseudos
        .iter()
        .find(|p| p.stat_id == "pseudo.pseudo_global_critical_strike_multiplier")
        .expect("Total Crit Multi pseudo");
    assert_eq!(crit.value, 35.0);

    // When catalog has ONLY `per 15 Intelligence` (no `per 10`), fallback matching must
    //    poison rather than conflating `per 15` and `per 10` into a bogus `2%` pseudo.
    let single_const_idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![mk_stat_entry(
                "explicit.stat_int15",
                "#% increased Damage per 15 Intelligence",
                "explicit",
            )],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    });
    let int_amulet = parse_item_text(
        "\
Item Class: Amulets
Rarity: Rare
Int Collar
Lapis Amulet
--------
Item Level: 82
--------
1% increased Damage per 15 Intelligence
1% increased Damage per 10 Intelligence",
    )
    .unwrap();
    let int_f = build_smart_filters(&int_amulet, &single_const_idx, Game::Poe2, 85);
    assert!(
        !int_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.contains("Intelligence"))
    );

    // Local weapon accuracy/leech/poison without `(Local)` catalog tag must stay local
    //    and never aggregate into a global multi-source pseudo.
    let weapon_idx = multi_source_test_index();
    let sword = parse_item_text(
        "\
Item Class: One Hand Swords
Rarity: Rare
Sharp Edge
Jewelled Foil
--------
Physical Damage: 50-100
Attacks per Second: 1.60
--------
Item Level: 82
--------
+150 to Accuracy Rating
+120 to Accuracy Rating",
    )
    .unwrap();
    let sword_f = build_smart_filters(&sword, &weapon_idx, Game::Poe1, 85);
    assert!(
        !sword_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.contains("Accuracy"))
    );
}

#[test]
fn pseudo_exclusions_guard_nearby_enemies_clusters_and_maps_and_local_disambiguation() {
    let mut cat = sample_catalog();
    cat.stats[0].entries.extend([
        TradeStatEntry {
            id: "explicit.stat_nearby_fire".to_owned(),
            text: "Nearby Enemies have #% to Fire Resistance".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_es_local".to_owned(),
            text: "#% increased Energy Shield (Local)".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_es_global".to_owned(),
            text: "#% increased maximum Energy Shield".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_spirit_local".to_owned(),
            text: "#% increased Spirit (Local)".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_spirit_global".to_owned(),
            text: "#% increased Spirit".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_per_10_int".to_owned(),
            text: "1% increased Damage per 10 Intelligence".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
    ]);
    let idx = StatIndex::from_catalog(&cat);

    // -Res Helmet: Nearby Enemies -9% Fire Res must NOT subtract from Total Ele Res
    //    and must NOT be suppressed by covered_by_aggregate.
    let helm = parse_item_text(
        "Item Class: Helmets\nRarity: Rare\nDoom Crown\nHubris Circlet\n--------\nItem Level: 86\n--------\n{ Suffix Modifier \"of the Walrus\" (Tier: 2) }\n+42% to Cold Resistance\n{ Suffix Modifier \"of the Tempest\" (Tier: 2) }\n+40% to Lightning Resistance\n{ Suffix Modifier \"of the Underground\" (Tier: 1) }\nNearby Enemies have -9% to Fire Resistance",
    )
    .unwrap();
    let helm_f = build_smart_filters(&helm, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    let ele = helm_f
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_elemental_resistance"))
        .unwrap();
    assert_eq!(ele.rolled_value, Some(82.0));
    let nearby = helm_f
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_nearby_fire"))
        .unwrap();
    assert!(nearby.enabled);

    // Cluster Jewel small-passive grants must not create player Total Ele Res / Life pseudos.
    let cluster = parse_item_text(
        "Item Class: Jewels\nRarity: Rare\nLoath Shine\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 8 Passive Skills (enchant)\n--------\nAdded Small Passive Skills also grant: +12% to Fire Resistance\nAdded Small Passive Skills also grant: +12% to Cold Resistance\nAdded Small Passive Skills also grant: +12% to Lightning Resistance\nAdded Small Passive Skills also grant: +35 to Maximum Life",
    )
    .unwrap();
    let cluster_f = build_smart_filters(&cluster, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(!cluster_f.mods.iter().any(|m| m.is_pseudo));

    // Rare Map monster resistance must not create player Total Chaos Res pseudo.
    let map = parse_item_text(
        "Item Class: Maps\nRarity: Rare\nDread Grounds\nCrimson Temple Map\n--------\nMap Tier: 16\n--------\nItem Level: 83\n--------\nMonsters have +25% to Chaos Resistance",
    )
    .unwrap();
    let map_f = build_smart_filters(&map, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(!map_f.mods.iter().any(|m| m.is_pseudo));

    // Staff with Chance to Block must NOT prefer local ES; Sceptre with Spirit prefers local Spirit.
    let staff = parse_item_text(
        "Item Class: Staves\nRarity: Unique\nXirgil's Crank\nCoiled Staff\n--------\nChance to Block: 20%\nPhysical Damage: 50-100\nAttacks per Second: 1.30\n--------\nItem Level: 80\n--------\n60% increased maximum Energy Shield",
    )
    .unwrap();
    assert!(!should_prefer_local_stat(
        &staff,
        "60% increased maximum energy shield"
    ));
    let sceptre = parse_item_text(
        "Item Class: Sceptres\nRarity: Rare\nSoul Rod\nRattling Sceptre\n--------\nSpirit: 145 (augmented)\n--------\nItem Level: 80\n--------\n45% increased Spirit",
    )
    .unwrap();
    assert!(should_prefer_local_stat(&sceptre, "45% increased spirit"));

    // Fixed-literal mismatch (`per 15` vs catalog's `per 10`) must not falsely match.
    let per_15 = crate::item_parser::ParsedMod {
        kind: ModKind::Explicit,
        text: "1% increased Damage per 15 Intelligence".to_owned(),
        values: vec![1.0, 15.0],
        tier: None,
    };
    assert!(idx.match_mod(&per_15, false).is_none());
}

#[test]
#[allow(clippy::too_many_lines)]
fn guards_beasts_clusters_inverted_pseudos_implicits_and_runes() {
    // Rare Captured Beast locks base_type and emits query.type = species name.
    let rare_beast = parse_item_text(
        "Item Class: Captured Beasts\nRarity: Rare\nBloodmaw\nCraicic Chimeral\n--------\nItem Level: 83",
    )
    .unwrap();
    let beast_f = build_smart_filters(
        &rare_beast,
        &StatIndex::default(),
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert!(beast_f.match_base_type);
    let beast_payload = build_trade_search_payload(&rare_beast, &beast_f, Game::Poe1);
    assert_eq!(beast_payload["query"]["type"], "Craicic Chimeral");
    assert!(is_identity_base_for_relax(&rare_beast));

    // PoE 1 Cluster Jewel gets category "jewel.cluster", not "jewel.base".
    let cluster = parse_item_text(
        "Item Class: Jewels\nRarity: Rare\nLoath Shine\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 8 Passive Skills (enchant)",
    )
    .unwrap();
    let cluster_f = build_smart_filters(
        &cluster,
        &StatIndex::default(),
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert_eq!(cluster_f.category.as_deref(), Some("jewel.cluster"));

    // Polarity-inverted mods poison multi-source auto-pseudos and preserve cross-zero ranges.
    let mut cat = sample_catalog();
    cat.stats[0].entries.extend([
        TradeStatEntry {
            id: "explicit.stat_cast".to_owned(),
            text: "#% increased Cast Speed".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_rarity".to_owned(),
            text: "#% increased Rarity of Items found".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_bool_faster".to_owned(),
            text: "Skills fire faster".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
    ]);
    let idx = StatIndex::from_catalog(&cat);
    let stacked_inv = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nWarp Band\nGold Ring\n--------\nItem Level: 84\n--------\n15% increased Cast Speed\n10% reduced Cast Speed",
    )
    .unwrap();
    let inv_f = build_smart_filters(&stacked_inv, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        !inv_f
            .mods
            .iter()
            .any(|m| m.is_pseudo && m.label.contains("Cast Speed"))
    );

    let ventors = parse_item_text(
        "Item Class: Rings\nRarity: Unique\nVentor's Gamble\nGold Ring\n--------\nItem Level: 84\n--------\n{ Explicit Modifier }\n18(-40-40)% reduced Rarity of Items found",
    )
    .unwrap();
    let ventors_f = build_smart_filters(&ventors, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    let rarity_mod = ventors_f
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_rarity"))
        .unwrap();
    assert_eq!(rarity_mod.roll_range, Some((-40.0, 40.0)));

    // Boolean mod without '#' must not match opposite boolean stat via polarity inversion.
    let bool_mod = crate::item_parser::ParsedMod {
        kind: ModKind::Explicit,
        text: "Skills fire slower".to_owned(),
        values: Vec::new(),
        tier: None,
    };
    assert!(idx.match_mod(&bool_mod, false).is_none());

    // Leather Belt with Life implicit still offers BenchCraftLife.
    let leather_belt = parse_item_text(
        "Item Class: Belts\nRarity: Rare\nGrip Cord\nLeather Belt\n--------\nItem Level: 84\n--------\n+40 to maximum Life (implicit)\n--------\n+30% to Fire Resistance",
    )
    .unwrap();
    assert!(
        eligible_what_if_presets(&leather_belt, Game::Poe1).contains(&WhatIfPreset::BenchCraftLife)
    );

    // Non-Iron ES Recharge rune must not count as a satisfied Iron Rune socket.
    let armour_mixed_core = parse_item_text(
        "Item Class: Body Armours\nRarity: Rare\nSoul Vest\nExpert Hexer's Robe\n--------\nEnergy Shield: 400\n--------\nSockets: S S \n--------\nItem Level: 82\n--------\n20% increased Armour, Evasion and Energy Shield (rune)\n25% increased Energy Shield Recharge Rate (rune)\n--------\n150% increased Energy Shield",
    )
    .unwrap();
    let est = estimate_poe2_what_if_upgrade_cost(
        &armour_mixed_core,
        WhatIfPreset::Poe2ArtificerIronRunes,
        IronRuneTier::Perfect,
        &sample_poe2_upgrade_price_index(),
    )
    .expect("needs 1 more Perfect Iron Rune");
    assert_eq!(est.materials.len(), 1);
    assert_eq!(est.materials[0].count, 1);

    // Fractional value < 0.1 must not clamp upward above rolled value.
    let (lo, _) = compute_mod_filter_bounds(
        ModKind::Explicit,
        "0.05% leech",
        Some(0.05),
        None,
        true,
        false,
        0.85,
        false,
    );
    assert_eq!(lo, Some(0.05));

    // Negative roll on a non-unique with parsed bracket uses bracket ceiling; uniques keep tolerance.
    let (neg_lo, neg_hi) = compute_mod_filter_bounds(
        ModKind::Explicit,
        "-20% to fire resistance",
        Some(-20.0),
        Some((-25.0, -10.0)),
        true,
        false,
        0.85,
        false,
    );
    assert_eq!((neg_lo, neg_hi), (None, Some(-10.0)));

    let (uniq_neg_lo, uniq_neg_hi) = compute_mod_filter_bounds(
        ModKind::Explicit,
        "-20% to fire resistance",
        Some(-20.0),
        Some((-25.0, -10.0)),
        false,
        false,
        0.85,
        false,
    );
    assert_eq!((uniq_neg_lo, uniq_neg_hi), (None, Some(-17.0)));

    // Zero-bounded negative range and out-of-bracket reflected/sanctified rolls fall back to tolerance.
    let (zero_neg_lo, zero_neg_hi) = compute_mod_filter_bounds(
        ModKind::Explicit,
        "-15% to fire resistance",
        Some(-15.0),
        Some((-20.0, 0.0)),
        true,
        false,
        0.85,
        false,
    );
    assert_eq!((zero_neg_lo, zero_neg_hi), (None, Some(-12.0)));

    let (over_pos_lo, over_pos_hi) = compute_mod_filter_bounds(
        ModKind::Explicit,
        "45% of armour also applies to elemental damage",
        Some(45.0),
        Some((33.0, 38.0)),
        true,
        false,
        0.85,
        false,
    );
    assert_eq!((over_pos_lo, over_pos_hi), (Some(38.0), None));

    let (over_neg_lo, over_neg_hi) = compute_mod_filter_bounds(
        ModKind::Explicit,
        "-90% to fire resistance",
        Some(-90.0),
        Some((-48.0, -46.0)),
        true,
        false,
        0.85,
        false,
    );
    assert_eq!((over_neg_lo, over_neg_hi), (None, Some(-76.0)));
}

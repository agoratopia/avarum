//! Tests for stat catalog matching, Q20 normalization, smart filter defaults,
//! and tablet/relic priority selection.

use serde_json::json;

use crate::Game;
use crate::item_parser::{ItemFlag, ModKind, ParsedMod, parse_item_text};
use crate::price_check::{
    TradeCatalogResponse, TradeItemEntry, TradeStatEntry, TradeStatGroup, TradeStatOption,
};
use crate::trade_query::*;

use super::{duplicate_stat_test_catalog, sample_catalog, sample_poe2_tablet_stat_index};

#[test]
#[allow(clippy::too_many_lines)]
fn matches_local_fractured_and_option_stats_and_computes_pseudos() {
    let index = StatIndex::from_catalog(&sample_catalog());
    let raw = "\
Item Class: Helmets
Rarity: Rare
Sorrow Bite
Hubris Circlet
--------
Energy Shield: 356 (augmented)
--------
Item Level: 86
--------
{ Fractured Suffix Modifier \"of the Magma\" (Tier: 1) — Fire }
+44(42-45)% to Fire Resistance (fractured)
{ Prefix Modifier \"Blazing\" (Tier: 1) — Energy Shield }
+118(101-120) to maximum Energy Shield
{ Suffix Modifier \"of the Tempest\" (Tier: 2) — Lightning }
+38(36-41)% to Lightning Resistance
{ Master Crafted Prefix Modifier \"Upgraded\" — Life }
+62(55-70) to maximum Life (crafted)
--------
Fractured Item";

    let item = parse_item_text(raw).unwrap();
    let filters = build_smart_filters(&item, &index, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(filters.auto_search);
    assert_eq!(filters.category.as_deref(), Some("armour.helmet"));
    assert_eq!(filters.min_ilvl, Some(86));
    assert_eq!(filters.fractured, Some(true));

    // Pseudo Total Ele Res (44 + 38 = 82%) should be auto-enabled at >= 69%.
    let pseudo_res = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_elemental_resistance"))
        .expect("pseudo ele res");
    assert!(pseudo_res.enabled);
    assert_eq!(pseudo_res.min, Some(69.0));

    // Local ES matched local stat ID, stays unchecked by default because Q20 total ES (`min_es`) covers it.
    assert_eq!(filters.min_es, Some(362)); // 356 Q0 -> 427 Q20 * 0.85 = 362
    let es_mod = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_4052037485"))
        .expect("local ES stat");
    assert!(!es_mod.enabled);

    let payload = build_trade_search_payload(&item, &filters, Game::Poe1);
    assert_eq!(payload["query"]["status"]["option"], "securable");
    assert_eq!(
        payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "armour.helmet"
    );
    assert_eq!(
        payload["query"]["filters"]["misc_filters"]["filters"]["ilvl"]["min"],
        86
    );
    assert_eq!(
        payload["query"]["filters"]["armour_filters"]["filters"]["es"]["min"],
        362
    );

    // What-If Divine 90% raises enabled mod mins toward 90% of their tier range.
    let mut with_es_enabled = filters.clone();
    with_es_enabled
        .mods
        .iter_mut()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_4052037485"))
        .unwrap()
        .enabled = true;
    let divined = apply_what_if(&with_es_enabled, WhatIfPreset::DivineRoll90, Game::Poe1);
    let divined_es = divined
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_4052037485"))
        .unwrap();
    assert_eq!(divined_es.min, Some(118.0));

    // What-If bench life, ele res, 6-link, uncorrupted, and PoE 2 guard.
    let life_wi = apply_what_if(&filters, WhatIfPreset::BenchCraftLife, Game::Poe1);
    assert!(
        life_wi
            .mods
            .iter()
            .any(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_life") && m.enabled)
    );
    let res_wi = apply_what_if(&filters, WhatIfPreset::BenchCraftEleRes, Game::Poe1);
    let boosted_res = res_wi
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_elemental_resistance"))
        .unwrap();
    assert_eq!(boosted_res.min, Some(98.0));
    assert_eq!(
        apply_what_if(&filters, WhatIfPreset::SixLink, Game::Poe1).min_links,
        Some(6)
    );
    let mut corr_filters = filters.clone();
    corr_filters.corrupted = Some(true);
    assert_eq!(
        apply_what_if(&corr_filters, WhatIfPreset::Uncorrupted, Game::Poe1).corrupted,
        Some(false)
    );
    let mut any_corr_filters = filters.clone();
    any_corr_filters.corrupted = None;
    assert_eq!(
        apply_what_if(&any_corr_filters, WhatIfPreset::Uncorrupted, Game::Poe1).corrupted,
        Some(false)
    );
    // PoE 2 ignores PoE 1 pseudo bench crafts.
    assert_eq!(
        apply_what_if(&filters, WhatIfPreset::BenchCraftLife, Game::Poe2),
        filters
    );

    // Cluster jewel option stat matching.
    let cluster = parse_item_text(
        "Item Class: Jewels\nRarity: Rare\nMiracle\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdded Small Passive Skills grant: 12% increased Cold Damage (enchant)",
    )
    .unwrap();
    let matched = index
        .match_mod(&cluster.mods[0], false)
        .expect("option match");
    assert_eq!(matched.stat_id, "enchant.stat_3948993189");
    assert_eq!(matched.option_id, Some(7));
}

#[test]
fn resolves_poe2_magic_base_types_from_advanced_headers_and_catalog() {
    use crate::price_check::TradeItemEntry;

    let empty_idx = StatIndex::default();

    // PoE 2 Ctrl+Alt+C Magic item strips affixes at parse time and emits canonical
    // `query.type` even before any StatIndex catalog is loaded.
    let poe2_adv_shield = parse_item_text(
        "\
Item Class: Shields
Rarity: Magic
Crab's Rampart Tower Shield of the Narwhal
--------
Requires: Level 32
--------
Item Level: 35
--------
{ Prefix Modifier \"Crab's\" (Tier: 3) — Defences, Armour }
+45(40-50) to Armour
{ Suffix Modifier \"of the Narwhal\" (Tier: 2) — Defences }
+15(12-18)% increased Block chance",
    )
    .unwrap();
    assert_eq!(poe2_adv_shield.base_type, "Rampart Tower Shield");
    let mut adv_filters = build_smart_filters(&poe2_adv_shield, &empty_idx, Game::Poe2, 85);
    assert_eq!(
        canonical_trade_base_type(&poe2_adv_shield, &adv_filters),
        Some("Rampart Tower Shield")
    );
    adv_filters.match_base_type = true;
    let adv_payload = build_trade_search_payload(&poe2_adv_shield, &adv_filters, Game::Poe2);
    assert_eq!(adv_payload["query"]["type"], "Rampart Tower Shield");

    // StatIndex::resolve_magic_item_base_type resolves Ctrl+C PoE 2 Magic items
    // in place and ignores false matches inside trailing "of ..." suffixes.
    let poe2_catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: None,
        stats: Vec::new(),
        items: vec![
            TradeItemEntry {
                base_type: "Stocky Mitts".to_owned(),
                name: None,
                category: "Armour".to_owned(),
                unique: false,
                disc: None,
            },
            TradeItemEntry {
                base_type: "Wide Belt".to_owned(),
                name: None,
                category: "Accessories".to_owned(),
                unique: false,
                disc: None,
            },
            TradeItemEntry {
                base_type: "Tower Shield".to_owned(),
                name: None,
                category: "Armour".to_owned(),
                unique: false,
                disc: None,
            },
            TradeItemEntry {
                base_type: "Rampart Tower Shield".to_owned(),
                name: None,
                category: "Armour".to_owned(),
                unique: false,
                disc: None,
            },
        ],
        currencies: Vec::new(),
    };
    let poe2_idx = StatIndex::from_catalog(&poe2_catalog);
    let mut ctrl_c_shield = parse_item_text(
        "Item Class: Shields\nRarity: Magic\nCrab's Rampart Tower Shield of the Narwhal\n--------\nRequires: Level 32",
    )
    .unwrap();
    assert!(poe2_idx.resolve_magic_item_base_type(&mut ctrl_c_shield));
    assert_eq!(ctrl_c_shield.base_type, "Rampart Tower Shield");
    assert_eq!(
        poe2_idx.resolve_base_type("Hale Unknown Base of the Wide Belt"),
        None
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn matches_negative_option_suffix_multiline_local_accuracy_singular_and_cluster_bounds() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: None,
        stats: vec![
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_fire_res".to_owned(),
                        text: "+#% to Fire Resistance".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_max_fire_res".to_owned(),
                        text: "+#% to maximum Fire Resistance".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_acc_global".to_owned(),
                        text: "+# to Accuracy Rating".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_acc_local".to_owned(),
                        text: "+# to Accuracy Rating (Local)".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_forbidden".to_owned(),
                        text: "Allocates # if you have matching modifier on Forbidden Flesh"
                            .to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: vec![TradeStatOption {
                            id: 42,
                            text: "Unwavering Crusade".to_owned(),
                        }],
                    },
                    TradeStatEntry {
                        id: "explicit.stat_impossible".to_owned(),
                        text: "Passives in Radius of # can be Allocated\nwithout being connected to your tree"
                            .to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: vec![TradeStatOption {
                            id: 77,
                            text: "Imbalanced Guard".to_owned(),
                        }],
                    },
                    TradeStatEntry {
                        id: "explicit.stat_abyssal".to_owned(),
                        text: "Has # Abyssal Sockets".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_arrows".to_owned(),
                        text: "Bow Attacks fire # additional Arrows".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_int_stack".to_owned(),
                        text: "#% increased Damage per 15 Intelligence".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_regen_every".to_owned(),
                        text: "Every 4 seconds, Regenerate #% of Life over one second"
                            .to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_notable".to_owned(),
                        text: "1 Added Passive Skill is Blanketed Snow".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
            TradeStatGroup {
                label: "Crafted".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "crafted.stat_mana_cost".to_owned(),
                        text: "Non-Channelling Skills have -# to Total Mana Cost".to_owned(),
                        stat_type: "crafted".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "crafted.stat_trigger".to_owned(),
                        text: "Trigger a Socketed Spell when you Use a Skill, with a # second Cooldown\nSpells Triggered this way have #% more Cost"
                            .to_owned(),
                        stat_type: "crafted".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
            TradeStatGroup {
                label: "Enchant".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "enchant.stat_passives".to_owned(),
                        text: "Adds # Passive Skills".to_owned(),
                        stat_type: "enchant".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "enchant.stat_sockets".to_owned(),
                        text: "# Added Passive Skills are Jewel Sockets".to_owned(),
                        stat_type: "enchant".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let stat_idx = StatIndex::from_catalog(&catalog);

    // Negative roll on `+#` stat + `-#` template crafted stat + fixed-constant multi-number mods.
    let ring = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nMirror Band\nRuby Ring\n--------\nItem Level: 85\n--------\n-120% to Fire Resistance\n1% increased Damage per 15 Intelligence\nEvery 4 seconds, Regenerate 15(12-18)% of Life over one second\nNon-Channelling Skills have -7 to Total Mana Cost (crafted)",
    )
    .unwrap();
    let ring_filters = build_smart_filters(&ring, &stat_idx, Game::Poe1, 85);
    let neg_res = ring_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_fire_res"))
        .expect("negative fire res matched");
    assert_eq!(neg_res.min, None);
    assert_eq!(neg_res.max, Some(-102.0));

    let int_stack = ring_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_int_stack"))
        .expect("int stack matched");
    assert_eq!(int_stack.rolled_value, Some(1.0));

    let regen = ring_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_regen_every"))
        .expect("regen matched");
    assert_eq!(regen.rolled_value, Some(15.0));

    let mana_cost = ring_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("crafted.stat_mana_cost"))
        .expect("-# crafted stat matched");
    assert_eq!(mana_cost.rolled_value, Some(7.0));
    assert_eq!(mana_cost.min, Some(5.0));
    assert_eq!(mana_cost.max, None);

    // Weapon Accuracy prefers `(Local)`, and multi-line `Ctrl+Alt+C` crafted trigger merges
    // cleanly while preserving line 2's roll range and percentile.
    let weapon = parse_item_text(
        "Item Class: Wands\nRarity: Rare\nBane Wand\nImbued Wand\n--------\nPhysical Damage: 50-100\nAttacks per Second: 1.50\n--------\nItem Level: 84\n--------\n+190 to Accuracy Rating\n{ Master Crafted Suffix Modifier \"of Craft\" — Caster }\nTrigger a Socketed Spell when you Use a Skill, with a 8 second Cooldown\nSpells Triggered this way have 150(130-160)% more Cost (crafted)",
    )
    .unwrap();
    let weapon_filters = build_smart_filters(&weapon, &stat_idx, Game::Poe1, 85);
    assert!(
        weapon_filters
            .mods
            .iter()
            .any(|m| m.stat_id.as_deref() == Some("explicit.stat_acc_local"))
    );
    let trigger = weapon_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("crafted.stat_trigger"))
        .expect("multi-line crafted trigger matched");
    assert_eq!(trigger.kind, ModKind::Crafted);
    assert_eq!(trigger.roll_range, Some((130.0, 160.0)));
    assert!(trigger.roll_percentile.is_some());

    // Option stat with suffix (Forbidden Flesh) and multi-line option stat (Impossible Escape).
    let forbidden = parse_item_text(
        "Item Class: Jewels\nRarity: Unique\nForbidden Flesh\nCobalt Jewel\n--------\nItem Level: 85\n--------\nAllocates Unwavering Crusade if you have matching modifier on Forbidden Flesh",
    )
    .unwrap();
    let forb_filters = build_smart_filters(&forbidden, &stat_idx, Game::Poe1, 85);
    assert_eq!(forb_filters.mods[0].option_id, Some(42));

    let imp_escape = parse_item_text(
        "Item Class: Jewels\nRarity: Unique\nImpossible Escape\nViridian Jewel\n--------\nItem Level: 85\n--------\nPassives in Radius of Imbalanced Guard can be Allocated\nwithout being connected to your tree",
    )
    .unwrap();
    let imp_filters = build_smart_filters(&imp_escape, &stat_idx, Game::Poe1, 85);
    assert_eq!(imp_filters.mods.len(), 1);
    assert_eq!(imp_filters.mods[0].option_id, Some(77));

    // Singular/plural & "an additional" fallbacks.
    let bow = parse_item_text(
        "Item Class: Bows\nRarity: Rare\nWind\nSpine Bow\n--------\nPhysical Damage: 80-150\nAttacks per Second: 1.40\n--------\nItem Level: 86\n--------\nHas 1 Abyssal Socket\nBow Attacks fire an additional Arrow",
    )
    .unwrap();
    let bow_filters = build_smart_filters(&bow, &stat_idx, Game::Poe1, 85);
    assert!(
        bow_filters
            .mods
            .iter()
            .any(|m| m.stat_id.as_deref() == Some("explicit.stat_abyssal"))
    );
    assert!(
        bow_filters
            .mods
            .iter()
            .any(|m| m.stat_id.as_deref() == Some("explicit.stat_arrows"))
    );

    // Cluster Jewel enchants lock passive count (`min = 8, max = 8`) & socket count (`min = 2`),
    // and non-numeric notable omits `min`/`max`.
    let cluster = parse_item_text(
        "Item Class: Jewels\nRarity: Rare\nMiracle\nLarge Cluster Jewel\n--------\nItem Level: 84\n--------\nAdds 8 Passive Skills (enchant)\n2 Added Passive Skills are Jewel Sockets (enchant)\n--------\n1 Added Passive Skill is Blanketed Snow",
    )
    .unwrap();
    let cl_filters = build_smart_filters(&cluster, &stat_idx, Game::Poe1, 85);
    let passives = cl_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("enchant.stat_passives"))
        .unwrap();
    assert_eq!(passives.min, Some(8.0));
    assert_eq!(passives.max, Some(8.0));
    let divined_cl = apply_what_if(&cl_filters, WhatIfPreset::DivineRoll90, Game::Poe1);
    let divined_passives = divined_cl
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("enchant.stat_passives"))
        .unwrap();
    assert_eq!(divined_passives.min, Some(8.0));
    assert_eq!(divined_passives.max, Some(8.0));
    let sockets = cl_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("enchant.stat_sockets"))
        .unwrap();
    assert_eq!(sockets.min, Some(2.0));
    assert_eq!(sockets.max, None);
    let notable = cl_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_notable"))
        .unwrap();
    assert!(notable.enabled);
    assert_eq!(notable.min, None);
    assert_eq!(notable.max, None);

    // Pseudo totals subtract negative res, ignore during/presence, and don't suppress +max res.
    let shield = parse_item_text(
        "Item Class: Shields\nRarity: Rare\nAegis\nTitanium Spirit Shield\n--------\nEnergy Shield: 300\n--------\nItem Level: 86\n--------\n{ Prefix Modifier \"of the Phoenix\" (Tier: 1) }\n+3% to maximum Fire Resistance\n+45% to Fire Resistance\n+45% to Cold Resistance\n-20% to Lightning Resistance\n+30% to Fire Resistance during any Flask Effect\nAllies in your Presence have +30% to Fire Resistance",
    )
    .unwrap();
    let pseudos = compute_pseudo_mods(&shield, Game::Poe1);
    let ele = pseudos
        .iter()
        .find(|p| p.stat_id == "pseudo.pseudo_total_elemental_resistance")
        .unwrap();
    assert!((ele.value - 70.0).abs() < 1e-6);

    let shield_filters = build_smart_filters(&shield, &stat_idx, Game::Poe1, 85);
    let max_fire = shield_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_max_fire_res"))
        .unwrap();
    assert!(max_fire.enabled);
}

#[test]
fn normal_non_commodity_bases_enable_auto_search_while_commodities_do_not() {
    let normal_base = parse_item_text(
        "Item Class: Body Armours\nRarity: Normal\nIron Cuirass\n--------\nItem Level: 84\n",
    )
    .unwrap();
    let base_filters = build_smart_filters(&normal_base, &StatIndex::default(), Game::Poe2, 80);
    assert!(base_filters.auto_search);

    let currency = parse_item_text(
        "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n--------\nStack Size: 1/20\n",
    )
    .unwrap();
    let cur_filters = build_smart_filters(&currency, &StatIndex::default(), Game::Poe2, 80);
    assert!(!cur_filters.auto_search);
}

#[test]
fn normalizes_q20_defences_and_suppresses_local_es_and_ordinary_rare_ilvl() {
    // 255 ES uncorrupted Q0 helmet -> 306 ES at Q20 -> min_es = floor(306 * 0.85) = 260.
    let raw_q0 = "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Energy Shield: 255 (augmented)
--------
Item Level: 86
--------
{ Prefix Modifier \"Incandescent\" (Tier: 1) — Defences, Energy Shield }
+64(55-68) to maximum Energy Shield
{ Prefix Modifier \"Unfaltering\" (Tier: 2) — Defences, Energy Shield }
85(83-100)% increased Energy Shield
{ Suffix Modifier \"of the Phoenix\" (Tier: 1) — Elemental, Fire, Resistance }
+46(46-48)% to Fire Resistance
{ Suffix Modifier \"of the Tempest\" (Tier: 2) — Elemental, Lightning, Resistance }
+42(42-45)% to Lightning Resistance";
    let item = parse_item_text(raw_q0).unwrap();
    assert!(can_normalize_q20(&item));
    assert_eq!(normalize_q20_u32(255, 0, true), (306, true));
    assert_eq!(normalize_q20_u32(306, 20, true), (306, false));
    assert_eq!(normalize_q20_u32(330, 28, true), (330, false));
    assert_eq!(normalize_q20_u32(255, 0, false), (255, false));

    let mut cat = sample_catalog();
    cat.stats[0].entries.push(TradeStatEntry {
        id: "explicit.stat_4015621042".to_owned(),
        text: "#% increased Energy Shield (Local)".to_owned(),
        stat_type: "explicit".to_owned(),
        options: Vec::new(),
    });
    let idx = StatIndex::from_catalog(&cat);
    let filters = build_smart_filters(&item, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);

    // Q20 ES filter auto-enabled, local ES explicit mods suppressed, ordinary rare ilvl off.
    assert_eq!(filters.min_es, Some(260));
    assert_eq!(filters.min_ilvl, None);
    assert!(
        filters
            .mods
            .iter()
            .filter(|m| !m.is_pseudo && m.label.contains("Energy Shield"))
            .all(|m| !m.enabled),
        "local ES mods should stay unchecked when min_es covers them"
    );
    // Open prefix + open suffix pseudos appear (2P/2S on helmet -> 1 empty each, exact min 1).
    let empty_p = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_number_of_empty_prefix_mods"))
        .expect("empty prefix pseudo");
    assert!(!empty_p.enabled);
    assert_eq!(empty_p.min, Some(1.0));
    let empty_s = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_number_of_empty_suffix_mods"))
        .expect("empty suffix pseudo");
    assert!(!empty_s.enabled);
    assert_eq!(empty_s.min, Some(1.0));
    // Jewellery flat ES pseudo must NEVER appear on armour bases.
    assert!(
        !filters
            .mods
            .iter()
            .any(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_energy_shield"))
    );

    // Corrupted Q0 helmet must NOT normalize to Q20.
    let corrupted_raw = format!("{raw_q0}\n--------\nCorrupted");
    let corrupted = parse_item_text(&corrupted_raw).unwrap();
    assert!(!can_normalize_q20(&corrupted));
    let corr_filters =
        build_smart_filters(&corrupted, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(corr_filters.min_es, Some(216)); // floor(255 * 0.85)

    // Influenced or Normal ilvl 86 base DOES keep min_ilvl auto-enabled.
    let influenced_raw = format!("{raw_q0}\n--------\nShaper Item");
    let influenced = parse_item_text(&influenced_raw).unwrap();
    assert_eq!(
        build_smart_filters(&influenced, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT).min_ilvl,
        Some(86)
    );
    let normal_base = parse_item_text(
        "Item Class: Helmets\nRarity: Normal\nHubris Circlet\n--------\nItem Level: 86",
    )
    .unwrap();
    assert_eq!(
        build_smart_filters(&normal_base, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT).min_ilvl,
        Some(86)
    );
}

#[test]
fn normalizes_weapon_dps_q20_and_suppresses_only_local_weapon_mods() {
    let weapon = parse_item_text(
        "\
Item Class: One Hand Swords
Rarity: Rare
Doom Edge
Jewelled Foil
--------
Physical Damage: 120-200 (augmented)
Elemental Damage: 40-80 (augmented)
Attacks per Second: 1.80 (augmented)
--------
Item Level: 85
--------
{ Prefix Modifier \"Tyrannical\" (Tier: 1) }
160(155-169)% increased Physical Damage
{ Suffix Modifier \"of Celebration\" (Tier: 1) }
26(26-27)% increased Attack Speed
{ Suffix Modifier \"of the Exsanguinator\" (Tier: 1) }
+30% to Physical Damage over Time Multiplier
{ Suffix Modifier \"of Skill\" (Tier: 1) }
15% increased Attack Speed with Swords",
    )
    .unwrap();
    let norm = normalize_weapon_dps_q20(
        weapon.weapon.as_ref().expect("weapon stats"),
        weapon.quality.unwrap_or(0),
        can_normalize_q20(&weapon),
    );
    assert!(norm.q20_normalized);
    // Raw pDPS = 160 * 1.8 = 288; Q20 pDPS = 288 * 1.2 = 345.6; eDPS unchanged = 60 * 1.8 = 108.
    assert!((norm.phys_dps - 345.6).abs() < 0.01);
    assert!((norm.ele_dps - 108.0).abs() < 0.01);
    assert!((norm.total_dps - 453.6).abs() < 0.01);

    let specs = equipment_filter_specs(&weapon, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        specs
            .iter()
            .any(|s| s.kind == EquipmentStatKind::TotalDps && s.q20_normalized)
    );
    assert!(
        specs
            .iter()
            .any(|s| s.kind == EquipmentStatKind::PhysDps && s.q20_normalized)
    );
    assert!(
        specs
            .iter()
            .any(|s| s.kind == EquipmentStatKind::EleDps && !s.q20_normalized)
    );

    let mut cat = sample_catalog();
    for (id, text) in [
        (
            "explicit.stat_local_phys",
            "#% increased Physical Damage (Local)",
        ),
        (
            "explicit.stat_local_as",
            "#% increased Attack Speed (Local)",
        ),
        (
            "explicit.stat_phys_dot",
            "+#% to Physical Damage over Time Multiplier",
        ),
        (
            "explicit.stat_sword_as",
            "#% increased Attack Speed with Swords",
        ),
    ] {
        cat.stats[0].entries.push(TradeStatEntry {
            id: id.to_owned(),
            text: text.to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        });
    }
    let idx = StatIndex::from_catalog(&cat);
    let w_filters = build_smart_filters(&weapon, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(w_filters.min_pdps.is_some());
    assert!(w_filters.min_dps.is_none());
    let mod_enabled = |needle: &str| {
        w_filters
            .mods
            .iter()
            .find(|m| !m.is_pseudo && m.label.contains(needle))
            .expect(needle)
            .enabled
    };
    assert!(!mod_enabled("increased Physical Damage"));
    assert!(!mod_enabled("26% increased Attack Speed"));
    assert!(mod_enabled("Attack Speed with Swords"));
    assert!(mod_enabled("Physical Damage over Time Multiplier"));
}

#[test]
fn preserves_non_local_defence_mods_when_equipment_totals_are_active() {
    let mut cat = sample_catalog();
    cat.stats[0].entries.extend([
        TradeStatEntry {
            id: "explicit.stat_global_es_pct".to_owned(),
            text: "#% increased maximum Energy Shield".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_ward_rec".to_owned(),
            text: "#% increased Ward Recovery Rate".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_low_life_es".to_owned(),
            text: "#% increased Energy Shield on Low Life".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_toward".to_owned(),
            text: "#% increased Movement Speed toward Enemies".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
    ]);
    let idx = StatIndex::from_catalog(&cat);
    let armour = parse_item_text(
        "\
Item Class: Helmets
Rarity: Rare
Soul Crown
Runic Crown
--------
Quality: +20% (augmented)
Energy Shield: 320 (augmented)
Ward: 260 (augmented)
--------
Item Level: 86
--------
{ Prefix Modifier \"Elevated\" (Tier: 1) }
12(10-12)% increased maximum Energy Shield
{ Suffix Modifier \"of Restoration\" (Tier: 1) }
20(18-22)% increased Ward Recovery Rate
{ Suffix Modifier \"of Resolve\" (Tier: 1) }
18(15-20)% increased Energy Shield on Low Life
{ Suffix Modifier \"of Pursuit\" (Tier: 1) }
12(10-12)% increased Movement Speed toward Enemies",
    )
    .unwrap();
    let a_filters = build_smart_filters(&armour, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(a_filters.min_es.is_some());
    assert!(a_filters.min_ward.is_some());
    for needle in [
        "increased maximum Energy Shield",
        "Ward Recovery Rate",
        "on Low Life",
        "toward Enemies",
    ] {
        assert!(
            a_filters
                .mods
                .iter()
                .find(|m| !m.is_pseudo && m.label.contains(needle))
                .expect(needle)
                .enabled,
            "non-local mod `{needle}` must NOT be suppressed"
        );
    }
}

#[test]
fn emits_block_and_poe2_spirit_equipment_specs_and_clamps_block_to_100() {
    let poe2_chest = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Rare
Spirit Wrap
Expert Hexer's Robe
--------
Quality: +20% (augmented)
Energy Shield: 410 (augmented)
Spirit: 52 (augmented)
--------
Item Level: 82",
    )
    .unwrap();
    let chest_specs = equipment_filter_specs(&poe2_chest, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        chest_specs
            .iter()
            .any(|s| s.kind == EquipmentStatKind::Spirit && !s.q20_normalized)
    );
    let mut chest_filters = build_smart_filters(
        &poe2_chest,
        &StatIndex::default(),
        Game::Poe2,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert_eq!(chest_filters.min_spirit, Some(44)); // floor(52 * 0.85)

    // Block chance clamps to 100%.
    chest_filters.set_equipment_bounds(EquipmentStatKind::Block, Some(30.0), Some(140.0));
    assert_eq!(chest_filters.max_block, Some(100));

    let shield = parse_item_text(
        "\
Item Class: Shields
Rarity: Rare
Aegis Wall
Titanium Spirit Shield
--------
Chance to Block: 32% (augmented)
Energy Shield: 310 (augmented)
--------
Item Level: 85",
    )
    .unwrap();
    let shield_specs = equipment_filter_specs(&shield, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        shield_specs
            .iter()
            .any(|s| s.kind == EquipmentStatKind::Block && (s.effective_value - 32.0).abs() < 1e-6)
    );
}

#[test]
fn normal_items_default_normal_rarity_and_uncorrupted_guard() {
    let idx = StatIndex::from_catalog(&sample_catalog());

    // PoE 2 Normal (white) uncorrupted Heavy Belt: exact base, Normal rarity, Uncorrupted.
    let white_belt = parse_item_text(
        "\
Item Class: Belts
Rarity: Normal
Heavy Belt
--------
Item Level: 78
--------
+25 to Strength (implicit)",
    )
    .unwrap();
    let white_filters =
        build_smart_filters(&white_belt, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(white_filters.match_base_type);
    assert_eq!(white_filters.rarity, Some(TradeRarityFilter::Normal));
    assert_eq!(white_filters.corrupted, Some(false));
    assert_eq!(white_filters.min_ilvl, None);

    let white_payload = build_trade_search_payload(&white_belt, &white_filters, Game::Poe2);
    assert_eq!(white_payload["query"]["type"], "Heavy Belt");
    assert_eq!(
        white_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "normal"
    );
    assert_eq!(
        white_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );

    // User can broaden a white item's rarity to Non-Unique or toggle Base off cleanly.
    let mut broadened = white_filters.clone();
    broadened.rarity = Some(TradeRarityFilter::NonUnique);
    broadened.match_base_type = false;
    let broad_payload = build_trade_search_payload(&white_belt, &broadened, Game::Poe2);
    assert!(broad_payload["query"].get("type").is_none());
    assert_eq!(
        broad_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "accessory.belt"
    );
    assert_eq!(
        broad_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "nonunique"
    );

    // Corrupted Normal Heavy Belt must keep `corrupted = Some(true)` (never forced false).
    let corr_white_belt = parse_item_text(
        "\
Item Class: Belts
Rarity: Normal
Heavy Belt
--------
Item Level: 78
--------
+25 to Strength (implicit)
--------
Corrupted",
    )
    .unwrap();
    let corr_filters = build_smart_filters(
        &corr_white_belt,
        &idx,
        Game::Poe2,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert_eq!(corr_filters.rarity, Some(TradeRarityFilter::Normal));
    assert_eq!(corr_filters.corrupted, Some(true));
    let corr_payload = build_trade_search_payload(&corr_white_belt, &corr_filters, Game::Poe2);
    assert_eq!(
        corr_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "normal"
    );
    assert_eq!(
        corr_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "true"
    );

    // TradeRarityFilter option round-trip and legacy JSON fallback (`rarity: None` -> `"nonunique"`).
    for rf in TradeRarityFilter::ALL {
        assert_eq!(
            TradeRarityFilter::from_api_option(rf.api_option()),
            Some(rf)
        );
    }
    assert_eq!(TradeRarityFilter::from_api_option("unknown"), None);
    let mut legacy = white_filters;
    legacy.rarity = None;
    let legacy_payload = build_trade_search_payload(&white_belt, &legacy, Game::Poe2);
    assert_eq!(
        legacy_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "nonunique"
    );
}

#[test]
fn uncorrupted_items_default_corrupted_false_across_rarities() {
    let idx = StatIndex::from_catalog(&sample_catalog());

    // Uncorrupted PoE 2 Unique gloves must exclude corrupted listings.
    let unique_gloves = parse_item_text(
        "\
Item Class: Gloves
Rarity: Unique
Blueflame Bracers
Runemastered Goldcast Cuffs
--------
Armour: 212
Energy Shield: 61
--------
Item Level: 65
--------
100% of Fire Damage Converted to Cold Damage",
    )
    .unwrap();
    let unique_filters =
        build_smart_filters(&unique_gloves, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(unique_filters.corrupted, Some(false));
    let unique_payload = build_trade_search_payload(&unique_gloves, &unique_filters, Game::Poe2);
    assert_eq!(
        unique_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );

    // Corrupted Unique keeps `corrupted = Some(true)`.
    let corrupted_unique = parse_item_text(
        "\
Item Class: Gloves
Rarity: Unique
Blueflame Bracers
Runemastered Goldcast Cuffs
--------
Item Level: 65
--------
Corrupted",
    )
    .unwrap();
    let corr_unique_filters = build_smart_filters(
        &corrupted_unique,
        &idx,
        Game::Poe2,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert_eq!(corr_unique_filters.corrupted, Some(true));
    let corr_unique_payload =
        build_trade_search_payload(&corrupted_unique, &corr_unique_filters, Game::Poe2);
    assert_eq!(
        corr_unique_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "true"
    );

    // Uncorrupted Gem defaults to `corrupted = Some(false)`, corrupted Gem to `Some(true)`.
    let clean_gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20\nQuality: +20%",
    )
    .unwrap();
    let clean_gem_filters =
        build_smart_filters(&clean_gem, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(clean_gem_filters.corrupted, Some(false));
    let clean_gem_payload = build_trade_search_payload(&clean_gem, &clean_gem_filters, Game::Poe2);
    assert_eq!(
        clean_gem_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );

    let corr_gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 21\nQuality: +20%\n--------\nCorrupted",
    )
    .unwrap();
    let corr_gem_filters =
        build_smart_filters(&corr_gem, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(corr_gem_filters.corrupted, Some(true));

    // Stackable commodities (including Gem-rarity uncut gems) still leave `corrupted = None`.
    let currency = parse_item_text(
        "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20",
    )
    .unwrap();
    let currency_filters =
        build_smart_filters(&currency, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(currency_filters.corrupted, None);

    let uncut_gem = parse_item_text(
        "Item Class: Uncut Skill Gems\nRarity: Gem\nUncut Skill Gem\n--------\nLevel: 20",
    )
    .unwrap();
    let uncut_gem_filters =
        build_smart_filters(&uncut_gem, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(uncut_gem_filters.corrupted, None);
}

#[test]
fn poe2_tablets_match_and_auto_enable_exact_uses_remaining_and_skip_normal_divine() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: vec![
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "implicit.stat_2369421690".to_owned(),
                    text: "Adds Abysses to a Map \n# use remaining".to_owned(),
                    stat_type: "implicit".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Pseudo".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "pseudo.pseudo_number_of_uses_remaining".to_owned(),
                    text: "# uses remaining (Tablets)".to_owned(),
                    stat_type: "pseudo".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_standalone_abyss".to_owned(),
                        text: "Adds Abysses to a Map".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_944630113".to_owned(),
                        text: "Abysses in Map spawn #% increased Monsters".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&catalog);

    // Normal Abyss Tablet: merges two-line implicit, matches singular `# use remaining`,
    //    auto-enables with exact `min: 10`, defaults to Instant Buyout (`securable`), and
    //    never offers `Divine 90%` on a Normal item.
    let normal_tablet = parse_item_text(
        "\
Item Class: Tablet
Rarity: Normal
Abyss Tablet
--------
Item Level: 67
--------
{ Implicit Modifier }
Adds Abysses to a Map
10 uses remaining
--------
Can be used in a personal Map Device to add modifiers to a Map.
--------
Note: ~b/o 95 exalted",
    )
    .unwrap();
    let filters = build_smart_filters(&normal_tablet, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(filters.auto_search);
    assert_eq!(filters.status, TradeStatus::InstantBuyout);
    assert_eq!(filters.rarity, Some(TradeRarityFilter::Normal));
    assert_eq!(filters.corrupted, Some(false));
    assert_eq!(filters.mods.len(), 1);
    assert_eq!(
        filters.mods[0].stat_id.as_deref(),
        Some("implicit.stat_2369421690")
    );
    assert!(filters.mods[0].enabled);
    assert_eq!(filters.mods[0].min, Some(10.0));
    assert_eq!(filters.mods[0].max, None);
    assert!(!has_loosable_bounds(&filters));
    assert_eq!(
        eligible_what_if_presets(&normal_tablet, Game::Poe2),
        Vec::new()
    );

    let payload = build_trade_search_payload(&normal_tablet, &filters, Game::Poe2);
    assert_eq!(payload["query"]["status"]["option"], "securable");
    assert_eq!(payload["query"]["type"], "Abyss Tablet");
    assert_eq!(
        payload["query"]["stats"][0]["filters"][0]["id"],
        "implicit.stat_2369421690"
    );
    assert_eq!(
        payload["query"]["stats"][0]["filters"][0]["value"]["min"],
        10.0
    );
}

#[test]
fn unique_tablet_falls_back_to_pseudo_uses_remaining_and_gems_auto_search() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: vec![
            TradeStatGroup {
                label: "Pseudo".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "pseudo.pseudo_number_of_uses_remaining".to_owned(),
                    text: "# uses remaining (Tablets)".to_owned(),
                    stat_type: "pseudo".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_standalone_abyss".to_owned(),
                        text: "Adds Abysses to a Map".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_944630113".to_owned(),
                        text: "Abysses in Map spawn #% increased Monsters".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&catalog);

    let unique_tablet = parse_item_text(
        "\
Item Class: Tablet
Rarity: Unique
Unforeseen Consequences
Abyss Tablet
--------
Item Level: 80
--------
{ Implicit Modifier }
Map contains Unforeseen Abyssal Tears
8(5-10) uses remaining
--------
Abysses in Map spawn 30% increased Monsters",
    )
    .unwrap();
    let u_filters =
        build_smart_filters(&unique_tablet, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let uses_mod = u_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_number_of_uses_remaining"))
        .expect("standalone uses remaining should resolve via pseudo stat");
    assert!(uses_mod.enabled);
    assert_eq!(uses_mod.min, Some(8.0));
    let divined = apply_what_if(&u_filters, WhatIfPreset::DivineRoll90, Game::Poe2);
    let divined_uses = divined
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_number_of_uses_remaining"))
        .unwrap();
    assert_eq!(divined_uses.min, Some(8.0));

    // Skill Gems (non-commodity) enable `auto_search`, while Uncut Gems stay commodities.
    let skill_gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nLightning Arrow\n--------\nLevel: 20\nQuality: +20%\n",
    )
    .unwrap();
    let gem_filters = build_smart_filters(&skill_gem, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(gem_filters.auto_search);

    let uncut_gem = parse_item_text(
        "Item Class: Uncut Skill Gems\nRarity: Currency\nUncut Skill Gem\n--------\nLevel: 19\n",
    )
    .unwrap();
    let uncut_filters =
        build_smart_filters(&uncut_gem, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(!uncut_filters.auto_search);
}

#[test]
fn imbued_skill_gems_disable_live_auto_search() {
    let idx = StatIndex::default();

    let plain_gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20 (Max)\nQuality: +20%",
    )
    .unwrap();
    let plain_filters =
        build_smart_filters(&plain_gem, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(plain_filters.auto_search);

    let enchant_imbued = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20 (Max)\nQuality: +20%\n--------\nSupported by Level 1 Returning Projectiles (enchant)\n--------\nCorrupted",
    )
    .unwrap();
    let enchant_filters = build_smart_filters(
        &enchant_imbued,
        &idx,
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert!(!enchant_filters.auto_search);

    let property_imbued = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nArc\n--------\nLevel: 20 (Max)\nQuality: +20%\n--------\nImbued Support: Awakened Spell Echo Support (Level 1)\n--------\nCorrupted",
    )
    .unwrap();
    let property_filters = build_smart_filters(
        &property_imbued,
        &idx,
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert!(!property_filters.auto_search);
}

#[test]
fn poe2_precursor_tablet_smart_filters_prioritize_juicing_mods_and_skip_junk() {
    let idx = sample_poe2_tablet_stat_index();

    // Fixture Rare Breach Precursor Tablet (with Tier 1 junk mod).
    let tablet = parse_item_text(include_str!(
        "../../../../../fixtures/clipboard/poe2/precursor_tablet_breach.txt"
    ))
    .unwrap();
    let filters = build_smart_filters(&tablet, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(filters.match_base_type);
    assert_eq!(filters.mods.len(), 5);

    // Locked exact uses remaining implicit.
    assert_eq!(
        filters.mods[0].stat_id.as_deref(),
        Some("implicit.stat_breach_uses")
    );
    assert!(filters.mods[0].enabled);
    assert_eq!(filters.mods[0].min, Some(10.0));

    // High-value juicing explicit mods auto-enabled with parsed tier-floor minimums.
    assert!(filters.mods[1].enabled); // 7(5-8)% Quantity -> tier floor 5
    assert_eq!(filters.mods[1].min, Some(5.0));
    assert!(filters.mods[2].enabled); // 24(15-25)% Rare Monsters -> tier floor 15
    assert_eq!(filters.mods[2].min, Some(15.0));
    assert!(filters.mods[3].enabled); // 12(8-15)% additional Breach -> tier floor 8
    assert_eq!(filters.mods[3].min, Some(8.0));

    // Low-value / junk mod unchecked despite Tier 1 badge!
    assert!(!filters.mods[4].enabled);

    // Verify emitted PoE 2 trade search JSON payload: base type, non-unique rarity,
    // and locked uses-remaining + active juicing stat entries (junk excluded).
    let payload = build_trade_search_payload(&tablet, &filters, Game::Poe2);
    assert_eq!(payload["query"]["type"], "Breach Precursor Tablet");
    assert_eq!(
        payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "nonunique"
    );
    let stat_filters = payload["query"]["stats"][0]["filters"]
        .as_array()
        .expect("stats[0].filters array");
    assert_eq!(stat_filters.len(), 4);
    assert_eq!(stat_filters[0]["id"], "implicit.stat_breach_uses");
    assert_eq!(stat_filters[0]["value"]["min"], 10.0);
    assert!(
        !stat_filters
            .iter()
            .any(|f| f["id"] == "explicit.stat_breach_slower"),
        "junk tablet mod must not appear in trade payload"
    );

    // 0-result relaxation preserves locked uses remaining and drops encounter mod (rank 1)
    // before Quantity / Rare Monsters (rank 0).
    let relaxed = relax_filters_for_empty_search(&tablet, &filters)
        .expect("should relax 4 active tablet mods");
    assert!(relaxed.mods[0].enabled);
    assert_eq!(relaxed.mods[0].min, Some(10.0));
    assert!(relaxed.mods[1].enabled);
    assert!(relaxed.mods[2].enabled);
    assert!(
        !relaxed.mods[3].enabled,
        "encounter mod should be dropped before core Quantity/Rare Monsters multipliers"
    );

    // Non-advanced (Ctrl+C without tiers) Magic Precursor Tablet still auto-enables
    //    Pack Size & 1 additional Strongbox (clamped to min >= 1.0), leaving Gold unchecked.
    let simple_tablet = parse_item_text(
        "\
Item Class: Precursor Tablets
Rarity: Magic
Bountiful Breach Precursor Tablet of Gold
--------
Item Level: 79
--------
Adds Breaches to a Map (implicit)
8 uses remaining (implicit)
--------
8% increased Pack Size in your Maps
Your Maps contain 1 additional Strongbox
18% increased Gold found in your Maps",
    )
    .unwrap();
    let sf = build_smart_filters(&simple_tablet, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let pack = sf
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_pack_size"))
        .unwrap();
    let box_mod = sf
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_strongbox"))
        .unwrap();
    let gold = sf
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_gold"))
        .unwrap();
    assert!(pack.enabled);
    assert_eq!(pack.min, Some(6.0));
    assert!(box_mod.enabled);
    assert_eq!(box_mod.min, Some(1.0));
    assert!(!gold.enabled);
}

#[test]
fn poe2_sekhema_relic_smart_filters_prioritize_core_mods_and_lock_base() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                TradeStatEntry {
                    id: "explicit.stat_honour_res".to_owned(),
                    text: "+#% to Honour Resistance".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_max_honour".to_owned(),
                    text: "#% increased maximum Honour".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_merchant".to_owned(),
                    text: "The Merchant has # additional Choice".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_move_spd".to_owned(),
                    text: "#% increased Movement Speed".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_fountains".to_owned(),
                    text: "Fountains have #% chance to grant double Sacred Water".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&catalog);
    let relic = parse_item_text(
        "\
Item Class: Relics
Rarity: Rare
Honour Seal
Urn Relic
--------
+38% to Honour Resistance
30% increased maximum Honour
The Merchant has 1 additional Choice
8% increased Movement Speed
Fountains have 14% chance to grant double Sacred Water",
    )
    .unwrap();

    let filters = build_smart_filters(&relic, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(filters.match_base_type);
    assert!(filters.mods[0].enabled); // Honour Resistance (rank 0)
    assert!(filters.mods[1].enabled); // Max Honour (rank 0)
    assert!(filters.mods[2].enabled); // +1 Merchant Choice (rank 0, clamped >= 1)
    assert_eq!(filters.mods[2].min, Some(1.0));
    assert!(filters.mods[3].enabled); // Move Speed (rank 1)
    assert!(!filters.mods[4].enabled); // Fountains (rank 2 junk)

    // Relaxation drops Movement Speed (rank 1) before core Honour/Merchant mods (rank 0)
    // and preserves match_base_type.
    let relaxed =
        relax_filters_for_empty_search(&relic, &filters).expect("should relax 4 active relic mods");
    assert!(relaxed.match_base_type);
    assert!(relaxed.mods[0].enabled);
    assert!(relaxed.mods[1].enabled);
    assert!(relaxed.mods[2].enabled);
    assert!(!relaxed.mods[3].enabled);
}

#[test]
fn poe1_sanctum_relic_keeps_tier_smart_filters() {
    let poe1_catalog = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: Some(1_734_500_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![TradeStatEntry {
                id: "explicit.stat_resolve".to_owned(),
                text: "+#% to Maximum Resolve".to_owned(),
                stat_type: "explicit".to_owned(),
                options: Vec::new(),
            }],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let poe1_idx = StatIndex::from_catalog(&poe1_catalog);
    let poe1_relic = parse_item_text(
        "\
Item Class: Relics
Rarity: Magic
Urn Relic
--------
{ Prefix Modifier \"Resolute\" (Tier: 1) }
+25(20-30)% to Maximum Resolve",
    )
    .unwrap();
    let poe1_filters = build_smart_filters(
        &poe1_relic,
        &poe1_idx,
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert!(poe1_filters.mods[0].enabled);
}

#[test]
fn duplicate_template_stat_ids_emit_count_group_and_preserve_local_disambiguation() {
    let idx = StatIndex::from_catalog(&duplicate_stat_test_catalog());
    let focus = parse_item_text(
        "\
Item Class: Foci
Rarity: Rare
Dragon Anthem
Radiant Focus
--------
Energy Shield: 220 (augmented)
--------
Item Level: 66
--------
{ Prefix Modifier \"Shining\" (Tier: 2) }
37(35-38)% increased Energy Shield
{ Prefix Modifier \"Arcane\" (Tier: 2) }
19(18-21)% more Spell Damage
{ Suffix Modifier \"of Quickness\" (Tier: 2) }
16(15-17)% increased Cast Speed
{ Suffix Modifier \"of Ruin\" (Tier: 2) }
25(23-26)% increased Critical Spell Damage Bonus
",
    )
    .unwrap();

    let filters = build_smart_filters(&focus, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let spell = filters
        .mods
        .iter()
        .find(|m| m.label.contains("more Spell Damage"))
        .unwrap();
    assert_eq!(spell.stat_id.as_deref(), Some("explicit.stat_2886964002"));
    assert_eq!(
        spell.alt_stat_ids,
        vec![
            "explicit.stat_586295982".to_owned(),
            "explicit.stat_3217704906".to_owned(),
        ]
    );
    assert!(spell.enabled);
    assert_eq!(spell.min, Some(18.0));

    // Local vs global disambiguation stays exact and does not cross-mix.
    let es_mod = filters
        .mods
        .iter()
        .find(|m| m.label.contains("increased Energy Shield"))
        .unwrap();
    assert_eq!(es_mod.stat_id.as_deref(), Some("explicit.stat_es_local"));
    assert_eq!(es_mod.alt_stat_ids, Vec::<String>::new());

    // Single-ID mods stay in the `and` group; duplicate-ID mod emits a `count` (min 1) group.
    let payload = build_trade_search_payload(&focus, &filters, Game::Poe2);
    let stats = payload["query"]["stats"].as_array().unwrap();
    assert_eq!(stats.len(), 2);
    assert_eq!(stats[0]["type"], "and");
    let and_ids: Vec<&str> = stats[0]["filters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["id"].as_str())
        .collect();
    assert_eq!(
        and_ids,
        vec!["explicit.stat_2891184298", "explicit.stat_274716455"]
    );

    assert_eq!(stats[1]["type"], "count");
    assert_eq!(stats[1]["value"], json!({ "min": 1 }));
    assert_eq!(stats[1]["disabled"], false);
    assert_eq!(
        stats[1]["filters"],
        json!([
            { "id": "explicit.stat_2886964002", "value": { "min": 18.0 }, "disabled": false },
            { "id": "explicit.stat_586295982", "value": { "min": 18.0 }, "disabled": false },
            { "id": "explicit.stat_3217704906", "value": { "min": 18.0 }, "disabled": false },
        ])
    );

    // Loosening bounds updates the shared `min` across every ID in the `count` group.
    let loosened = loosen_filter_bounds(&filters, 0.10);
    let loosened_payload = build_trade_search_payload(&focus, &loosened, Game::Poe2);
    assert_eq!(
        loosened_payload["query"]["stats"][1]["filters"],
        json!([
            { "id": "explicit.stat_2886964002", "value": { "min": 16.0 }, "disabled": false },
            { "id": "explicit.stat_586295982", "value": { "min": 16.0 }, "disabled": false },
            { "id": "explicit.stat_3217704906", "value": { "min": 16.0 }, "disabled": false },
        ])
    );
}

#[test]
fn poe2_augment_rune_type_weighted_duplicates_and_alt_stat_serde() {
    let idx = StatIndex::from_catalog(&duplicate_stat_test_catalog());

    // PoE 2 `augment` stat type matches `ModKind::Rune`.
    let rune_mod = ParsedMod {
        kind: ModKind::Rune,
        text: "8% increased Cast Speed".to_owned(),
        values: vec![8.0],
        tier: None,
    };
    let rune_hit = idx.match_mod(&rune_mod, false).unwrap();
    assert_eq!(rune_hit.stat_id, "rune.stat_2891184298");
    assert_eq!(rune_hit.alt_stat_ids, Vec::<String>::new());

    // `resolve_weighted_terms` collects both duplicate explicit IDs and the augment rune ID.
    let weighted =
        idx.resolve_weighted_terms(&[("+# to all Attributes", 1.0)], &["explicit", "augment"]);
    let weighted_ids: Vec<&str> = weighted.iter().map(|t| t.stat_id.as_str()).collect();
    assert_eq!(
        weighted_ids,
        vec![
            "explicit.stat_all_attr_1",
            "explicit.stat_all_attr_2",
            "rune.stat_all_attr",
        ]
    );

    // Defensive fallback: a ModFilter whose `alt_stat_ids` only repeats `stat_id`
    // folds cleanly into the `and` group instead of emitting a 1-element `count` group.
    let dummy = parse_item_text(
        "Item Class: Foci\nRarity: Rare\nDragon Anthem\nRadiant Focus\n--------\nItem Level: 66\n",
    )
    .unwrap();
    let mut repeated = build_smart_filters(&dummy, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    repeated.mods = vec![ModFilter {
        id: 0,
        stat_id: Some("explicit.stat_2891184298".to_owned()),
        alt_stat_ids: vec!["explicit.stat_2891184298".to_owned()],
        option_id: None,
        label: "16% increased Cast Speed".to_owned(),
        kind: ModKind::Explicit,
        tier_badge: "S4".to_owned(),
        roll_percentile: None,
        roll_range: None,
        rolled_value: Some(16.0),
        enabled: true,
        min: Some(13.0),
        max: None,
        is_pseudo: false,
        weighted_terms: Vec::new(),
    }];
    let rep_payload = build_trade_search_payload(&dummy, &repeated, Game::Poe2);
    let rep_stats = rep_payload["query"]["stats"].as_array().unwrap();
    assert_eq!(rep_stats.len(), 1);
    assert_eq!(rep_stats[0]["type"], "and");
    assert_eq!(rep_stats[0]["filters"][0]["id"], "explicit.stat_2891184298");

    // Backwards-compatible serde: missing `alt_stat_ids` deserializes as empty, and
    // empty `alt_stat_ids` is omitted on serialization.
    let mut legacy_json = serde_json::to_value(&repeated.mods[0]).unwrap();
    legacy_json.as_object_mut().unwrap().remove("alt_stat_ids");
    let decoded: ModFilter = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(decoded.alt_stat_ids, Vec::<String>::new());
    let reencoded = serde_json::to_value(&decoded).unwrap();
    assert!(reencoded.get("alt_stat_ids").is_none());
}

#[test]
fn distinct_fixed_number_and_option_stats_never_merge_into_alt_or_weighted_ids() {
    let entry = |id: &str, text: &str| TradeStatEntry {
        id: id.to_owned(),
        text: text.to_owned(),
        stat_type: "explicit".to_owned(),
        options: Vec::new(),
    };
    let opt_entry = |id: &str, text: &str, oid: i64, otext: &str| TradeStatEntry {
        id: id.to_owned(),
        text: text.to_owned(),
        stat_type: "explicit".to_owned(),
        options: vec![crate::price_check::TradeStatOption {
            id: oid,
            text: otext.to_owned(),
        }],
    };
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                entry(
                    "explicit.stat_dmg_per_15_int",
                    "#% increased Damage per 15 Intelligence",
                ),
                entry(
                    "explicit.stat_dmg_per_10_int",
                    "#% increased Damage per 10 Intelligence",
                ),
                // Fixed-constant entry intentionally precedes variable duplicates.
                entry("explicit.stat_cast_fixed_10", "10% increased Cast Speed"),
                entry("explicit.stat_cast_var_1", "#% increased Cast Speed"),
                entry("explicit.stat_cast_var_2", "#% increased Cast Speed"),
                // Option-backed and fixed-constant entries precede numeric duplicates.
                opt_entry(
                    "explicit.stat_life_opt",
                    "+# to maximum Life",
                    1,
                    "Option A",
                ),
                entry("explicit.stat_life_fixed_10", "+10 to maximum Life"),
                entry("explicit.stat_life_var_1", "+# to maximum Life"),
                entry("explicit.stat_life_var_2", "+# to maximum Life"),
                // Option-only numeric key must fall through to step 3 (`option_stats`).
                opt_entry("explicit.stat_tier_opt", "Grants Tier # Blessing", 3, "3"),
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&catalog);
    let match_explicit = |text: &str, values: Vec<f64>| {
        idx.match_mod(
            &ParsedMod {
                kind: ModKind::Explicit,
                text: text.to_owned(),
                values,
                tier: None,
            },
            false,
        )
        .unwrap()
    };

    // Distinct fixed-divisor templates resolve to the matching divisor and never merge.
    let int15_hit = match_explicit("1% increased Damage per 15 Intelligence", vec![1.0, 15.0]);
    assert_eq!(int15_hit.stat_id, "explicit.stat_dmg_per_15_int");
    assert_eq!(int15_hit.alt_stat_ids, Vec::<String>::new());

    let int10_hit = match_explicit("1% increased Damage per 10 Intelligence", vec![1.0, 10.0]);
    assert_eq!(int10_hit.stat_id, "explicit.stat_dmg_per_10_int");
    assert_eq!(int10_hit.alt_stat_ids, Vec::<String>::new());

    // Variable `#` duplicates win over an earlier fixed-constant `10%` entry for `16%`.
    let cast_hit = match_explicit("16% increased Cast Speed", vec![16.0]);
    assert_eq!(cast_hit.stat_id, "explicit.stat_cast_var_1");
    assert_eq!(
        cast_hit.alt_stat_ids,
        vec!["explicit.stat_cast_var_2".to_owned()]
    );

    // Option-backed and fixed `+10` entries never shadow or merge with numeric `+#` duplicates.
    let life_hit = match_explicit("+90 to maximum Life", vec![90.0]);
    assert_eq!(life_hit.stat_id, "explicit.stat_life_var_1");
    assert_eq!(
        life_hit.alt_stat_ids,
        vec!["explicit.stat_life_var_2".to_owned()]
    );

    let weighted = idx.resolve_weighted_terms(&[("+# to maximum Life", 1.0)], &["explicit"]);
    let weighted_ids: Vec<&str> = weighted.iter().map(|t| t.stat_id.as_str()).collect();
    assert_eq!(
        weighted_ids,
        vec!["explicit.stat_life_var_1", "explicit.stat_life_var_2"]
    );

    // Option-only numeric key falls through to `option_stats` and preserves `option_id`.
    let opt_hit = match_explicit("Grants Tier 3 Blessing", vec![3.0]);
    assert_eq!(opt_hit.stat_id, "explicit.stat_tier_opt");
    assert_eq!(opt_hit.option_id, Some(3));
    assert_eq!(opt_hit.alt_stat_ids, Vec::<String>::new());
}

#[test]
fn should_prefer_local_stat_matches_poe2_block_chance_and_poe1_weapon_local_stats() {
    fn find_stat<'a>(filters: &'a ActiveFilters, needle: &str) -> Option<&'a str> {
        filters
            .mods
            .iter()
            .find(|m| m.label.contains(needle))
            .and_then(|m| m.stat_id.as_deref())
    }
    let mk_entry = |id: &str, text: &str| TradeStatEntry {
        id: id.to_owned(),
        text: text.to_owned(),
        stat_type: "explicit".to_owned(),
        options: Vec::new(),
    };
    let stat_idx = StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: None,
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                mk_entry("explicit.stat_4147897060", "#% increased Block chance"),
                mk_entry(
                    "explicit.stat_2481353198",
                    "#% increased Block chance (Local)",
                ),
                mk_entry(
                    "explicit.stat_3593843976",
                    "#% of Physical Attack Damage Leeched as Life",
                ),
                mk_entry(
                    "explicit.stat_55876295",
                    "#% of Physical Attack Damage Leeched as Life (Local)",
                ),
                mk_entry(
                    "explicit.stat_3237948413",
                    "#% of Physical Attack Damage Leeched as Mana",
                ),
                mk_entry(
                    "explicit.stat_669069897",
                    "#% of Physical Attack Damage Leeched as Mana (Local)",
                ),
                mk_entry("explicit.stat_795138349", "#% chance to Poison on Hit"),
                mk_entry(
                    "explicit.stat_3885634897",
                    "#% chance to Poison on Hit (Local)",
                ),
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    });

    let shield = parse_item_text(
        "Item Class: Bucklers\nRarity: Rare\nGale Ward\nOrnate Buckler\n--------\nBlock chance: 28%\nEvasion Rating: 240\n--------\nItem Level: 80\n--------\n34% increased Block chance\n",
    )
    .unwrap();
    let shield_f = build_smart_filters(&shield, &stat_idx, Game::Poe2, 85);
    assert_eq!(
        find_stat(&shield_f, "Block chance"),
        Some("explicit.stat_2481353198")
    );

    let weapon = parse_item_text(
        "Item Class: Claws\nRarity: Rare\nViper Fang\nImperial Claw\n--------\nPhysical Damage: 80-160\nCritical Strike Chance: 6.50%\nAttacks per Second: 1.60\n--------\nItem Level: 83\n--------\n0.4% of Physical Attack Damage Leeched as Life\n0.3% of Physical Attack Damage Leeched as Mana\n25% chance to Poison on Hit\n",
    )
    .unwrap();
    let weapon_f = build_smart_filters(&weapon, &stat_idx, Game::Poe1, 85);
    assert_eq!(
        find_stat(&weapon_f, "Leeched as Life"),
        Some("explicit.stat_55876295")
    );
    assert_eq!(
        find_stat(&weapon_f, "Leeched as Mana"),
        Some("explicit.stat_669069897")
    );
    assert_eq!(
        find_stat(&weapon_f, "Poison on Hit"),
        Some("explicit.stat_3885634897")
    );

    // Non-weapon / non-defence items (e.g. rings) must still choose the global stat IDs.
    let ring = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nBramble Band\nAmethyst Ring\n--------\nItem Level: 82\n--------\n10% increased Block chance\n0.4% of Physical Attack Damage Leeched as Life\n0.3% of Physical Attack Damage Leeched as Mana\n15% chance to Poison on Hit\n",
    )
    .unwrap();
    let ring_f = build_smart_filters(&ring, &stat_idx, Game::Poe1, 85);
    assert_eq!(
        find_stat(&ring_f, "Block chance"),
        Some("explicit.stat_4147897060")
    );
    assert_eq!(
        find_stat(&ring_f, "Leeched as Life"),
        Some("explicit.stat_3593843976")
    );
    assert_eq!(
        find_stat(&ring_f, "Leeched as Mana"),
        Some("explicit.stat_3237948413")
    );
    assert_eq!(
        find_stat(&ring_f, "Poison on Hit"),
        Some("explicit.stat_795138349")
    );
}

#[test]
fn option_stat_matching_prefers_enchant_over_implicit_for_anointed_amulets() {
    let cat = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: None,
        stats: vec![
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "implicit.stat_2954116742".to_owned(),
                    text: "Allocates #".to_owned(),
                    stat_type: "implicit".to_owned(),
                    options: vec![TradeStatOption {
                        id: 12345,
                        text: "Charisma".to_owned(),
                    }],
                }],
            },
            TradeStatGroup {
                label: "Enchant".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "enchant.stat_2954116742".to_owned(),
                    text: "Allocates #".to_owned(),
                    stat_type: "enchant".to_owned(),
                    options: vec![TradeStatOption {
                        id: 12345,
                        text: "Charisma".to_owned(),
                    }],
                }],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&cat);
    let amulet = parse_item_text(
        "Item Class: Amulets\nRarity: Rare\nSpirit Torc\nOnyx Amulet\n--------\nItem Level: 84\n--------\nAllocates Charisma (enchant)\n--------\n+15 to all Attributes (implicit)\n--------\n+70 to maximum Life",
    )
    .unwrap();
    let filters = build_smart_filters(&amulet, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    let anoint = filters
        .mods
        .iter()
        .find(|m| m.label.contains("Allocates Charisma"))
        .expect("anoint filter");
    assert_eq!(anoint.stat_id.as_deref(), Some("enchant.stat_2954116742"));
    assert_eq!(anoint.option_id, Some(12345));
    assert!(anoint.enabled);
}

#[test]
#[allow(clippy::too_many_lines)]
fn small_discrete_and_fractional_mods_preserve_precision_and_polarity_inverts() {
    let cat = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: None,
        stats: vec![TradeStatGroup {
            label: "Explicit".to_owned(),
            entries: vec![
                TradeStatEntry {
                    id: "explicit.stat_all_skill_gems".to_owned(),
                    text: "+# to Level of all Skill Gems".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_extra_arrows".to_owned(),
                    text: "Bow Attacks fire # additional Arrows".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_life_leech".to_owned(),
                    text: "#% of Physical Attack Damage Leeched as Life".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_cast_speed".to_owned(),
                    text: "#% increased Cast Speed".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
                TradeStatEntry {
                    id: "explicit.stat_flat_lightning".to_owned(),
                    text: "Adds # to # Lightning Damage".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                },
            ],
        }],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&cat);
    let item = parse_item_text(
        "\
Item Class: Amulets
Rarity: Rare
Mirror Neck
Agate Amulet
--------
Item Level: 86
--------
{ Prefix Modifier \"Exalted\" (Tier: 1) }
+2(2-2) to Level of all Skill Gems
{ Suffix Modifier \"of Many\" (Tier: 1) }
Bow Attacks fire 2(2-2) additional Arrows
{ Prefix Modifier \"Remora's\" (Tier: 1) }
0.8(0.6-0.8)% of Physical Attack Damage Leeched as Life
{ Suffix Modifier \"of Skill\" (Tier: 2) }
18(15-20)% reduced Cast Speed
{ Prefix Modifier \"Sparking\" (Tier: 1) }
Adds 1 to 72(68-78) Lightning Damage",
    )
    .unwrap();
    let filters = build_smart_filters(&item, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);

    let gem_lvl = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_all_skill_gems"))
        .unwrap();
    assert_eq!(gem_lvl.min, Some(2.0), "+2 skill gems must not floor to 1");

    let arrows = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_extra_arrows"))
        .unwrap();
    assert_eq!(arrows.min, Some(2.0));

    let leech = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_life_leech"))
        .unwrap();
    assert!(
        leech.min.is_some_and(|v| v > 0.5 && v <= 0.8),
        "fractional leech must not floor to 0.0: {:?}",
        leech.min
    );

    let cast_speed = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_cast_speed"))
        .expect("reduced Cast Speed must invert to increased Cast Speed");
    assert_eq!(cast_speed.rolled_value, Some(-18.0));
    assert!(cast_speed.min.is_none());
    assert!(cast_speed.max.is_some_and(|v| v < 0.0));

    let flat_light = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_flat_lightning"))
        .unwrap();
    assert_eq!(flat_light.rolled_value, Some(36.5));
    assert_eq!(flat_light.roll_range, Some((34.5, 39.5)));

    let mut for_divine = filters.clone();
    for_divine
        .mods
        .iter_mut()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_flat_lightning"))
        .unwrap()
        .enabled = true;
    let divined = apply_what_if(&for_divine, WhatIfPreset::DivineRoll90, Game::Poe1);
    let divined_light = divined
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_flat_lightning"))
        .unwrap();
    assert_eq!(divined_light.min, Some(39.0));
}

#[test]
fn poe2_exceptional_base_emits_canonical_type_and_socket_or_quality_filters() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: Vec::new(),
        items: vec![TradeItemEntry {
            base_type: "Holy Longsword".to_owned(),
            name: None,
            category: "Weapons".to_owned(),
            unique: false,
            disc: None,
        }],
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&catalog);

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
    let filters = build_smart_filters(&sword, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(filters.match_base_type);
    assert_eq!(filters.rarity, Some(TradeRarityFilter::Normal));
    assert_eq!(filters.min_sockets, Some(3));
    assert_eq!(filters.min_quality, None);
    let payload = build_trade_search_payload(&sword, &filters, Game::Poe2);
    assert_eq!(payload["query"]["type"], "Holy Longsword");
    assert_eq!(
        payload["query"]["filters"]["equipment_filters"]["filters"]["rune_sockets"]["min"],
        3
    );
    assert!(
        payload["query"]["filters"]["type_filters"]["filters"]
            .get("quality")
            .is_none()
    );

    // Normal 2-socket 2H sword stays unconstrained on rune_sockets.
    let normal_sword = parse_item_text(
        "Item Class: Two Hand Swords\nRarity: Normal\nHoly Longsword\n--------\nSockets: S S \n--------\nItem Level: 82",
    )
    .unwrap();
    let normal_filters =
        build_smart_filters(&normal_sword, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(normal_filters.min_sockets, None);
    assert_eq!(normal_filters.min_quality, None);

    // 1-socket slot (Gloves) with 2 rune sockets and 0-socket slot (Rings) with 1 rune socket.
    let gloves = parse_item_text(
        "Item Class: Gloves\nRarity: Normal\nExceptional Vaal Gloves\n--------\nSockets: S S \n--------\nItem Level: 82",
    )
    .unwrap();
    let gloves_filters = build_smart_filters(&gloves, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(gloves_filters.min_sockets, Some(2));
    assert_eq!(
        build_trade_search_payload(&gloves, &gloves_filters, Game::Poe2)["query"]["type"],
        "Vaal Gloves"
    );

    let ring = parse_item_text(
        "Item Class: Rings\nRarity: Normal\nExceptional Breach Ring\n--------\nSockets: S \n--------\nItem Level: 82",
    )
    .unwrap();
    let ring_filters = build_smart_filters(&ring, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(ring_filters.min_sockets, Some(1));
}

#[test]
fn poe2_exceptional_over_quality_and_plain_magic_catalog_resolution() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: Vec::new(),
        items: vec![TradeItemEntry {
            base_type: "Holy Longsword".to_owned(),
            name: None,
            category: "Weapons".to_owned(),
            unique: false,
            disc: None,
        }],
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&catalog);

    // Over-quality (> 20%) PoE 2 Exceptional gear sets type_filters.quality.min, while 20% does not.
    let over_q = parse_item_text(
        "Item Class: Two Hand Swords\nRarity: Normal\nExceptional Holy Longsword\n--------\nQuality: +24% (augmented)\n--------\nItem Level: 82",
    )
    .unwrap();
    let over_q_filters = build_smart_filters(&over_q, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(over_q_filters.min_quality, Some(24));
    assert_eq!(over_q_filters.min_sockets, None);
    let over_q_payload = build_trade_search_payload(&over_q, &over_q_filters, Game::Poe2);
    assert_eq!(over_q_payload["query"]["type"], "Holy Longsword");
    assert_eq!(
        over_q_payload["query"]["filters"]["type_filters"]["filters"]["quality"]["min"],
        24
    );

    let q20 = parse_item_text(
        "Item Class: Two Hand Swords\nRarity: Normal\nSuperior Holy Longsword\n--------\nQuality: +20% (augmented)\n--------\nItem Level: 82",
    )
    .unwrap();
    let q20_filters = build_smart_filters(&q20, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(q20_filters.min_quality, None);

    // PoE 1 >20% quality gear does not auto-enable PoE 2 Exceptional quality filtering.
    let poe1_q24 = parse_item_text(
        "Item Class: Body Armours\nRarity: Normal\nSuperior Vaal Regalia\n--------\nQuality: +24% (augmented)\n--------\nItem Level: 86",
    )
    .unwrap();
    let poe1_filters = build_smart_filters(&poe1_q24, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(poe1_filters.min_quality, None);

    // Plain Ctrl+C Magic Exceptional item resolves base type and sets Exceptional flag via catalog.
    let mut magic_plain = parse_item_text(
        "Item Class: Two Hand Swords\nRarity: Magic\nHeavy Exceptional Holy Longsword\n--------\nItem Level: 82\n--------\n45% increased Physical Damage",
    )
    .unwrap();
    assert!(idx.resolve_magic_item_base_type(&mut magic_plain));
    assert_eq!(magic_plain.base_type, "Holy Longsword");
    assert!(magic_plain.has_flag(ItemFlag::Exceptional));
}

#[test]
#[allow(clippy::too_many_lines)]
fn non_unique_mods_use_tier_floor_while_uniques_pseudos_and_plain_copies_keep_tolerance() {
    let cat = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Pseudo".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "pseudo.pseudo_total_life".to_owned(),
                    text: "+# total maximum Life".to_owned(),
                    stat_type: "pseudo".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_armour_pct".to_owned(),
                        text: "#% increased Armour (Local)".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_life".to_owned(),
                        text: "+# to maximum Life".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_str".to_owned(),
                        text: "+# to Strength".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_armour_ele".to_owned(),
                        text: "#% of Armour also applies to Elemental Damage".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_adds_phys".to_owned(),
                        text: "Adds # to # Physical Damage".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&cat);

    // Rare PoE 2 armour with parsed Ctrl+Alt+C tier roll brackets.
    let rare = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Rare
Iron Guard
Expert Iron Cuirass
--------
Armour: 480 (augmented)
--------
Item Level: 82
--------
{ Prefix Modifier \"Fortified\" (Tier: 1) }
41(38-42)% increased Armour
{ Prefix Modifier \"Vigorous\" (Tier: 2) }
+75(70-79) to maximum Life
{ Suffix Modifier \"of the Gorilla\" (Tier: 2) }
+29(28-30) to Strength
{ Suffix Modifier \"of the Bastion\" (Tier: 2) }
35(33-38)% of Armour also applies to Elemental Damage",
    )
    .unwrap();

    let filters = build_smart_filters(&rare, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);

    // Tier floors replace the flat 15% haircut on every parsed non-unique mod.
    let armour_mod = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_armour_pct"))
        .expect("armour mod");
    assert_eq!(armour_mod.min, Some(38.0));

    let str_mod = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_str"))
        .expect("strength mod");
    assert_eq!(str_mod.min, Some(28.0));

    let armour_ele = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_armour_ele"))
        .expect("armour applies to ele mod");
    assert_eq!(armour_ele.min, Some(33.0));
    assert!(armour_ele.enabled);

    // Pseudo Total Life keeps percentage tolerance: 75 + (29 * 2) = 133 -> floor(133 * 0.85) = 113.
    let total_life = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("pseudo.pseudo_total_life"))
        .expect("total life pseudo");
    assert!(total_life.enabled);
    assert_eq!(total_life.min, Some(113.0));

    // Dual-value `# to #` mod uses the midpoint of the tier floor bracket: (10 + 25) / 2 = 17.5.
    let ring_dmg = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Brimstone Band
Iron Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Flaring\" (Tier: 1) }
Adds 12(10-15) to 28(25-35) Physical Damage",
    )
    .unwrap();
    let ring_filters = build_smart_filters(&ring_dmg, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let phys_mod = ring_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_adds_phys"))
        .expect("adds phys mod");
    assert!(phys_mod.enabled);
    assert_eq!(phys_mod.min, Some(17.5));

    // Sanctified / corrupted roll below its printed bracket falls back to tolerance instead of
    // setting min above the rolled value.
    let sanctified = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Rare
Warped Shell
Expert Iron Cuirass
--------
Armour: 480 (augmented)
--------
Item Level: 82
--------
{ Suffix Modifier \"of the Bastion\" (Tier: 2) }
31(33-38)% of Armour also applies to Elemental Damage
--------
Sanctified",
    )
    .unwrap();
    let sanc_filters =
        build_smart_filters(&sanctified, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let sanc_mod = sanc_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_armour_ele"))
        .expect("sanctified mod");
    assert_eq!(sanc_mod.min, Some(26.0)); // floor(31 * 0.85)

    // Plain Ctrl+C copy without parsed tier ranges keeps percentage tolerance.
    let plain = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Rare
Iron Guard
Expert Iron Cuirass
--------
Armour: 480 (augmented)
--------
Item Level: 82
--------
35% of Armour also applies to Elemental Damage",
    )
    .unwrap();
    let plain_filters = build_smart_filters(&plain, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let plain_mod = plain_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_armour_ele"))
        .expect("plain mod");
    assert_eq!(plain_mod.min, Some(29.0)); // floor(35 * 0.85)

    // Unique items with parsed full roll ranges keep percentage tolerance (never drop to unique min).
    let unique = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Unique
Belly of the Beast
Full Wyrmscale
--------
Armour: 400 (augmented)
--------
Item Level: 75
--------
{ Unique Modifier }
+90(50-100) to maximum Life",
    )
    .unwrap();
    let uniq_filters = build_smart_filters(&unique, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    let uniq_life = uniq_filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("explicit.stat_life"))
        .expect("unique life mod");
    assert_eq!(uniq_life.min, Some(76.0)); // floor(90 * 0.85), NOT 50.0
}

#[test]
#[allow(clippy::too_many_lines)]
fn smart_filters_suppress_folded_strength_modest_local_defence_and_junk_tiers() {
    let cat = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Pseudo".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "pseudo.pseudo_total_life".to_owned(),
                    text: "+# total maximum Life".to_owned(),
                    stat_type: "pseudo".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_armour_pct".to_owned(),
                        text: "#% increased Armour (Local)".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_es_pct".to_owned(),
                        text: "#% increased Energy Shield (Local)".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_life".to_owned(),
                        text: "+# to maximum Life".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_str".to_owned(),
                        text: "+# to Strength".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_all_attr".to_owned(),
                        text: "+# to all Attributes".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_dex".to_owned(),
                        text: "+# to Dexterity".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_armour_ele".to_owned(),
                        text: "#% of Armour also applies to Elemental Damage".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_light".to_owned(),
                        text: "#% increased Light Radius".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_stun".to_owned(),
                        text: "#% increased Stun and Block Recovery".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_req".to_owned(),
                        text: "#% reduced Attribute Requirements".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_reflect".to_owned(),
                        text: "Reflects # Physical Damage to Melee Attackers".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_life_kill".to_owned(),
                        text: "Gain # Life per Enemy Killed".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_flask_dur".to_owned(),
                        text: "#% increased Flask Effect Duration".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
            TradeStatGroup {
                label: "Fractured".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "fractured.stat_armour_pct".to_owned(),
                    text: "#% increased Armour (Local)".to_owned(),
                    stat_type: "fractured".to_owned(),
                    options: Vec::new(),
                }],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    let idx = StatIndex::from_catalog(&cat);

    // Modest-armour Rare chest with Total Life + T1 Strength + T1 local % Armour +
    // T2 Armour-as-Elemental + T1 filler mods + T2 Standard Dexterity.
    let chest = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Rare
Viper Shell
Expert Iron Cuirass
--------
Armour: 480 (augmented)
--------
Item Level: 82
--------
{ Prefix Modifier \"Fortified\" (Tier: 1) }
41(38-42)% increased Armour
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+82(80-89) to maximum Life
{ Suffix Modifier \"of the Titan\" (Tier: 1) }
+31(31-33) to Strength
{ Suffix Modifier \"of the Bastion\" (Tier: 2) }
35(33-38)% of Armour also applies to Elemental Damage
{ Suffix Modifier \"of the Fox\" (Tier: 2) }
+28(27-30) to Dexterity
{ Suffix Modifier \"of Shining\" (Tier: 1) }
15(15-15)% increased Light Radius
{ Suffix Modifier \"of Recovery\" (Tier: 1) }
17(16-17)% increased Stun and Block Recovery
{ Suffix Modifier \"of Ease\" (Tier: 1) }
32(30-32)% reduced Attribute Requirements
{ Suffix Modifier \"of Thorns\" (Tier: 1) }
Reflects 10(8-10) Physical Damage to Melee Attackers
{ Suffix Modifier \"of Feast\" (Tier: 1) }
Gain 12(10-14) Life per Enemy Killed",
    )
    .unwrap();
    let f = build_smart_filters(&chest, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);

    // Modest base armour (< 1200) leaves min_armour off AND suppresses raw local % Armour.
    assert_eq!(f.min_armour, None);
    let enabled_ids: Vec<&str> = f
        .mods
        .iter()
        .filter(|m| m.enabled)
        .filter_map(|m| m.stat_id.as_deref())
        .collect();
    assert_eq!(
        enabled_ids,
        vec!["pseudo.pseudo_total_life", "explicit.stat_armour_ele"]
    );

    // T1 Standard Dexterity enables when not covered, whereas T2 Standard Dexterity stays off.
    let t1_dex_ring = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Wind Loop
Ruby Ring
--------
Item Level: 82
--------
{ Suffix Modifier \"of the Wind\" (Tier: 1) }
+32(31-33) to Dexterity
{ Suffix Modifier \"of the Titan\" (Tier: 1) }
+32(31-33) to Strength",
    )
    .unwrap();
    let ring_f = build_smart_filters(&t1_dex_ring, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    // No flat life -> Total Life is NOT auto-enabled in PoE 2, so T1 Strength and T1 Dexterity both enable.
    assert!(
        ring_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_dex"))
            .expect("t1 dex")
            .enabled
    );
    assert!(
        ring_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_str"))
            .expect("t1 str")
            .enabled
    );

    // Active Total Life suppresses pure Strength, but does not suppress All Attributes when Total Attrs is inactive.
    let all_attr_ring = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Prism Band
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+82(80-89) to maximum Life
{ Suffix Modifier \"of the Universe\" (Tier: 1) }
+16(15-16) to all Attributes",
    )
    .unwrap();
    let attr_f = build_smart_filters(&all_attr_ring, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        attr_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_all_attr"))
            .expect("all attributes")
            .enabled
    );

    // Fractured local defence on modest-armour Rare stays auto-enabled (crafting base).
    let frac_chest = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Rare
Frac Shell
Expert Iron Cuirass
--------
Armour: 480 (augmented)
--------
Item Level: 82
--------
{ Fractured Prefix Modifier \"Fortified\" (Tier: 1) }
41(38-42)% increased Armour (fractured)
--------
Fractured Item",
    )
    .unwrap();
    let frac_f = build_smart_filters(&frac_chest, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        frac_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("fractured.stat_armour_pct"))
            .expect("fractured local armour")
            .enabled
    );

    // Magic crafting base keeps T1 local defence auto-enabled.
    let magic_helm = parse_item_text(
        "\
Item Class: Helmets
Rarity: Magic
Shining Hubris Circlet
--------
Energy Shield: 160 (augmented)
--------
Item Level: 86
--------
{ Prefix Modifier \"Shining\" (Tier: 1) }
105(101-110)% increased Energy Shield",
    )
    .unwrap();
    let magic_f = build_smart_filters(&magic_helm, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        magic_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_es_pct"))
            .expect("magic local ES")
            .enabled
    );

    // Flask Effect Duration is High desirability on Belts, Low on Body Armours.
    let belt = parse_item_text(
        "\
Item Class: Belts
Rarity: Rare
Dusk Lash
Leather Belt
--------
Item Level: 84
--------
{ Suffix Modifier \"of the Brewer\" (Tier: 2) }
20(18-22)% increased Flask Effect Duration",
    )
    .unwrap();
    let belt_f = build_smart_filters(&belt, &idx, Game::Poe1, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(
        belt_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_flask_dur"))
            .expect("belt flask duration")
            .enabled
    );

    // Empty-search relaxation drops a Low-desirability T1 mod before High-desirability T2 mods.
    let mut relax_in = f.clone();
    for m in &mut relax_in.mods {
        if matches!(
            m.stat_id.as_deref(),
            Some("explicit.stat_light" | "explicit.stat_armour_ele" | "explicit.stat_dex")
        ) {
            m.enabled = true;
        }
    }
    let relaxed = relax_filters_for_empty_search(&chest, &relax_in).expect("should relax");
    assert!(
        !relaxed
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_light"))
            .expect("light radius")
            .enabled,
        "Low-desirability Light Radius should drop before High/Standard mods"
    );
    assert!(
        relaxed
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_armour_ele"))
            .expect("armour applies to ele")
            .enabled
    );

    // Non-local conditional/per-stat armour mods on Rare armour stay Standard (not Low),
    // so T1 auto-enables.
    let mut scoped_cat = cat.clone();
    scoped_cat.stats[1].entries.extend([
        TradeStatEntry {
            id: "explicit.stat_atk_per_armour".to_owned(),
            text: "#% increased Attack Damage per 450 Armour".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_armour_flask".to_owned(),
            text: "#% increased Armour during any Flask Effect".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_cluster_notable".to_owned(),
            text: "1 Added Passive Skill is Feed the Fury".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
        TradeStatEntry {
            id: "explicit.stat_cluster_small_life".to_owned(),
            text: "Added Small Passive Skills also grant: +# to Maximum Life".to_owned(),
            stat_type: "explicit".to_owned(),
            options: Vec::new(),
        },
    ]);
    let scoped_idx = StatIndex::from_catalog(&scoped_cat);
    let scoped_chest = parse_item_text(
        "\
Item Class: Body Armours
Rarity: Rare
Scaled Plate
Expert Iron Cuirass
--------
Armour: 480 (augmented)
--------
Item Level: 82
--------
{ Prefix Modifier \"Elevated\" (Tier: 1) }
10(8-10)% increased Attack Damage per 450 Armour
{ Suffix Modifier \"of the Alchemist\" (Tier: 1) }
30(25-35)% increased Armour during any Flask Effect",
    )
    .unwrap();
    let scoped_f = build_smart_filters(
        &scoped_chest,
        &scoped_idx,
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert!(
        scoped_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_atk_per_armour"))
            .expect("per-armour mod")
            .enabled
    );
    assert!(
        scoped_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_armour_flask"))
            .expect("flask armour mod")
            .enabled
    );

    // Cluster Jewel relaxation drops small-passive stat grants before notables.
    let cluster = parse_item_text(
        "\
Item Class: Jewels
Rarity: Rare
Bramble Shard
Large Cluster Jewel
--------
Item Level: 84
--------
Adds 8 Passive Skills (enchant)
--------
{ Prefix Modifier \"Notable\" (Tier: 1) }
1 Added Passive Skill is Feed the Fury
{ Suffix Modifier \"of the Hale\" (Tier: 2) }
Added Small Passive Skills also grant: +4(3-5) to Maximum Life",
    )
    .unwrap();
    let mut cluster_f = build_smart_filters(
        &cluster,
        &scoped_idx,
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    // Small-passive T2 life bonus must not auto-enable as High desirability.
    assert!(
        !cluster_f
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_cluster_small_life"))
            .expect("cluster small passive life")
            .enabled
    );
    // When both are enabled and numeric bounds cannot loosen (fixed notable + discrete small life),
    // relaxation drops the small-passive bonus instead of the notable.
    for m in &mut cluster_f.mods {
        if matches!(
            m.stat_id.as_deref(),
            Some("explicit.stat_cluster_notable" | "explicit.stat_cluster_small_life")
        ) {
            m.enabled = true;
            m.min = Some(3.0);
        }
    }
    let cluster_relaxed =
        relax_filters_for_empty_search(&cluster, &cluster_f).expect("cluster should relax");
    assert!(
        cluster_relaxed
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_cluster_notable"))
            .expect("cluster notable")
            .enabled,
        "Cluster Jewel notable must be kept ahead of small-passive stat grants"
    );
    assert!(
        !cluster_relaxed
            .mods
            .iter()
            .find(|m| m.stat_id.as_deref() == Some("explicit.stat_cluster_small_life"))
            .expect("cluster small passive life")
            .enabled
    );
}

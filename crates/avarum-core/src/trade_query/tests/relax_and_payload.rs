//! Tests for empty-search filter relaxation, bound loosening, currency retry
//! planning, trade search payloads, and crafting trade targets.

use serde_json::json;

use crate::item_parser::{ItemRarity, ModKind, parse_item_text};
use crate::price_check::{TradeCatalogResponse, TradeStatEntry, TradeStatGroup, TradeStatOption};
use crate::trade_query::*;
use crate::{Game, ItemKey};

use super::sample_catalog;

#[test]
#[allow(clippy::too_many_lines)]
fn handles_poe2_filters_maps_unidentified_transfigured_gems_and_base_categories() {
    use crate::price_check::TradeItemEntry;

    let catalog = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: None,
        stats: Vec::new(),
        items: vec![
            TradeItemEntry {
                base_type: "The Tempest".to_owned(),
                name: None,
                category: "Cards".to_owned(),
                unique: false,
                disc: None,
            },
            TradeItemEntry {
                base_type: "Ruby Ring".to_owned(),
                name: None,
                category: "Accessories".to_owned(),
                unique: false,
                disc: None,
            },
            TradeItemEntry {
                base_type: "Eye of Winter".to_owned(),
                name: Some("Eye of Winter of Transience".to_owned()),
                category: "Gems".to_owned(),
                unique: false,
                disc: Some("alt_y".to_owned()),
            },
        ],
        currencies: Vec::new(),
    };
    let stat_idx = StatIndex::from_catalog(&catalog);

    // Divination card "The Tempest" must NOT shadow "Ruby Ring" in Magic base resolution.
    assert_eq!(
        stat_idx.resolve_base_type("Ruby Ring of the Tempest"),
        Some("Ruby Ring")
    );

    // Transfigured gem emits `{ option, discriminator }`.
    let trans_gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nEye of Winter of Transience\n--------\nLevel: 20\nQuality: +20%\n--------\nCorrupted",
    )
    .unwrap();
    let trans_filters = build_smart_filters(&trans_gem, &stat_idx, Game::Poe1, 85);
    let trans_payload = build_trade_search_payload(&trans_gem, &trans_filters, Game::Poe1);
    assert_eq!(
        trans_payload["query"]["type"],
        json!({ "option": "Eye of Winter", "discriminator": "alt_y" })
    );

    // PoE 2 puts `ilvl` and `quality` under `type_filters`, omits `synthesised_item`.
    let poe2_rare = parse_item_text(
        "Item Class: Helmets\nRarity: Rare\nDoom Crown\nExpert Kamasan Tiara\n--------\nEnergy Shield: 310\n--------\nItem Level: 85\n--------\nSynthesised Item",
    )
    .unwrap();
    let poe2_filters = build_smart_filters(&poe2_rare, &stat_idx, Game::Poe2, 85);
    let poe2_payload = build_trade_search_payload(&poe2_rare, &poe2_filters, Game::Poe2);
    assert_eq!(
        poe2_payload["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
        85
    );
    assert!(
        poe2_payload["query"]["filters"]
            .get("misc_filters")
            .and_then(|m| m["filters"].get("ilvl"))
            .is_none()
    );
    assert!(
        poe2_payload["query"]["filters"]
            .get("misc_filters")
            .and_then(|m| m["filters"].get("synthesised_item"))
            .is_none()
    );

    let poe2_gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20\nQuality: +20%",
    )
    .unwrap();
    let poe2_gem_filters = build_smart_filters(&poe2_gem, &stat_idx, Game::Poe2, 85);
    let poe2_gem_payload = build_trade_search_payload(&poe2_gem, &poe2_gem_filters, Game::Poe2);
    assert_eq!(
        poe2_gem_payload["query"]["filters"]["type_filters"]["filters"]["quality"]["min"],
        20
    );
    assert!(
        poe2_gem_payload["query"]["filters"]["misc_filters"]["filters"]
            .get("quality")
            .is_none()
    );

    // Blighted Rare map emits `map_filters` (`map_tier`, `map_blighted`) and preserves base.
    let blighted = parse_item_text(
        "Item Class: Maps\nRarity: Rare\nDoom Reach\nBlighted Crimson Temple Map\n--------\nMap Tier: 16",
    )
    .unwrap();
    let blighted_filters = build_smart_filters(&blighted, &stat_idx, Game::Poe1, 85);
    let blighted_payload = build_trade_search_payload(&blighted, &blighted_filters, Game::Poe1);
    assert_eq!(blighted_payload["query"]["type"], "Crimson Temple Map");
    assert_eq!(
        blighted_payload["query"]["filters"]["map_filters"]["filters"]["map_tier"],
        json!({ "min": 16, "max": 16 })
    );
    assert_eq!(
        blighted_payload["query"]["filters"]["map_filters"]["filters"]["map_blighted"]["option"],
        "true"
    );

    // Cortex keeps `type = "Synthesised Map"` without `synthesised_item`,
    // while still filtering out corrupted listings when uncorrupted.
    let cortex = parse_item_text(
        "Item Class: Maps\nRarity: Unique\nCortex\nSynthesised Map\n--------\nMap Tier: 16",
    )
    .unwrap();
    let cortex_filters = build_smart_filters(&cortex, &stat_idx, Game::Poe1, 85);
    let cortex_payload = build_trade_search_payload(&cortex, &cortex_filters, Game::Poe1);
    assert_eq!(cortex_payload["query"]["name"], "Cortex");
    assert_eq!(cortex_payload["query"]["type"], "Synthesised Map");
    assert!(
        cortex_payload["query"]["filters"]["misc_filters"]["filters"]
            .get("synthesised_item")
            .is_none()
    );
    assert_eq!(
        cortex_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );

    // Unidentified Unique emits `misc_filters.filters.identified = { option: "false" }`.
    let unid_belt =
        parse_item_text("Item Class: Belts\nRarity: Unique\nHeavy Belt\n--------\nUnidentified")
            .unwrap();
    let unid_filters = build_smart_filters(&unid_belt, &stat_idx, Game::Poe1, 85);
    let unid_payload = build_trade_search_payload(&unid_belt, &unid_filters, Game::Poe1);
    assert!(unid_payload["query"].get("name").is_none());
    assert_eq!(unid_payload["query"]["type"], "Heavy Belt");
    assert_eq!(
        unid_payload["query"]["filters"]["misc_filters"]["filters"]["identified"]["option"],
        "false"
    );
}

#[test]
fn emits_extended_equipment_currency_instant_status_and_browser_query_urls() {
    let bow = parse_item_text(
        "Item Class: Bows\nRarity: Rare\nWind Splitter\nSpine Bow\n--------\nPhysical Damage: 200-350\nElemental Damage: 100-200\nAttacks per Second: 1.50\n--------\nArmour: 1200\nEvasion Rating: 900\n--------\nItem Level: 86\n",
    )
    .unwrap();
    let mut f = build_smart_filters(&bow, &StatIndex::default(), Game::Poe1, 80);
    f.status = TradeStatus::InstantBuyout;
    f.min_pdps = Some(350.0);
    f.min_edps = Some(180.0);
    f.min_armour = Some(1000);
    f.min_evasion = Some(750);
    f.price_currency = Some("divine".to_owned());

    let p1 = build_trade_search_payload(&bow, &f, Game::Poe1);
    assert_eq!(p1["query"]["status"]["option"], "securable");
    assert_eq!(
        p1["query"]["filters"]["weapon_filters"]["filters"]["pdps"]["min"],
        350.0
    );
    assert_eq!(
        p1["query"]["filters"]["weapon_filters"]["filters"]["edps"]["min"],
        180.0
    );
    assert_eq!(
        p1["query"]["filters"]["armour_filters"]["filters"]["ar"]["min"],
        1000
    );
    assert_eq!(
        p1["query"]["filters"]["armour_filters"]["filters"]["ev"]["min"],
        750
    );
    assert_eq!(
        p1["query"]["filters"]["trade_filters"]["filters"]["price"]["option"],
        "divine"
    );

    let p2 = build_trade_search_payload(&bow, &f, Game::Poe2);
    assert_eq!(p2["query"]["status"]["option"], "securable");
    assert_eq!(
        p2["query"]["filters"]["equipment_filters"]["filters"]["pdps"]["min"],
        350.0
    );
    assert_eq!(
        p2["query"]["filters"]["equipment_filters"]["filters"]["ar"]["min"],
        1000
    );
    assert_eq!(
        p2["query"]["filters"]["trade_filters"]["filters"]["price"]["option"],
        "divine"
    );

    let url1 = trade_query_browser_url(Game::Poe1, "Keepers", &p1);
    assert!(url1.starts_with("https://www.pathofexile.com/trade/search/Keepers?q="));
    let url2 = trade_query_browser_url(Game::Poe2, "Dawn of the Hunt", &p2);
    assert!(
        url2.starts_with(
            "https://www.pathofexile.com/trade2/search/poe2/Dawn%20of%20the%20Hunt?q="
        )
    );

    assert_eq!(TradeStatus::default(), TradeStatus::InstantBuyout);
    assert_eq!(TradeStatus::Available.api_option(), "available");
    assert_eq!(TradeStatus::InstantBuyout.api_option(), "securable");
    assert_eq!(TradeStatus::Online.api_option(), "online");
    assert_eq!(TradeStatus::Any.api_option(), "any");
    assert_eq!(TradeStatus::InstantBuyout.next(), TradeStatus::Available);
    assert_eq!(TradeStatus::Available.next(), TradeStatus::Online);
    assert_eq!(TradeStatus::Online.next(), TradeStatus::Any);
    assert_eq!(TradeStatus::Any.next(), TradeStatus::InstantBuyout);

    // Unique search (e.g. Headhunter) defaults to "securable" (Instant Buyout only).
    let headhunter = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nHeadhunter\nLeather Belt\n--------\nQuality (Life and Mana Modifiers): +20% (augmented)\n--------\nItem Level: 80\n--------\n+40 to maximum Life (implicit)\n--------\n+57 to maximum Life\n+54 to Strength\n+42 to Dexterity\n24% increased Damage with Hits against Rare monsters\nWhen you Kill a Rare monster, you gain its Modifiers for 60 seconds\n",
    )
    .unwrap();
    let hh_filters = build_smart_filters(&headhunter, &StatIndex::default(), Game::Poe1, 80);
    let hh_payload = build_trade_search_payload(&headhunter, &hh_filters, Game::Poe1);
    assert_eq!(hh_payload["query"]["status"]["option"], "securable");
    assert_eq!(hh_payload["query"]["name"], "Headhunter");
    assert_eq!(hh_payload["query"]["type"], "Leather Belt");
    assert_eq!(
        hh_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "unique"
    );
}

#[test]
fn craft_trade_payload_builds_unlinked_and_six_linked_uniques() {
    let unlinked = CraftTradeTarget::Unique {
        name: "Shavronne's Wrappings".to_owned(),
        base_type: Some("Occultist's Vestment".to_owned()),
        variant: None,
        min_links: None,
        max_links: Some(5),
        corrupted: Some(false),
        relic: false,
    };
    let payload =
        build_craft_trade_payload(&unlinked, Game::Poe1, TradeStatus::Online, None).unwrap();
    assert_eq!(payload["query"]["name"], "Shavronne's Wrappings");
    assert_eq!(payload["query"]["type"], "Occultist's Vestment");
    assert_eq!(
        payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "unique"
    );
    assert_eq!(
        payload["query"]["filters"]["socket_filters"]["filters"]["links"]["max"],
        5
    );
    assert!(payload["query"]["filters"]["socket_filters"]["filters"]["links"]["min"].is_null());
    assert_eq!(
        payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );
    assert_eq!(
        payload["query"]["filters"]["trade_filters"]["filters"]["price"]["option"],
        "chaos_divine"
    );

    let poe2_payload =
        build_craft_trade_payload(&unlinked, Game::Poe2, TradeStatus::InstantBuyout, None).unwrap();
    assert!(
        poe2_payload["query"]["filters"]["trade_filters"]["filters"]
            .get("price")
            .is_none()
    );

    let six_link_relic = CraftTradeTarget::Unique {
        name: "Shavronne's Wrappings".to_owned(),
        base_type: Some("Occultist's Vestment".to_owned()),
        variant: None,
        min_links: Some(6),
        max_links: None,
        corrupted: Some(false),
        relic: true,
    };
    let relic_payload =
        build_craft_trade_payload(&six_link_relic, Game::Poe1, TradeStatus::Available, None)
            .unwrap();
    assert_eq!(
        relic_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "uniquefoil"
    );
    assert_eq!(
        relic_payload["query"]["filters"]["socket_filters"]["filters"]["links"]["min"],
        6
    );
    assert_ne!(
        unlinked.cache_key(Game::Poe1, "Mirage", TradeStatus::Online),
        six_link_relic.cache_key(Game::Poe1, "Mirage", TradeStatus::Online)
    );
}

#[test]
fn craft_trade_payload_resolves_transfigured_gems_and_bounds_outcomes() {
    use crate::price_check::TradeItemEntry;

    let mut catalog = sample_catalog();
    catalog.items.push(TradeItemEntry {
        base_type: "Spark".to_owned(),
        name: Some("Spark of the Nova".to_owned()),
        category: "Gems".to_owned(),
        unique: false,
        disc: Some("alt_x".to_owned()),
    });
    let index = StatIndex::from_catalog(&catalog);

    let target = CraftTradeTarget::gem_exact("Spark of the Nova", 20, 20, true);
    let payload =
        build_craft_trade_payload(&target, Game::Poe1, TradeStatus::Online, Some(&index)).unwrap();
    assert_eq!(
        payload["query"]["type"],
        json!({ "option": "Spark", "discriminator": "alt_x" })
    );
    assert_eq!(
        payload["query"]["filters"]["misc_filters"]["filters"]["gem_level"],
        json!({ "min": 20, "max": 20 })
    );
    assert_eq!(
        payload["query"]["filters"]["misc_filters"]["filters"]["quality"],
        json!({ "min": 20, "max": 20 })
    );
    assert_eq!(
        payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "true"
    );

    let lvl1_input = CraftTradeTarget::gem_input("Spark", 1, 0, false);
    let lvl1_payload =
        build_craft_trade_payload(&lvl1_input, Game::Poe1, TradeStatus::Online, Some(&index))
            .unwrap();
    assert_eq!(lvl1_payload["query"]["type"], "Spark");
    assert_eq!(
        lvl1_payload["query"]["filters"]["misc_filters"]["filters"]["gem_level"],
        json!({ "min": 1 })
    );
    assert!(lvl1_payload["query"]["filters"]["misc_filters"]["filters"]["quality"].is_null());
}

#[test]
fn craft_trade_payload_builds_beasts_commodities_and_incursion_temples() {
    let beast = CraftTradeTarget::Beast {
        name: "Black Mórrigan".to_owned(),
    };
    let beast_payload =
        build_craft_trade_payload(&beast, Game::Poe1, TradeStatus::Online, None).unwrap();
    assert_eq!(beast_payload["query"]["type"], "Black Mórrigan");
    assert_eq!(
        beast_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "monster.beast"
    );

    let mut catalog = sample_catalog();
    catalog.stats.push(TradeStatGroup {
        label: "Pseudo".to_owned(),
        entries: vec![TradeStatEntry {
            id: "pseudo.pseudo_has_incursion_room_doryani".to_owned(),
            text: "Has Room: Doryani's Institute (Tier 3)".to_owned(),
            stat_type: "pseudo".to_owned(),
            options: Vec::new(),
        }],
    });
    let index = StatIndex::from_catalog(&catalog);

    let temple = CraftTradeTarget::IncursionTemple {
        room_name: "Doryani's Institute (Tier 3)".to_owned(),
    };
    assert!(matches!(
        build_craft_trade_payload(&temple, Game::Poe1, TradeStatus::Online, None),
        Err(CraftTradeQueryError::UnresolvedTempleRoom(_))
    ));
    let temple_payload =
        build_craft_trade_payload(&temple, Game::Poe1, TradeStatus::Online, Some(&index)).unwrap();
    assert_eq!(temple_payload["query"]["type"], "Chronicle of Atzoatl");
    assert_eq!(
        temple_payload["query"]["stats"][0]["filters"][0]["id"],
        "pseudo.pseudo_has_incursion_room_doryani"
    );
    assert_eq!(
        temple_payload["query"]["stats"][0]["filters"][0]["value"],
        json!({ "min": 1 })
    );
}

#[test]
fn craft_trade_target_from_item_key_filters_exchange_and_caps_only_six_link_inputs() {
    use std::sync::Arc;

    let currency = ItemKey::Metadata {
        path: Arc::from("Metadata/Items/Currency/CurrencyRerollRare"),
    };
    assert!(CraftTradeTarget::from_item_key(&currency, true, false).is_none());
    assert!(CraftTradeTarget::from_item_key(&ItemKey::Destroyed, false, false).is_none());

    let belt = ItemKey::Unique {
        name: Arc::from("Headhunter"),
        base: Some(Arc::from("Leather Belt")),
        variant: None,
        links: 0,
        corrupted: false,
    };
    assert_eq!(
        CraftTradeTarget::from_item_key(&belt, true, false),
        Some(CraftTradeTarget::Unique {
            name: "Headhunter".to_owned(),
            base_type: Some("Leather Belt".to_owned()),
            variant: None,
            min_links: None,
            max_links: None,
            corrupted: Some(false),
            relic: false,
        })
    );

    let unlinked_body = ItemKey::Unique {
        name: Arc::from("Shavronne's Wrappings"),
        base: Some(Arc::from("Occultist's Vestment")),
        variant: None,
        links: 0,
        corrupted: false,
    };
    assert_eq!(
        CraftTradeTarget::from_item_key(&unlinked_body, true, true),
        Some(CraftTradeTarget::Unique {
            name: "Shavronne's Wrappings".to_owned(),
            base_type: Some("Occultist's Vestment".to_owned()),
            variant: None,
            min_links: None,
            max_links: Some(5),
            corrupted: Some(false),
            relic: false,
        })
    );
}

#[test]
fn craft_trade_payload_handles_poe2_option_temples_gem_quality_bounds_and_variant_cache_keys() {
    // PoE 2 unique omits socket_filters and uniquefoil rarity.
    let poe2_unique = CraftTradeTarget::Unique {
        name: "Temporalis".to_owned(),
        base_type: Some("Silk Robe".to_owned()),
        variant: Some("Runemastered".to_owned()),
        min_links: Some(6),
        max_links: None,
        corrupted: Some(false),
        relic: true,
    };
    let poe2_payload =
        build_craft_trade_payload(&poe2_unique, Game::Poe2, TradeStatus::Available, None).unwrap();
    assert_eq!(
        poe2_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "unique"
    );
    assert!(poe2_payload["query"]["filters"]["socket_filters"].is_null());

    // Two variants that emit identical GGG queries share the same cache key.
    let poe2_unique_plain = CraftTradeTarget::Unique {
        name: "Temporalis".to_owned(),
        base_type: Some("Silk Robe".to_owned()),
        variant: None,
        min_links: Some(6),
        max_links: None,
        corrupted: Some(false),
        relic: true,
    };
    assert_eq!(
        poe2_unique.cache_key(Game::Poe2, "Dawn", TradeStatus::Available),
        poe2_unique_plain.cache_key(Game::Poe2, "Dawn", TradeStatus::Available)
    );

    // PoE 2 gem puts quality under type_filters; gem_exact caps 0% at 19 and leaves 23% uncapped.
    let q0 = CraftTradeTarget::gem_exact("Spark", 20, 0, true);
    let q0_poe2 = build_craft_trade_payload(&q0, Game::Poe2, TradeStatus::Available, None).unwrap();
    assert_eq!(
        q0_poe2["query"]["filters"]["type_filters"]["filters"]["quality"],
        json!({ "max": 19 })
    );
    let q23 = CraftTradeTarget::gem_exact("Spark", 20, 23, true);
    let q23_poe1 =
        build_craft_trade_payload(&q23, Game::Poe1, TradeStatus::Available, None).unwrap();
    assert_eq!(
        q23_poe1["query"]["filters"]["misc_filters"]["filters"]["quality"],
        json!({ "min": 23 })
    );

    // Option-based Incursion room stat resolves with `{ option: id }`.
    let mut catalog = sample_catalog();
    catalog.stats.push(TradeStatGroup {
        label: "Pseudo".to_owned(),
        entries: vec![TradeStatEntry {
            id: "pseudo.pseudo_temple_room".to_owned(),
            text: "Has Room: #".to_owned(),
            stat_type: "pseudo".to_owned(),
            options: vec![TradeStatOption {
                id: 42,
                text: "Doryani's Institute (Tier 3)".to_owned(),
            }],
        }],
    });
    let idx = StatIndex::from_catalog(&catalog);
    let temple = CraftTradeTarget::IncursionTemple {
        room_name: "Doryani's Institute (Tier 3)".to_owned(),
    };
    let temple_payload =
        build_craft_trade_payload(&temple, Game::Poe1, TradeStatus::Available, Some(&idx)).unwrap();
    assert_eq!(
        temple_payload["query"]["stats"][0]["filters"][0]["id"],
        "pseudo.pseudo_temple_room"
    );
    assert_eq!(
        temple_payload["query"]["stats"][0]["filters"][0]["value"],
        json!({ "option": 42 })
    );
}

#[test]
fn relax_filters_broadens_rares_drops_weakest_mod_and_preserves_identity_constraints() {
    let idx = StatIndex::from_catalog(&sample_catalog());

    // High-roll influenced Q20 PoE 1 rare helmet: preserves crafting-base min_ilvl
    //    and loosens numeric bounds by 15%.
    let helmet = parse_item_text(
        "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Quality: +20% (augmented)
Energy Shield: 312 (augmented)
--------
Item Level: 86
--------
{ Prefix Modifier \"Resplendent\" (Tier: 1) }
+98(90-99) to maximum Life
{ Prefix Modifier \"Incandescent\" (Tier: 1) }
+64(55-68) to maximum Energy Shield
{ Suffix Modifier \"of the Phoenix\" (Tier: 1) }
+46(46-48)% to Fire Resistance
{ Suffix Modifier \"of the Tempest\" (Tier: 2) }
+42(42-45)% to Lightning Resistance
{ Suffix Modifier \"of the Walrus\" (Tier: 2) }
+39(36-41)% to Cold Resistance (crafted)
--------
Shaper Item
",
    )
    .unwrap();
    let initial = build_smart_filters(&helmet, &idx, Game::Poe1, 85);
    assert_eq!(initial.min_ilvl, Some(86));
    assert_eq!(initial.min_es, Some(265));
    let relaxed =
        relax_filters_for_empty_search(&helmet, &initial).expect("rare helmet should relax");
    assert_eq!(relaxed.min_ilvl, Some(86));
    assert_eq!(relaxed.min_es, Some(225));
    assert!(
        relaxed.mods.iter().filter(|m| m.enabled).all(|m| {
            let orig = initial.mods.iter().find(|o| o.id == m.id).unwrap();
            m.min.unwrap_or(0.0) < orig.min.unwrap_or(f64::INFINITY)
        }),
        "all enabled numeric mins should loosen by 15%"
    );

    // Four+ active mods: drops the lowest-priority non-fractured T2 mod alongside loosening.
    let mk_mod =
        |id: usize, stat: &str, kind: ModKind, badge: &str, pct: f64, min: f64| ModFilter {
            id,
            stat_id: Some(stat.to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: stat.to_owned(),
            kind,
            tier_badge: badge.to_owned(),
            roll_percentile: Some(pct),
            roll_range: None,
            rolled_value: Some(min),
            enabled: true,
            min: Some(min),
            max: None,
            is_pseudo: false,
            weighted_terms: Vec::new(),
        };
    let mut four_mod = initial;
    four_mod.mods = vec![
        mk_mod(0, "fractured.stat_1", ModKind::Fractured, "F", 0.40, 85.0),
        mk_mod(1, "explicit.stat_2", ModKind::Explicit, "P1", 0.90, 136.0),
        mk_mod(2, "explicit.stat_3", ModKind::Explicit, "S1", 0.80, 20.0),
        mk_mod(3, "explicit.stat_4", ModKind::Explicit, "S2", 0.50, 25.0),
    ];
    let relaxed_four =
        relax_filters_for_empty_search(&helmet, &four_mod).expect("4-mod rare should relax");
    assert!(
        relaxed_four.mods[0].enabled,
        "fractured mod must remain enabled"
    );
    assert!(relaxed_four.mods[1].enabled, "P1 mod should remain enabled");
    assert!(relaxed_four.mods[2].enabled, "S1 mod should remain enabled");
    assert!(
        !relaxed_four.mods[3].enabled,
        "S2 mod should be dropped first"
    );
}

#[test]
fn relax_filters_preserves_cluster_identity_and_skips_non_rare_gear() {
    let idx = StatIndex::from_catalog(&sample_catalog());
    let helmet = parse_item_text(
        "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Energy Shield: 312 (augmented)
--------
Item Level: 86
--------
{ Prefix Modifier \"Resplendent\" (Tier: 1) }
+98(90-99) to maximum Life
",
    )
    .unwrap();
    let initial = build_smart_filters(&helmet, &idx, Game::Poe1, 85);

    // Cluster Jewel with locked 8-passive enchant and option-only notables:
    // preserves ilvl, base, and exact 8..=8 enchant while dropping 1 notable.
    let mut cluster = helmet.clone();
    cluster.base_type = "Large Cluster Jewel".to_owned();
    cluster.item_class = "Jewels".to_owned();
    cluster.cluster_passives = Some(8);
    let mut cluster_filters = initial.clone();
    cluster_filters.match_base_type = true;
    cluster_filters.min_ilvl = Some(84);
    cluster_filters.min_es = None;
    let mk_notable = |id: usize, stat: &str, opt: i64| ModFilter {
        id,
        stat_id: Some(stat.to_owned()),
        alt_stat_ids: Vec::new(),
        option_id: Some(opt),
        label: stat.to_owned(),
        kind: ModKind::Explicit,
        tier_badge: "E".to_owned(),
        roll_percentile: None,
        roll_range: None,
        rolled_value: None,
        enabled: true,
        min: None,
        max: None,
        is_pseudo: false,
        weighted_terms: Vec::new(),
    };
    cluster_filters.mods = vec![
        ModFilter {
            id: 0,
            stat_id: Some("enchant.stat_3086156145".to_owned()),
            alt_stat_ids: Vec::new(),
            option_id: None,
            label: "Adds 8 Passive Skills".to_owned(),
            kind: ModKind::Enchant,
            tier_badge: "EN".to_owned(),
            roll_percentile: None,
            roll_range: None,
            rolled_value: Some(8.0),
            enabled: true,
            min: Some(8.0),
            max: Some(8.0),
            is_pseudo: false,
            weighted_terms: Vec::new(),
        },
        mk_notable(1, "explicit.stat_notable_a", 101),
        mk_notable(2, "explicit.stat_notable_b", 102),
    ];
    assert!(
        !has_loosable_bounds(&cluster_filters),
        "locked exact enchant min==max must not count as loosable"
    );
    let relaxed_cluster = relax_filters_for_empty_search(&cluster, &cluster_filters)
        .expect("cluster jewel should relax by dropping one notable");
    assert!(relaxed_cluster.match_base_type);
    assert_eq!(relaxed_cluster.min_ilvl, Some(84));
    assert_eq!(relaxed_cluster.mods[0].min, Some(8.0));
    assert_eq!(relaxed_cluster.mods[0].max, Some(8.0));
    assert!(relaxed_cluster.mods[0].enabled);
    assert!(relaxed_cluster.mods[1].enabled);
    assert!(!relaxed_cluster.mods[2].enabled);

    // Normal crafting base, Unique, and Rare Map are ineligible for auto-relax.
    let mut normal_base = helmet.clone();
    normal_base.rarity = ItemRarity::Normal;
    assert!(relax_filters_for_empty_search(&normal_base, &initial).is_none());

    let mut unique_item = helmet.clone();
    unique_item.rarity = ItemRarity::Unique;
    assert!(relax_filters_for_empty_search(&unique_item, &initial).is_none());

    let rare_map = parse_item_text(
        "\
Item Class: Maps
Rarity: Rare
Dread Reach
Cemetery Map
--------
Map Tier: 16
Item Level: 83
",
    )
    .unwrap();
    let map_filters = build_smart_filters(&rare_map, &idx, Game::Poe1, 85);
    assert!(relax_filters_for_empty_search(&rare_map, &map_filters).is_none());
}

#[test]
fn relax_filters_ignores_option_and_unmapped_bounds_and_falls_back_to_clearing_base_type() {
    let mut catalog = sample_catalog();
    catalog.stats.push(TradeStatGroup {
        label: "Enchant".to_owned(),
        entries: vec![
            TradeStatEntry {
                id: "enchant.stat_3086156145".to_owned(),
                text: "Adds # Passive Skills".to_owned(),
                stat_type: "enchant".to_owned(),
                options: Vec::new(),
            },
            TradeStatEntry {
                id: "enchant.stat_3948993189".to_owned(),
                text: "Added Small Passive Skills grant: #".to_owned(),
                stat_type: "enchant".to_owned(),
                options: vec![TradeStatOption {
                    id: 7,
                    text: "12% increased Cold Damage".to_owned(),
                }],
            },
        ],
    });
    catalog.stats.push(TradeStatGroup {
        label: "Explicit".to_owned(),
        entries: vec![
            TradeStatEntry {
                id: "explicit.stat_notable_sadist".to_owned(),
                text: "1 Added Passive Skill is Sadist".to_owned(),
                stat_type: "explicit".to_owned(),
                options: Vec::new(),
            },
            TradeStatEntry {
                id: "explicit.stat_notable_heart".to_owned(),
                text: "1 Added Passive Skill is Prismatic Heart".to_owned(),
                stat_type: "explicit".to_owned(),
                options: Vec::new(),
            },
        ],
    });
    let idx = StatIndex::from_catalog(&catalog);

    // Cluster Jewel built via `build_smart_filters` with numeric text inside an option enchant:
    // option_id stats must never count as loosable bounds and auto-relax must change payload.
    let cluster = parse_item_text(
        "\
Item Class: Jewels
Rarity: Rare
Hypnotic Sliver
Large Cluster Jewel
--------
Item Level: 84
--------
Adds 8 Passive Skills (enchant)
Added Small Passive Skills grant: 12% increased Cold Damage (enchant)
--------
1 Added Passive Skill is Sadist
1 Added Passive Skill is Prismatic Heart
",
    )
    .unwrap();
    let initial = build_smart_filters(&cluster, &idx, Game::Poe1, 85);
    assert!(
        !has_loosable_bounds(&initial),
        "option enchant + locked passive count must not enable -10%"
    );
    let relaxed = relax_filters_for_empty_search(&cluster, &initial)
        .expect("cluster jewel should drop one notable");
    assert_ne!(
        build_trade_search_payload(&cluster, &relaxed, Game::Poe1),
        build_trade_search_payload(&cluster, &initial, Game::Poe1)
    );

    // Fallback branch: when no bounds or mods can relax, clear `match_base_type` on slot gear.
    let helmet = parse_item_text(
        "\
Item Class: Helmets
Rarity: Rare
Bramble Crown
Hubris Circlet
--------
Item Level: 70
--------
+1 to maximum Life
",
    )
    .unwrap();
    let mut base_only = build_smart_filters(&helmet, &idx, Game::Poe1, 85);
    base_only.match_base_type = true;
    base_only.min_ilvl = None;
    base_only.mods.clear();
    let relaxed_base = relax_filters_for_empty_search(&helmet, &base_only)
        .expect("exact base with slot category should relax by clearing match_base_type");
    assert!(!relaxed_base.match_base_type);
    assert_ne!(
        build_trade_search_payload(&helmet, &relaxed_base, Game::Poe1),
        build_trade_search_payload(&helmet, &base_only, Game::Poe1)
    );
}

#[test]
fn serializes_equipment_min_max_ranges_and_detects_inverted_bounds() {
    let ring = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nViper Loop\nAmethyst Ring\n--------\nItem Level: 82",
    )
    .unwrap();
    let mut eq_filters = build_smart_filters(
        &ring,
        &StatIndex::default(),
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    eq_filters.set_equipment_bounds(EquipmentStatKind::EnergyShield, Some(300.0), Some(450.0));
    eq_filters.set_equipment_bounds(EquipmentStatKind::Ward, Some(180.0), None);
    eq_filters.set_equipment_bounds(EquipmentStatKind::Block, Some(30.0), Some(40.0));
    eq_filters.set_equipment_bounds(EquipmentStatKind::Spirit, Some(60.0), None);
    assert!(!eq_filters.has_invalid_equipment_range());

    let p1 = build_trade_search_payload(&ring, &eq_filters, Game::Poe1);
    assert_eq!(
        p1["query"]["filters"]["armour_filters"]["filters"]["es"],
        json!({ "min": 300, "max": 450 })
    );
    assert_eq!(
        p1["query"]["filters"]["armour_filters"]["filters"]["ward"],
        json!({ "min": 180 })
    );
    assert_eq!(
        p1["query"]["filters"]["armour_filters"]["filters"]["block"],
        json!({ "min": 30, "max": 40 })
    );

    let p2 = build_trade_search_payload(&ring, &eq_filters, Game::Poe2);
    assert_eq!(
        p2["query"]["filters"]["equipment_filters"]["filters"]["es"],
        json!({ "min": 300, "max": 450 })
    );
    assert_eq!(
        p2["query"]["filters"]["equipment_filters"]["filters"]["spirit"],
        json!({ "min": 60 })
    );
    assert_eq!(
        p2["query"]["filters"]["equipment_filters"]["filters"]["block"],
        json!({ "min": 30, "max": 40 })
    );
    assert!(p2["query"]["filters"]["equipment_filters"]["filters"]["ward"].is_null());

    eq_filters.set_equipment_bounds(EquipmentStatKind::EnergyShield, Some(400.0), Some(300.0));
    assert!(eq_filters.has_invalid_equipment_range());
}

#[test]
fn loosen_bounds_guards_tiny_values_handles_max_only_equipment_and_skips_empty_affix() {
    let ring = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nViper Loop\nAmethyst Ring\n--------\nItem Level: 82",
    )
    .unwrap();
    let mut filters = build_smart_filters(
        &ring,
        &StatIndex::default(),
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    filters.min_dps = Some(0.5);
    filters.min_es = Some(0);
    filters.max_armour = Some(400);
    filters.min_ward = Some(200);
    filters.min_block = Some(30);
    filters.min_spirit = Some(80);
    filters.mods = vec![ModFilter {
        id: 0,
        stat_id: Some("pseudo.pseudo_number_of_empty_prefix_mods".to_owned()),
        alt_stat_ids: Vec::new(),
        option_id: None,
        label: "Empty Prefix (1)".to_owned(),
        kind: ModKind::Explicit,
        tier_badge: "PS".to_owned(),
        roll_percentile: None,
        roll_range: None,
        rolled_value: Some(1.0),
        enabled: true,
        min: Some(1.0),
        max: None,
        is_pseudo: true,
        weighted_terms: Vec::new(),
    }];

    assert!(has_loosable_bounds(&filters));
    let loosened = loosen_filter_bounds(&filters, 0.10);
    // Values <= 1 must never tighten upward to 1.
    assert_eq!(loosened.min_dps, Some(0.5));
    assert_eq!(loosened.min_es, Some(0));
    // Max-only equipment bound relaxes upward; ward/block/spirit relax downward.
    assert_eq!(loosened.max_armour, Some(445));
    assert_eq!(loosened.min_ward, Some(180));
    assert_eq!(loosened.min_block, Some(27));
    assert_eq!(loosened.min_spirit, Some(72));
    // Empty Prefix pseudo stays exact at 1.
    assert_eq!(loosened.mods[0].min, Some(1.0));

    // With only tiny values + Empty Prefix pseudo, `has_loosable_bounds` must be false.
    filters.max_armour = None;
    filters.min_ward = None;
    filters.min_block = None;
    filters.min_spirit = None;
    assert!(!has_loosable_bounds(&filters));
}

#[test]
fn magic_rare_and_commodity_rarity_defaults_and_relax() {
    let idx = StatIndex::from_catalog(&sample_catalog());

    // Magic item defaults to Magic rarity and excludes corrupted listings.
    let magic_belt = parse_item_text(
        "\
Item Class: Belts
Rarity: Magic
Vigorous Heavy Belt
--------
Item Level: 80
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+95(90-99) to maximum Life",
    )
    .unwrap();
    let mut magic_filters =
        build_smart_filters(&magic_belt, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(magic_filters.rarity, Some(TradeRarityFilter::Magic));
    assert_eq!(magic_filters.corrupted, Some(false));
    let magic_payload = build_trade_search_payload(&magic_belt, &magic_filters, Game::Poe2);
    assert_eq!(
        magic_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "magic"
    );
    assert_eq!(
        magic_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );

    // When a Magic search cannot loosen numeric bounds or mods, auto-relax broadens Magic -> Non-Unique
    // while keeping uncorrupted intact.
    magic_filters.mods.clear();
    magic_filters.match_base_type = true;
    let relaxed_magic = relax_filters_for_empty_search(&magic_belt, &magic_filters)
        .expect("empty Magic search with no loosable bounds should broaden rarity");
    assert_eq!(relaxed_magic.rarity, Some(TradeRarityFilter::NonUnique));
    assert_eq!(relaxed_magic.corrupted, Some(false));
    assert!(
        relaxed_magic.match_base_type,
        "broadening rarity should happen before dropping exact base type"
    );

    // Rare item defaults to Non-Unique + Uncorrupted and supports switching explicitly to Rare.
    let rare_belt = parse_item_text(
        "\
Item Class: Belts
Rarity: Rare
Doom Girdle
Heavy Belt
--------
Item Level: 82
--------
+95 to maximum Life",
    )
    .unwrap();
    let mut rare_filters =
        build_smart_filters(&rare_belt, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(rare_filters.rarity, Some(TradeRarityFilter::NonUnique));
    assert_eq!(rare_filters.corrupted, Some(false));
    let rare_payload = build_trade_search_payload(&rare_belt, &rare_filters, Game::Poe2);
    assert_eq!(
        rare_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "nonunique"
    );
    assert_eq!(
        rare_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );
    rare_filters.rarity = Some(TradeRarityFilter::Rare);
    let strict_rare_payload = build_trade_search_payload(&rare_belt, &rare_filters, Game::Poe2);
    assert_eq!(
        strict_rare_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "rare"
    );

    // Commodity Normal item (PoE 2 Normal Waystone) omits rarity/corrupted defaults.
    let waystone = parse_item_text(
        "\
Item Class: Waystones
Rarity: Normal
Waystone (Tier 15)
--------
Waystone Tier: 15",
    )
    .unwrap();
    let ws_filters = build_smart_filters(&waystone, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert_eq!(ws_filters.rarity, None);
    assert_eq!(ws_filters.corrupted, None);
}

#[test]
fn rare_tablet_relax_preserves_base_type_and_exact_uses_remaining() {
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: vec![
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "implicit.stat_2369421690".to_owned(),
                    text: "Adds Abysses to a Map \n# uses remaining".to_owned(),
                    stat_type: "implicit".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_944630113".to_owned(),
                        text: "Abysses in Map spawn #% increased Monsters".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_4256531808".to_owned(),
                        text: "Abyss Pits in Map are twice as likely to have Rewards".to_owned(),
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

    // 1-use tablet matches plural `# uses remaining` template symmetrically.
    let one_use = parse_item_text(
        "\
Item Class: Tablet
Rarity: Rare
Dread Sigil
Abyss Tablet
--------
Item Level: 80
--------
{ Implicit Modifier }
Adds Abysses to a Map
1 use remaining
--------
{ Prefix Modifier \"Bountiful\" (Tier: 1) }
Abysses in Map spawn 40(35-45)% increased Monsters
{ Suffix Modifier \"of Bounty\" (Tier: 2) }
Abyss Pits in Map are twice as likely to have Rewards",
    )
    .unwrap();
    let filters = build_smart_filters(&one_use, &idx, Game::Poe2, DEFAULT_ROLL_TOLERANCE_PCT);
    assert!(filters.match_base_type);
    let uses_mod = filters
        .mods
        .iter()
        .find(|m| m.stat_id.as_deref() == Some("implicit.stat_2369421690"))
        .expect("1-use tablet should match plural `# uses remaining` template");
    assert!(uses_mod.enabled);
    assert_eq!(uses_mod.min, Some(1.0));

    // Loosening bounds mutates numeric explicit mods but leaves tablet uses exact.
    let loosened = loosen_filter_bounds(&filters, 0.15);
    assert_eq!(loosened.mods[0].min, Some(1.0));
    assert!(loosened.mods[1].min.unwrap() < filters.mods[1].min.unwrap());

    // When only tablet uses + a non-numeric explicit mod remain active, 0-result
    // relax drops the explicit mod and preserves both `match_base_type` and `uses remaining`.
    let mut non_numeric_only = filters;
    non_numeric_only.mods[1].enabled = false;
    assert!(!has_loosable_bounds(&non_numeric_only));
    let relaxed = relax_filters_for_empty_search(&one_use, &non_numeric_only)
        .expect("should drop explicit mod while keeping tablet uses");
    assert!(relaxed.match_base_type);
    assert!(relaxed.mods[0].enabled);
    assert_eq!(relaxed.mods[0].min, Some(1.0));
    assert!(!relaxed.mods[2].enabled);
}

#[test]
fn default_price_currency_avoids_single_currency_lock_in() {
    assert_eq!(
        default_price_currency_for_game(Game::Poe1),
        Some("chaos_divine")
    );
    assert_eq!(default_price_currency_for_game(Game::Poe2), None);

    let poe1_unique = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nHeadhunter\nLeather Belt\n--------\nItem Level: 84\n",
    )
    .unwrap();
    let poe2_unique = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n",
    )
    .unwrap();
    assert_eq!(
        build_smart_filters(&poe1_unique, &StatIndex::default(), Game::Poe1, 80)
            .price_currency
            .as_deref(),
        Some("chaos_divine")
    );
    assert_eq!(
        build_smart_filters(&poe2_unique, &StatIndex::default(), Game::Poe2, 80).price_currency,
        None
    );
}

#[test]
fn default_price_currency_poe2_early_chaos_base_and_fallback() {
    let poe2_unique = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n",
    )
    .unwrap();
    let poe2_rare = parse_item_text(
        "Item Class: Body Armours\nRarity: Rare\nApocalypse Coat\nExpert Hexer's Robe\n--------\nItem Level: 80\n",
    )
    .unwrap();

    // Smart filters default to None on PoE 2 and "chaos_divine" on PoE 1.
    // Fallback broadens PoE 2 any explicit filter -> None, and PoE 1 single -> chaos_divine -> None.
    let mut poe2_f = build_smart_filters(&poe2_rare, &StatIndex::default(), Game::Poe2, 80);
    assert_eq!(poe2_f.price_currency, None);
    assert!(fallback_price_currency_for_empty_search(&poe2_f, Game::Poe2).is_none());

    poe2_f.price_currency = Some("exalted_divine".to_owned());
    let broadened_ex_div = fallback_price_currency_for_empty_search(&poe2_f, Game::Poe2)
        .expect("PoE 2 exalted_divine should broaden to Any (None)");
    assert_eq!(broadened_ex_div.price_currency, None);

    poe2_f.price_currency = Some("chaos".to_owned());
    let broadened = fallback_price_currency_for_empty_search(&poe2_f, Game::Poe2)
        .expect("PoE 2 single currency should broaden to Any (None)");
    assert_eq!(broadened.price_currency, None);

    let mut poe1_f = build_smart_filters(&poe2_rare, &StatIndex::default(), Game::Poe1, 80);
    assert_eq!(poe1_f.price_currency.as_deref(), Some("chaos_divine"));
    let broadened_mirror = fallback_price_currency_for_empty_search(&poe1_f, Game::Poe1)
        .expect("PoE 1 chaos_divine should broaden to Any (None) for mirror-tier items");
    assert_eq!(broadened_mirror.price_currency, None);
    assert!(fallback_price_currency_for_empty_search(&broadened_mirror, Game::Poe1).is_none());

    poe1_f.price_currency = Some("divine".to_owned());
    let broadened_poe1 = fallback_price_currency_for_empty_search(&poe1_f, Game::Poe1)
        .expect("PoE 1 single currency should broaden to chaos_divine");
    assert_eq!(
        broadened_poe1.price_currency.as_deref(),
        Some("chaos_divine")
    );

    // plan_empty_search_retry:
    // - Default PoE 1 Rare on "chaos_divine" relaxes mods FIRST (never shadowed by Any currency).
    let poe1_rare_with_mod = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 84\n--------\n+75 to maximum Life\n",
    )
    .unwrap();
    let mut rare_f =
        build_smart_filters(&poe1_rare_with_mod, &StatIndex::default(), Game::Poe1, 80);
    rare_f.min_ilvl = Some(84);
    let (retry_rare, marks_relaxed) =
        plan_empty_search_retry(&poe1_rare_with_mod, &rare_f, Game::Poe1)
            .expect("default PoE 1 rare should relax");
    assert!(marks_relaxed);
    assert_eq!(retry_rare.price_currency.as_deref(), Some("chaos_divine"));
    assert_eq!(retry_rare.min_ilvl, None);

    // - Narrow PoE 1 single currency broadens currency FIRST before relaxing mods.
    rare_f.price_currency = Some("divine".to_owned());
    let (retry_narrow, marks_relaxed_narrow) =
        plan_empty_search_retry(&poe1_rare_with_mod, &rare_f, Game::Poe1)
            .expect("narrow single currency should broaden first");
    assert!(!marks_relaxed_narrow);
    assert_eq!(retry_narrow.price_currency.as_deref(), Some("chaos_divine"));
    assert_eq!(retry_narrow.min_ilvl, Some(84));

    // - Mirror-tier PoE 1 Unique (not eligible for mod relax) broadens "chaos_divine" -> None.
    let poe1_uniq_f = build_smart_filters(&poe2_unique, &StatIndex::default(), Game::Poe1, 80);
    let (retry_mirror, marks_relaxed_mirror) =
        plan_empty_search_retry(&poe2_unique, &poe1_uniq_f, Game::Poe1)
            .expect("mirror-tier unique should broaden chaos_divine to Any");
    assert!(!marks_relaxed_mirror);
    assert_eq!(retry_mirror.price_currency, None);
}

#[test]
fn roll_sensitive_unique_aligns_on_five_links_and_75_pct_roll() {
    let five_l_unique = parse_item_text(
        "Item Class: Body Armours\nRarity: Unique\nShavronne's Wrappings\nOccultist's Vestment\n--------\nSockets: B-B-B-B-B R\n--------\nItem Level: 84\n",
    )
    .unwrap();
    assert!(is_roll_sensitive_unique(&five_l_unique));
    let roll_78_unique = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nIngenuity\nUtility Belt\n--------\nItem Level: 80\n--------\n{ Explicit Modifier — Life }\n+72(40-80) to maximum Life\n",
    )
    .unwrap();
    assert!(is_roll_sensitive_unique(&roll_78_unique));
}

#[test]
fn trade_payloads_emit_server_side_account_collapse() {
    let ring = parse_item_text(
        "Item Class: Rings\nRarity: Rare\nBramble Band\nAmethyst Ring\n--------\nItem Level: 82\n--------\n+75 to maximum Life\n",
    )
    .unwrap();
    let mut f = build_smart_filters(&ring, &StatIndex::default(), Game::Poe1, 85);
    f.price_currency = None;

    let p1 = build_trade_search_payload(&ring, &f, Game::Poe1);
    assert_eq!(
        p1["query"]["filters"]["trade_filters"]["filters"]["collapse"]["option"],
        "true"
    );
    assert!(
        p1["query"]["filters"]["trade_filters"]["filters"]
            .get("price")
            .is_none()
    );

    f.price_currency = Some("divine".to_owned());
    let p2 = build_trade_search_payload(&ring, &f, Game::Poe2);
    assert_eq!(
        p2["query"]["filters"]["trade_filters"]["filters"]["collapse"]["option"],
        "true"
    );
    assert_eq!(
        p2["query"]["filters"]["trade_filters"]["filters"]["price"]["option"],
        "divine"
    );

    let craft_p = build_craft_trade_payload(
        &CraftTradeTarget::Beast {
            name: "Craicic Chimeral".to_owned(),
        },
        Game::Poe1,
        TradeStatus::InstantBuyout,
        None,
    )
    .unwrap();
    assert_eq!(
        craft_p["query"]["filters"]["trade_filters"]["filters"]["collapse"]["option"],
        "true"
    );
}

#[test]
fn craft_trade_query_error_user_messages_are_plain_sentences() {
    let empty = CraftTradeQueryError::EmptyName.user_message();
    assert!(empty.contains("item name"));
    assert!(empty.ends_with('.'));

    let room =
        CraftTradeQueryError::UnresolvedTempleRoom("Locus of Corruption".to_owned()).user_message();
    assert!(room.contains("Locus of Corruption"));
    assert!(room.contains("Refresh trade metadata"));
}

#[test]
fn poe2_gem_sockets_categories_foil_and_beasts() {
    // PoE 2 Skill Gem with 5 support sockets emits misc_filters.gem_sockets.
    let poe2_gem = parse_item_text(
        "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 20\nQuality: +20%\n--------\nSockets: G G G G G \n",
    )
    .unwrap();
    let gem_f = build_smart_filters(
        &poe2_gem,
        &StatIndex::default(),
        Game::Poe2,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    assert_eq!(gem_f.min_gem_sockets, Some(5));
    let gem_payload = build_trade_search_payload(&poe2_gem, &gem_f, Game::Poe2);
    assert_eq!(
        gem_payload["query"]["filters"]["misc_filters"]["filters"]["gem_sockets"]["min"],
        5
    );

    // Trade categories: PoE 2 shields/talismans/flails, PoE 1 Abyss Jewels & Captured Beasts.
    assert_eq!(
        map_item_class_to_trade_category("Tower Shields", Game::Poe2).as_deref(),
        Some("armour.shield")
    );
    assert_eq!(
        map_item_class_to_trade_category("Crest Shields", Game::Poe2).as_deref(),
        Some("armour.shield")
    );
    assert_eq!(
        map_item_class_to_trade_category("Targes", Game::Poe2).as_deref(),
        Some("armour.shield")
    );
    assert_eq!(
        map_item_class_to_trade_category("Talismans", Game::Poe2).as_deref(),
        Some("weapon.talisman")
    );
    assert_eq!(
        map_item_class_to_trade_category("Flails", Game::Poe2).as_deref(),
        Some("weapon.flail")
    );
    assert_eq!(
        map_item_class_to_trade_category("Abyss Jewels", Game::Poe1).as_deref(),
        Some("jewel.abyss")
    );
    assert_eq!(
        map_item_class_to_trade_category("Captured Beasts", Game::Poe1).as_deref(),
        Some("monster.beast")
    );

    // Unique Captured Beast suppresses random monster name in query.name.
    let beast = parse_item_text(
        "Item Class: Captured Beasts\nRarity: Unique\nFenumus, First of the Night\nCraicic Chimeral\n--------\nItem Level: 83",
    )
    .unwrap();
    let beast_f = build_smart_filters(
        &beast,
        &StatIndex::default(),
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    let beast_payload = build_trade_search_payload(&beast, &beast_f, Game::Poe1);
    assert!(beast_payload["query"].get("name").is_none());
    assert_eq!(beast_payload["query"]["type"], "Craicic Chimeral");

    // Foil Unique emits rarity="uniquefoil" on PoE 1.
    let foil = parse_item_text(
        "Item Class: Belts\nRarity: Unique\nMageblood\nHeavy Belt\n--------\nItem Level: 85\n--------\nFoil Unique (Voidborn)",
    )
    .unwrap();
    let foil_f = build_smart_filters(
        &foil,
        &StatIndex::default(),
        Game::Poe1,
        DEFAULT_ROLL_TOLERANCE_PCT,
    );
    let foil_payload = build_trade_search_payload(&foil, &foil_f, Game::Poe1);
    assert_eq!(
        foil_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "uniquefoil"
    );
}

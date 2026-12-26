//! Tests for live listing mod comparison, currency normalization, duplicate
//! seller collapsing, and stale/outlier statistical analysis.

use crate::Game;
use crate::item_parser::{ModKind, parse_item_text};
use crate::price_check::{PriceIndexLookup, PriceIndexResponse, TradeCatalogResponse};
use crate::trade_query::relax::{
    is_identity_base_for_relax, is_locked_discrete_mod_bound, loosen_mod_min, parsed_tier_number,
};
use crate::trade_query::*;

#[test]
fn builds_poe1_and_poe2_trade_urls_and_flags_stale_price_fixers() {
    assert_eq!(
        trade_site_url(Game::Poe1, "Mirage", "abc123"),
        "https://www.pathofexile.com/trade/search/Mirage/abc123"
    );
    assert_eq!(
        trade_site_url(Game::Poe2, "Dawn of the Hunt", "xyz789"),
        "https://www.pathofexile.com/trade2/search/poe2/Dawn%20of%20the%20Hunt/xyz789"
    );

    let now = 1_734_500_000;
    let mk = |id: &str, price: f64, age_secs: i64| TradeListing {
        id: id.to_owned(),
        price_amount: price,
        price_currency: "chaos".to_owned(),
        normalized_base: Some(price),
        seller_account: format!("seller-{id}"),
        seller_listing_count: 1,
        indexed_at: now - age_secs,
        age_label: format_listing_age(age_secs),
        item_level: Some(86),
        links: 0,
        corrupted: false,
        whisper: None,
        hideout_token: None,
        key_mods: Vec::new(),
        mod_details: Vec::new(),
        open_affix_hint: None,
        equipment: ListingEquipmentStats::default(),
        suspect_outlier: false,
    };

    let listings = vec![
        mk("fixer", 20.0, 5 * 86_400),
        mk("fresh-cheap", 80.0, 300),
        mk("mid-1", 95.0, 1_200),
        mk("mid-2", 100.0, 3_600),
        mk("mid-3", 105.0, 7_200),
        mk("high", 120.0, 10_000),
    ];

    let summary = analyze_listings(
        listings,
        6,
        "q1".to_owned(),
        "https://www.pathofexile.com/trade/search/Mirage/q1".to_owned(),
        Vec::new(),
        now,
    );
    assert!(summary.listings[0].suspect_outlier);
    assert!(!summary.listings[1].suspect_outlier);
    assert_eq!(summary.min_clean_base, Some(80.0));
    assert_eq!(summary.median_base, Some(100.0));
    assert_ne!(summary.histogram, Vec::new());
}

#[test]
fn normalizes_poe1_exalted_poe2_chaos_and_encodes_query_id() {
    let poe1_idx = PriceIndexResponse {
        game: Game::Poe1,
        league: "Settlers".to_owned(),
        base_unit: "c".to_owned(),
        divine_rate: Some(150.0),
        exalted_rate: Some(14.0),
        exchange_updated_at: None,
        ninja_updated_at: None,
        entries: Vec::new(),
    };
    assert_eq!(
        normalize_trade_price_to_base(2.0, "exalted", Game::Poe1, Some(&poe1_idx)),
        Some(28.0)
    );
    let poe2_idx = PriceIndexResponse {
        game: Game::Poe2,
        league: "Dawn".to_owned(),
        base_unit: "ex".to_owned(),
        divine_rate: Some(100.0),
        exalted_rate: None,
        exchange_updated_at: None,
        ninja_updated_at: None,
        entries: vec![crate::price_check::PriceIndexEntry {
            lookup_key: "item:chaos orb".to_owned(),
            display_name: "Chaos Orb".to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(4.5),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: None,
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }],
    };
    assert_eq!(
        normalize_trade_price_to_base(3.0, "chaos", Game::Poe2, Some(&poe2_idx)),
        Some(13.5)
    );
    assert_eq!(
        trade_site_url(Game::Poe1, "Settlers", "q 1/bad"),
        "https://www.pathofexile.com/trade/search/Settlers/q%201%2Fbad"
    );
}

#[test]
fn constrains_magic_flasks_unmapped_classes_and_computes_native_divine_median() {
    use crate::price_check::TradeItemEntry;

    let catalog_with_bases = TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: None,
        stats: Vec::new(),
        items: vec![
            TradeItemEntry {
                base_type: "Quicksilver Flask".to_owned(),
                name: None,
                category: "Flasks".to_owned(),
                unique: false,
                disc: None,
            },
            TradeItemEntry {
                base_type: "Thawing Charm".to_owned(),
                name: None,
                category: "Charms".to_owned(),
                unique: false,
                disc: None,
            },
        ],
        currencies: Vec::new(),
    };
    let stat_idx = StatIndex::from_catalog(&catalog_with_bases);
    let empty_idx = StatIndex::default();

    // With catalog loaded: Magic Quicksilver Flask resolves to canonical "Quicksilver Flask".
    let flask = parse_item_text(
        "Item Class: Utility Flasks\nRarity: Magic\nExperimenter's Quicksilver Flask of the Cheetah\n--------\nItem Level: 73",
    )
    .unwrap();
    let mut flask_filters = build_smart_filters(&flask, &stat_idx, Game::Poe1, 85);
    assert!(flask_filters.match_base_type);
    assert_eq!(
        flask_filters.resolved_base_type.as_deref(),
        Some("Quicksilver Flask")
    );
    assert_eq!(flask_filters.category.as_deref(), Some("flask"));
    let payload = build_trade_search_payload(&flask, &flask_filters, Game::Poe1);
    assert_eq!(payload["query"]["type"], "Quicksilver Flask");
    assert_eq!(
        payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "magic"
    );
    flask_filters.match_base_type = false;
    let broad_payload = build_trade_search_payload(&flask, &flask_filters, Game::Poe1);
    assert_eq!(
        broad_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "flask"
    );

    // Without catalog loaded: Magic flask must NOT send affix-decorated string as query.type,
    // falling back cleanly to category="flask".
    let offline_filters = build_smart_filters(&flask, &empty_idx, Game::Poe1, 85);
    assert!(!offline_filters.match_base_type);
    let offline_payload = build_trade_search_payload(&flask, &offline_filters, Game::Poe1);
    assert!(offline_payload["query"].get("type").is_none());
    assert_eq!(
        offline_payload["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
        "flask"
    );

    // Normal Quicksilver Flask (no Magic affixes) matches base_type directly even without catalog,
    // defaulting to Normal rarity and uncorrupted.
    let normal_flask = parse_item_text(
        "Item Class: Utility Flasks\nRarity: Normal\nQuicksilver Flask\n--------\nItem Level: 73",
    )
    .unwrap();
    let normal_filters = build_smart_filters(&normal_flask, &empty_idx, Game::Poe1, 85);
    assert!(normal_filters.match_base_type);
    assert_eq!(normal_filters.rarity, Some(TradeRarityFilter::Normal));
    assert_eq!(normal_filters.corrupted, Some(false));
    let normal_payload = build_trade_search_payload(&normal_flask, &normal_filters, Game::Poe1);
    assert_eq!(normal_payload["query"]["type"], "Quicksilver Flask");
    assert_eq!(
        normal_payload["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
        "normal"
    );
    assert_eq!(
        normal_payload["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
        "false"
    );

    // Unmapped non-commodity item class (PoE 2 Charm) resolves canonical base when indexed.
    let charm = parse_item_text(
        "Item Class: Charms\nRarity: Magic\nStanching Thawing Charm\n--------\nItem Level: 68",
    )
    .unwrap();
    let charm_filters = build_smart_filters(&charm, &stat_idx, Game::Poe2, 85);
    assert!(charm_filters.match_base_type);
    let charm_payload = build_trade_search_payload(&charm, &charm_filters, Game::Poe2);
    assert_eq!(charm_payload["query"]["type"], "Thawing Charm");
}

#[test]
fn computes_native_divine_median_when_unnormalized() {
    // Divine-only listings without a PriceIndex rate compute a native divine median.
    let now = 1_700_000_000;
    let listings: Vec<TradeListing> = [2.0, 2.5, 3.0]
        .into_iter()
        .enumerate()
        .map(|(i, amt)| TradeListing {
            id: format!("d{i}"),
            price_amount: amt,
            price_currency: "divine".to_owned(),
            normalized_base: None,
            seller_account: format!("s{i}"),
            seller_listing_count: 1,
            indexed_at: now - 300,
            age_label: "5m".to_owned(),
            item_level: Some(70),
            links: 6,
            corrupted: false,
            whisper: None,
            hideout_token: None,
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: ListingEquipmentStats::default(),
            suspect_outlier: false,
        })
        .collect();
    let summary = analyze_listings(
        listings,
        3,
        "qdiv".to_owned(),
        "https://www.pathofexile.com/trade/search/Mirage/qdiv".to_owned(),
        Vec::new(),
        now,
    );
    assert!(summary.median_base.is_none());
    assert_eq!(summary.native_median_amount, Some(2.5));
    assert_eq!(summary.native_median_currency.as_deref(), Some("divine"));
}

#[test]
#[allow(clippy::too_many_lines)]
fn analyzes_unsorted_listings_extra_currencies_and_majority_unnormalized() {
    let idx = PriceIndexResponse {
        game: Game::Poe1,
        league: "Settlers".to_owned(),
        base_unit: "c".to_owned(),
        divine_rate: None,
        exalted_rate: None,
        exchange_updated_at: None,
        ninja_updated_at: None,
        entries: vec![crate::price_check::PriceIndexEntry {
            lookup_key: "item:vaal orb".to_owned(),
            display_name: "Vaal Orb".to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(0.5),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: None,
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }],
    };
    let indexed = PriceIndexLookup::from_response(idx.clone());
    assert_eq!(
        normalize_trade_price_to_base(4.0, "vaal", Game::Poe1, Some(&idx)),
        Some(2.0)
    );
    assert_eq!(
        normalize_trade_price_to_base_indexed(4.0, "vaal", Game::Poe1, Some(&indexed)),
        Some(2.0)
    );
    assert_eq!(
        normalize_trade_price_to_base_indexed(4.0, "alch", Game::Poe1, Some(&indexed)),
        None
    );

    let now = 1_700_000_000;
    let mk = |id: &str, amt: f64, cur: &str, norm: Option<f64>, age: i64| TradeListing {
        id: id.to_owned(),
        price_amount: amt,
        price_currency: cur.to_owned(),
        normalized_base: norm,
        seller_account: format!("seller-{id}"),
        seller_listing_count: 1,
        indexed_at: now - age,
        age_label: format_listing_age(age),
        item_level: Some(85),
        links: 0,
        corrupted: false,
        whisper: None,
        hideout_token: None,
        key_mods: Vec::new(),
        mod_details: Vec::new(),
        open_affix_hint: None,
        equipment: ListingEquipmentStats::default(),
        suspect_outlier: false,
    };

    // 4 listings with a single expensive tail (500c above three 100c >48h listings)
    // must NOT flag the three legitimate 100c listings as outliers.
    let four_listings = vec![
        mk("a", 100.0, "chaos", Some(100.0), 5 * 86_400),
        mk("b", 100.0, "chaos", Some(100.0), 5 * 86_400),
        mk("c", 100.0, "chaos", Some(100.0), 5 * 86_400),
        mk("d", 500.0, "chaos", Some(500.0), 300),
    ];
    let s4 = analyze_listings(
        four_listings,
        4,
        "q4".to_owned(),
        "https://www.pathofexile.com/trade/search/Settlers/q4".to_owned(),
        Vec::new(),
        now,
    );
    assert!(s4.listings.iter().all(|l| !l.suspect_outlier));

    // 1 stray chaos listing + 3 unnormalized divine listings falls back to native divine median.
    let mixed = vec![
        mk("c1", 1.0, "chaos", Some(1.0), 300),
        mk("d1", 2.0, "divine", None, 300),
        mk("d2", 2.5, "divine", None, 300),
        mk("d3", 3.0, "divine", None, 300),
    ];
    let smix = analyze_listings(
        mixed,
        4,
        "qmix".to_owned(),
        "https://www.pathofexile.com/trade/search/Settlers/qmix".to_owned(),
        Vec::new(),
        now,
    );
    assert!(smix.median_base.is_none());
    assert!(smix.min_clean_base.is_none());
    assert!(smix.max_clean_base.is_none());
    assert_eq!(smix.histogram, Vec::new());
    assert_eq!(smix.native_median_amount, Some(2.5));
    assert_eq!(smix.native_median_currency.as_deref(), Some("divine"));
}

#[test]
fn collapses_duplicate_sellers_and_identifies_roll_sensitive_uniques() {
    let now = 1_734_500_000;
    let mk = |id: &str, seller: &str, price: f64| TradeListing {
        id: id.to_owned(),
        price_amount: price,
        price_currency: "chaos".to_owned(),
        normalized_base: Some(price),
        seller_account: seller.to_owned(),
        seller_listing_count: 1,
        indexed_at: now - 300,
        age_label: "5m".to_owned(),
        item_level: Some(84),
        links: 0,
        corrupted: false,
        whisper: None,
        hideout_token: None,
        key_mods: Vec::new(),
        mod_details: Vec::new(),
        open_affix_hint: None,
        equipment: ListingEquipmentStats::default(),
        suspect_outlier: false,
    };

    // One price-fixer posting 5 fresh copies at 10c must collapse to 1 row (`x5`)
    // so 3 real sellers (100c, 110c, 120c) keep the median anchored at ~105c instead of 10c.
    let listings = vec![
        mk("f1", "PriceFixer", 10.0),
        mk("f2", "pricefixer", 10.0),
        mk("f3", "PriceFixer", 12.0),
        mk("f4", "PriceFixer", 12.0),
        mk("f5", "PriceFixer", 15.0),
        mk("r1", "LegitA", 100.0),
        mk("r2", "LegitB", 110.0),
        mk("r3", "LegitC", 120.0),
    ];
    let summary = analyze_listings(
        listings,
        8,
        "qfix".to_owned(),
        "https://www.pathofexile.com/trade/search/Keepers/qfix".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(summary.listings.len(), 4);
    assert_eq!(summary.listings[0].seller_account, "PriceFixer");
    assert_eq!(summary.listings[0].seller_listing_count, 5);
    assert_eq!(summary.listings[0].price_amount, 10.0);
    assert_eq!(summary.median_base, Some(105.0));

    // Re-running analyze_listings on paginated listings preserves collapsed counts.
    let mut combined = summary.listings;
    combined.push(mk("f6", "PriceFixer", 9.0));
    let repaged = analyze_listings(
        combined,
        9,
        "qfix".to_owned(),
        "https://www.pathofexile.com/trade/search/Keepers/qfix".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(repaged.listings.len(), 4);
    assert_eq!(repaged.listings[0].seller_listing_count, 6);
    assert_eq!(repaged.listings[0].price_amount, 9.0);

    // Unknown sellers remain distinct and unnormalized mixed currencies do not
    // let `1 divine` overwrite an earlier `10 chaos` listing from the same seller.
    let mut u1 = mk("u1", "Unknown", 10.0);
    u1.normalized_base = None;
    let mut u2 = mk("u2", "Unknown", 12.0);
    u2.normalized_base = None;
    let mut m1 = mk("m1", "SameSeller", 10.0);
    m1.normalized_base = None;
    let mut m2 = mk("m2", "SameSeller", 1.0);
    m2.price_currency = "divine".to_owned();
    m2.normalized_base = None;
    let edge_summary = analyze_listings(
        vec![u1, u2, m1, m2],
        4,
        "qedge".to_owned(),
        "https://www.pathofexile.com/trade/search/Keepers/qedge".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(edge_summary.listings.len(), 3);
    assert_eq!(edge_summary.listings[2].seller_listing_count, 2);
    assert_eq!(edge_summary.listings[2].price_currency, "chaos");
    assert_eq!(edge_summary.listings[2].price_amount, 10.0);

    // Roll-sensitive Unique detection.
    let plain_unique = parse_item_text(
        "Item Class: Rings\nRarity: Unique\nLe Heup of All\nIron Ring\n--------\nItem Level: 70\n--------\n+15 to all Attributes\n",
    )
    .unwrap();
    assert!(!is_roll_sensitive_unique(&plain_unique));

    let corrupted_unique = parse_item_text(
        "Item Class: Rings\nRarity: Unique\nLe Heup of All\nIron Ring\n--------\nItem Level: 70\n--------\n+15 to all Attributes\n--------\nCorrupted\n",
    )
    .unwrap();
    assert!(is_roll_sensitive_unique(&corrupted_unique));

    let high_roll_unique = parse_item_text(
        "Item Class: Body Armours\nRarity: Unique\nLoreweave\nElegant Ringmail\n--------\nItem Level: 70\n--------\n{ Unique Modifier }\nYour Maximum Resistances are 78(76-78)%\n",
    )
    .unwrap();
    assert!(is_roll_sensitive_unique(&high_roll_unique));

    let six_link_unique = parse_item_text(
        "Item Class: Body Armours\nRarity: Unique\nTabula Rasa\nSimple Robe\n--------\nSockets: W-W-W-W-W-W\n--------\nItem Level: 50\n",
    )
    .unwrap();
    assert!(is_roll_sensitive_unique(&six_link_unique));
}

#[test]
fn compares_listing_mods_with_semantic_kinds_deltas_ranges_and_fallback() {
    let item = parse_item_text(
        "\
Item Class: Rings
Rarity: Rare
Fate Coil
Amethyst Ring
--------
Item Level: 85
--------
+23% to Chaos Resistance (implicit)
--------
+88 to maximum Life (fractured)
+42% to Fire Resistance
Adds 10 to 20 Physical Damage to Attacks
+15% to Cold Resistance (crafted)
",
    )
    .unwrap();

    let listing = TradeListing {
        id: "comp1".to_owned(),
        price_amount: 3.0,
        price_currency: "divine".to_owned(),
        normalized_base: Some(450.0),
        seller_account: "SellerA".to_owned(),
        seller_listing_count: 1,
        indexed_at: 0,
        age_label: "3m".to_owned(),
        item_level: Some(85),
        links: 0,
        corrupted: false,
        whisper: None,
        hideout_token: None,
        key_mods: vec!["+95 to maximum Life".to_owned()],
        mod_details: vec![
            ListingMod {
                kind: ModKind::Implicit,
                text: "+23% to Chaos Resistance".to_owned(),
            },
            ListingMod {
                kind: ModKind::Fractured,
                text: "+95 to maximum Life".to_owned(),
            },
            ListingMod {
                kind: ModKind::Explicit,
                text: "+25% to Fire Resistance".to_owned(),
            },
            ListingMod {
                kind: ModKind::Explicit,
                text: "Adds 14 to 26 Physical Damage to Attacks".to_owned(),
            },
            ListingMod {
                kind: ModKind::Crafted,
                text: "+30 to Intelligence".to_owned(),
            },
        ],
        open_affix_hint: Some("Open Prefix".to_owned()),
        equipment: ListingEquipmentStats::default(),
        suspect_outlier: false,
    };

    let compared = compare_listing_mods(&item, &listing);
    assert_eq!(compared.len(), 5);
    assert_eq!(compared[0].kind, ModKind::Implicit);
    assert_eq!(
        compared[0]
            .delta
            .as_ref()
            .map(|d| (d.direction, d.label.as_str())),
        Some((DeltaDirection::Equal, "="))
    );
    assert_eq!(compared[1].kind, ModKind::Fractured);
    assert_eq!(
        compared[1]
            .delta
            .as_ref()
            .map(|d| (d.direction, d.label.as_str())),
        Some((DeltaDirection::Higher, "+7"))
    );
    assert_eq!(compared[2].kind, ModKind::Explicit);
    assert_eq!(
        compared[2]
            .delta
            .as_ref()
            .map(|d| (d.direction, d.label.as_str())),
        Some((DeltaDirection::Lower, "-17"))
    );
    assert_eq!(
        compared[3]
            .delta
            .as_ref()
            .map(|d| (d.direction, d.label.as_str())),
        Some((DeltaDirection::Higher, "+5"))
    );
    assert_eq!(compared[4].kind, ModKind::Crafted);
    assert!(compared[4].delta.is_none());

    // Fallback to key_mods when mod_details is empty.
    let mut legacy = listing;
    legacy.mod_details.clear();
    let fallback = compare_listing_mods(&item, &legacy);
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0].kind, ModKind::Explicit);
    assert_eq!(fallback[0].delta.as_ref().unwrap().label, "+7");
}

#[test]
fn compares_listing_mods_pairs_duplicates_and_isolates_sections() {
    // Duplicate templates (explicit + rune), desecrated tags, negative values,
    // and strict section isolation (implicit does not match explicit).
    let poe2_item = parse_item_text(
        "\
Item Class: Quarterstaves
Rarity: Rare
Storm Pillar
Gothic Quarterstaff
--------
Item Level: 82
--------
+20% to Fire Resistance (implicit)
--------
+30% to Fire Resistance
+12% to Fire Resistance (rune)
-6 to Total Mana Cost of Skills (desecrated)
",
    )
    .unwrap();
    let poe2_listing = TradeListing {
        id: "comp2".to_owned(),
        price_amount: 5.0,
        price_currency: "divine".to_owned(),
        normalized_base: Some(500.0),
        seller_account: "SellerB".to_owned(),
        seller_listing_count: 1,
        indexed_at: 0,
        age_label: "5m".to_owned(),
        item_level: Some(82),
        links: 0,
        corrupted: false,
        whisper: None,
        hideout_token: None,
        key_mods: Vec::new(),
        mod_details: vec![
            ListingMod {
                kind: ModKind::Explicit,
                text: "+35% to Fire Resistance".to_owned(),
            },
            ListingMod {
                kind: ModKind::Rune,
                text: "+15% to Fire Resistance (rune)".to_owned(),
            },
            ListingMod {
                kind: ModKind::Desecrated,
                text: "-7 to Total Mana Cost of Skills (desecrated)".to_owned(),
            },
            ListingMod {
                kind: ModKind::Implicit,
                text: "-7 to Total Mana Cost of Skills".to_owned(),
            },
        ],
        open_affix_hint: None,
        equipment: ListingEquipmentStats::default(),
        suspect_outlier: false,
    };
    let poe2_compared = compare_listing_mods(&poe2_item, &poe2_listing);
    assert_eq!(poe2_compared.len(), 4);
    assert_eq!(
        poe2_compared[0]
            .delta
            .as_ref()
            .map(|d| (d.direction, d.label.as_str())),
        Some((DeltaDirection::Higher, "+5"))
    );
    assert_eq!(
        poe2_compared[1]
            .delta
            .as_ref()
            .map(|d| (d.direction, d.label.as_str())),
        Some((DeltaDirection::Higher, "+3"))
    );
    assert_eq!(
        poe2_compared[2]
            .delta
            .as_ref()
            .map(|d| (d.direction, d.label.as_str())),
        Some((DeltaDirection::Lower, "-1"))
    );
    // Implicit line does not cross-match an explicit/desecrated line.
    assert!(poe2_compared[3].delta.is_none());
}

#[test]
#[allow(clippy::too_many_lines)]
fn catalog_currency_normalization_outlier_statistics_and_relax_guards() {
    // PoE 2 base_unit="c" normalizes "chaos" as 1.0 and "exalted" via exalted_rate/entries.
    let poe2_chaos_resp = PriceIndexResponse {
        game: Game::Poe2,
        league: "Dawn".to_owned(),
        base_unit: "c".to_owned(),
        divine_rate: None,
        exalted_rate: None,
        exchange_updated_at: None,
        ninja_updated_at: None,
        entries: vec![
            crate::price_check::PriceIndexEntry {
                lookup_key: crate::price_check::named_lookup_key("Exalted Orb"),
                display_name: "Exalted Orb".to_owned(),
                base_type: None,
                variant: None,
                category: "Currency".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(0.25),
                divine_value: None,
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(100),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
            crate::price_check::PriceIndexEntry {
                lookup_key: crate::price_check::named_lookup_key("Divine Orb"),
                display_name: "Divine Orb".to_owned(),
                base_type: None,
                variant: None,
                category: "Currency".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(25.0),
                divine_value: None,
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(100),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
            crate::price_check::PriceIndexEntry {
                lookup_key: crate::price_check::named_lookup_key("Custom League Orb"),
                display_name: "Custom League Orb".to_owned(),
                base_type: None,
                variant: None,
                category: "Currency".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(4.0),
                divine_value: None,
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(100),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            },
        ],
    };
    let poe2_lookup = PriceIndexLookup::from_response(poe2_chaos_resp);
    assert_eq!(
        normalize_trade_price_to_base_indexed(10.0, "chaos", Game::Poe2, Some(&poe2_lookup)),
        Some(10.0)
    );
    assert_eq!(
        normalize_trade_price_to_base_indexed(8.0, "exalted", Game::Poe2, Some(&poe2_lookup)),
        Some(2.0)
    );
    assert_eq!(
        normalize_trade_price_to_base_indexed(2.0, "divine", Game::Poe2, Some(&poe2_lookup)),
        Some(50.0)
    );
    // Dynamic TradeCatalogResponse.currencies slug normalizes without hardcoded slug entry,
    // and falls back to the built-in slug table when a catalog label misses `PriceIndex`.
    let dyn_currencies = build_currency_lookup_map(&[
        crate::price_check::TradeCurrencyEntry {
            id: "custom-league-orb".to_owned(),
            text: "Custom League Orb".to_owned(),
        },
        crate::price_check::TradeCurrencyEntry {
            id: "mirror".to_owned(),
            text: "Stale Catalog Label".to_owned(),
        },
    ]);
    assert_eq!(
        normalize_trade_price_to_base_with_currencies(
            3.0,
            "custom-league-orb",
            Game::Poe2,
            Some(&poe2_lookup),
            Some(&dyn_currencies),
        ),
        Some(12.0)
    );
    let mirror_idx = PriceIndexLookup::from_response(PriceIndexResponse {
        game: Game::Poe1,
        league: "Mirage".to_owned(),
        base_unit: "c".to_owned(),
        divine_rate: Some(150.0),
        exalted_rate: None,
        exchange_updated_at: Some(100),
        ninja_updated_at: Some(100),
        entries: vec![crate::price_check::PriceIndexEntry {
            lookup_key: "item:mirror of kalandra".to_owned(),
            display_name: "Mirror of Kalandra".to_owned(),
            base_type: None,
            variant: None,
            category: "Currency".to_owned(),
            links: None,
            corrupted: false,
            gem_level: None,
            gem_quality: None,
            item_level: None,
            icon_file: None,
            base_value: Some(100_000.0),
            divine_value: None,
            exchange_buy: None,
            exchange_sell: None,
            listings: Some(10),
            volume_24h: None,
            change_24h: None,
            sparkline_48h: Vec::new(),
            market_id: None,
            stale: false,
            profit_hooks: Vec::new(),
        }],
    });
    assert_eq!(
        normalize_trade_price_to_base_with_currencies(
            1.0,
            "mirror",
            Game::Poe1,
            Some(&mirror_idx),
            Some(&dyn_currencies),
        ),
        Some(100_000.0)
    );

    // analyze_listings: small-sample fresh anchor, InstantBuyout immunity, unnormalized
    //    stale-outlier flagging, 80% coverage guard, and prestige tie-break.
    let now = 1_700_000_000;
    let mk =
        |id: &str, amt: f64, cur: &str, norm: Option<f64>, age: i64, instant: bool| TradeListing {
            id: id.to_owned(),
            price_amount: amt,
            price_currency: cur.to_owned(),
            normalized_base: norm,
            seller_account: format!("seller-{id}"),
            seller_listing_count: 1,
            indexed_at: now - age,
            age_label: format_listing_age(age),
            item_level: Some(85),
            links: 0,
            corrupted: false,
            whisper: None,
            hideout_token: instant.then(|| format!("tok-{id}")),
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: ListingEquipmentStats::default(),
            suspect_outlier: false,
        };

    // Small sample: 2 stale whisper fixers + 2 fresh real listings -> fixers flagged, median=205.
    let small = analyze_listings(
        vec![
            mk("f1", 10.0, "chaos", Some(10.0), 10 * 86_400, false),
            mk("f2", 15.0, "chaos", Some(15.0), 8 * 86_400, false),
            mk("r1", 200.0, "chaos", Some(200.0), 3600, false),
            mk("r2", 210.0, "chaos", Some(210.0), 7200, false),
        ],
        4,
        "q1".to_owned(),
        "https://example.com".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(small.median_base, Some(205.0));
    assert_eq!(
        small.listings.iter().filter(|l| l.suspect_outlier).count(),
        2
    );

    // InstantBuyout (hideout_token) listing >48h old is NOT flagged as a whisper price-fixer.
    let instant = analyze_listings(
        vec![
            mk("ib", 40.0, "chaos", Some(40.0), 10 * 86_400, true),
            mk("r1", 200.0, "chaos", Some(200.0), 3600, false),
            mk("r2", 200.0, "chaos", Some(200.0), 3600, false),
        ],
        3,
        "q2".to_owned(),
        "https://example.com".to_owned(),
        Vec::new(),
        now,
    );
    assert!(!instant.listings[0].suspect_outlier);

    // 50/50 Chaos + unnormalized Divine must NOT silently drop the 5 Divine listings;
    // tie-break prefers "divine" over "chaos" over "alch".
    let half_unnorm = analyze_listings(
        vec![
            mk("c1", 100.0, "chaos", Some(100.0), 300, false),
            mk("c2", 110.0, "chaos", Some(110.0), 300, false),
            mk("d1", 2.0, "divine", None, 300, false),
            mk("d2", 3.0, "divine", None, 300, false),
        ],
        4,
        "q3".to_owned(),
        "https://example.com".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(half_unnorm.median_base, None);
    assert_eq!(
        half_unnorm.native_median_currency.as_deref(),
        Some("divine")
    );
    assert_eq!(half_unnorm.native_median_amount, Some(2.5));

    // Per-currency unnormalized stale-outlier flagging excludes stale whisper fixers
    // from `dominant_native_median`.
    let unnorm_stale = analyze_listings(
        vec![
            mk("u1", 1.0, "divine", None, 10 * 86_400, false),
            mk("u2", 2.0, "divine", None, 8 * 86_400, false),
            mk("u3", 10.0, "divine", None, 1800, false),
            mk("u4", 12.0, "divine", None, 3600, false),
        ],
        4,
        "q4".to_owned(),
        "https://example.com".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(
        unnorm_stale
            .listings
            .iter()
            .filter(|l| l.suspect_outlier)
            .count(),
        2
    );
    assert_eq!(unnorm_stale.native_median_amount, Some(11.0));

    // Guard tiny all-stale samples (2 stale listings -> 0 flagged) and minority overpriced
    // fresh tails (8 stale @ 100..150 + 2 fresh @ 320, 350 -> 0 falsely flagged).
    let tiny_stale = analyze_listings(
        vec![
            mk("s1", 50.0, "chaos", Some(50.0), 10 * 86_400, false),
            mk("s2", 200.0, "chaos", Some(200.0), 10 * 86_400, false),
        ],
        2,
        "q5".to_owned(),
        "https://example.com".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(
        tiny_stale
            .listings
            .iter()
            .filter(|l| l.suspect_outlier)
            .count(),
        0
    );
    let minority_fresh = analyze_listings(
        vec![
            mk("m1", 100.0, "chaos", Some(100.0), 10 * 86_400, false),
            mk("m2", 110.0, "chaos", Some(110.0), 10 * 86_400, false),
            mk("m3", 115.0, "chaos", Some(115.0), 10 * 86_400, false),
            mk("m4", 120.0, "chaos", Some(120.0), 10 * 86_400, false),
            mk("m5", 125.0, "chaos", Some(125.0), 10 * 86_400, false),
            mk("m6", 130.0, "chaos", Some(130.0), 10 * 86_400, false),
            mk("m7", 140.0, "chaos", Some(140.0), 10 * 86_400, false),
            mk("m8", 150.0, "chaos", Some(150.0), 10 * 86_400, false),
            mk("f1", 320.0, "chaos", Some(320.0), 600, false),
            mk("f2", 350.0, "chaos", Some(350.0), 900, false),
        ],
        10,
        "q6".to_owned(),
        "https://example.com".to_owned(),
        Vec::new(),
        now,
    );
    assert_eq!(
        minority_fresh
            .listings
            .iter()
            .filter(|l| l.suspect_outlier)
            .count(),
        0
    );

    // Relax guards: loosen_mod_min(1.0) stays 1.0, discrete small-int bounds stay locked,
    //    special bases & Abyss Jewels stay locked, and T5 junk drops before untiered mods.
    assert_eq!(loosen_mod_min(1.0, 0.85), 1.0);
    let mk_mod = |label: &str, min: f64| ModFilter {
        id: 0,
        stat_id: Some("explicit.stat_test".to_owned()),
        alt_stat_ids: Vec::new(),
        option_id: None,
        label: label.to_owned(),
        kind: crate::item_parser::ModKind::Explicit,
        tier_badge: String::new(),
        roll_percentile: None,
        roll_range: None,
        rolled_value: Some(min),
        enabled: true,
        min: Some(min),
        max: None,
        is_pseudo: false,
        weighted_terms: Vec::new(),
    };
    assert!(is_locked_discrete_mod_bound(&mk_mod(
        "+2 to Level of all Skill Gems",
        2.0
    )));
    assert!(is_locked_discrete_mod_bound(&mk_mod(
        "+3 to Level of all Spell Skill Gems",
        3.0
    )));
    assert!(!is_locked_discrete_mod_bound(&mk_mod(
        "+50 to maximum Life",
        50.0
    )));
    let simplex = parse_item_text(
        "Item Class: Amulets\nRarity: Rare\nMind Torc\nSimplex Amulet\n--------\nItem Level: 85",
    )
    .unwrap();
    assert!(is_identity_base_for_relax(&simplex));
    let abyss = parse_item_text(
        "Item Class: Abyss Jewels\nRarity: Rare\nHypnotic Eye\nHypnotic Eye Jewel\n--------\nItem Level: 84",
    )
    .unwrap();
    assert!(is_identity_base_for_relax(&abyss));
    assert!(parsed_tier_number("E") < parsed_tier_number("T5"));
}

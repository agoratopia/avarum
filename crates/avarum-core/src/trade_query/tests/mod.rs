//! Unit test suite and shared catalog/item fixtures for [`crate::trade_query`].

mod listings;
mod matching_and_filters;
mod pseudo_mods;
mod relax_and_payload;
mod what_if;

use crate::Game;
use crate::price_check::{
    PriceIndexResponse, TradeCatalogResponse, TradeStatEntry, TradeStatGroup, TradeStatOption,
    named_lookup_key,
};

use super::StatIndex;

fn sample_catalog() -> TradeCatalogResponse {
    TradeCatalogResponse {
        game: Game::Poe1,
        updated_at: Some(1_734_200_000),
        stats: vec![
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_3299347043".to_owned(),
                        text: "+# to maximum Life".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_3372524247".to_owned(),
                        text: "+#% to Fire Resistance".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_4052037485".to_owned(),
                        text: "+# to maximum Energy Shield (Local)".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
            TradeStatGroup {
                label: "Fractured".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "fractured.stat_3372524247".to_owned(),
                    text: "+#% to Fire Resistance".to_owned(),
                    stat_type: "fractured".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Enchant".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "enchant.stat_3948993189".to_owned(),
                    text: "Added Small Passive Skills grant: #".to_owned(),
                    stat_type: "enchant".to_owned(),
                    options: vec![TradeStatOption {
                        id: 7,
                        text: "12% increased Cold Damage".to_owned(),
                    }],
                }],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    }
}

fn sample_poe2_upgrade_price_index() -> PriceIndexResponse {
    let mk_entry = |name: &str, ask: f64| crate::price_check::PriceIndexEntry {
        lookup_key: named_lookup_key(name),
        display_name: name.to_owned(),
        base_type: None,
        variant: None,
        category: "Currency".to_owned(),
        links: None,
        corrupted: false,
        gem_level: None,
        gem_quality: None,
        item_level: None,
        icon_file: None,
        base_value: Some(ask - 0.1),
        divine_value: None,
        exchange_buy: Some(ask),
        exchange_sell: Some(ask - 0.2),
        listings: None,
        volume_24h: None,
        change_24h: None,
        sparkline_48h: Vec::new(),
        market_id: None,
        stale: false,
        profit_hooks: Vec::new(),
    };
    PriceIndexResponse {
        game: Game::Poe2,
        league: "Dawn of the Hunt".to_owned(),
        base_unit: "ex".to_owned(),
        divine_rate: Some(100.0),
        exalted_rate: Some(1.0),
        exchange_updated_at: Some(1_734_500_000),
        ninja_updated_at: None,
        entries: vec![
            mk_entry("Armourer's Scrap", 0.5),
            mk_entry("Blacksmith's Whetstone", 1.0),
            mk_entry("Artificer's Orb", 8.0),
            mk_entry("Iron Rune", 2.0),
            mk_entry("Greater Iron Rune", 12.0),
            mk_entry("Perfect Iron Rune", 40.0),
        ],
    }
}

fn sample_poe2_tablet_stat_index() -> StatIndex {
    let catalog = TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: vec![
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![TradeStatEntry {
                    id: "implicit.stat_breach_uses".to_owned(),
                    text: "Adds Breaches to a Map \n# uses remaining".to_owned(),
                    stat_type: "implicit".to_owned(),
                    options: Vec::new(),
                }],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    TradeStatEntry {
                        id: "explicit.stat_qty".to_owned(),
                        text: "#% increased Quantity of Items found in your Maps".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_rare_monsters".to_owned(),
                        text: "#% increased number of Rare Monsters in your Maps".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_add_breach".to_owned(),
                        text: "Maps have #% chance to contain an additional Breach".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_breach_slower".to_owned(),
                        text: "Breaches in your Maps open and close #% slower".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_gold".to_owned(),
                        text: "#% increased Gold found in your Maps".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_pack_size".to_owned(),
                        text: "#% increased Pack Size in your Maps".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                    TradeStatEntry {
                        id: "explicit.stat_strongbox".to_owned(),
                        text: "Your Maps contain # additional Strongbox".to_owned(),
                        stat_type: "explicit".to_owned(),
                        options: Vec::new(),
                    },
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    };
    StatIndex::from_catalog(&catalog)
}

fn duplicate_stat_test_catalog() -> TradeCatalogResponse {
    let entry = |id: &str, text: &str, stat_type: &str| TradeStatEntry {
        id: id.to_owned(),
        text: text.to_owned(),
        stat_type: stat_type.to_owned(),
        options: Vec::new(),
    };
    TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_734_500_000),
        stats: vec![
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    entry(
                        "explicit.stat_2886964002",
                        "#% more Spell Damage",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_586295982",
                        "#% more Spell Damage",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_3217704906",
                        "#% more Spell Damage",
                        "explicit",
                    ),
                    // Duplicate entry with identical ID must be deduplicated cleanly.
                    entry(
                        "explicit.stat_586295982",
                        "#% more Spell Damage",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_2891184298",
                        "#% increased Cast Speed",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_274716455",
                        "#% increased Critical Spell Damage Bonus",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_es_local",
                        "#% increased Energy Shield (Local)",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_es_global",
                        "#% increased Energy Shield",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_all_attr_1",
                        "+# to all Attributes",
                        "explicit",
                    ),
                    entry(
                        "explicit.stat_all_attr_2",
                        "+# to all Attributes",
                        "explicit",
                    ),
                ],
            },
            TradeStatGroup {
                label: "Augment".to_owned(),
                entries: vec![
                    entry("rune.stat_2891184298", "#% increased Cast Speed", "augment"),
                    entry("rune.stat_all_attr", "+# to all Attributes", "augment"),
                ],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    }
}

fn mk_stat_entry(id: &str, text: &str, stat_type: &str) -> TradeStatEntry {
    TradeStatEntry {
        id: id.to_owned(),
        text: text.to_owned(),
        stat_type: stat_type.to_owned(),
        options: Vec::new(),
    }
}

fn poe2_rarity_test_index() -> StatIndex {
    StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    mk_stat_entry(
                        "explicit.stat_3917489142",
                        "#% increased Rarity of Items found",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_4052037485",
                        "+# to maximum Energy Shield (Local)",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_4015621042",
                        "#% increased Energy Shield (Local)",
                        "explicit",
                    ),
                ],
            },
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![mk_stat_entry(
                    "implicit.stat_3917489142",
                    "#% increased Rarity of Items found",
                    "implicit",
                )],
            },
            TradeStatGroup {
                label: "Augment".to_owned(),
                entries: vec![mk_stat_entry(
                    "augment.stat_3917489142",
                    "#% increased Rarity of Items found",
                    "augment",
                )],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    })
}

fn multi_source_test_index() -> StatIndex {
    StatIndex::from_catalog(&TradeCatalogResponse {
        game: Game::Poe2,
        updated_at: Some(1_735_000_000),
        stats: vec![
            TradeStatGroup {
                label: "Pseudo".to_owned(),
                entries: vec![mk_stat_entry(
                    "pseudo.pseudo_total_accuracy_rating",
                    "+# total to Accuracy Rating",
                    "pseudo",
                )],
            },
            TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![
                    mk_stat_entry("explicit.stat_spirit", "+# to Spirit", "explicit"),
                    mk_stat_entry(
                        "explicit.stat_ms",
                        "#% increased Movement Speed",
                        "explicit",
                    ),
                    mk_stat_entry("explicit.stat_acc", "+# to Accuracy Rating", "explicit"),
                    mk_stat_entry(
                        "explicit.stat_fire_atk",
                        "Adds # to # Fire Damage to Attacks",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_regen",
                        "Regenerate # Life per second",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_more_spell",
                        "#% more Spell Damage",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_int15",
                        "#% increased Damage per 15 Intelligence",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_int10",
                        "#% increased Damage per 10 Intelligence",
                        "explicit",
                    ),
                    mk_stat_entry(
                        "explicit.stat_local_es",
                        "#% increased Energy Shield (Local)",
                        "explicit",
                    ),
                ],
            },
            TradeStatGroup {
                label: "Implicit".to_owned(),
                entries: vec![
                    mk_stat_entry("implicit.stat_spirit", "+# to Spirit", "implicit"),
                    mk_stat_entry(
                        "implicit.stat_fire_atk",
                        "Adds # to # Fire Damage to Attacks",
                        "implicit",
                    ),
                    mk_stat_entry(
                        "implicit.stat_regen",
                        "Regenerate # Life per second",
                        "implicit",
                    ),
                ],
            },
            TradeStatGroup {
                label: "Augment".to_owned(),
                entries: vec![mk_stat_entry(
                    "augment.stat_ms",
                    "#% increased Movement Speed",
                    "augment",
                )],
            },
        ],
        items: Vec::new(),
        currencies: Vec::new(),
    })
}

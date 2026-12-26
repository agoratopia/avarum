//! Integration tests exercising `avarum_core::item_parser` against realistic
//! PoE 1 and PoE 2 clipboard fixtures under `fixtures/clipboard/`.

use std::path::PathBuf;

use avarum_core::Game;
use avarum_core::item_parser::{
    AffixSlot, Influence, ItemFlag, ItemRarity, ModKind, SocketColour, parse_item_text,
};

fn fixture(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/clipboard")
        .join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()))
}

#[test]
fn poe1_currency_stack() {
    let item = parse_item_text(&fixture("poe1/currency_divine.txt")).unwrap();
    assert_eq!(item.rarity, ItemRarity::Currency);
    assert_eq!(item.name, "Divine Orb");
    assert_eq!(item.base_type, "Divine Orb");
    assert!(item.is_commodity());
    let stack = item.stack_size.expect("stack size");
    assert_eq!(stack.current, 14);
    assert_eq!(stack.max, 20);
    assert_eq!(item.mods, Vec::new());
}

#[test]
fn poe1_divination_card() {
    let item = parse_item_text(&fixture("poe1/divination_card.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe1));
    assert_eq!(item.rarity, ItemRarity::DivinationCard);
    assert_eq!(item.name, "The Doctor");
    assert_eq!(item.divination_reward.as_deref(), Some("Headhunter"));
    assert_eq!(item.stack_size.unwrap().current, 3);
    assert_eq!(item.stack_size.unwrap().max, 8);
    assert_eq!(item.mods, Vec::new());
}

#[test]
fn poe1_vaal_skill_gem() {
    let item = parse_item_text(&fixture("poe1/skill_gem_vaal.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe1));
    assert_eq!(item.rarity, ItemRarity::Gem);
    assert_eq!(item.name, "Vaal Grace");
    assert!(item.has_flag(ItemFlag::Vaal));
    assert!(item.has_flag(ItemFlag::Corrupted));
    let gem = item.gem.expect("gem metadata");
    assert_eq!(gem.level, 21);
    assert!(gem.is_max_level);
    assert_eq!(gem.quality, 20);
    assert!(!gem.is_uncut);
    assert_eq!(gem.imbued_support, None);
    assert_eq!(item.mods, Vec::new());
}

#[test]
fn poe1_imbued_skill_gem_enchant_fixture() {
    let item = parse_item_text(&fixture("poe1/imbued_skill_gem_enchant.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe1));
    assert_eq!(item.rarity, ItemRarity::Gem);
    assert_eq!(item.name, "Arc");
    assert!(item.has_flag(ItemFlag::Corrupted));
    let gem = item.gem.expect("gem metadata");
    assert_eq!(gem.level, 20);
    assert!(gem.is_max_level);
    assert_eq!(gem.quality, 20);
    assert!(!gem.is_uncut);
    assert_eq!(gem.imbued_support.as_deref(), Some("Returning Projectiles"));
    assert_eq!(item.mods.len(), 1);
    assert_eq!(item.mods[0].kind, ModKind::Enchant);
}

#[test]
fn poe1_imbued_skill_gem_property_fixture() {
    let item = parse_item_text(&fixture("poe1/imbued_skill_gem_property.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe1));
    assert_eq!(item.rarity, ItemRarity::Gem);
    assert_eq!(item.name, "Arc");
    assert!(item.has_flag(ItemFlag::Corrupted));
    let gem = item.gem.expect("gem metadata");
    assert_eq!(gem.level, 21);
    assert!(gem.is_max_level);
    assert_eq!(gem.quality, 20);
    assert!(!gem.is_uncut);
    assert_eq!(
        gem.imbued_support.as_deref(),
        Some("Awakened Spell Echo Support")
    );
    assert_eq!(item.mods, Vec::new());
}

#[test]
fn poe1_unique_six_link_skips_flavor_text() {
    let item = parse_item_text(&fixture("poe1/unique_6link.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe1));
    assert_eq!(item.rarity, ItemRarity::Unique);
    assert_eq!(item.name, "Shavronne's Wrappings");
    assert_eq!(item.base_type, "Occultist's Vestment");
    assert_eq!(item.max_links(), 6);
    assert_eq!(item.sockets.as_ref().unwrap().count, 6);
    assert_eq!(item.mods.len(), 6);
    assert_eq!(item.mods[0].kind, ModKind::Implicit);
    assert!(
        item.mods
            .iter()
            .all(|m| !m.text.contains("Shavronne's apparel"))
    );
}

#[test]
fn poe1_advanced_rare_helmet_with_eldritch_and_tiers() {
    let item = parse_item_text(&fixture("poe1/rare_helmet_advanced.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe1));
    assert_eq!(item.rarity, ItemRarity::Rare);
    assert!(item.has_advanced_mods);
    assert!(item.has_flag(ItemFlag::Fractured));
    assert_eq!(
        item.influences,
        vec![Influence::SearingExarch, Influence::EaterOfWorlds]
    );
    assert_eq!(item.mods.len(), 5);
    assert_eq!(item.mods[0].kind, ModKind::Implicit);
    assert_eq!(
        item.mods[0].text,
        "8% increased Mana Reservation Efficiency of Skills"
    );
    assert_eq!(item.mods[1].kind, ModKind::Fractured);
    let m1_tier = item.mods[1].tier.as_ref().unwrap();
    assert_eq!(m1_tier.badge_label().as_deref(), Some("S1"));
    assert_eq!(m1_tier.name.as_deref(), Some("of the Magma"));
    assert_eq!(m1_tier.tags, vec!["Elemental", "Fire", "Resistance"]);
    assert!((m1_tier.roll_percentile.unwrap() - (2.0 / 3.0)).abs() < 1e-6);
    assert_eq!(
        item.mods[2].tier.as_ref().unwrap().slot,
        Some(AffixSlot::Prefix)
    );
    assert_eq!(item.mods[4].kind, ModKind::Crafted);
}

#[test]
fn poe1_cluster_jewel_extracts_passive_count_and_enchants() {
    let item = parse_item_text(&fixture("poe1/cluster_jewel.txt")).unwrap();
    assert_eq!(item.rarity, ItemRarity::Rare);
    assert_eq!(item.base_type, "Large Cluster Jewel");
    assert_eq!(item.cluster_passives, Some(8));
    let enchants: Vec<_> = item
        .mods
        .iter()
        .filter(|m| m.kind == ModKind::Enchant)
        .collect();
    assert_eq!(enchants.len(), 3);
    assert_eq!(item.mods.len(), 7);
}

#[test]
fn poe1_blighted_delirious_map() {
    let item = parse_item_text(&fixture("poe1/map_blighted.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe1));
    assert_eq!(item.base_type, "Crimson Temple Map");
    assert!(item.has_flag(ItemFlag::Blighted));
    let map = item.map.as_ref().expect("map metadata");
    assert_eq!(map.map_tier, Some(16));
    assert_eq!(map.delirium_pct, Some(40));
    assert_eq!(item.mods.len(), 4);
}

#[test]
fn poe1_unidentified_unique_keeps_base_type() {
    let item = parse_item_text(&fixture("poe1/unidentified_unique.txt")).unwrap();
    assert_eq!(item.rarity, ItemRarity::Unique);
    assert!(item.has_flag(ItemFlag::Unidentified));
    assert_eq!(item.name, "Heavy Belt");
    assert_eq!(item.base_type, "Heavy Belt");
    assert_eq!(item.mods.len(), 1);
    assert_eq!(item.mods[0].kind, ModKind::Implicit);
}

#[test]
fn poe2_exalted_orb_parses_comma_stack_size() {
    let item = parse_item_text(&fixture("poe2/currency_exalted.txt")).unwrap();
    assert_eq!(item.rarity, ItemRarity::Currency);
    assert_eq!(item.name, "Exalted Orb");
    let stack = item.stack_size.expect("stack size");
    assert_eq!(stack.current, 1250);
    assert_eq!(stack.max, 5000);
}

#[test]
fn poe2_advanced_quarterstaff_parses_runes_desecrated_and_dps() {
    let item = parse_item_text(&fixture("poe2/rare_quarterstaff_advanced.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe2));
    assert_eq!(item.item_class, "Quarterstaves");
    assert!(item.has_advanced_mods);

    let sockets = item.sockets.as_ref().expect("rune sockets");
    assert_eq!(sockets.rune_sockets, 2);
    assert_eq!(sockets.max_links, 0);
    assert_eq!(
        sockets.groups,
        vec![vec![SocketColour::Rune], vec![SocketColour::Rune]]
    );

    let weapon = item.weapon.as_ref().expect("weapon stats");
    assert!((weapon.phys_dps - 387.5).abs() < 1e-6);
    assert!((weapon.ele_dps - 100.8).abs() < 1e-6);
    assert!((weapon.total_dps - 488.3).abs() < 1e-6);
    assert_eq!(weapon.crit_chance, Some(12.5));

    assert_eq!(item.mods.len(), 5);
    assert_eq!(item.mods[0].kind, ModKind::Rune);
    assert_eq!(item.mods[1].text, "168% increased Physical Damage");
    assert_eq!(item.mods[2].values, vec![28.0, 54.0]);
    assert_eq!(item.mods[4].kind, ModKind::Desecrated);
    assert_eq!(item.mods[4].values, vec![3.20]);
}

#[test]
fn poe2_waystone() {
    let item = parse_item_text(&fixture("poe2/waystone_t15.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe2));
    assert!(!item.is_commodity());
    let map = item.map.as_ref().expect("waystone metadata");
    assert_eq!(map.waystone_tier, Some(15));
    assert_eq!(item.mods.len(), 2);
}

#[test]
fn poe2_uncut_skill_gem() {
    let item = parse_item_text(&fixture("poe2/uncut_skill_gem.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe2));
    assert!(item.is_commodity());
    let gem = item.gem.as_ref().expect("uncut gem metadata");
    assert_eq!(gem.level, 19);
    assert!(gem.is_uncut);
}

#[test]
fn poe2_unique_armour_with_spirit_and_rune_socket() {
    let item = parse_item_text(&fixture("poe2/unique_armour_spirit.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe2));
    assert_eq!(item.rarity, ItemRarity::Unique);
    assert_eq!(item.name, "Enfolding Dawn");
    assert_eq!(item.base_type, "Pilgrim Vestments");
    assert_eq!(item.defences.as_ref().unwrap().spirit, Some(100));
    assert_eq!(item.sockets.as_ref().unwrap().rune_sockets, 1);
    assert_eq!(item.mods.len(), 3);
    assert!(item.mods.iter().all(|m| !m.text.contains("first light")));
}

#[test]
fn poe2_precursor_tablet_breach_parses_implicit_uses_and_explicit_tiers() {
    let item = parse_item_text(&fixture("poe2/precursor_tablet_breach.txt")).unwrap();
    assert_eq!(item.game_hint, Some(Game::Poe2));
    assert_eq!(item.item_class, "Tablet");
    assert_eq!(item.rarity, ItemRarity::Rare);
    assert_eq!(item.name, "Rift Chronicle");
    assert_eq!(item.base_type, "Breach Precursor Tablet");
    assert_eq!(item.item_level, Some(81));
    assert!(item.has_advanced_mods);
    assert!(!item.is_commodity());

    // 2 implicit lines (`Adds Breaches to a Map`, `10 uses remaining`) + 4 explicit mods.
    assert_eq!(item.mods.len(), 6);
    assert_eq!(item.mods[0].kind, ModKind::Implicit);
    assert_eq!(item.mods[0].text, "Adds Breaches to a Map");
    assert_eq!(item.mods[1].kind, ModKind::Implicit);
    assert_eq!(item.mods[1].text, "10 uses remaining");
    assert_eq!(item.mods[1].values, vec![10.0]);
    assert_eq!(item.mods[2].kind, ModKind::Explicit);
    assert_eq!(
        item.mods[2].text,
        "7% increased Quantity of Items found in your Maps"
    );
    assert_eq!(item.mods[2].values, vec![7.0]);
    assert_eq!(item.mods[2].tier.as_ref().unwrap().tier, Some(1));
    assert_eq!(
        item.mods[5].text,
        "Breaches in your Maps open and close 18% slower"
    );
    assert!(
        item.mods
            .iter()
            .all(|m| !m.text.contains("personal Map Device"))
    );
}

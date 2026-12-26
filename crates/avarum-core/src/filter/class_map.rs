//! RePoE `item_classes.json` resolver with a compiled-in fallback map for core
//! Path of Exile 1 and Path of Exile 2 `.filter` `Class` strings.
//!
//! Ensures cold-start filter compilation works immediately on a fresh database
//! before the first RePoE `item_classes.json` fetch completes, while preferring
//! live RePoE names once present on [`FilterEconomyBoard::item_classes`].

use std::collections::BTreeMap;

use crate::Game;

/// Compiled-in core PoE 1 `item_classes.json` fallback (`class_id` -> exact `.filter` `Class`).
const POE1_FALLBACK_CLASSES: &[(&str, &str)] = &[
    ("AbyssJewel", "Abyss Jewels"),
    ("Active Skill Gem", "Skill Gems"),
    ("Amulet", "Amulets"),
    ("AtlasUpgradeItem", "Atlas Upgrade Items"),
    ("Belt", "Belts"),
    ("Body Armour", "Body Armours"),
    ("Boots", "Boots"),
    ("Bow", "Bows"),
    ("Claw", "Claws"),
    ("Dagger", "Daggers"),
    ("DivinationCard", "Divination Cards"),
    ("ExpeditionLogbook", "Expedition Logbooks"),
    ("Gloves", "Gloves"),
    ("HeistBlueprint", "Blueprints"),
    ("HeistContract", "Contracts"),
    ("HeistEquipmentReward", "Heist Brooches"),
    ("HeistEquipmentTool", "Heist Tools"),
    ("HeistEquipmentUtility", "Heist Cloaks"),
    ("HeistEquipmentWeapon", "Heist Gear"),
    ("Helmet", "Helmets"),
    ("HybridFlask", "Hybrid Flasks"),
    ("IncubatorStackable", "Incubators"),
    ("ItemisedSanctum", "Sanctum Research"),
    ("Jewel", "Jewels"),
    ("LifeFlask", "Life Flasks"),
    ("ManaFlask", "Mana Flasks"),
    ("Map", "Maps"),
    ("MapFragment", "Map Fragments"),
    ("MiscMapItem", "Misc Map Items"),
    ("One Hand Axe", "One Hand Axes"),
    ("One Hand Mace", "One Hand Maces"),
    ("One Hand Sword", "One Hand Swords"),
    ("QuestItem", "Quest Items"),
    ("Quiver", "Quivers"),
    ("Relic", "Relics"),
    ("Ring", "Rings"),
    ("Rune Dagger", "Rune Daggers"),
    ("Sceptre", "Sceptres"),
    ("Shield", "Shields"),
    ("StackableCurrency", "Stackable Currency"),
    ("Staff", "Staves"),
    ("Support Skill Gem", "Support Gems"),
    ("Thrusting One Hand Sword", "Thrusting One Hand Swords"),
    ("Tincture", "Tinctures"),
    ("Trinket", "Trinkets"),
    ("Two Hand Axe", "Two Hand Axes"),
    ("Two Hand Mace", "Two Hand Maces"),
    ("Two Hand Sword", "Two Hand Swords"),
    ("UniqueFragment", "Pieces"),
    ("UtilityFlask", "Utility Flasks"),
    ("VaultKey", "Vault Keys"),
    ("Wand", "Wands"),
    ("Warstaff", "Warstaves"),
];

/// Compiled-in core PoE 2 `item_classes.json` fallback (`class_id` -> exact `.filter` `Class`).
const POE2_FALLBACK_CLASSES: &[(&str, &str)] = &[
    ("Active Skill Gem", "Skill Gems"),
    ("Amulet", "Amulets"),
    ("AssassinCoin", "Coin"),
    ("Belt", "Belts"),
    ("Body Armour", "Body Armours"),
    ("Boots", "Boots"),
    ("Bow", "Bows"),
    ("BrequelFruit", "Wombgifts"),
    ("Buckler", "Bucklers"),
    ("Claw", "Claws"),
    ("CrestShield", "Crest Shields"),
    ("Crossbow", "Crossbows"),
    ("Dagger", "Daggers"),
    ("Expedition2Logbooks", "Expedition Logbook"),
    ("FishingRod", "Fishing Rods"),
    ("Flail", "Flails"),
    ("Focus", "Foci"),
    ("Gloves", "Gloves"),
    ("Helmet", "Helmets"),
    ("IncubatorStackable", "Incubators"),
    ("InstanceLocalItem", "Instance Local Items"),
    ("ItemisedSanctum", "Trial Coins"),
    ("Jewel", "Jewels"),
    ("LifeFlask", "Life Flasks"),
    ("ManaFlask", "Mana Flasks"),
    ("Map", "Waystones"),
    ("MapFragment", "Map Fragments"),
    ("Omen", "Omen"),
    ("One Hand Axe", "One Hand Axes"),
    ("One Hand Mace", "One Hand Maces"),
    ("One Hand Sword", "One Hand Swords"),
    ("PinnacleKeyStackable", "Pinnacle Keys"),
    ("QuestItem", "Quest Items"),
    ("Quiver", "Quivers"),
    ("Relic", "Relics"),
    ("Ring", "Rings"),
    ("Sceptre", "Sceptres"),
    ("SoulCore", "Augment"),
    ("Spear", "Spears"),
    ("StackableCurrency", "Stackable Currency"),
    ("Staff", "Staves"),
    ("Support Skill Gem", "Support Gems"),
    ("Talisman", "Talismans"),
    ("Targe", "Targes"),
    ("TowerAugmentation", "Tablet"),
    ("TowerShield", "Tower Shields"),
    ("TrapTool", "Traps"),
    ("Two Hand Axe", "Two Hand Axes"),
    ("Two Hand Mace", "Two Hand Maces"),
    ("Two Hand Sword", "Two Hand Swords"),
    ("UltimatumKey", "Inscribed Ultimatum"),
    ("UncutReservationGemStackable", "Uncut Spirit Gems"),
    ("UncutSkillGemStackable", "Uncut Skill Gems"),
    ("UncutSupportGemStackable", "Uncut Support Gems"),
    ("UtilityFlask", "Charms"),
    ("VaultKey", "Vault Keys"),
    ("Wand", "Wands"),
    ("Warstaff", "Quarterstaves"),
];

/// Resolves internal RePoE `class_id` keys to exact in-game `.filter` `Class` strings.
///
/// When live RePoE `item_classes` are present, they are used authoritatively so item classes
/// removed by a game patch never leak from the compiled-in fallback table. When `live_classes`
/// is empty (cold start before the first RePoE fetch), falls back to the compiled-in game defaults.
#[derive(Debug, Clone)]
pub struct ClassResolver {
    by_id: BTreeMap<String, String>,
}

impl ClassResolver {
    /// Builds a resolver for `game`, using `live_classes` authoritatively when non-empty
    /// and falling back to compiled-in defaults only on cold start.
    #[must_use]
    pub fn new(game: Game, live_classes: &BTreeMap<String, String>) -> Self {
        let mut by_id = BTreeMap::new();
        for (id, name) in live_classes {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                by_id.insert(id.clone(), trimmed.to_owned());
            }
        }
        if by_id.is_empty() {
            for &(id, name) in fallback_table(game) {
                by_id.insert(id.to_owned(), name.to_owned());
            }
        }
        Self { by_id }
    }

    /// Resolves a RePoE `class_id` to its exact in-game `.filter` `Class` string.
    #[must_use]
    pub fn get(&self, class_id: &str) -> Option<&str> {
        self.by_id.get(class_id).map(String::as_str)
    }

    /// Resolves a slice of RePoE `class_id` keys, omitting any unmapped IDs.
    #[must_use]
    pub fn resolve_many(&self, class_ids: &[&str]) -> Vec<String> {
        class_ids
            .iter()
            .filter_map(|id| self.get(id).map(str::to_owned))
            .collect()
    }
}

/// Returns the compiled-in fallback `(class_id, filter_class_name)` pairs for `game`.
#[must_use]
pub const fn fallback_table(game: Game) -> &'static [(&'static str, &'static str)] {
    match game {
        Game::Poe1 => POE1_FALLBACK_CLASSES,
        Game::Poe2 => POE2_FALLBACK_CLASSES,
    }
}

//! Pure, deterministic Path of Exile 1 & 2 standalone loot filter compiler.
//!
//! Compiles a [`FilterEconomyBoard`] + [`FilterProfile`] locally into validated
//! `.filter` text with zero network or database I/O.

pub mod class_map;
pub mod common;
pub mod economy;
pub mod eval;
pub mod ir;
pub mod leveling;
pub mod poe1;
pub mod poe2;
pub mod themes;

use std::fmt;

use crate::Game;
use crate::filter_economy::FilterEconomyBoard;
use crate::filter_profile::FilterProfile;

use crate::filter::ir::{FilterDocument, FilterValidationError};

/// Compiled `.filter` text and compilation metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledFilter {
    /// Target game.
    pub game: Game,
    /// Complete validated `.filter` file contents ready for atomic disk write.
    pub text: String,
    /// Number of rendered rule blocks.
    pub rule_count: usize,
    /// `true` when economy hiding was disabled due to stale or empty snapshot data.
    pub fail_open: bool,
    /// Optional reason why fail-open mode engaged.
    pub stale_reason: Option<String>,
}

/// Errors produced when compiling a loot filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterCompileError {
    /// Board game and profile game do not match.
    GameMismatch {
        /// Game reported on [`FilterEconomyBoard`].
        board_game: Game,
        /// Game configured on [`FilterProfile`].
        profile_game: Game,
    },
    /// Compiled AST or rendered text failed syntax validation.
    Validation(FilterValidationError),
}

impl fmt::Display for FilterCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GameMismatch {
                board_game,
                profile_game,
            } => write!(
                f,
                "Cannot compile a {} filter profile against a {} economy board.",
                profile_game.label(),
                board_game.label()
            ),
            Self::Validation(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for FilterCompileError {}

impl From<FilterValidationError> for FilterCompileError {
    fn from(value: FilterValidationError) -> Self {
        Self::Validation(value)
    }
}

/// Builds the typed [`FilterDocument`] AST for `(board, profile)` without rendering.
///
/// # Errors
/// Returns [`FilterCompileError::GameMismatch`] if `board.game != profile.game`.
pub fn build_filter_document(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
) -> Result<FilterDocument, FilterCompileError> {
    if board.game != profile.game {
        return Err(FilterCompileError::GameMismatch {
            board_game: board.game,
            profile_game: profile.game,
        });
    }
    let doc = match board.game {
        Game::Poe1 => poe1::build_poe1_document(board, profile),
        Game::Poe2 => poe2::build_poe2_document(board, profile),
    };
    Ok(doc)
}

/// Compiles `(board, profile)` deterministically into validated `.filter` text.
///
/// # Errors
/// Returns [`FilterCompileError`] if `board.game != profile.game` or if the
/// generated document violates game syntax validation.
pub fn compile_filter(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
) -> Result<CompiledFilter, FilterCompileError> {
    let doc = build_filter_document(board, profile)?;
    let rule_count = doc.blocks.len();
    let text = doc.render()?;
    Ok(CompiledFilter {
        game: board.game,
        text,
        rule_count,
        fail_open: !board.is_fresh,
        stale_reason: board.stale_reason.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::filter_economy::{
        BaseItemCatalogEntry, ChancingBaseEntry, ClusterJewelEntry, CraftingBaseEntry,
        FilterCategory, FilterEconomyBoard, FilterEconomyItem, PriceSource, UniqueBaseGroup,
    };
    use crate::filter_profile::{
        CategoryRuleConfig, FilterProfile, FilterStrictness, FilterTheme, ManualPin, PinAction,
        PinTier, PlainRareMode, Poe2CraftingBaseMode, SalvageMode, ScrollMode,
    };
    use crate::{Game, Realm};

    use super::*;
    use crate::filter::class_map::ClassResolver;
    use crate::filter::ir::{
        Action, CompareOp, Condition, FilterDocument, POE1_ONLY_KEYWORDS, POE2_ONLY_KEYWORDS,
        Rarity, RuleBlock, StyleAction, validate_rendered_text,
    };

    fn mk_item(
        game: Game,
        name: &str,
        category: FilterCategory,
        item_class: &str,
        base_val: f64,
        divine_rate: f64,
        thin: bool,
    ) -> FilterEconomyItem {
        FilterEconomyItem {
            name: name.to_owned(),
            category,
            item_class: Some(item_class.to_owned()),
            chaos_value: (game == Game::Poe1).then_some(base_val),
            exalted_value: (game == Game::Poe2).then_some(base_val),
            divine_value: Some(base_val / divine_rate),
            cx_traded_price: (!thin).then_some(base_val),
            cx_volume_24h: (!thin).then_some(50.0),
            cx_gold_fee: (!thin).then_some(10.0),
            ninja_value: Some(base_val),
            ninja_listings: Some(if thin { 2 } else { 100 }),
            thin,
            price_source: if thin {
                PriceSource::Ninja
            } else {
                PriceSource::CxAndNinja
            },
            stack_size: Some(20),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn sample_poe1_board(fresh: bool) -> FilterEconomyBoard {
        let dr = 150.0;
        FilterEconomyBoard {
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Settlers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(dr),
            exalted_rate: Some(12.0),
            chaos_rate: Some(1.0),
            fetched_at: Some(1_700_000_000),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            is_fresh: fresh,
            stale_reason: (!fresh).then(|| "stale_data".to_owned()),
            items: vec![
                mk_item(
                    Game::Poe1,
                    "House of Mirrors",
                    FilterCategory::DivinationCard,
                    "Divination Cards",
                    9000.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Horned Scarab of Bloodlines",
                    FilterCategory::Scarab,
                    "Map Fragments",
                    45.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Deafening Essence of Greed",
                    FilterCategory::Essence,
                    "Stackable Currency",
                    5.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Orb of Transmutation",
                    FilterCategory::Currency,
                    "Stackable Currency",
                    0.05,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Chaos Orb",
                    FilterCategory::Currency,
                    "Stackable Currency",
                    1.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Sacred Blossom",
                    FilterCategory::Fragment,
                    "Map Fragments",
                    0.1,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Rare Thin Scarab",
                    FilterCategory::Scarab,
                    "Map Fragments",
                    0.1,
                    dr,
                    true,
                ),
                mk_item(
                    Game::Poe1,
                    "Cheap Common Scarab",
                    FilterCategory::Scarab,
                    "Map Fragments",
                    0.1,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Zero Price Bug Item",
                    FilterCategory::Scarab,
                    "Map Fragments",
                    0.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe1,
                    "Cheap Skill Gem",
                    FilterCategory::Gem,
                    "Skill Gems",
                    0.1,
                    dr,
                    false,
                ),
            ],
            unique_bases: vec![
                UniqueBaseGroup {
                    base_type: "Heavy Belt".to_owned(),
                    item_class: Some("Belts".to_owned()),
                    unique_names: vec!["Mageblood".to_owned(), "Meginord's Girdle".to_owned()],
                    min_base_value: Some(1.0),
                    max_base_value: Some(30_000.0),
                    min_divine_value: Some(1.0 / dr),
                    max_divine_value: Some(200.0),
                    is_ambiguous: true,
                    has_unpriced_unique: false,
                    thin: false,
                    is_jewel: false,
                    corrupted_price_only: false,
                },
                UniqueBaseGroup {
                    base_type: "Leather Cap".to_owned(),
                    item_class: Some("Helmets".to_owned()),
                    unique_names: vec!["Goldrim".to_owned()],
                    min_base_value: Some(0.2),
                    max_base_value: Some(0.2),
                    min_divine_value: Some(0.2 / dr),
                    max_divine_value: Some(0.2 / dr),
                    is_ambiguous: false,
                    has_unpriced_unique: false,
                    thin: false,
                    is_jewel: false,
                    corrupted_price_only: false,
                },
            ],
            chancing_bases: Vec::new(),
            crafting_bases: vec![
                CraftingBaseEntry {
                    base_type: "Necrotic Armour".to_owned(),
                    item_class: Some("Body Armours".to_owned()),
                    min_item_level: 86,
                    influence: Some("Shaper/Elder".to_owned()),
                    base_value: Some(90.0),
                    divine_value: Some(0.6),
                    listings: Some(20),
                    thin: false,
                    drop_level: Some(84),
                    defense_archetype: Some("dex_int".to_owned()),
                    weapon_archetype: None,
                    is_top_tier: true,
                },
                CraftingBaseEntry {
                    base_type: "Opal Ring".to_owned(),
                    item_class: Some("Rings".to_owned()),
                    min_item_level: 86,
                    influence: Some("Synthesised".to_owned()),
                    base_value: Some(50.0),
                    divine_value: Some(50.0 / dr),
                    listings: Some(12),
                    thin: false,
                    drop_level: Some(80),
                    defense_archetype: None,
                    weapon_archetype: None,
                    is_top_tier: true,
                },
                CraftingBaseEntry {
                    base_type: "Bogus Variant Base".to_owned(),
                    item_class: Some("Body Armours".to_owned()),
                    min_item_level: 86,
                    influence: Some("NotAnInfluence".to_owned()),
                    base_value: Some(90.0),
                    divine_value: Some(0.6),
                    listings: Some(20),
                    thin: false,
                    drop_level: Some(84),
                    defense_archetype: None,
                    weapon_archetype: None,
                    is_top_tier: false,
                },
            ],
            cluster_jewels: vec![ClusterJewelEntry {
                base_type: "Large Cluster Jewel".to_owned(),
                enchant: "Bow Damage".to_owned(),
                passives: Some(8),
                min_item_level: 84,
                chaos_value: 50.0,
                divine_value: Some(50.0 / dr),
                listings: Some(15),
                thin: false,
            }],
            item_classes: BTreeMap::new(),
            base_catalog: vec![BaseItemCatalogEntry {
                name: "Necrotic Armour".to_owned(),
                item_class_id: "Body Armour".to_owned(),
                item_class_name: Some("Body Armours".to_owned()),
                drop_level: 84,
                inventory_width: Some(2),
                inventory_height: Some(3),
                defense_archetype: Some("dex_int".to_owned()),
                weapon_archetype: None,
                max_sockets: Some(6),
            }],
        }
    }

    #[allow(clippy::too_many_lines)]
    fn sample_poe2_board(fresh: bool) -> FilterEconomyBoard {
        let dr = 120.0;
        FilterEconomyBoard {
            game: Game::Poe2,
            realm: Realm::Pc,
            league: "Dawn of the Hunt".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(dr),
            exalted_rate: Some(1.0),
            chaos_rate: Some(8.0),
            fetched_at: Some(1_700_000_000),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            is_fresh: fresh,
            stale_reason: (!fresh).then(|| "empty_snapshot".to_owned()),
            items: vec![
                mk_item(
                    Game::Poe2,
                    "Soul Core of Azcapa",
                    FilterCategory::Socketable,
                    "Augment",
                    160.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe2,
                    "Distilled Isolation",
                    FilterCategory::Delirium,
                    "Stackable Currency",
                    40.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe2,
                    "Orb of Augmentation",
                    FilterCategory::Currency,
                    "Stackable Currency",
                    0.1,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe2,
                    "Exalted Orb",
                    FilterCategory::Currency,
                    "Stackable Currency",
                    1.0,
                    dr,
                    false,
                ),
                mk_item(
                    Game::Poe2,
                    "Uncut Skill Gem",
                    FilterCategory::Gem,
                    "Uncut Skill Gems",
                    200.0,
                    dr,
                    false,
                ),
            ],
            unique_bases: vec![UniqueBaseGroup {
                base_type: "Stellar Amulet".to_owned(),
                item_class: Some("Amulets".to_owned()),
                unique_names: vec!["Astramentis".to_owned()],
                min_base_value: Some(18_000.0),
                max_base_value: Some(18_000.0),
                min_divine_value: Some(150.0),
                max_divine_value: Some(150.0),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            }],
            chancing_bases: vec![ChancingBaseEntry {
                base_type: "Stellar Amulet".to_owned(),
                item_class: Some("Amulets".to_owned()),
                top_unique_name: "Astramentis".to_owned(),
                top_unique_divine: 150.0,
                top_unique_base_value: 18_000.0,
                thin: false,
            }],
            crafting_bases: vec![
                CraftingBaseEntry {
                    base_type: "Expert Dualstring Bow".to_owned(),
                    item_class: Some("Bows".to_owned()),
                    min_item_level: 82,
                    influence: None,
                    base_value: None,
                    divine_value: None,
                    listings: None,
                    thin: false,
                    drop_level: Some(78),
                    defense_archetype: None,
                    weapon_archetype: Some("bow".to_owned()),
                    is_top_tier: true,
                },
                CraftingBaseEntry {
                    base_type: "Advanced Dualstring Bow".to_owned(),
                    item_class: Some("Bows".to_owned()),
                    min_item_level: 82,
                    influence: None,
                    base_value: None,
                    divine_value: None,
                    listings: None,
                    thin: false,
                    drop_level: Some(74),
                    defense_archetype: None,
                    weapon_archetype: Some("bow".to_owned()),
                    is_top_tier: true,
                },
                CraftingBaseEntry {
                    base_type: "Breach Ring".to_owned(),
                    item_class: Some("Rings".to_owned()),
                    min_item_level: 82,
                    influence: None,
                    base_value: None,
                    divine_value: None,
                    listings: None,
                    thin: false,
                    drop_level: Some(1),
                    defense_archetype: None,
                    weapon_archetype: None,
                    is_top_tier: true,
                },
            ],
            cluster_jewels: Vec::new(),
            item_classes: BTreeMap::new(),
            base_catalog: vec![BaseItemCatalogEntry {
                name: "Expert Dualstring Bow".to_owned(),
                item_class_id: "Bow".to_owned(),
                item_class_name: Some("Bows".to_owned()),
                drop_level: 78,
                inventory_width: Some(2),
                inventory_height: Some(4),
                defense_archetype: None,
                weapon_archetype: Some("bow".to_owned()),
                max_sockets: Some(2),
            }],
        }
    }

    #[test]
    fn poe1_compiler_is_deterministic_enforces_exact_matching_floors_stacks_and_safeguards() {
        let board = sample_poe1_board(true);
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.pins.push(ManualPin {
            item_name: "Custom Pin Item".to_owned(),
            action: PinAction::AlwaysShow { tier: PinTier::S },
        });
        profile.pins.push(ManualPin {
            item_name: "Pinned Junk".to_owned(),
            action: PinAction::AlwaysHide,
        });
        // Even if the user toggles Gem allow_hiding on, flat BaseType gem hiding never happens.
        profile.categories.insert(
            FilterCategory::Gem,
            CategoryRuleConfig {
                allow_hiding: true,
                c_tier_sound: false,
            },
        );

        let doc = build_filter_document(&board, &profile).unwrap();
        let compiled_a = compile_filter(&board, &profile).unwrap();
        let compiled_b = compile_filter(&board, &profile).unwrap();
        assert_eq!(compiled_a, compiled_b);
        assert!(!compiled_a.fail_open);

        // Safety Catch-All must be the unconditional final Show block.
        let last = doc.blocks.last().unwrap();
        assert_eq!(last.action, Action::Show);
        assert_eq!(last.conditions.len(), 0);
        assert!(
            last.comment
                .as_deref()
                .unwrap_or("")
                .contains("11. Safety Catch-All")
        );

        let text = &compiled_a.text;
        for kw in POE2_ONLY_KEYWORDS {
            assert!(!text.contains(kw), "PoE 1 filter must not emit {kw}");
        }
        assert!(text.contains("BaseType == "));
        assert!(text.contains("Class == "));

        // Manual pins (AlwaysShow and AlwaysHide) emitted before static jackpots.
        let pin_pos = text.find("Custom Pin Item").unwrap();
        let hide_pin_pos = text.find("Pinned Junk").unwrap();
        let divine_pos = text.find("\"Divine Orb\"").unwrap();
        assert!(pin_pos < divine_pos);
        assert!(hide_pin_pos < divine_pos);

        // Dual influence splits cleanly into unquoted `HasInfluence == Elder Shaper`;
        // Synthesised uses `SynthesisedItem True`; bogus variant is skipped.
        assert!(text.contains("HasInfluence == Elder Shaper"));
        assert!(!text.contains("Shaper/Elder"));
        assert!(!text.contains("NotAnInfluence"));
        assert!(text.contains("EnchantmentPassiveNum == 8"));
        assert!(!text.contains("EnchantmentPassiveNum <= 8"));

        // Utility stack rescue (`0.5 / 0.05 = 10`) MUST appear ABOVE utility currency hide.
        let stack_pos = text.find("StackSize >= 10").unwrap();
        let hide_pos = text.find("# 9. Economy — Hide Below Threshold").unwrap();
        assert!(stack_pos < hide_pos);
        assert!(text[hide_pos..].contains("\"Orb of Transmutation\""));
        assert!(text[hide_pos..].contains("\"Cheap Common Scarab\""));

        // Thin item, zero-price item, Sacred Blossom, Chaos Orb, and flat Gems are NEVER hidden.
        assert!(!text[hide_pos..].contains("\"Rare Thin Scarab\""));
        assert!(!text[hide_pos..].contains("\"Zero Price Bug Item\""));
        assert!(!text[hide_pos..].contains("\"Sacred Blossom\""));
        assert!(!text[hide_pos..].contains("\"Chaos Orb\""));
        assert!(!text[hide_pos..].contains("\"Cheap Skill Gem\""));

        // Sacred Blossom is protected in Step 2 Pinnacle & Boss Keys (not Stackable Currency).
        let step2_keys = text
            .find("# 2. Protected Jackpot — Pinnacle & Boss Keys")
            .unwrap();
        assert!(text[step2_keys..].contains("\"Sacred Blossom\""));

        // Corrupted Unique Jewels (including Abyss Jewels) protected; Standard protects cheap corrupted uniques.
        assert!(text.contains("\"Abyss Jewels\" \"Jewels\""));
        assert!(text.contains("8. Protected — Cheap Corrupted Uniques"));
        let cheap_uniq_hide = text
            .find("# 9. Economy — Hide Cheap Unambiguous Uniques")
            .unwrap();
        assert!(text[cheap_uniq_hide..].contains("Corrupted False"));
        assert!(text[cheap_uniq_hide..].contains("\"Leather Cap\""));
        assert!(!text[cheap_uniq_hide..].contains("\"Heavy Belt\""));
    }

    #[test]
    fn poe1_uber_protects_conqueror_maps_and_hides_cheap_corrupted_uniques() {
        let board = sample_poe1_board(true);
        let profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Uber);
        let compiled = compile_filter(&board, &profile).unwrap();
        let text = &compiled.text;

        assert!(!text.contains("8. Protected — Cheap Corrupted Uniques"));
        assert!(text.contains("5. Maps — Conqueror Influenced Maps"));
        assert!(text.contains("HasInfluence Crusader Hunter Redeemer Warlord"));
        let hide_pos = text.find("# 9. Economy — Hide Below Threshold").unwrap();
        assert!(!text[hide_pos..].contains("\"Chaos Orb\""));
    }

    #[test]
    fn poe2_compiler_emits_idiomatic_rules_salvage_1x4_spear_protection_and_top_only_bases() {
        let board = sample_poe2_board(true);
        let profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let compiled = compile_filter(&board, &profile).unwrap();
        let text = &compiled.text;

        validate_rendered_text(Game::Poe2, text).unwrap();
        for kw in POE1_ONLY_KEYWORDS {
            assert!(!text.contains(kw), "PoE 2 filter must not emit {kw}");
        }

        // Spear and split PoE 2 shield classes are protected as 1-socket exceptional (`Sockets >= 2`),
        // Talisman as 2-socket (`Sockets >= 3`), and removed class "Shields" / "Socketable" never appear.
        let one_sock_idx = text
            .find("# 2. Protected Exceptional — Extra Sockets (2+ on 1-Socket Slots)")
            .unwrap();
        let two_sock_idx = text
            .find("# 2. Protected Exceptional — Extra Sockets (3+ on 2-Socket Slots)")
            .unwrap();
        let step3_start = text.find("# 3. Economy — S · Tink").unwrap();
        let one_sock_block = &text[one_sock_idx..step3_start];
        assert!(one_sock_block.contains("\"Spears\""));
        assert!(one_sock_block.contains("\"Tower Shields\""));
        assert!(one_sock_block.contains("\"Crest Shields\""));
        assert!(one_sock_block.contains("\"Targes\""));
        assert!(one_sock_block.contains("\"Bucklers\""));
        assert!(!text.contains("\"Shields\""));
        assert!(!text.contains("\"Socketable\""));
        assert!(text[two_sock_idx..one_sock_idx].contains("\"Talismans\""));
        assert!(!text[two_sock_idx..one_sock_idx].contains("\"Spears\""));

        // Uncut Skill Gem is NOT flat-promoted in Step 3 without ItemLevel.
        let step3_pos = text.find("# 3. Economy — S · Tink").unwrap();
        let step4_pos = text.find("# 4. Protected Gear — Fractured").unwrap();
        assert!(!text[step3_pos..step4_pos].contains("\"Uncut Skill Gem\""));

        // Standard hides routine salvage gear (exceptional extra-socket and >20% quality remain protected above).
        assert!(!text.contains("8. Salvage —"));

        // Explicit SmallFootprint includes both <= 2x2 and 1x4 salvage rules (including Flasks & Charms for quality).
        let mut small_salvage = profile.clone();
        small_salvage.poe2.salvage = SalvageMode::SmallFootprint;
        let small_text = compile_filter(&board, &small_salvage).unwrap().text;
        assert!(small_text.contains("8. Salvage — Small-Footprint Socketed Gear (<= 2x2)"));
        assert!(small_text.contains("8. Salvage — Small-Footprint Socketed Gear (1x4)"));
        assert!(small_text.contains("Width <= 1"));
        assert!(small_text.contains("Height <= 4"));

        // All80Plus includes both Expert and Advanced Dualstring Bow; TopGear82Plus drops Advanced.
        let mut all_bases = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        all_bases.poe2.clean_crafting_bases = Poe2CraftingBaseMode::All80Plus;
        let all_bases_text = compile_filter(&board, &all_bases).unwrap().text;
        assert!(all_bases_text.contains("\"Advanced Dualstring Bow\""));
        assert!(all_bases_text.contains("\"Expert Dualstring Bow\""));

        let mut top_gear = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        top_gear.poe2.clean_crafting_bases = Poe2CraftingBaseMode::TopGear82Plus;
        let top_gear_compiled = compile_filter(&board, &top_gear).unwrap();
        assert!(top_gear_compiled.text.contains("\"Expert Dualstring Bow\""));
        assert!(
            !top_gear_compiled
                .text
                .contains("\"Advanced Dualstring Bow\"")
        );

        // Default Strict uses Jewellery82Plus (no off-meta equipment bases in Clean Crafting Bases).
        let strict = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        let strict_text = compile_filter(&board, &strict).unwrap().text;

        // Strict `JewelsAndTop` must NOT leak `Breach Ring` (Rings) into the Top Bases rare rule.
        let top_rare_idx = strict_text
            .find("# 10. Plain Rares — Top Bases (ilvl 82+)")
            .unwrap();
        let hide_gear_idx = strict_text
            .find("# 10. Endgame — Hide Remaining Plain Normal/Magic/Rare Gear")
            .unwrap();
        assert!(!strict_text[top_rare_idx..hide_gear_idx].contains("\"Breach Ring\""));
        assert!(strict_text[top_rare_idx..hide_gear_idx].contains("\"Expert Dualstring Bow\""));
    }

    #[test]
    fn fail_open_disables_all_economy_hides_on_stale_or_empty_snapshots() {
        for (board, game) in [
            (sample_poe1_board(false), Game::Poe1),
            (sample_poe2_board(false), Game::Poe2),
        ] {
            let profile = FilterProfile::for_preset(game, FilterStrictness::Uber);
            let compiled = compile_filter(&board, &profile).unwrap();
            assert!(compiled.fail_open);
            assert!(compiled.text.contains("FAIL-OPEN MODE"));
            assert!(!compiled.text.contains("9. Economy — Hide Below Threshold"));
            assert!(
                !compiled
                    .text
                    .contains("9. Economy — Hide Cheap Unambiguous Uniques")
            );
        }
    }

    #[test]
    fn leveling_enabled_gates_every_endgame_hide_and_emits_bounded_leveling_rules() {
        for (board, game, expected_gate, area_gate) in [
            (
                sample_poe1_board(true),
                Game::Poe1,
                "AreaLevel >= 68",
                68u16,
            ),
            (
                sample_poe2_board(true),
                Game::Poe2,
                "AreaLevel >= 65",
                65u16,
            ),
        ] {
            let mut profile = FilterProfile::for_preset(game, FilterStrictness::Strict);
            // Disabled: zero leveling rules and zero endgame AreaLevel gates.
            let endgame_only = compile_filter(&board, &profile).unwrap().text;
            assert!(!endgame_only.contains("10b. Leveling"));
            assert!(!endgame_only.contains(expected_gate));

            // Enabled: every endgame Hide has AreaLevel >= 68/65, and every 10b. Leveling block
            // is strictly bounded below endgame (AreaLevel < 68/65 or AreaLevel <= N < 68/65).
            profile.leveling.enabled = true;
            let doc = build_filter_document(&board, &profile).unwrap();
            for block in &doc.blocks {
                let is_leveling = block
                    .comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("10b. Leveling"));
                let rendered = FilterDocument {
                    game,
                    header_comments: Vec::new(),
                    blocks: vec![block.clone()],
                }
                .render()
                .unwrap();
                if is_leveling {
                    let bounded_below = block.conditions.iter().any(|c| match c {
                        Condition::AreaLevel(CompareOp::Lt, v) => *v <= area_gate,
                        Condition::AreaLevel(CompareOp::Lte, v) => *v < area_gate,
                        _ => false,
                    });
                    assert!(
                        bounded_below,
                        "Leveling block not strictly bounded below {area_gate}:\n{rendered}"
                    );
                } else if block.action == Action::Hide {
                    assert!(
                        rendered.contains(expected_gate),
                        "Endgame Hide block missing {expected_gate}:\n{rendered}"
                    );
                }
            }

            let text = doc.render().unwrap();
            let leveling_pos = text.find("10b. Leveling").unwrap();
            let catch_all_pos = text.find("11. Safety Catch-All").unwrap();
            assert!(leveling_pos < catch_all_pos);
        }
    }

    #[test]
    fn zero_thresholds_cx_weighting_scrolls_gold_and_plain_rares_modes_work() {
        let mut board = sample_poe1_board(true);
        // Set CX high (40c = A-tier) and ninja low (1c = C-tier) to test cx_liquidity_weighting toggle.
        if let Some(item) = board
            .items
            .iter_mut()
            .find(|i| i.name == "Horned Scarab of Bloodlines")
        {
            item.chaos_value = Some(40.0);
            item.ninja_value = Some(1.0);
        }

        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.thresholds.s_divine = 0.0; // must fall back to preset (1.0), NOT promote everything to S!
        profile.cx_liquidity_weighting = false;
        profile.scrolls = ScrollMode::Show;
        profile.min_gold = 0;
        profile.plain_rares = PlainRareMode::Hide;
        let text = compile_filter(&board, &profile).unwrap().text;

        let s_pos = text.find("# 3. Economy — S · Tink").unwrap();
        let a_floor_pos = text.find("# 3. Immutable A-Floor Currency").unwrap();
        assert!(!text[s_pos..a_floor_pos].contains("Deafening Essence of Greed"));
        // With cx_liquidity_weighting=false, Horned Scarab drops to C-tier (ninja=1c) instead of A-tier.
        let c_pos = text.find("# 8. Economy — C · Scarabs").unwrap();
        assert!(text[c_pos..].contains("Horned Scarab of Bloodlines"));
        // ScrollMode::Show, min_gold=0, PlainRareMode::Hide honored.
        assert!(text.contains("# 8. Utility — Scrolls"));
        assert!(!text.contains("# 9. Utility — Hide Remaining Scrolls"));
        assert!(text.contains("# 8. Utility — All Gold"));
        assert!(!text.contains("# 10. Plain Rares"));
    }

    #[test]
    fn ir_elides_empty_lists_and_rejects_invalid_tokens_styles_and_cross_game_keywords() {
        let mut doc = FilterDocument::new(Game::Poe2);
        doc.push(
            RuleBlock::show("Should be elided")
                .with_condition(Condition::base_type_exact(Vec::<String>::new())),
        );
        assert_eq!(doc.blocks.len(), 0);

        doc.push(
            RuleBlock::show("Invalid PoE 1 keyword in PoE 2")
                .with_condition(Condition::LinkedSockets(CompareOp::Gte, 6)),
        );
        assert!(doc.render().is_err());

        let mut bad_token = FilterDocument::new(Game::Poe1);
        bad_token
            .blocks
            .push(
                RuleBlock::show("Quote injection").with_condition(Condition::BaseType {
                    exact: true,
                    values: vec!["Bad\"Quote".to_owned()],
                }),
            );
        assert!(bad_token.validate().is_err());

        let mut bad_inf = FilterDocument::new(Game::Poe1);
        bad_inf
            .blocks
            .push(
                RuleBlock::show("Invalid influence").with_condition(Condition::HasInfluence {
                    exact: false,
                    values: vec!["Shaper/Elder".to_owned()],
                }),
            );
        assert!(bad_inf.validate().is_err());

        let mut bad_font = FilterDocument::new(Game::Poe1);
        bad_font
            .blocks
            .push(RuleBlock::show("Bad font").with_styles([StyleAction::SetFontSize(99)]));
        assert!(bad_font.validate().is_err());
    }

    #[test]
    fn all_five_themes_compile_cleanly_for_both_games() {
        assert_eq!(FilterTheme::ALL.len(), 5);
        let p1_board = sample_poe1_board(true);
        let p2_board = sample_poe2_board(true);

        for theme in FilterTheme::ALL {
            for strictness in FilterStrictness::ALL {
                let mut p1 = FilterProfile::for_preset(Game::Poe1, strictness);
                p1.theme = theme;
                let out1 = compile_filter(&p1_board, &p1).unwrap();
                assert!(out1.rule_count > 10);

                let mut p2 = FilterProfile::for_preset(Game::Poe2, strictness);
                p2.theme = theme;
                let out2 = compile_filter(&p2_board, &p2).unwrap();
                assert!(out2.rule_count > 10);
            }
        }
    }

    fn fixture_item_classes(raw: &str) -> BTreeMap<String, String> {
        let json: serde_json::Value = serde_json::from_str(raw).unwrap();
        json.as_object()
            .unwrap()
            .iter()
            .filter_map(|(id, val)| {
                let name = val
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .trim();
                (!name.is_empty()).then(|| (id.clone(), name.to_owned()))
            })
            .collect()
    }

    #[test]
    fn fallback_class_map_matches_repoe_item_classes_fixtures() {
        for (game, raw) in [
            (
                Game::Poe1,
                include_str!("../../../../fixtures/items/item_classes.json"),
            ),
            (
                Game::Poe2,
                include_str!("../../../../fixtures/items/poe2_item_classes.json"),
            ),
        ] {
            let expected = fixture_item_classes(raw);
            let resolver = ClassResolver::new(game, &BTreeMap::new());
            for (id, name) in &expected {
                assert_eq!(
                    resolver.get(id),
                    Some(name.as_str()),
                    "{game:?} fallback class mismatch for {id}"
                );
            }
            for &(id, name) in crate::filter::class_map::fallback_table(game) {
                assert_eq!(
                    expected.get(id).map(String::as_str),
                    Some(name),
                    "{game:?} fallback entry ({id}, {name}) missing or mismatched in fixture"
                );
            }
        }
    }

    #[test]
    fn emitted_filter_classes_exist_in_repoe_fixtures() {
        let p1_valid_names: BTreeSet<String> =
            fixture_item_classes(include_str!("../../../../fixtures/items/item_classes.json"))
                .into_values()
                .collect();
        let p2_valid_names: BTreeSet<String> = fixture_item_classes(include_str!(
            "../../../../fixtures/items/poe2_item_classes.json"
        ))
        .into_values()
        .collect();
        let p1_board = sample_poe1_board(true);
        let p2_board = sample_poe2_board(true);
        let mut p1_emitted = BTreeSet::new();
        let mut p2_emitted = BTreeSet::new();
        for strictness in FilterStrictness::ALL {
            for leveling_enabled in [false, true] {
                for (game, board, valid_names) in [
                    (Game::Poe1, &p1_board, &p1_valid_names),
                    (Game::Poe2, &p2_board, &p2_valid_names),
                ] {
                    let mut profile = FilterProfile::for_preset(game, strictness);
                    profile.leveling.enabled = leveling_enabled;
                    let doc = build_filter_document(board, &profile).unwrap();
                    for block in &doc.blocks {
                        for cond in &block.conditions {
                            if let Condition::Class { values, .. } = cond {
                                for cls in values {
                                    assert!(
                                        valid_names.contains(cls),
                                        "{game:?} {strictness:?} (leveling={leveling_enabled}) emitted unknown Class \"{cls}\" in {:?}",
                                        block.comment
                                    );
                                    match game {
                                        Game::Poe1 => p1_emitted.insert(cls.clone()),
                                        Game::Poe2 => p2_emitted.insert(cls.clone()),
                                    };
                                }
                            }
                        }
                    }
                }
            }
        }

        // Positive check: renamed and split RePoE classes must actually emit (not silently drop).
        for expected in [
            "Body Armours",
            "One Hand Axes",
            "One Hand Maces",
            "One Hand Swords",
            "Rune Daggers",
            "Shields",
            "Thrusting One Hand Swords",
            "Two Hand Axes",
            "Two Hand Maces",
            "Two Hand Swords",
        ] {
            assert!(
                p1_emitted.contains(expected),
                "PoE 1 filters failed to emit expected Class \"{expected}\""
            );
        }
        for expected in [
            "Augment",
            "Body Armours",
            "Bucklers",
            "Charms",
            "Crest Shields",
            "Expedition Logbook",
            "Inscribed Ultimatum",
            "One Hand Maces",
            "Pinnacle Keys",
            "Quarterstaves",
            "Relics",
            "Skill Gems",
            "Support Gems",
            "Tablet",
            "Talismans",
            "Targes",
            "Tower Shields",
            "Traps",
            "Trial Coins",
            "Two Hand Maces",
            "Uncut Skill Gems",
            "Uncut Spirit Gems",
            "Uncut Support Gems",
            "Waystones",
        ] {
            assert!(
                p2_emitted.contains(expected),
                "PoE 2 filters failed to emit expected Class \"{expected}\""
            );
        }
        assert!(!p2_emitted.contains("Shields"));
        assert!(!p2_emitted.contains("Socketable"));
    }

    #[test]
    fn class_resolver_treats_non_empty_live_classes_as_authoritative() {
        // When live RePoE item_classes is populated, removed classes from the fallback table
        // must NOT leak through (e.g., if a future patch removes a class).
        let mut live = BTreeMap::new();
        live.insert("TowerShield".to_owned(), "Tower Shields".to_owned());
        live.insert("Buckler".to_owned(), "Bucklers".to_owned());
        let resolver = ClassResolver::new(Game::Poe2, &live);
        assert_eq!(resolver.get("TowerShield"), Some("Tower Shields"));
        assert_eq!(resolver.get("Buckler"), Some("Bucklers"));
        assert_eq!(resolver.get("CrestShield"), None);
        assert_eq!(resolver.get("Shield"), None);
    }

    #[test]
    fn salvage_mode_and_game_mismatch_behave_as_expected() {
        let board = sample_poe2_board(true);
        let mut p2 = FilterProfile::for_preset(Game::Poe2, FilterStrictness::LeagueStart);
        p2.poe2.salvage = SalvageMode::Show;
        let out = compile_filter(&board, &p2).unwrap();
        assert!(out.text.contains("8. Salvage — Socketed Gear"));
        assert!(!out.text.contains("Width <= 2"));

        let wrong = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        assert!(matches!(
            compile_filter(&board, &wrong),
            Err(FilterCompileError::GameMismatch { .. })
        ));
    }

    fn mk_catalog_entry(
        name: &str,
        item_class_id: &str,
        item_class_name: &str,
        drop_level: u8,
        defense_archetype: Option<&str>,
        weapon_archetype: Option<&str>,
    ) -> BaseItemCatalogEntry {
        BaseItemCatalogEntry {
            name: name.to_owned(),
            item_class_id: item_class_id.to_owned(),
            item_class_name: Some(item_class_name.to_owned()),
            drop_level,
            inventory_width: Some(2),
            inventory_height: Some(3),
            defense_archetype: defense_archetype.map(str::to_owned),
            weapon_archetype: weapon_archetype.map(str::to_owned),
            max_sockets: Some(4),
        }
    }

    fn block_has_base(block: &RuleBlock, base: &str) -> bool {
        block.conditions.iter().any(|c| match c {
            Condition::BaseType { values, .. } => values.iter().any(|v| v == base),
            _ => false,
        })
    }

    fn block_has_class(block: &RuleBlock, cls: &str) -> bool {
        block.conditions.iter().any(|c| match c {
            Condition::Class { values, .. } => values.iter().any(|v| v == cls),
            _ => false,
        })
    }

    fn sample_poe1_leveling_catalog() -> Vec<BaseItemCatalogEntry> {
        vec![
            mk_catalog_entry("Crude Bow", "Bow", "Bows", 1, None, Some("bow")),
            mk_catalog_entry("Short Bow", "Bow", "Bows", 5, None, Some("bow")),
            mk_catalog_entry("Grove Bow", "Bow", "Bows", 35, None, Some("bow")),
            mk_catalog_entry("Thicket Bow", "Bow", "Bows", 56, None, Some("bow")),
            mk_catalog_entry(
                "Rusted Sword",
                "One Hand Sword",
                "One Hand Swords",
                1,
                None,
                Some("one_hand_sword"),
            ),
            mk_catalog_entry(
                "Shabby Jerkin",
                "Body Armour",
                "Body Armours",
                2,
                Some("dex"),
                None,
            ),
            mk_catalog_entry(
                "Wild Leather",
                "Body Armour",
                "Body Armours",
                25,
                Some("dex"),
                None,
            ),
            mk_catalog_entry(
                "Plate Vest",
                "Body Armour",
                "Body Armours",
                2,
                Some("str"),
                None,
            ),
            mk_catalog_entry(
                "Small Life Flask",
                "LifeFlask",
                "Life Flasks",
                1,
                None,
                None,
            ),
            mk_catalog_entry(
                "Hallowed Life Flask",
                "LifeFlask",
                "Life Flasks",
                42,
                None,
                None,
            ),
        ]
    }

    fn sample_poe2_leveling_catalog() -> Vec<BaseItemCatalogEntry> {
        vec![
            mk_catalog_entry(
                "Wrapped Quarterstaff",
                "Warstaff",
                "Quarterstaves",
                1,
                None,
                Some("quarterstaff"),
            ),
            mk_catalog_entry(
                "Gothic Quarterstaff",
                "Warstaff",
                "Quarterstaves",
                33,
                None,
                Some("quarterstaff"),
            ),
            mk_catalog_entry(
                "Runic Talisman",
                "Talisman",
                "Talismans",
                10,
                None,
                Some("talisman"),
            ),
            mk_catalog_entry(
                "Wooden Club",
                "One Hand Mace",
                "One Hand Maces",
                1,
                None,
                Some("one_hand_mace"),
            ),
            mk_catalog_entry(
                "Leather Vest",
                "Body Armour",
                "Body Armours",
                4,
                Some("dex_int"),
                None,
            ),
            mk_catalog_entry(
                "Iron Cuirass",
                "Body Armour",
                "Body Armours",
                4,
                Some("str"),
                None,
            ),
            mk_catalog_entry(
                "Lesser Life Flask",
                "LifeFlask",
                "Life Flasks",
                1,
                None,
                None,
            ),
            mk_catalog_entry(
                "Greater Life Flask",
                "LifeFlask",
                "Life Flasks",
                30,
                None,
                None,
            ),
        ]
    }

    #[test]
    fn poe1_leveling_generates_repoe_bands_archetypes_links_rares_and_flasks() {
        let mut board = sample_poe1_board(true);
        board.base_catalog = sample_poe1_leveling_catalog();

        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Uber);
        profile.leveling.enabled = true;
        profile.leveling.weapon_archetypes = vec!["bow".to_owned()];
        profile.leveling.defense_archetypes = vec!["dex".to_owned()];
        profile.leveling.socket_colours = "ggb".to_owned();

        let doc = build_filter_document(&board, &profile).unwrap();
        let leveling_blocks: Vec<&RuleBlock> = doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("10b. Leveling"))
            })
            .collect();

        // Preferred 3-link socket colours block carries AreaLevel <= 45, LinkedSockets >= 3,
        // SocketGroup "GGB", and alert sound on the same block.
        let ggb = leveling_blocks
            .iter()
            .find(|b| {
                b.comment.as_deref() == Some("10b. Leveling — Preferred Socket Colours (GGB)")
            })
            .unwrap();
        assert!(
            ggb.conditions
                .contains(&Condition::AreaLevel(CompareOp::Lte, 45))
        );
        assert!(
            ggb.conditions
                .contains(&Condition::LinkedSockets(CompareOp::Gte, 3))
        );
        assert!(ggb.conditions.contains(&Condition::SocketGroup {
            exact: false,
            values: vec!["GGB".to_owned()],
        }));
        assert!(
            ggb.actions
                .iter()
                .any(|s| matches!(s, StyleAction::PlayAlertSound { .. }))
        );

        // Exact per-block band placement: Crude Bow -> <= 11, Short Bow -> <= 41,
        // Grove Bow -> <= 62, Thicket Bow -> <= 67; off-archetype Rusted Sword & Plate Vest absent.
        for (base, expected_max) in [
            ("Crude Bow", 11u16),
            ("Short Bow", 41u16),
            ("Grove Bow", 62u16),
            ("Thicket Bow", 67u16),
        ] {
            assert!(
                leveling_blocks.iter().any(|b| {
                    b.action == Action::Show
                        && b.conditions
                            .contains(&Condition::AreaLevel(CompareOp::Lte, expected_max))
                        && block_has_class(b, "Bows")
                        && block_has_base(b, base)
                }),
                "Expected {base} in AreaLevel <= {expected_max} Bows block"
            );
        }
        assert!(
            !leveling_blocks
                .iter()
                .any(|b| block_has_base(b, "Rusted Sword") || block_has_base(b, "Plate Vest"))
        );

        // Matching Rare Body Armours block includes dex bases and excludes Plate Vest.
        let rare_armour = leveling_blocks
            .iter()
            .find(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("10b. Leveling — Matching Rare Body Armours"))
            })
            .unwrap();
        assert!(
            rare_armour
                .conditions
                .contains(&Condition::Rarity(CompareOp::Exact, Rarity::Rare))
        );
        assert!(block_has_base(rare_armour, "Shabby Jerkin"));
        assert!(block_has_base(rare_armour, "Wild Leather"));
        assert!(!block_has_base(rare_armour, "Plate Vest"));

        // Rare Boots, Rings, Amulets, Belts always visible below 68; flasks & movement speed boots present.
        let text = doc.render().unwrap();
        let leveling_start = text.find("# 10b. Leveling").unwrap();
        let catch_all_pos = text.find("# 11. Safety Catch-All").unwrap();
        let leveling_slice = &text[leveling_start..catch_all_pos];
        assert!(leveling_slice.contains("HasExplicitMod \"Runner's\""));
        assert!(leveling_slice.contains("\"Utility Flasks\""));
        assert!(leveling_slice.contains("\"Small Life Flask\""));
        assert!(leveling_slice.contains("\"Hallowed Life Flask\""));
        assert!(leveling_slice.contains(
            "Class == \"Abyss Jewels\" \"Amulets\" \"Belts\" \"Boots\" \"Jewels\" \"Rings\""
        ));
    }

    #[test]
    fn poe1_leveling_two_link_socket_colours_caps_area_and_stays_silent() {
        let board = sample_poe1_board(true);
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.leveling.enabled = true;
        profile.leveling.socket_colours = "bb".to_owned();

        let doc = build_filter_document(&board, &profile).unwrap();
        let bb = doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("10b. Leveling — Preferred Socket Colours (BB)"))
            .unwrap();
        assert!(
            bb.conditions
                .contains(&Condition::AreaLevel(CompareOp::Lte, 24))
        );
        assert!(
            bb.conditions
                .contains(&Condition::LinkedSockets(CompareOp::Gte, 2))
        );
        assert!(
            !bb.actions
                .iter()
                .any(|s| matches!(s, StyleAction::PlayAlertSound { .. }))
        );
    }

    #[test]
    fn poe2_leveling_generates_repoe_bands_salvage_uncut_gems_charms_talisman_and_zero_poe1_syntax()
    {
        let mut board = sample_poe2_board(true);
        board.base_catalog = sample_poe2_leveling_catalog();

        let mut profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        profile.leveling.enabled = true;
        profile.leveling.weapon_archetypes = vec!["quarterstaff".to_owned(), "talisman".to_owned()];
        profile.leveling.defense_archetypes = vec!["dex_int".to_owned()];
        // PoE 1 socket_colours must be ignored cleanly in PoE 2.
        profile.leveling.socket_colours = "RGB".to_owned();

        let doc = build_filter_document(&board, &profile).unwrap();
        let text = doc.render().unwrap();
        for kw in POE1_ONLY_KEYWORDS {
            assert!(
                !text.contains(kw),
                "PoE 2 leveling emitted PoE 1 keyword {kw}"
            );
        }

        let leveling_blocks: Vec<&RuleBlock> = doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("10b. Leveling"))
            })
            .collect();

        // Per-block band verification: Wrapped Quarterstaff -> <= 39, Gothic -> <= 64, Runic Talisman -> <= 64.
        assert!(leveling_blocks.iter().any(|b| {
            b.conditions
                .contains(&Condition::AreaLevel(CompareOp::Lte, 39))
                && block_has_class(b, "Quarterstaves")
                && block_has_base(b, "Wrapped Quarterstaff")
        }));
        assert!(leveling_blocks.iter().any(|b| {
            b.conditions
                .contains(&Condition::AreaLevel(CompareOp::Lte, 64))
                && block_has_class(b, "Quarterstaves")
                && block_has_base(b, "Gothic Quarterstaff")
        }));
        assert!(leveling_blocks.iter().any(|b| {
            b.conditions
                .contains(&Condition::AreaLevel(CompareOp::Lte, 64))
                && block_has_class(b, "Talismans")
                && block_has_base(b, "Runic Talisman")
        }));
        assert!(
            !leveling_blocks
                .iter()
                .any(|b| block_has_base(b, "Wooden Club") || block_has_base(b, "Iron Cuirass"))
        );

        let leveling_start = text.find("# 10b. Leveling").unwrap();
        let catch_all_pos = text.find("# 11. Safety Catch-All").unwrap();
        let leveling_slice = &text[leveling_start..catch_all_pos];
        assert!(leveling_slice.contains("Sockets > 0"));
        assert!(leveling_slice.contains("Quality > 0"));
        assert!(
            leveling_slice
                .contains("\"Uncut Skill Gems\" \"Uncut Spirit Gems\" \"Uncut Support Gems\"")
        );
        assert!(leveling_slice.contains("\"Charms\""));
        assert!(leveling_slice.contains("\"Lesser Life Flask\""));
        assert!(leveling_slice.contains("\"Greater Life Flask\""));
        assert!(
            leveling_slice
                .contains("Class == \"Amulets\" \"Belts\" \"Boots\" \"Jewels\" \"Rings\"")
        );
    }

    #[test]
    fn leveling_respects_defense_offhand_filtering_and_gates_step10_league_start_shows() {
        // PoE 2: LeagueStart + empty weapons + dex defense must filter defensive offhands by defense
        // AND gate Step 10 Offhands / Top Endgame Bases to AreaLevel >= 65 so off-archetype rares
        // don't bypass Step 10b during campaign.
        let mut board = sample_poe2_board(true);
        board.base_catalog = vec![
            mk_catalog_entry(
                "Splintered Tower Shield",
                "TowerShield",
                "Tower Shields",
                12,
                Some("str"),
                Some("shield"),
            ),
            mk_catalog_entry(
                "Wooden Buckler",
                "Buckler",
                "Bucklers",
                12,
                Some("dex"),
                Some("buckler"),
            ),
            mk_catalog_entry(
                "Expert Cuirass",
                "Body Armour",
                "Body Armours",
                62,
                Some("str"),
                None,
            ),
        ];
        let mut profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::LeagueStart);
        profile.leveling.enabled = true;
        profile.leveling.defense_archetypes = vec!["dex".to_owned()];

        let doc = build_filter_document(&board, &profile).unwrap();

        // Step 10 Offhands and Top Endgame Bases must be gated to AreaLevel >= 65.
        let step10_offhands = doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("10. Plain Rares — Offhands"))
            .unwrap();
        assert!(
            step10_offhands
                .conditions
                .contains(&Condition::AreaLevel(CompareOp::Gte, 65))
        );
        let step10_top = doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("10. Plain Rares — Top Endgame Bases"))
            .unwrap();
        assert!(
            step10_top
                .conditions
                .contains(&Condition::AreaLevel(CompareOp::Gte, 65))
        );

        // 10b Rare Weapons must NOT include defensive offhands when selected_weapons is empty.
        let rare_weapons = doc
            .blocks
            .iter()
            .find(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("10b. Leveling — Rare Weapons"))
            })
            .unwrap();
        assert!(!block_has_class(rare_weapons, "Tower Shields"));
        assert!(!block_has_class(rare_weapons, "Crest Shields"));
        assert!(!block_has_class(rare_weapons, "Targes"));
        assert!(!block_has_class(rare_weapons, "Bucklers"));
        assert!(!block_has_class(rare_weapons, "Foci"));

        // Matching Rare Bucklers includes Wooden Buckler, while str Splintered Tower Shield is excluded.
        assert!(doc.blocks.iter().any(|b| {
            b.comment
                .as_deref()
                .is_some_and(|c| c.starts_with("10b. Leveling — Matching Rare Bucklers"))
                && block_has_base(b, "Wooden Buckler")
        }));
        assert!(!doc.blocks.iter().any(|b| {
            b.comment
                .as_deref()
                .is_some_and(|c| c.starts_with("10b. Leveling"))
                && block_has_base(b, "Splintered Tower Shield")
        }));
    }

    #[test]
    fn leveling_cold_start_empty_base_catalog_falls_back_cleanly_for_both_games() {
        for (mut board, game, weapon_slug, expected_class, max_area) in [
            (sample_poe1_board(true), Game::Poe1, "wand", "Wands", 67u16),
            (
                sample_poe2_board(true),
                Game::Poe2,
                "crossbow",
                "Crossbows",
                64u16,
            ),
        ] {
            board.base_catalog.clear();
            let mut profile = FilterProfile::for_preset(game, FilterStrictness::Standard);
            profile.leveling.enabled = true;
            profile.leveling.weapon_archetypes = vec![weapon_slug.to_owned()];
            profile.leveling.defense_archetypes = vec!["int".to_owned()];

            let doc = build_filter_document(&board, &profile).unwrap();
            let text = doc.render().unwrap();
            assert!(text.contains("10b. Leveling — Gear Progression Fallback"));
            assert!(text.contains("10b. Leveling — Flasks Progression Fallback"));
            assert!(text.contains("10b. Leveling — Rare Armour Fallback"));
            assert!(doc.blocks.iter().any(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("10b. Leveling — Gear Progression Fallback"))
                    && b.conditions
                        .contains(&Condition::AreaLevel(CompareOp::Lte, max_area))
                    && b.conditions
                        .contains(&Condition::DropLevel(CompareOp::Gte, 44))
                    && block_has_class(b, expected_class)
            }));
        }
    }

    fn assert_block_plate(block: &RuleBlock, plate: crate::filter::themes::PlateStyle) {
        assert!(
            block
                .actions
                .contains(&StyleAction::SetFontSize(plate.font_size)),
            "SetFontSize mismatch in {:?}",
            block.comment
        );
        assert!(
            block
                .actions
                .contains(&StyleAction::SetTextColor(plate.text)),
            "SetTextColor mismatch in {:?}",
            block.comment
        );
        if let Some(border) = plate.border {
            assert!(
                block.actions.contains(&StyleAction::SetBorderColor(border)),
                "SetBorderColor mismatch in {:?}",
                block.comment
            );
        }
        assert!(
            block
                .actions
                .contains(&StyleAction::SetBackgroundColor(plate.background)),
            "SetBackgroundColor mismatch in {:?}",
            block.comment
        );
        if let Some((color, temp)) = plate.beam {
            assert!(
                block
                    .actions
                    .contains(&StyleAction::PlayEffect { color, temp }),
                "PlayEffect mismatch in {:?}",
                block.comment
            );
        }
        if let Some((size, color, shape)) = plate.minimap {
            assert!(
                block
                    .actions
                    .contains(&StyleAction::MinimapIcon { size, color, shape }),
                "MinimapIcon mismatch in {:?}",
                block.comment
            );
        }
    }

    fn relative_luminance(c: crate::filter::ir::Rgba) -> f64 {
        fn channel(v: u8) -> f64 {
            let s = f64::from(v) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }

    fn composite_over(
        fg: crate::filter::ir::Rgba,
        backdrop: crate::filter::ir::Rgba,
    ) -> crate::filter::ir::Rgba {
        if fg.a == 255 {
            return fg;
        }
        let alpha = f64::from(fg.a) / 255.0;
        let inv = 1.0 - alpha;
        let blend = |f: u8, b: u8| -> u8 {
            let value = (f64::from(f) * alpha + f64::from(b) * inv).round();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                value.clamp(0.0, 255.0) as u8
            }
        };
        crate::filter::ir::Rgba::new(
            blend(fg.r, backdrop.r),
            blend(fg.g, backdrop.g),
            blend(fg.b, backdrop.b),
            255,
        )
    }

    fn contrast_ratio(fg: crate::filter::ir::Rgba, bg: crate::filter::ir::Rgba) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn check_plate_invariants(
        theme: FilterTheme,
        name: &str,
        plate: crate::filter::themes::PlateStyle,
    ) {
        let backdrops = [
            (
                "dark UI (#171513)",
                crate::filter::ir::Rgba::new(0x17, 0x15, 0x13, 255),
            ),
            (
                "mid-bright terrain (#968E80)",
                crate::filter::ir::Rgba::new(0x96, 0x8E, 0x80, 255),
            ),
        ];
        for (backdrop_name, backdrop) in backdrops {
            let composited_bg = composite_over(plate.background, backdrop);
            let composited_text = composite_over(plate.text, composited_bg);
            let ratio = contrast_ratio(composited_text, composited_bg);
            assert!(
                ratio >= 4.5,
                "{theme:?} {name} contrast over {backdrop_name} {ratio:.2} < 4.5"
            );
        }
        if let (Some((beam_color, _)), Some((_, map_color, _))) = (plate.beam, plate.minimap) {
            assert_eq!(
                beam_color, map_color,
                "{theme:?} {name} beam ({beam_color:?}) != minimap ({map_color:?})"
            );
        }
    }

    #[test]
    fn themes_enforce_group_identity_tier_ramp_subtype_accents_and_contrast() {
        use crate::filter::themes::DropGroup;

        for theme in FilterTheme::ALL {
            let pal = crate::filter::themes::palette(theme);

            // All 8 drop groups have distinct A-tier fills, strict S>A>B>C font sizes, and >= 4.5:1 contrast.
            let mut a_bgs = BTreeSet::new();
            for group in DropGroup::ALL {
                let r = pal.group(group);
                assert!(
                    a_bgs.insert((r.a.background.r, r.a.background.g, r.a.background.b)),
                    "{theme:?} duplicate A-tier background for {group:?}"
                );
                assert_eq!(
                    (r.s.font_size, r.a.font_size, r.b.font_size, r.c.font_size),
                    (45, 42, 38, 32)
                );
                assert!(r.c.border.is_some() && r.c.beam.is_none() && r.c.minimap.is_none());
                for (tier_name, plate) in [("S", r.s), ("A", r.a), ("B", r.b), ("C", r.c)] {
                    check_plate_invariants(theme, tier_name, plate);
                }
            }
            for (sub_name, plate) in [
                ("gear_rare", pal.gear_rare),
                ("gear_base", pal.gear_base),
                ("gear_base_low", pal.gear_base_low),
                ("gear_fractured", pal.gear_fractured),
                ("gear_influenced", pal.gear_influenced),
                ("gear_jewel", pal.gear_jewel),
                ("gear_jewel_low", pal.gear_jewel_low),
                ("gear_utility", pal.gear_utility),
                ("unique_ambig", pal.unique_ambig),
                ("unique_special", pal.unique_special),
                ("map_pinnacle", pal.map_pinnacle),
                ("map_special", pal.map_special),
                ("frag_scarab", pal.frag_scarab),
                ("frag_scarab_c", pal.frag_scarab_c),
                ("mat_delirium", pal.mat_delirium),
                ("mat_delirium_c", pal.mat_delirium_c),
                ("mat_omen", pal.mat_omen),
                ("mat_omen_c", pal.mat_omen_c),
                ("gem_vaal", pal.gem_vaal),
                ("gem_prestige", pal.gem_prestige),
                ("c_low", pal.c_low),
                ("gold", pal.gold),
                ("quest", pal.quest),
                ("catch_all", pal.catch_all),
            ] {
                check_plate_invariants(theme, sub_name, plate);
            }

            // Subtypes differentiate cleanly via accent borders within their parent group.
            assert_ne!(pal.frag_scarab.border, pal.fragments.b.border);
            assert_ne!(pal.frag_scarab_c.border, pal.fragments.c.border);
            assert_ne!(pal.mat_omen.border, pal.mats.b.border);
            assert_ne!(pal.mat_omen_c.border, pal.mats.c.border);
            assert_ne!(pal.mat_delirium.border, pal.mats.b.border);
            assert_ne!(pal.mat_delirium_c.border, pal.mats.c.border);
            assert_ne!(pal.gear_fractured.border, pal.gear_influenced.border);
            assert_ne!(pal.gear_jewel.border, pal.gear_base.border);
            assert_ne!(pal.gear_base.border, pal.gear.b.border);
            assert_ne!(pal.gear_base_low.border, pal.gear.c.border);
            assert_ne!(pal.gear_base_low.border, pal.gear_jewel_low.border);
            assert_eq!(pal.gear_base_low.font_size, 32);
            assert!(
                pal.gear_base_low.sound.is_none()
                    && pal.gear_base_low.beam.is_none()
                    && pal.gear_base_low.minimap.is_none()
            );
            assert_ne!(pal.unique_special.border, pal.unique_ambig.border);
            assert_ne!(pal.gem_vaal.border, pal.gems.b.border);
            assert_ne!(pal.gem_prestige.border, pal.gems.a.border);
            assert_ne!(pal.map_pinnacle.border, pal.maps.a.border);
            assert_ne!(pal.map_special.border, pal.maps.b.border);
            assert_ne!(pal.gear_rare.text, pal.currency.c.text);
            assert_ne!(pal.gear_rare.border, pal.currency.c.border);
        }
    }

    #[test]
    fn themes_quiet_rarity_tints_pass_contrast_and_stay_distinct() {
        for theme in FilterTheme::ALL {
            let pal = crate::filter::themes::palette(theme);
            assert_ne!(pal.quiet_magic_text, pal.gear_influenced.text);
            for (name, base) in [
                ("gear_base_low", pal.gear_base_low),
                ("gear_utility", pal.gear_utility),
                ("c_low", pal.c_low),
                ("gear_c_quiet", pal.gear.c.with_text(pal.gear_base_low.text)),
                (
                    "gear_jewel_low_quiet",
                    pal.gear_jewel_low.with_text(pal.gear_base_low.text),
                ),
            ] {
                let norm = pal.quiet_rarity_plate(base, Rarity::Normal);
                let magic = pal.quiet_rarity_plate(base, Rarity::Magic);
                let rare = pal.quiet_rarity_plate(base, Rarity::Rare);
                let uniq = pal.quiet_rarity_plate(base, Rarity::Unique);
                for plate in [norm, magic, rare, uniq] {
                    assert_eq!(plate.background, base.background);
                    assert_eq!(plate.border, base.border);
                    assert_eq!(plate.font_size, 32);
                    check_plate_invariants(theme, name, plate);
                }
                assert_ne!(norm.text, magic.text, "{theme:?} {name} normal == magic");
                assert_ne!(magic.text, rare.text, "{theme:?} {name} magic == rare");
                assert_ne!(norm.text, rare.text, "{theme:?} {name} normal == rare");
                assert_ne!(uniq.text, norm.text, "{theme:?} {name} unique == normal");
                assert_ne!(uniq.text, magic.text, "{theme:?} {name} unique == magic");
                assert_ne!(uniq.text, rare.text, "{theme:?} {name} unique == rare");
            }
        }
    }

    #[test]
    fn poe1_compiled_rules_preserve_group_and_subtype_plates_across_all_themes() {
        let mut p1_board = sample_poe1_board(true);
        let dr1 = p1_board.divine_rate.unwrap();
        for (name, cat, cls, val) in [
            (
                "Omen of Trichromatism",
                FilterCategory::Omen,
                "Stackable Currency",
                8.0,
            ),
            (
                "Omen of Return",
                FilterCategory::Omen,
                "Stackable Currency",
                1.0,
            ),
            (
                "Divination Scarab",
                FilterCategory::Scarab,
                "Map Fragments",
                6.0,
            ),
            ("Golden Oil", FilterCategory::Oil, "Stackable Currency", 8.0),
            ("Clear Oil", FilterCategory::Oil, "Stackable Currency", 1.0),
        ] {
            p1_board
                .items
                .push(mk_item(Game::Poe1, name, cat, cls, val, dr1, false));
        }

        for theme in FilterTheme::ALL {
            let pal = crate::filter::themes::palette(theme);
            let mut p1_profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
            p1_profile.theme = theme;
            let p1_doc = build_filter_document(&p1_board, &p1_profile).unwrap();

            for (base, expected) in [
                ("House of Mirrors", pal.cards.s),
                ("Horned Scarab of Bloodlines", pal.fragments.a),
                ("Divination Scarab", pal.frag_scarab),
                ("Golden Oil", pal.mat_delirium),
                ("Clear Oil", pal.mat_delirium_c),
                ("Omen of Trichromatism", pal.mat_omen),
                ("Omen of Return", pal.mat_omen_c),
                ("Stygian Vise", pal.gear_base),
            ] {
                let block = p1_doc
                    .blocks
                    .iter()
                    .find(|b| block_has_base(b, base))
                    .unwrap_or_else(|| panic!("missing block for {base}"));
                assert_block_plate(block, expected);
            }

            for (comment, expected) in [
                ("4. Protected — Replica Uniques", pal.unique_special),
                ("4. Protected Gear — Fractured", pal.gear_fractured),
                ("4. Protected Gear — Synthesised", pal.gear_influenced),
                ("4. Jewels — Rare Jewels & Abyss Jewels", pal.gear_jewel),
                ("4. Protected — Awakened Support Gems", pal.gem_prestige),
                ("5. Maps — Tier 17", pal.map_pinnacle),
                ("5. Maps — Blighted Maps", pal.map_special),
                ("8. Utility — Vaal Skill Gems", pal.gem_vaal),
            ] {
                let block = p1_doc
                    .blocks
                    .iter()
                    .find(|b| b.comment.as_deref() == Some(comment))
                    .unwrap_or_else(|| panic!("missing block {comment}"));
                assert_block_plate(block, expected);
            }
        }
    }

    #[test]
    fn poe2_c_tier_and_utility_stacks_preserve_group_and_subtype_plates() {
        let mut p2_board = sample_poe2_board(true);
        let dr = p2_board.divine_rate.unwrap();
        for (n, c, cl, v) in [
            (
                "Greater Essence of Thawing",
                FilterCategory::Essence,
                "Stackable Currency",
                2.5,
            ),
            (
                "Artificer's Shard",
                FilterCategory::Currency,
                "Stackable Currency",
                2.0,
            ),
            (
                "Greater Iron Rune",
                FilterCategory::Socketable,
                "Augment",
                2.0,
            ),
            (
                "Cheap Fragment",
                FilterCategory::Fragment,
                "Map Fragments",
                2.0,
            ),
            (
                "Distilled Ire",
                FilterCategory::Delirium,
                "Stackable Currency",
                2.0,
            ),
        ] {
            p2_board
                .items
                .push(mk_item(Game::Poe2, n, c, cl, v, dr, false));
        }

        for theme in FilterTheme::ALL {
            let pal = crate::filter::themes::palette(theme);
            let mut p2_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
            p2_profile.theme = theme;
            let p2_doc = build_filter_document(&p2_board, &p2_profile).unwrap();
            for (comment, item, plate) in [
                (
                    "8. Economy — C · Essence / Mats",
                    "Greater Essence of Thawing",
                    pal.mats.c,
                ),
                (
                    "8. Economy — C · Oil / Delirium",
                    "Distilled Ire",
                    pal.mat_delirium_c,
                ),
                (
                    "8. Economy — C · Currency",
                    "Artificer's Shard",
                    pal.currency.c,
                ),
                (
                    "8. Economy — C · Card / Core",
                    "Greater Iron Rune",
                    pal.cards.c,
                ),
                (
                    "8. Economy — C · Fragments",
                    "Cheap Fragment",
                    pal.fragments.c,
                ),
            ] {
                let block = p2_doc
                    .blocks
                    .iter()
                    .find(|b| b.comment.as_deref() == Some(comment) && block_has_base(b, item))
                    .unwrap_or_else(|| panic!("missing {comment} block for {item}"));
                assert_block_plate(block, plate);
            }

            let util_stack = p2_doc
                .blocks
                .iter()
                .find(|b| {
                    b.comment
                        .as_deref()
                        .is_some_and(|c| c.starts_with("7. Utility Currency Stacks"))
                        && block_has_base(b, "Orb of Augmentation")
                })
                .expect("utility stack rescue block must exist");
            assert_block_plate(util_stack, pal.currency.c);
        }
    }

    #[test]
    fn poe2_floors_greater_and_perfect_transmutation_and_augmentation() {
        let mut board = sample_poe2_board(true);
        let dr = board.divine_rate.unwrap();
        let entries = [
            ("Greater Orb of Transmutation", 0.6),
            ("Greater Orb of Augmentation", 0.5),
            ("Artificer's Orb", 7.0),
            ("Perfect Orb of Transmutation", 8.0),
            ("Perfect Orb of Augmentation", 30.0),
        ];
        board.items.extend(entries.into_iter().map(|(n, v)| {
            mk_item(
                Game::Poe2,
                n,
                FilterCategory::Currency,
                "Stackable Currency",
                v,
                dr,
                false,
            )
        }));

        let profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let doc = build_filter_document(&board, &profile).unwrap();
        let text = doc.render().unwrap();

        let b_floor = doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("6. Immutable B-Floor Currency"))
            .unwrap();
        assert!(block_has_base(b_floor, "Exalted Orb"));
        assert!(!block_has_base(b_floor, "Greater Orb of Transmutation"));
        assert!(!block_has_base(b_floor, "Greater Orb of Augmentation"));
        assert!(!block_has_base(b_floor, "Artificer's Orb"));

        let a_floor = doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("3. Immutable A-Floor Currency"))
            .unwrap();
        assert!(block_has_base(a_floor, "Perfect Orb of Transmutation"));
        assert!(block_has_base(a_floor, "Perfect Orb of Augmentation"));
        assert!(!block_has_base(a_floor, "Arcanist's Etcher"));
        assert!(!block_has_base(a_floor, "Glassblower's Bauble"));

        // Trimmed low orbs (`Greater Orb of Transmutation/Augmentation` < 1.0 ex on Standard)
        // are rescued in Step 7 stacks and hidden as singles in Step 9; `Artificer's Orb` (7 ex)
        // tiers dynamically into Economy B-tier.
        let stack_pos = text.find("# 7. Utility Currency Stacks (>= 2)").unwrap();
        let hide_pos = text.find("# 9. Economy — Hide Below Threshold").unwrap();
        assert!(stack_pos < hide_pos);
        assert!(text[stack_pos..hide_pos].contains("\"Greater Orb of Transmutation\""));
        assert!(text[stack_pos..hide_pos].contains("\"Greater Orb of Augmentation\""));
        assert!(text[hide_pos..].contains("\"Greater Orb of Transmutation\""));
        assert!(text[hide_pos..].contains("\"Greater Orb of Augmentation\""));
        assert!(!doc.blocks.iter().any(|b| {
            b.comment
                .as_deref()
                .is_some_and(|c| c.starts_with("3. Economy — A · High"))
                && block_has_base(b, "Perfect Orb of Augmentation")
        }));
        assert!(!doc.blocks.iter().any(|b| {
            b.comment.as_deref() == Some("6. Economy — B · Currency")
                && block_has_base(b, "Perfect Orb of Transmutation")
        }));
        assert!(doc.blocks.iter().any(|b| {
            b.comment.as_deref() == Some("6. Economy — B · Currency")
                && block_has_base(b, "Artificer's Orb")
        }));
    }

    #[test]
    fn poe2_dedups_static_rules_and_keeps_upward_promotions() {
        let mut board = sample_poe2_board(true);
        let dr = board.divine_rate.unwrap();
        let items = [
            ("Orb of Annulment", "Stackable Currency", 30.0),
            ("Greater Chaos Orb", "Stackable Currency", 150.0),
            ("Vaal Orb", "Stackable Currency", 40.0),
            ("Origin Core", "Pinnacle Keys", 150.0),
            ("Expedition Logbook", "Expedition Logbook", 8.0),
        ];
        board.items.extend(
            items.into_iter().map(|(n, cl, v)| {
                mk_item(Game::Poe2, n, FilterCategory::Currency, cl, v, dr, false)
            }),
        );

        let profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let doc = build_filter_document(&board, &profile).unwrap();

        assert!(!doc.blocks.iter().any(|b| {
            b.comment
                .as_deref()
                .is_some_and(|c| c.starts_with("3. Economy — A · High"))
                && block_has_base(b, "Orb of Annulment")
        }));
        assert!(!doc.blocks.iter().any(|b| {
            b.comment.as_deref() == Some("6. Economy — B · Currency")
                && block_has_base(b, "Expedition Logbook")
        }));
        assert!(!doc.blocks.iter().any(|b| {
            b.comment
                .as_deref()
                .is_some_and(|c| c.starts_with("3. Economy"))
                && block_has_base(b, "Origin Core")
        }));

        // Upward promotion above floor still works: Greater Chaos -> S-tier, Vaal Orb -> A-tier.
        assert!(doc.blocks.iter().any(|b| {
            b.comment.as_deref() == Some("3. Economy — S · Tink (Currency)")
                && block_has_base(b, "Greater Chaos Orb")
        }));
        assert!(doc.blocks.iter().any(|b| {
            b.comment.as_deref() == Some("3. Economy — A · High (Currency)")
                && block_has_base(b, "Vaal Orb")
        }));
    }

    #[test]
    fn poe2_strips_level_suffixed_uncut_gems_and_breach_ring_dup() {
        let mut board = sample_poe2_board(true);
        let dr = board.divine_rate.unwrap();
        for (n, cl, v) in [
            ("Uncut Skill Gem (Level 20)", "Uncut Skill Gems", 200.0),
            ("Uncut Spirit Gem (Level 8)", "Uncut Spirit Gems", 40.0),
        ] {
            board.items.push(mk_item(
                Game::Poe2,
                n,
                FilterCategory::Gem,
                cl,
                v,
                dr,
                false,
            ));
        }

        let profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let doc = build_filter_document(&board, &profile).unwrap();
        let text = doc.render().unwrap();

        let clean_blocks: Vec<&RuleBlock> = doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("4. PoE 2 Clean Crafting Bases"))
            })
            .collect();
        assert_ne!(clean_blocks.len(), 0);
        assert!(
            clean_blocks
                .iter()
                .all(|b| !block_has_base(b, "Breach Ring"))
        );
        assert!(!text.contains("Uncut Skill Gem (Level 20)"));
        assert!(!text.contains("Uncut Spirit Gem (Level 8)"));
    }

    #[test]
    fn poe2_leveling_and_uber_ignore_dnt_dev_placeholders() {
        let mut board = sample_poe2_board(true);
        board.crafting_bases.push(CraftingBaseEntry {
            base_type: "[DNT] Banded Flail".to_owned(),
            item_class: Some("Bows".to_owned()),
            min_item_level: 82,
            influence: None,
            base_value: None,
            divine_value: None,
            listings: None,
            thin: false,
            drop_level: Some(90),
            defense_archetype: None,
            weapon_archetype: Some("bow".to_owned()),
            is_top_tier: true,
        });
        for (n, cid, cname, dl, def, wep) in [
            (
                "[DNT-UNUSED] Unused Staff",
                "Staff",
                "Staves",
                78,
                None,
                Some("staff"),
            ),
            (
                "[DNT] Dev Flask",
                "LifeFlask",
                "Life Flasks",
                20,
                None,
                None,
            ),
            (
                "[DNT] Dev Plate",
                "Body Armour",
                "Body Armours",
                20,
                Some("str"),
                None,
            ),
            ("[DNT] Dev Bow", "Bow", "Bows", 20, None, Some("bow")),
            ("Shortbow", "Bow", "Bows", 1, None, Some("bow")),
            (
                "Lesser Life Flask",
                "LifeFlask",
                "Life Flasks",
                1,
                None,
                None,
            ),
            (
                "Rusted Cuirass",
                "Body Armour",
                "Body Armours",
                1,
                Some("str"),
                None,
            ),
        ] {
            board
                .base_catalog
                .push(mk_catalog_entry(n, cid, cname, dl, def, wep));
        }

        let mut profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        profile.leveling.enabled = true;
        profile.leveling.weapon_archetypes = vec!["bow".to_owned()];
        profile.leveling.defense_archetypes = vec!["str".to_owned()];
        let text = compile_filter(&board, &profile).unwrap().text;
        assert!(!text.contains("[DNT]"));
        assert!(!text.contains("[DNT-UNUSED]"));

        // Opt-in `TopGear82Plus` ignores `[DNT]` drop_level 90 so `Expert Dualstring Bow` (78) stays selected.
        let mut uber = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        uber.poe2.clean_crafting_bases = Poe2CraftingBaseMode::TopGear82Plus;
        let uber_text = compile_filter(&board, &uber).unwrap().text;
        assert!(uber_text.contains("\"Expert Dualstring Bow\""));
        assert!(!uber_text.contains("[DNT]"));
    }

    #[test]
    fn poe1_compiler_skips_composite_gems_placeholder_map_bases_and_step2_duplicates() {
        let mut board = sample_poe1_board(true);
        let dr = board.divine_rate.unwrap();
        board.items.extend([
            mk_item(
                Game::Poe1,
                "Vaal Spark (Spark of the Nova)",
                FilterCategory::Gem,
                "Skill Gems",
                300.0,
                dr,
                false,
            ),
            mk_item(
                Game::Poe1,
                "Simulacrum",
                FilterCategory::Fragment,
                "Map Fragments",
                200.0,
                dr,
                false,
            ),
            mk_item(
                Game::Poe1,
                "Eldritch Chaos Orb",
                FilterCategory::Currency,
                "Stackable Currency",
                40.0,
                dr,
                false,
            ),
        ]);
        board.unique_bases.push(UniqueBaseGroup {
            base_type: "Map (Tier 16)".to_owned(),
            item_class: Some("Maps".to_owned()),
            unique_names: vec!["Cortex".to_owned(), "Doryani's Machinarium".to_owned()],
            min_base_value: Some(50.0),
            max_base_value: Some(150.0),
            min_divine_value: Some(50.0 / dr),
            max_divine_value: Some(1.0),
            is_ambiguous: true,
            has_unpriced_unique: false,
            thin: false,
            is_jewel: false,
            corrupted_price_only: false,
        });

        let profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        let doc = build_filter_document(&board, &profile).unwrap();
        let text = doc.render().unwrap();

        assert!(!text.contains("Vaal Spark (Spark of the Nova)"));
        assert!(!text.contains("Map (Tier 16)"));
        assert!(!doc.blocks.iter().any(|b| {
            b.comment
                .as_deref()
                .is_some_and(|c| c.starts_with("3. Economy"))
                && (block_has_base(b, "Simulacrum") || block_has_base(b, "Eldritch Chaos Orb"))
        }));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe2_jewels_exceptional_marquee_charms_waystones_and_cut_gems() {
        let mut board = sample_poe2_board(true);
        let dr = board.divine_rate.unwrap();
        // Add a B-tier Lineage Support Gem (15ex = B-tier on Standard/Strict).
        board.items.push(mk_item(
            Game::Poe2,
            "Atalui's Bloodletting",
            FilterCategory::Gem,
            "Support Gems",
            15.0,
            dr,
            false,
        ));
        // Add low-drop_level implicit-driven bases (Quiver with weapon_archetype: None to verify
        // item_class fallback on opt-in TopGear82Plus, plus Sceptre & Wand).
        for (base, cls, arch_opt, dl) in [
            ("Primed Quiver", "Quivers", None, 24u8),
            ("Rattling Sceptre", "Sceptres", Some("sceptre"), 1u8),
            ("Attuned Wand", "Wands", Some("wand"), 10u8),
        ] {
            board.crafting_bases.push(CraftingBaseEntry {
                base_type: base.to_owned(),
                item_class: Some(cls.to_owned()),
                min_item_level: 81,
                influence: None,
                base_value: None,
                divine_value: None,
                listings: None,
                thin: false,
                drop_level: Some(dl),
                defense_archetype: None,
                weapon_archetype: arch_opt.map(str::to_owned),
                is_top_tier: true,
            });
            board.base_catalog.push(mk_catalog_entry(
                base,
                match cls {
                    "Quivers" => "Quiver",
                    "Sceptres" => "Sceptre",
                    _ => "Wand",
                },
                cls,
                dl,
                None,
                arch_opt,
            ));
        }

        // Standard & Strict: Rare AND Normal/Magic Jewels, Quality > 20, Socketed jewellery,
        // Instance Local Items, Unique Waystones, Breach Rings 75+, Rare Marquee Jewellery,
        // implicit-driven bases, Marquee Charms, Quality Flasks/Charms, and B-tier/Cut Gems.
        for strictness in [
            FilterStrictness::LeagueStart,
            FilterStrictness::Standard,
            FilterStrictness::Strict,
        ] {
            let profile = FilterProfile::for_preset(Game::Poe2, strictness);
            let doc = build_filter_document(&board, &profile).unwrap();
            let text = doc.render().unwrap();

            let rare_jewel_pos = text.find("# 4. Jewels — Rare Jewels").unwrap();
            let magic_jewel_pos = text.find("# 4. Jewels — Normal & Magic Jewels").unwrap();
            let hide_gear_pos = text
                .find("# 10. Endgame — Hide Remaining Plain Normal/Magic/Rare Gear")
                .unwrap();
            assert!(rare_jewel_pos < hide_gear_pos);
            assert!(magic_jewel_pos < hide_gear_pos);

            // Step 2: Over-Quality > 20%, 0-socket slots >= 1 (Rarity <= Rare so S · Tink Uniques stay S),
            // Instance Local Items; Step 4 protects Exceptional Uniques below Step 3 S-tier uniques.
            assert!(text.contains("# 2. Protected Exceptional — Over-Quality (> 20%)"));
            assert!(text.contains("Quality > 20"));
            assert!(!text.contains("Quality >= 25"));
            assert!(
                text.contains(
                    "# 2. Protected Exceptional — Socketed Jewellery & Quivers (1+ Socket)"
                )
            );
            assert!(text.contains("# 2. Protected — Instance Local Items"));
            let s_uniq_pos = text.find("# 3. Economy — S · Tink Uniques").unwrap();
            let exc_uniq_pos = text
                .find("# 4. Protected Exceptional — Unique Over-Quality (> 20%)")
                .unwrap();
            let exc_uniq_sock_pos = text
                .find(
                    "# 4. Protected Exceptional — Unique Socketed Jewellery & Quivers (1+ Socket)",
                )
                .unwrap();
            assert!(s_uniq_pos < exc_uniq_pos);
            assert!(exc_uniq_pos < exc_uniq_sock_pos);
            let step2_over_q = doc
                .blocks
                .iter()
                .find(|b| {
                    b.comment.as_deref() == Some("2. Protected Exceptional — Over-Quality (> 20%)")
                })
                .unwrap();
            assert!(
                step2_over_q
                    .conditions
                    .contains(&Condition::Rarity(CompareOp::Lte, Rarity::Rare))
            );

            // Step 4: Rare Marquee Jewellery & Clean Crafting Bases kept visible.
            assert!(text.contains("4. PoE 2 Crafting — Rare Marquee Jewellery"));
            assert!(text.contains("4. PoE 2 Crafting — Breach Rings (ilvl 75+)"));
            let clean_blocks: Vec<&RuleBlock> = doc
                .blocks
                .iter()
                .filter(|b| {
                    b.comment
                        .as_deref()
                        .is_some_and(|c| c.starts_with("4. PoE 2 Clean Crafting Bases"))
                })
                .collect();
            assert_ne!(clean_blocks.len(), 0);
            assert!(
                clean_blocks
                    .iter()
                    .any(|b| block_has_base(b, "Stellar Amulet")),
                "missing marquee jewellery across clean crafting base blocks for {strictness:?}"
            );
            for equipment_base in ["Primed Quiver", "Rattling Sceptre", "Attuned Wand"] {
                let present = clean_blocks
                    .iter()
                    .any(|b| block_has_base(b, equipment_base));
                if strictness == FilterStrictness::LeagueStart {
                    assert!(present, "missing {equipment_base} on LeagueStart All80Plus");
                } else {
                    assert!(
                        !present,
                        "{equipment_base} should not appear by default on {strictness:?}"
                    );
                }
            }

            // Step 5: Unique Waystones above any Waystone tier hide.
            let unique_ws_pos = text.find("# 5. Waystones — Unique Waystones").unwrap();
            if let Some(hide_ws_pos) = text.find("# 5. Waystones — Hide Below Tier") {
                assert!(unique_ws_pos < hide_ws_pos);
            }

            // Step 6 B-tier Lineage Support Gem appears ABOVE Step 8 Cut Gems fallback.
            let b_gems_pos = text.find("# 6. Economy — B · Gems").unwrap();
            let cut_gems_pos = text.find("# 8. Gems — Cut & Lineage Support Gems").unwrap();
            assert!(b_gems_pos < cut_gems_pos);
            assert!(text[b_gems_pos..cut_gems_pos].contains("\"Atalui's Bloodletting\""));

            // Step 8: Marquee Charms & Quality Flasks/Charms shown.
            assert!(text.contains("# 8. Utility — Quality Flasks & Charms (>= 15%)"));
            assert!(text.contains("# 8. Utility — Marquee Charms"));
        }

        // Strict `Top Bases` rare rule includes low-drop_level implicit-driven bases.
        let strict_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        let strict_doc = build_filter_document(&board, &strict_profile).unwrap();
        let top_rares = strict_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("10. Plain Rares — Top Bases (ilvl 82+)"))
            .unwrap();
        assert!(block_has_base(top_rares, "Primed Quiver"));
        assert!(block_has_base(top_rares, "Rattling Sceptre"));
        assert!(block_has_base(top_rares, "Attuned Wand"));

        // Uber: Rare Jewels and Corrupted Magic Jewels still show, uncorrupted Magic Jewels hide,
        // Rare Marquee Jewellery and marquee clean jewellery stay visible, charms/flasks hide.
        let uber_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        let uber_doc = build_filter_document(&board, &uber_profile).unwrap();
        let uber_text = uber_doc.render().unwrap();
        assert!(uber_text.contains("# 4. Jewels — Rare Jewels"));
        assert!(uber_text.contains("# 4. Jewels — Corrupted Magic Jewels"));
        assert!(!uber_text.contains("# 4. Jewels — Normal & Magic Jewels"));
        assert!(uber_text.contains("4. PoE 2 Crafting — Rare Marquee Jewellery (ilvl 82+)"));
        assert!(!uber_text.contains("4. PoE 2 Crafting — Breach Rings (ilvl 75+)"));
        assert!(!uber_text.contains("# 8. Utility — Marquee Charms"));
        let uber_clean: Vec<&RuleBlock> = uber_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("4. PoE 2 Clean Crafting Bases"))
            })
            .collect();
        assert_eq!(uber_clean.len(), 2);
        assert!(
            uber_clean
                .iter()
                .all(|b| block_has_base(b, "Amethyst Ring"))
        );
        assert!(
            uber_clean
                .iter()
                .all(|b| !block_has_base(b, "Primed Quiver"))
        );

        // Opt-in TopGear82Plus keeps implicit-driven bases (Quiver, Sceptre, Wand).
        let mut opt_in_profile = uber_profile;
        opt_in_profile.poe2.clean_crafting_bases = Poe2CraftingBaseMode::TopGear82Plus;
        let opt_in_doc = build_filter_document(&board, &opt_in_profile).unwrap();
        let opt_in_clean: Vec<&RuleBlock> = opt_in_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("4. PoE 2 Clean Crafting Bases"))
            })
            .collect();
        assert_eq!(opt_in_clean.len(), 2);
        for expected_base in ["Primed Quiver", "Rattling Sceptre", "Attuned Wand"] {
            assert!(
                opt_in_clean
                    .iter()
                    .all(|b| block_has_base(b, expected_base))
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe2_clean_crafting_bases_restrict_presets_and_differentiate_quiet_rarities() {
        let mut board = sample_poe2_board(true);
        board.crafting_bases.extend([
            CraftingBaseEntry {
                base_type: "Omen Sceptre".to_owned(),
                item_class: Some("Sceptres".to_owned()),
                min_item_level: 81,
                influence: None,
                base_value: None,
                divine_value: None,
                listings: None,
                thin: false,
                drop_level: Some(25),
                defense_archetype: None,
                weapon_archetype: Some("sceptre".to_owned()),
                is_top_tier: true,
            },
            CraftingBaseEntry {
                base_type: "Jade Talisman".to_owned(),
                item_class: Some("Talismans".to_owned()),
                min_item_level: 82,
                influence: None,
                base_value: None,
                divine_value: None,
                listings: None,
                thin: false,
                drop_level: Some(77),
                defense_archetype: None,
                weapon_archetype: Some("talisman".to_owned()),
                is_top_tier: true,
            },
            CraftingBaseEntry {
                base_type: "Golden Targe".to_owned(),
                item_class: Some("Targes".to_owned()),
                min_item_level: 82,
                influence: None,
                base_value: None,
                divine_value: None,
                listings: None,
                thin: false,
                drop_level: Some(75),
                defense_archetype: Some("str_dex".to_owned()),
                weapon_archetype: None,
                is_top_tier: true,
            },
        ]);

        // Standard (`Jewellery81Plus`): marquee jewellery only at ilvl 81+, split into Magic/Normal
        // quiet `gear_base_low` plates (32px, silent, no beam/minimap) across all themes.
        for theme in FilterTheme::ALL {
            let pal = crate::filter::themes::palette(theme);
            let mut std_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
            std_profile.theme = theme;
            let doc = build_filter_document(&board, &std_profile).unwrap();

            let clean_magic = doc
                .blocks
                .iter()
                .find(|b| {
                    b.comment.as_deref()
                        == Some("4. PoE 2 Clean Crafting Bases (Normal/Magic, ilvl 81+) [Magic]")
                })
                .expect("expected ilvl 81+ Magic clean crafting bases block on Standard");
            let clean_normal = doc
                .blocks
                .iter()
                .find(|b| {
                    b.comment.as_deref()
                        == Some("4. PoE 2 Clean Crafting Bases (Normal/Magic, ilvl 81+) [Normal]")
                })
                .expect("expected ilvl 81+ Normal clean crafting bases block on Standard");

            for (block, rarity) in [(clean_magic, Rarity::Magic), (clean_normal, Rarity::Normal)] {
                assert!(
                    block
                        .conditions
                        .contains(&Condition::Rarity(CompareOp::Exact, rarity))
                );
                assert!(
                    block
                        .conditions
                        .contains(&Condition::ItemLevel(CompareOp::Gte, 81))
                );
                assert!(block_has_base(block, "Stellar Amulet"));
                assert!(block_has_base(block, "Amethyst Ring"));
                assert!(!block_has_base(block, "Golden Targe"));
                assert!(!block_has_base(block, "Jade Talisman"));
                assert!(!block_has_base(block, "Omen Sceptre"));
                assert!(!block_has_base(block, "Expert Dualstring Bow"));
                assert_block_plate(block, pal.quiet_rarity_plate(pal.gear_base_low, rarity));
                assert!(
                    !block
                        .actions
                        .iter()
                        .any(|s| matches!(s, StyleAction::PlayAlertSound { .. }))
                );
                assert!(
                    !block
                        .actions
                        .iter()
                        .any(|s| matches!(s, StyleAction::PlayEffect { .. }))
                );
                assert!(
                    !block
                        .actions
                        .iter()
                        .any(|s| matches!(s, StyleAction::MinimapIcon { .. }))
                );
            }

            // Quiet Breach Rings (75+) differentiate Rare / Magic / Normal text on the gear.c plate.
            let quiet_breach = pal.gear.c.with_text(pal.gear_base_low.text);
            for (suffix, rarity) in [
                ("[Rare]", Rarity::Rare),
                ("[Magic]", Rarity::Magic),
                ("[Normal]", Rarity::Normal),
            ] {
                let target = format!("4. PoE 2 Crafting — Breach Rings (ilvl 75+) {suffix}");
                let block = doc
                    .blocks
                    .iter()
                    .find(|b| b.comment.as_deref() == Some(target.as_str()))
                    .unwrap_or_else(|| panic!("missing {target}"));
                assert_block_plate(block, pal.quiet_rarity_plate(quiet_breach, rarity));
            }

            // Prominent bases (Breach Rings ilvl 81+, Exotic, Chancing) retain `gear_base` with sound.
            for prefix in [
                "4. PoE 2 Crafting — Breach Rings (ilvl 81+)",
                "4. Protected Gear — Exotic & Kalandra Bases",
                "4. PoE 2 Chancing White Bases",
            ] {
                let block = doc
                    .blocks
                    .iter()
                    .find(|b| b.comment.as_deref().is_some_and(|c| c.starts_with(prefix)))
                    .unwrap_or_else(|| panic!("missing {prefix}"));
                assert_block_plate(block, pal.gear_base);
                assert!(
                    block
                        .actions
                        .iter()
                        .any(|s| matches!(s, StyleAction::PlayAlertSound { .. }))
                );
            }
        }

        // League Start (`All80Plus`): keeps broad equipment bases plus marquee jewellery at ilvl 80+.
        let ls = FilterProfile::for_preset(Game::Poe2, FilterStrictness::LeagueStart);
        let ls_doc = build_filter_document(&board, &ls).unwrap();
        let ls_blocks: Vec<&RuleBlock> = ls_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("4. PoE 2 Clean Crafting Bases"))
            })
            .collect();
        assert_eq!(ls_blocks.len(), 2);
        for block in &ls_blocks {
            assert!(
                block
                    .conditions
                    .contains(&Condition::ItemLevel(CompareOp::Gte, 80))
            );
            assert!(block_has_base(block, "Omen Sceptre"));
            assert!(block_has_base(block, "Jade Talisman"));
            assert!(block_has_base(block, "Golden Targe"));
            assert!(block_has_base(block, "Stellar Amulet"));
        }

        // Strict and Uber (`Jewellery82Plus`): marquee jewellery only at ilvl 82+.
        for strictness in [FilterStrictness::Strict, FilterStrictness::Uber] {
            let prof = FilterProfile::for_preset(Game::Poe2, strictness);
            let doc = build_filter_document(&board, &prof).unwrap();
            let blocks: Vec<&RuleBlock> = doc
                .blocks
                .iter()
                .filter(|b| {
                    b.comment
                        .as_deref()
                        .is_some_and(|c| c.starts_with("4. PoE 2 Clean Crafting Bases"))
                })
                .collect();
            assert_eq!(blocks.len(), 2);
            for block in &blocks {
                assert!(
                    block
                        .conditions
                        .contains(&Condition::ItemLevel(CompareOp::Gte, 82))
                );
                assert!(block_has_base(block, "Stellar Amulet"));
                assert!(!block_has_base(block, "Golden Targe"));
                assert!(!block_has_base(block, "Jade Talisman"));
                assert!(!block_has_base(block, "Omen Sceptre"));
            }
        }

        // Opt-in `TopGear82Plus`: re-enables ilvl 82+ top equipment bases alongside marquee jewellery.
        let mut opt_in = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        opt_in.poe2.clean_crafting_bases = Poe2CraftingBaseMode::TopGear82Plus;
        let opt_in_doc = build_filter_document(&board, &opt_in).unwrap();
        let opt_in_blocks: Vec<&RuleBlock> = opt_in_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("4. PoE 2 Clean Crafting Bases"))
            })
            .collect();
        assert_eq!(opt_in_blocks.len(), 2);
        for block in &opt_in_blocks {
            assert!(
                block
                    .conditions
                    .contains(&Condition::ItemLevel(CompareOp::Gte, 82))
            );
            assert!(block_has_base(block, "Stellar Amulet"));
            assert!(block_has_base(block, "Omen Sceptre"));
            assert!(block_has_base(block, "Jade Talisman"));
            assert!(block_has_base(block, "Golden Targe"));
            assert!(block_has_base(block, "Expert Dualstring Bow"));
            assert!(!block_has_base(block, "Advanced Dualstring Bow"));
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe1_jewels_maps_flasks_gems_safeguards_and_catch_all_hygiene() {
        let mut board = sample_poe1_board(true);
        let dr = board.divine_rate.unwrap();
        // Add a plain (non-Trarthan / non-Transfigured) B-tier base-drop gem (8c = B-tier on Strict)
        // and a cheap corrupted-only non-jewel unique base that must NOT be auto-hidden.
        board.items.push(mk_item(
            Game::Poe1,
            "Detonate Dead",
            FilterCategory::Gem,
            "Skill Gems",
            8.0,
            dr,
            false,
        ));
        board.unique_bases.push(UniqueBaseGroup {
            base_type: "Spidersilk Robe".to_owned(),
            item_class: Some("Body Armours".to_owned()),
            unique_names: vec!["Cheap Corrupted Only".to_owned()],
            min_base_value: Some(0.1),
            max_base_value: Some(0.1),
            min_divine_value: Some(0.1 / dr),
            max_divine_value: Some(0.1 / dr),
            is_ambiguous: false,
            has_unpriced_unique: false,
            thin: false,
            is_jewel: false,
            corrupted_price_only: true,
        });

        // Strict (PlainRareMode::Hide, min_map_tier = 16): Jewels, Guardian/Conqueror/Enchanted maps,
        // Flasks/Tinctures/Heist Rogue Gear, safeguards, and junk gem/Abyss Jewel hides.
        let strict = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        let strict_doc = build_filter_document(&board, &strict).unwrap();
        let text = strict_doc.render().unwrap();

        // Precedence: 6-Link Unique & Step 3 S/A economy -> Double-Corrupted -> Corrupted Unique Jewels & Replica Uniques.
        let six_link_uniq_pos = text.find("# 2. Protected Jackpot — 6-Link Unique").unwrap();
        let step3_pos = text.find("# 3. Economy — S · Tink").unwrap();
        let dbl_corr_pos = text
            .find("# 4. Protected Gear — Double-Corrupted (2+ Implicits)")
            .unwrap();
        let corr_uniq_jewel_pos = text
            .find("# 4. Protected — Corrupted Unique Jewels")
            .unwrap();
        let replica_pos = text.find("# 4. Protected — Replica Uniques").unwrap();
        assert!(six_link_uniq_pos < step3_pos);
        assert!(step3_pos < dbl_corr_pos);
        assert!(dbl_corr_pos < corr_uniq_jewel_pos);
        assert!(corr_uniq_jewel_pos < replica_pos);
        assert!(text[replica_pos..].contains("Replica True"));

        // Step 4: Over-Quality includes flasks & tinctures; Double-Corrupted, Eldritch, Anointed
        // (including Unique jewellery), Stygian Vise, Influenced Jewellery, Jewels, Abyss Jewels,
        // Cluster Jewels (with suboptimal Hide before generic Jewels), and Gems.
        let over_q = strict_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("4. Protected Gear — Over-Quality (> 20%)"))
            .unwrap();
        assert!(block_has_class(over_q, "Utility Flasks"));
        assert!(block_has_class(over_q, "Life Flasks"));
        assert!(block_has_class(over_q, "Tinctures"));

        assert!(text.contains("CorruptedMods >= 2"));
        assert!(text.contains("HasSearingExarchImplicit >= 1"));
        assert!(text.contains("HasEaterOfWorldsImplicit >= 1"));
        let enchanted = strict_doc
            .blocks
            .iter()
            .find(|b| {
                b.comment.as_deref()
                    == Some("4. Protected Gear — Anointed Jewellery & Enchanted Gear")
            })
            .unwrap();
        assert!(
            enchanted
                .conditions
                .contains(&Condition::Rarity(CompareOp::Lte, Rarity::Unique))
        );
        assert!(block_has_class(enchanted, "Amulets"));
        assert!(block_has_class(enchanted, "Rings"));
        assert!(!block_has_class(enchanted, "Jewels"));
        assert!(!block_has_class(enchanted, "Maps"));

        // Suboptimal Cluster Jewel hide sits between Optimal Cluster rules and generic Rare/Corrupted Jewels.
        let opt_cluster_pos = text
            .find("# 4. Cluster Jewels — Optimal Large (8 Passives) (ilvl 68+)")
            .unwrap();
        let hide_cluster_pos = text
            .find("# 4. Cluster Jewels — Hide Suboptimal Remaining (Strict / Uber)")
            .unwrap();
        let rare_jewels_pos = text
            .find("# 4. Jewels — Rare Jewels & Abyss Jewels")
            .unwrap();
        assert!(opt_cluster_pos < hide_cluster_pos);
        assert!(hide_cluster_pos < rare_jewels_pos);
        assert!(text.contains("# 4. Jewels — Abyss Jewels (ilvl 84+)"));
        assert!(text.contains("# 4. Jewels — Corrupted Jewels"));
        assert!(text.contains("# 4. Protected Gear — Stygian Vise (ilvl 84+)"));
        assert!(text.contains("# 4. Protected Gear — Influenced Jewellery (ilvl 82+)"));

        // Gem precedence: a_high rules (Exceptional, Awakened, Enchanted/Imbued, 21+, 20q+)
        // strictly precede gems-plate rules (Transfigured, Trarthan, 20+, 15q+).
        let imbued_pos = text
            .find("# 4. Protected — Enchanted / Imbued Gems")
            .unwrap();
        let lvl21_pos = text.find("# 4. Protected — Level 21+ Gems").unwrap();
        let qual20_pos = text
            .find("# 4. Protected — Max Quality Gems (>= 20%)")
            .unwrap();
        let transfig_pos = text.find("# 4. Protected — Transfigured Gems").unwrap();
        let trarthan_pos = text.find("# 4. Protected — Trarthan Gems").unwrap();
        let lvl20_pos = text
            .find("# 4. Protected — High Level / Quality Gems")
            .unwrap();
        assert!(imbued_pos < transfig_pos);
        assert!(lvl21_pos < transfig_pos);
        assert!(qual20_pos < transfig_pos);
        assert!(transfig_pos < trarthan_pos);
        assert!(trarthan_pos < lvl20_pos);
        assert!(text.contains("# 4. Protected — Awakened Support Gems"));
        assert!(text.contains("TransfiguredGem True"));

        // Step 5: Guardian, Conqueror, and Enchanted maps appear ABOVE Strict's `Hide Below Tier 16`.
        let hide_map_pos = text.find("# 5. Maps — Hide Below Tier 16").unwrap();
        assert!(text.find("# 5. Maps — Shaped Guardian Maps").unwrap() < hide_map_pos);
        assert!(text.find("# 5. Maps — Elder Guardian Maps").unwrap() < hide_map_pos);
        assert!(text.find("# 5. Maps — Conqueror Influenced Maps").unwrap() < hide_map_pos);
        assert!(text.find("# 5. Maps — Enchanted & Delirium Maps").unwrap() < hide_map_pos);
        let atlas_extras = strict_doc
            .blocks
            .iter()
            .find(|b| {
                b.comment.as_deref() == Some("5. Maps — Logbooks, Heist, Sanctum & Misc Map Items")
            })
            .unwrap();
        assert!(block_has_class(atlas_extras, "Sanctum Research"));
        assert!(block_has_class(atlas_extras, "Relics"));
        assert!(block_has_class(atlas_extras, "Trinkets"));

        // Step 6 B-tier plain gem appears ABOVE Step 10 junk gem hide.
        let b_gems_pos = text.find("# 6. Economy — B · Gems").unwrap();
        let hide_gems_pos = text
            .find("# 10. Endgame — Hide Low-Level / Zero-Quality Gems")
            .unwrap();
        assert!(b_gems_pos < hide_gems_pos);
        assert!(text[b_gems_pos..hide_gems_pos].contains("\"Detonate Dead\""));

        // Cheap corrupted-only non-jewel unique base (both unambiguous and ambiguous) must stay in
        // `6. Ambiguous / Unpriced Unique Bases` (with alert sound), NEVER `unique_c` or `unique_hide`.
        let ambig_mid_pos = text.find("# 6. Ambiguous / Unpriced Unique Bases").unwrap();
        let uniq_c_pos = text
            .find("# 8. Economy — C-Tier / Protected Uniques")
            .unwrap_or(text.len());
        let uniq_hide_pos = text
            .find("# 9. Economy — Hide Cheap Unambiguous Uniques")
            .unwrap();
        assert!(text[ambig_mid_pos..uniq_c_pos.min(uniq_hide_pos)].contains("\"Spidersilk Robe\""));
        assert!(!text[uniq_hide_pos..].contains("\"Spidersilk Robe\""));

        // Step 8: ilvl 84+ Utility Flasks, ilvl 85+ Tinctures, ilvl 83+ Heist Rogue Gear.
        assert!(text.contains("# 8. Utility — Utility Flasks (ilvl 84+)"));
        assert!(text.contains("# 8. Utility — Tinctures (ilvl 85+)"));
        assert!(text.contains("# 8. Utility — Heist Rogue Gear (ilvl 83+)"));

        // Step 10: Abyss Jewels & Tinctures in gear hide, plus Heist Rogue Gear & junk Gem hides.
        let gear_hide = strict_doc
            .blocks
            .iter()
            .find(|b| {
                b.comment.as_deref()
                    == Some("10. Endgame — Hide Remaining Plain Normal/Magic/Rare Gear")
            })
            .unwrap();
        assert!(block_has_class(gear_hide, "Abyss Jewels"));
        assert!(block_has_class(gear_hide, "Tinctures"));
        assert!(text.contains("# 10. Endgame — Hide Low Heist Rogue Gear"));

        // Fail-open mode must NOT emit endgame junk gem hide or suboptimal Cluster Jewel hide.
        let stale_board = sample_poe1_board(false);
        let stale_text = compile_filter(&stale_board, &strict).unwrap().text;
        assert!(!stale_text.contains("# 10. Endgame — Hide Low-Level / Zero-Quality Gems"));
        assert!(
            !stale_text.contains("# 4. Cluster Jewels — Hide Suboptimal Remaining (Strict / Uber)")
        );

        // Partial fresh board with zero Gem items or empty cluster_jewels must NOT emit those hides.
        let mut partial_board = sample_poe1_board(true);
        partial_board
            .items
            .retain(|i| i.category != FilterCategory::Gem);
        partial_board.cluster_jewels.clear();
        let partial_text = compile_filter(&partial_board, &strict).unwrap().text;
        assert!(!partial_text.contains("# 10. Endgame — Hide Low-Level / Zero-Quality Gems"));
        assert!(
            !partial_text
                .contains("# 4. Cluster Jewels — Hide Suboptimal Remaining (Strict / Uber)")
        );

        // Standard + leveling keeps campaign Tinctures visible below AreaLevel 68.
        let mut std_lvl = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        std_lvl.leveling.enabled = true;
        let std_lvl_text = compile_filter(&board, &std_lvl).unwrap().text;
        assert!(std_lvl_text.contains("# 10b. Leveling — Tinctures (AreaLevel < 68)"));

        // LeagueStart adds 5-Link (Rarity <= Unique, above Step 9 unique hide), Vaal & GCP quality gems
        // in Step 8 (below Step 6 B · Gems and above Step 10 gem hide), Bauble flasks, all Cluster Jewels,
        // Normal/Magic Jewels, and League Start flasks/tinctures.
        let ls = FilterProfile::for_preset(Game::Poe1, FilterStrictness::LeagueStart);
        let ls_doc = build_filter_document(&board, &ls).unwrap();
        let ls_text = ls_doc.render().unwrap();
        assert!(ls_text.contains("# 4. Cluster Jewels — All Remaining"));
        assert!(ls_text.contains("# 4. Jewels — Normal & Magic Jewels (League Start)"));
        let ls_b_gems_pos = ls_text.find("# 6. Economy — B · Gems").unwrap();
        let ls_vaal_pos = ls_text.find("# 8. Utility — Vaal Skill Gems").unwrap();
        let ls_gcp_pos = ls_text
            .find("# 8. Utility — GCP Recipe Quality Gems (>= 5%)")
            .unwrap();
        let ls_hide_gems_pos = ls_text
            .find("# 10. Endgame — Hide Low-Level / Zero-Quality Gems")
            .unwrap();
        assert!(ls_b_gems_pos < ls_vaal_pos);
        assert!(ls_vaal_pos < ls_gcp_pos);
        assert!(ls_gcp_pos < ls_hide_gems_pos);
        let five_links: Vec<&RuleBlock> = ls_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("8. Utility — 5-Link Gear (League Start) ["))
            })
            .collect();
        assert_eq!(five_links.len(), 4);
        for rarity in [Rarity::Unique, Rarity::Rare, Rarity::Magic, Rarity::Normal] {
            assert!(five_links.iter().any(|b| {
                b.conditions
                    .contains(&Condition::Rarity(CompareOp::Exact, rarity))
            }));
        }
        if let Some(ls_uniq_hide_pos) =
            ls_text.find("# 9. Economy — Hide Cheap Unambiguous Uniques")
        {
            assert!(
                ls_text
                    .find("# 8. Utility — 5-Link Gear (League Start)")
                    .unwrap()
                    < ls_uniq_hide_pos
            );
        }
        assert!(ls_text.contains("# 8. Utility — Quality Flasks (Bauble Recipe, >= 10%)"));
        assert!(ls_text.contains("# 8. Utility — Utility Flasks (League Start)"));
        assert!(ls_text.contains("# 8. Utility — Tinctures (League Start)"));

        // Cross-game IR guard: PoE 1-only keywords must fail validation in a PoE 2 document.
        for cond in [
            Condition::TransfiguredGem(true),
            Condition::HasSearingExarchImplicit(CompareOp::Gte, 1),
            Condition::HasEaterOfWorldsImplicit(CompareOp::Gte, 1),
            Condition::ZanaMemory(true),
            Condition::Imbued(true),
            Condition::Foulborn(true),
            Condition::Vestigial(true),
            Condition::SocketsColor {
                op: CompareOp::Gte,
                pattern: "AA".to_owned(),
            },
        ] {
            let mut bad = FilterDocument::new(Game::Poe2);
            bad.push(RuleBlock::show("PoE 1 only").with_condition(cond));
            assert!(bad.render().is_err());
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe1_protects_unid_tiers_special_maps_uniques_imbued_and_handles_unpriced_shards() {
        let board = sample_poe1_board(true);
        let strict = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        let doc = build_filter_document(&board, &strict).unwrap();
        let text = doc.render().unwrap();
        validate_rendered_text(Game::Poe1, &text).unwrap();

        let step3_pos = text.find("# 3. Economy — S · Tink").unwrap();
        let uniq_hide_pos = text
            .find("# 9. Economy — Hide Cheap Unambiguous Uniques")
            .unwrap();
        let gear_hide_pos = text
            .find("# 10. Endgame — Hide Remaining Plain Normal/Magic/Rare Gear")
            .unwrap();
        let map_hide_pos = text.find("# 5. Maps — Hide Below Tier 16").unwrap();
        let catch_all_pos = text.find("# 11. Safety Catch-All").unwrap();

        // Step 2 / Step 4 descending visual-tier order:
        // Step 2 `3+ Abyss` (`s_tink`) < Step 3 < Step 4 `a_high` -> `ambiguous_unique` -> `crafting`.
        let abyss3_pos = text
            .find("# 2. Protected Jackpot — Multi-Abyss Uniques (3+ Abyss Sockets)")
            .unwrap();
        let dbl_corr_pos = text
            .find("# 4. Protected Gear — Double-Corrupted (2+ Implicits)")
            .unwrap();
        let abyss2_pos = text
            .find("# 4. Protected — Multi-Abyss Uniques (2+ Abyss Sockets)")
            .unwrap();
        let high_q_uniq_pos = text
            .find("# 4. Protected — High-Quality Uniques (>= 27%)")
            .unwrap();
        let t5_pos = text
            .find("# 4. Protected Gear — Tier 5 Unidentified Drop (Elevated)")
            .unwrap();
        let corr_jewel_pos = text
            .find("# 4. Protected — Corrupted Unique Jewels")
            .unwrap();
        let replica_pos = text.find("# 4. Protected — Replica Uniques").unwrap();
        let foulborn_pos = text.find("# 4. Protected — Foulborn Uniques").unwrap();
        let vestigial_pos = text.find("# 4. Protected — Vestigial Uniques").unwrap();
        let over_q_pos = text
            .find("# 4. Protected Gear — Over-Quality (> 20%)")
            .unwrap();
        let t4_pos = text
            .find("# 4. Protected Gear — Tier 4+ Unidentified Drop")
            .unwrap();

        assert!(abyss3_pos < step3_pos);
        assert!(step3_pos < dbl_corr_pos);
        assert!(dbl_corr_pos < abyss2_pos);
        assert!(abyss2_pos < high_q_uniq_pos);
        assert!(high_q_uniq_pos < t5_pos);
        assert!(t5_pos < corr_jewel_pos);
        assert!(corr_jewel_pos < replica_pos);
        assert!(replica_pos < foulborn_pos);
        assert!(foulborn_pos < vestigial_pos);
        assert!(vestigial_pos < over_q_pos);
        assert!(over_q_pos < t4_pos);
        assert!(t4_pos < uniq_hide_pos && t4_pos < gear_hide_pos);

        assert!(text[abyss3_pos..step3_pos].contains("Sockets >= AAA"));
        assert!(text[abyss2_pos..high_q_uniq_pos].contains("Sockets >= AA"));
        assert!(text[high_q_uniq_pos..t5_pos].contains("Quality >= 27"));
        assert!(text[t5_pos..corr_jewel_pos].contains("UnidentifiedItemTier >= 5"));
        assert!(text[foulborn_pos..vestigial_pos].contains("Foulborn True"));
        assert!(text[vestigial_pos..over_q_pos].contains("Vestigial True"));
        assert!(text[t4_pos..gear_hide_pos].contains("UnidentifiedItemTier >= 4"));
        assert!(!text.contains("UnidentifiedItemTier >= 3"));

        let std_profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        let std_text = compile_filter(&board, &std_profile).unwrap().text;
        assert!(std_text.contains("UnidentifiedItemTier >= 3"));
        assert!(std_text.contains("# 4. Jewels — Abyss Jewels (ilvl 82+)"));
        assert!(std_text.contains("# 8. Utility — Tinctures (ilvl 82+)"));
        assert!(std_text.contains("# 8. Utility — Leveled Gems (GemLevel >= 18)"));

        // Imbued True & Quality >= 13 gem protections precede gem hide.
        let imbued_pos = text.find("# 4. Protected — Imbued Gems").unwrap();
        let max_q_pos = text
            .find("# 4. Protected — Max Quality Gems (>= 20%)")
            .unwrap();
        let gcp13_pos = text
            .find("# 8. Utility — GCP Recipe Quality Gems (>= 13%)")
            .unwrap();
        let gem_hide_pos = text
            .find("# 10. Endgame — Hide Low-Level / Zero-Quality Gems")
            .unwrap();
        assert!(imbued_pos < max_q_pos && max_q_pos < gcp13_pos && gcp13_pos < gem_hide_pos);
        assert!(text[imbued_pos..max_q_pos].contains("Imbued True"));

        // Special & Zana Memory maps precede Step 5 map tier hides.
        let zana_pos = text.find("# 5. Maps — Zana Memory Maps").unwrap();
        let special_maps_pos = text
            .find("# 5. Maps — Valdo, Nightmare, Shaper Guardian & Vaal Temple Maps")
            .unwrap();
        assert!(zana_pos < map_hide_pos);
        assert!(special_maps_pos < map_hide_pos);
        assert!(text[zana_pos..special_maps_pos].contains("ZanaMemory True"));
        for map_name in [
            "\"Nightmare Map\"",
            "\"Shaper Guardian Map\"",
            "\"Vaal Temple Map\"",
            "\"Valdo Map\"",
        ] {
            assert!(text[special_maps_pos..map_hide_pos].contains(map_name));
        }

        // Uber gates Delirious/Enchanted maps to T14+ and keeps ilvl 84+ top Heist gear.
        let uber = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Uber);
        let uber_doc = build_filter_document(&board, &uber).unwrap();
        let enchanted_uber = uber_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("5. Maps — Enchanted & Delirium Maps"))
            .unwrap();
        assert!(
            enchanted_uber
                .conditions
                .contains(&Condition::MapTier(CompareOp::Gte, 14))
        );
        let uber_text = uber_doc.render().unwrap();
        assert!(uber_text.contains("# 8. Utility — Top Heist Rogue Gear (ilvl 84+)"));

        // Scroll Fragment and unpriced low shards handled before Step 11 Safety Catch-All.
        let sf_pos = text.find("# 9. Utility — Hide Scroll Fragments").unwrap();
        let shard_hide_pos = text
            .find("# 9. Utility — Hide Unpriced Low Shards")
            .unwrap();
        assert!(sf_pos < shard_hide_pos && shard_hide_pos < catch_all_pos);
        assert!(text[sf_pos..shard_hide_pos].contains("\"Scroll Fragment\""));
        assert!(text[shard_hide_pos..catch_all_pos].contains("\"Transmutation Shard\""));
        assert!(text[shard_hide_pos..catch_all_pos].contains("\"Alteration Shard\""));
        assert!(text[shard_hide_pos..catch_all_pos].contains("\"Alchemy Shard\""));

        // LeagueStart, fail-open (`!is_fresh`), and `Currency.allow_hiding = false` show unpriced shards quietly.
        let ls = FilterProfile::for_preset(Game::Poe1, FilterStrictness::LeagueStart);
        let ls_text = compile_filter(&board, &ls).unwrap().text;
        assert!(ls_text.contains("# 9. Utility — Hide Scroll Fragments"));
        assert!(ls_text.contains("# 9. Utility — Unpriced Low Shards (Quiet)"));
        assert!(ls_text.contains("# 8. Utility — Any Quality Gems (>= 1%)"));

        let stale_text = compile_filter(&sample_poe1_board(false), &strict)
            .unwrap()
            .text;
        assert!(stale_text.contains("# 9. Utility — Unpriced Low Shards (Quiet)"));
        assert!(!stale_text.contains("# 9. Utility — Hide Unpriced Low Shards"));

        let mut no_hide_curr = strict.clone();
        no_hide_curr.categories.insert(
            FilterCategory::Currency,
            CategoryRuleConfig {
                allow_hiding: false,
                c_tier_sound: false,
            },
        );
        no_hide_curr.pins.push(ManualPin {
            item_name: "Scroll Fragment".to_owned(),
            action: PinAction::AlwaysShow { tier: PinTier::C },
        });
        let no_hide_text = compile_filter(&board, &no_hide_curr).unwrap().text;
        assert!(no_hide_text.contains("# 9. Utility — Unpriced Low Shards (Quiet)"));
        assert!(!no_hide_text.contains("# 9. Utility — Hide Unpriced Low Shards"));
        assert!(!no_hide_text.contains("# 9. Utility — Hide Scroll Fragments"));

        // Priced shard in board.items must be omitted from unpriced-shards hide (governed by live economy instead),
        // and leveling mode must gate shard & Scroll Fragment hides with AreaLevel >= 68.
        let mut priced_shard_board = sample_poe1_board(true);
        let dr = priced_shard_board.divine_rate.unwrap();
        priced_shard_board.items.push(mk_item(
            Game::Poe1,
            "Alchemy Shard",
            FilterCategory::Currency,
            "Stackable Currency",
            0.05,
            dr,
            false,
        ));
        let mut strict_lvl = strict.clone();
        strict_lvl.leveling.enabled = true;
        let priced_doc = build_filter_document(&priced_shard_board, &strict_lvl).unwrap();
        let unpriced_blk = priced_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("9. Utility — Hide Unpriced Low Shards"))
            .unwrap();
        assert!(!block_has_base(unpriced_blk, "Alchemy Shard"));
        assert!(block_has_base(unpriced_blk, "Transmutation Shard"));
        assert!(
            unpriced_blk
                .conditions
                .contains(&Condition::AreaLevel(CompareOp::Gte, 68))
        );
        let sf_blk = priced_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("9. Utility — Hide Scroll Fragments"))
            .unwrap();
        assert!(
            sf_blk
                .conditions
                .contains(&Condition::AreaLevel(CompareOp::Gte, 68))
        );

        // Socket pattern validation rejects invalid tokens and PoE 2 socket letters (even with trailing comments).
        let mut bad_sock = FilterDocument::new(Game::Poe1);
        bad_sock.push(
            RuleBlock::show("bad socket").with_condition(Condition::SocketsColor {
                op: CompareOp::Gte,
                pattern: "ZZ".to_owned(),
            }),
        );
        assert!(bad_sock.render().is_err());
        assert!(validate_rendered_text(Game::Poe2, "Show\n    Sockets >= AA\n").is_err());
        assert!(validate_rendered_text(Game::Poe2, "Show\n    Sockets >= AA # 2\n").is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe2_uses_gem_level_for_uncuts_protects_corruptions_waystones_exotics_and_handles_shards() {
        let mut board = sample_poe2_board(true);
        let dr = board.divine_rate.unwrap();
        // Add an S-tier Assassin Coin, an InstanceLocalItem, a FishingRod, and a cheap unambiguous Unique Ring
        // to verify Step 2 static-coverage dedup, Step 3 S-tier upgrade for Coins, and Step 8 Unique Ring rescue.
        board.items.extend([
            mk_item(
                Game::Poe2,
                "Kalandra's Assassin Coin",
                FilterCategory::Currency,
                "Coin",
                300.0,
                dr,
                false,
            ),
            mk_item(
                Game::Poe2,
                "Instance Key Token",
                FilterCategory::Fragment,
                "Instance Local Items",
                50.0,
                dr,
                false,
            ),
            mk_item(
                Game::Poe2,
                "Mirrored Fishing Rod",
                FilterCategory::Currency,
                "Fishing Rods",
                50.0,
                dr,
                false,
            ),
        ]);
        board.unique_bases.extend([
            UniqueBaseGroup {
                base_type: "Iron Ring".to_owned(),
                item_class: Some("Rings".to_owned()),
                unique_names: vec!["Blackheart".to_owned()],
                min_base_value: Some(0.1),
                max_base_value: Some(0.1),
                min_divine_value: Some(0.1 / dr),
                max_divine_value: Some(0.1 / dr),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            },
            UniqueBaseGroup {
                base_type: "Emerald Ring".to_owned(),
                item_class: None,
                unique_names: vec!["Cheap Unclassified Ring".to_owned()],
                min_base_value: Some(0.1),
                max_base_value: Some(0.1),
                min_divine_value: Some(0.1 / dr),
                max_divine_value: Some(0.1 / dr),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            },
        ]);

        let strict = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        let doc = build_filter_document(&board, &strict).unwrap();
        let text = doc.render().unwrap();
        validate_rendered_text(Game::Poe2, &text).unwrap();

        // Uncut Gem rules MUST use GemLevel, NEVER ItemLevel (including Uber Uncut Support Gems).
        for preset in FilterStrictness::ALL {
            let prof = FilterProfile::for_preset(Game::Poe2, preset);
            let pdoc = build_filter_document(&board, &prof).unwrap();
            for block in &pdoc.blocks {
                let is_uncut = block
                    .comment
                    .as_deref()
                    .is_some_and(|c| c.contains("Uncut"));
                if is_uncut {
                    assert!(
                        !block
                            .conditions
                            .iter()
                            .any(|c| matches!(c, Condition::ItemLevel(_, _))),
                        "PoE 2 {preset:?} uncut gem block emitted ItemLevel instead of GemLevel: {:?}",
                        block.comment
                    );
                }
            }
        }
        let uncut20 = doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("4. Gems — Level 20 Uncut Skill & Spirit Gems"))
            .unwrap();
        assert!(
            uncut20
                .conditions
                .contains(&Condition::GemLevel(CompareOp::Gte, 20))
        );
        let uber = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        let uber_doc = build_filter_document(&board, &uber).unwrap();
        let uber_support = uber_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("4. Gems — High-Tier Uncut Support Gems"))
            .unwrap();
        assert!(
            uber_support
                .conditions
                .contains(&Condition::GemLevel(CompareOp::Gte, 3))
        );

        // Step 2 / 3 / 4 / 5 precedence:
        //    - Fishing Rods in Step 2; S-tier Assassin Coin upgrades to Step 3 S · Tink above Step 5 Coin fallback;
        //    - InstanceLocalItem & FishingRod do not duplicate into Step 3 economy rules;
        //    - AlwaysShow, TwiceCorrupted, Vaal-Modded, Corrupted Unique Jewels sit BELOW Step 3 S · Tink;
        //    - Tier 5 Unidentified Rare (`a_high`) sits ABOVE Fractured & Exotic Bases (`crafting`).
        let step3_pos = text.find("# 3. Economy — S · Tink").unwrap();
        let s_uniq_pos = text.find("# 3. Economy — S · Tink Uniques").unwrap();
        let always_show_pos = text.find("# 4. Protected — Always Show Items").unwrap();
        let twice_corr_pos = text
            .find("# 4. Protected Exceptional — Twice-Corrupted Drops")
            .unwrap();
        let vaal_mod_pos = text
            .find("# 4. Protected Exceptional — Vaal-Modded Uniques")
            .unwrap();
        let corr_uniq_jewel_pos = text
            .find("# 4. Protected — Corrupted Unique Jewels")
            .unwrap();
        let vaal_uniq_pos = text.find("# 4. Protected — Vaal Uniques").unwrap();
        let corr_ench_uniq_pos = text
            .find("# 4. Protected — Corrupted Enchanted Uniques")
            .unwrap();
        let tier5_pos = text
            .find("# 4. Protected Gear — Tier 5 Unidentified Rare (Elevated)")
            .unwrap();
        let corr_ench_jewel_pos = text
            .find("# 4. Jewels — Corrupted Enchanted Jewels")
            .unwrap();
        let corr_5mod_jewel_pos = text.find("# 4. Jewels — Corrupted 5+ Mod Jewels").unwrap();
        let fractured_pos = text.find("# 4. Protected Gear — Fractured").unwrap();
        let exotic_pos = text
            .find("# 4. Protected Gear — Exotic & Kalandra Bases")
            .unwrap();
        let coin_step5_pos = text.find("# 5. Endgame — Assassin Coins").unwrap();
        let gear_hide_pos = text
            .find("# 10. Endgame — Hide Remaining Plain Normal/Magic/Rare Gear")
            .unwrap();
        let catch_all_pos = text.find("# 11. Safety Catch-All").unwrap();

        assert!(text.find("# 2. Protected Jackpot — Fishing Rods").unwrap() < step3_pos);
        assert!(text[step3_pos..always_show_pos].contains("\"Kalandra's Assassin Coin\""));
        assert!(!text[step3_pos..always_show_pos].contains("\"Instance Key Token\""));
        assert!(!text[step3_pos..always_show_pos].contains("\"Mirrored Fishing Rod\""));
        assert!(s_uniq_pos < always_show_pos);
        assert!(always_show_pos < twice_corr_pos);
        assert!(twice_corr_pos < vaal_mod_pos);
        assert!(vaal_mod_pos < corr_uniq_jewel_pos);
        assert!(corr_uniq_jewel_pos < vaal_uniq_pos);
        assert!(vaal_uniq_pos < corr_ench_uniq_pos);
        assert!(corr_ench_uniq_pos < tier5_pos);
        assert!(tier5_pos < corr_ench_jewel_pos);
        assert!(corr_ench_jewel_pos < corr_5mod_jewel_pos);
        assert!(corr_5mod_jewel_pos < fractured_pos);
        assert!(fractured_pos < exotic_pos);
        assert!(exotic_pos < coin_step5_pos && coin_step5_pos < gear_hide_pos);

        assert!(text.contains("AlwaysShow True"));
        assert!(text.contains("TwiceCorrupted True"));
        assert!(text.contains("HasVaalUniqueMod True"));
        assert!(text.contains("IsVaalUnique True"));
        assert!(text.contains("HasExplicitMod >= 5 \"a\" \"e\" \"i\" \"o\" \"u\" \"y\""));

        for base in [
            "\"Dusk Ring\"",
            "\"Gloam Ring\"",
            "\"Penumbra Ring\"",
            "\"Refined Breach Ring\"",
            "\"Grasping Mail\"",
        ] {
            assert!(text[exotic_pos..gear_hide_pos].contains(base));
        }

        // Unique Rings: classified cheap rings skip unique_hide (`Iron Ring`), while cheap rings missing
        // `item_class` (`Emerald Ring`) are rescued in Step 8 scoped to `unique_hide` (never swallowing
        // unknown/cold-start unique rings before Step 11 Catch-All).
        let uniq_rings_blk = doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("8. Protected — Unique Rings (Loreweave)"))
            .unwrap();
        assert!(block_has_base(uniq_rings_blk, "Emerald Ring"));
        let uniq_rings_pos = text
            .find("# 8. Protected — Unique Rings (Loreweave)")
            .unwrap();
        let step9_pos = text.find("# 9. ").unwrap();
        assert!(uniq_rings_pos < step9_pos);
        assert!(!text[step9_pos..].contains("\"Iron Ring\""));

        let empty_uniq_text = compile_filter(&sample_poe2_board(true), &strict)
            .unwrap()
            .text;
        assert!(!empty_uniq_text.contains("# 8. Protected — Unique Rings (Loreweave)"));

        // Waystones: Corrupted 7+ mod, Enchanted, T16+ elevated above T15, Hide restricted to Rarity <= Rare,
        //    and Uber gates Corrupted 7+ mod and Enchanted waystones to WaystoneTier >= 14.
        let ws_7mod_pos = text
            .find("# 5. Waystones — Corrupted 7+ Mod Waystones")
            .unwrap();
        let ws_ench_pos = text
            .find("# 5. Waystones — Enchanted / Delirium Waystones")
            .unwrap();
        let ws_t16_pos = text
            .find("# 5. Waystones — Tier 16+ (Corrupted Top Endgame)")
            .unwrap();
        let ws_t15_pos = text
            .find("# 5. Waystones — Tier 15+ (Top Endgame)")
            .unwrap();
        let ws_hide_pos = text.find("# 5. Waystones — Hide Below Tier").unwrap();
        assert!(ws_7mod_pos < ws_ench_pos && ws_ench_pos < ws_t16_pos);
        assert!(ws_t16_pos < ws_t15_pos && ws_t15_pos < ws_hide_pos);
        assert!(text[ws_7mod_pos..ws_ench_pos].contains("HasExplicitMod >= 7"));
        let ws_hide_block = doc
            .blocks
            .iter()
            .find(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("5. Waystones — Hide Below Tier"))
            })
            .unwrap();
        assert!(
            ws_hide_block
                .conditions
                .contains(&Condition::Rarity(CompareOp::Lte, Rarity::Rare))
        );
        for comment in [
            "5. Waystones — Corrupted 7+ Mod Waystones",
            "5. Waystones — Enchanted / Delirium Waystones",
        ] {
            let blk = uber_doc
                .blocks
                .iter()
                .find(|b| b.comment.as_deref() == Some(comment))
                .unwrap();
            assert!(
                blk.conditions
                    .contains(&Condition::WaystoneTier(CompareOp::Gte, 14)),
                "Uber {comment} must require WaystoneTier >= 14"
            );
        }

        // High-Quality Charms (>= 18%) MUST precede Salvage on LeagueStart (Show) & SmallFootprint,
        //    while Standard hides routine Salvage by default; Quality Salvage includes Flasks & Charms
        //    (endgame + campaign); ilvl 83+ flasks/charms protected.
        let std_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let std_text = compile_filter(&board, &std_profile).unwrap().text;
        assert!(std_text.contains("# 8. Utility — High-Quality Charms (>= 18%)"));
        assert!(!std_text.contains("# 8. Salvage —"));

        let mut small_salvage = std_profile;
        small_salvage.poe2.salvage = SalvageMode::SmallFootprint;
        let small_text = compile_filter(&board, &small_salvage).unwrap().text;
        let small_hq_charm = small_text
            .find("# 8. Utility — High-Quality Charms (>= 18%)")
            .unwrap();
        let small_salv = small_text
            .find("# 8. Salvage — Small-Footprint Socketed Gear")
            .unwrap();
        assert!(small_hq_charm < small_salv);

        let mut show_salvage = FilterProfile::for_preset(Game::Poe2, FilterStrictness::LeagueStart);
        show_salvage.poe2.salvage = SalvageMode::Show;
        show_salvage.leveling.enabled = true;
        let salv_doc = build_filter_document(&board, &show_salvage).unwrap();
        let salv_text = salv_doc.render().unwrap();
        assert!(
            salv_text
                .find("# 8. Utility — High-Quality Charms (>= 18%)")
                .unwrap()
                < salv_text.find("# 8. Salvage — Socketed Gear").unwrap()
        );
        let endgame_q_salv: Vec<&RuleBlock> = salv_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment
                    .as_deref()
                    .is_some_and(|c| c.starts_with("8. Salvage — Quality Gear, Flasks & Charms ["))
            })
            .collect();
        assert_eq!(endgame_q_salv.len(), 3);
        let campaign_q_salv: Vec<&RuleBlock> = salv_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment.as_deref().is_some_and(|c| {
                    c.starts_with("10b. Leveling — Quality Salvage Gear, Flasks & Charms")
                })
            })
            .collect();
        assert_eq!(campaign_q_salv.len(), 3);
        for blk in endgame_q_salv.into_iter().chain(campaign_q_salv) {
            assert!(block_has_class(blk, "Life Flasks"));
            assert!(block_has_class(blk, "Mana Flasks"));
            assert!(block_has_class(blk, "Charms"));
        }
        assert!(text.contains("# 8. Utility — High-Quality Charms (>= 18%)"));
        assert!(text.contains("# 8. Utility — Top Endgame Flasks (ilvl 83+)"));
        assert!(text.contains("# 8. Utility — Endgame Charms (ilvl 83+)"));

        // Unpriced PoE 2 shards & Wombgifts/Incubators fallback never hit Step 11 Catch-All,
        //    and shards respect LeagueStart, fail-open, and currency-hiding overrides.
        let shard_hide_pos = text
            .find("# 9. Utility — Hide Unpriced Low Shards")
            .unwrap();
        let fallback_pos = text
            .find("# 10. Endgame — Unpriced Wombgifts & Incubators")
            .unwrap();
        assert!(shard_hide_pos < fallback_pos && fallback_pos < catch_all_pos);
        for shard in [
            "\"Alchemy Shard\"",
            "\"Artificer's Shard\"",
            "\"Regal Shard\"",
            "\"Transmutation Shard\"",
        ] {
            assert!(text[shard_hide_pos..fallback_pos].contains(shard));
        }
        let ls_p2 = FilterProfile::for_preset(Game::Poe2, FilterStrictness::LeagueStart);
        let ls_p2_text = compile_filter(&board, &ls_p2).unwrap().text;
        assert!(ls_p2_text.contains("# 9. Utility — Unpriced Low Shards (Quiet)"));

        let stale_p2_text = compile_filter(&sample_poe2_board(false), &strict)
            .unwrap()
            .text;
        assert!(stale_p2_text.contains("# 9. Utility — Unpriced Low Shards (Quiet)"));
        assert!(!stale_p2_text.contains("# 9. Utility — Hide Unpriced Low Shards"));

        let mut no_util_hide = strict.clone();
        no_util_hide.poe2.hide_utility_singles = false;
        let no_util_text = compile_filter(&board, &no_util_hide).unwrap().text;
        assert!(no_util_text.contains("# 9. Utility — Unpriced Low Shards (Quiet)"));
        assert!(!no_util_text.contains("# 9. Utility — Hide Unpriced Low Shards"));

        // Leveling mode gates unpriced PoE 2 shard hides with AreaLevel >= 65.
        let mut p2_strict_lvl = strict.clone();
        p2_strict_lvl.leveling.enabled = true;
        let p2_lvl_doc = build_filter_document(&board, &p2_strict_lvl).unwrap();
        let p2_shard_blk = p2_lvl_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("9. Utility — Hide Unpriced Low Shards"))
            .unwrap();
        assert!(
            p2_shard_blk
                .conditions
                .contains(&Condition::AreaLevel(CompareOp::Gte, 65))
        );

        // Cross-game IR guard: PoE 2-only keywords must fail validation in a PoE 1 document.
        for cond in [
            Condition::TwiceCorrupted(true),
            Condition::IsVaalUnique(true),
            Condition::HasVaalUniqueMod(true),
            Condition::AlwaysShow(true),
        ] {
            let mut bad = FilterDocument::new(Game::Poe1);
            bad.push(RuleBlock::show("PoE 2 only").with_condition(cond));
            assert!(bad.render().is_err());
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe1_trimmed_floors_strictness_alignment_clusters_contracts_and_leveling_polish() {
        let mut board = sample_poe1_board(true);
        let dr = board.divine_rate.unwrap();
        // Add cheap moved-out currency orbs and an S-tier cluster jewel.
        for (name, val) in [
            ("Orb of Alchemy", 0.2),
            ("Vaal Orb", 0.5),
            ("Lesser Eldritch Ember", 0.4),
            ("Orb of Regret", 0.3),
        ] {
            board.items.push(mk_item(
                Game::Poe1,
                name,
                FilterCategory::Currency,
                "Stackable Currency",
                val,
                dr,
                false,
            ));
        }
        board.cluster_jewels.extend([
            ClusterJewelEntry {
                base_type: "Large Cluster Jewel".to_owned(),
                enchant: "12% increased Minion Damage".to_owned(),
                passives: Some(8),
                min_item_level: 84,
                chaos_value: 300.0,
                divine_value: Some(2.0),
                listings: Some(30),
                thin: false,
            },
            ClusterJewelEntry {
                base_type: "Medium Cluster Jewel".to_owned(),
                enchant: "Damage over Time".to_owned(),
                passives: Some(4),
                min_item_level: 84,
                chaos_value: 8.0,
                divine_value: Some(8.0 / dr),
                listings: Some(20),
                thin: false,
            },
        ]);

        // Trimmed floors & cleaned obsolete names.
        let std_profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        let std_doc = build_filter_document(&board, &std_profile).unwrap();
        let std_text = std_doc.render().unwrap();
        assert!(!std_text.contains("\"Maven's Orb\""));
        assert!(!std_text.contains("\"The King's Invitation\""));
        assert!(std_text.contains("\"An Audience with the King\""));

        let b_floor = std_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("6. Immutable B-Floor Currency"))
            .unwrap();
        assert!(block_has_base(b_floor, "Chaos Orb"));
        assert!(block_has_base(b_floor, "Stacked Deck"));
        assert!(block_has_base(b_floor, "Gemcutter's Prism"));
        assert!(block_has_base(b_floor, "Greater Eldritch Ember"));
        for removed in [
            "Blessed Orb",
            "Engineer's Orb",
            "Lesser Eldritch Ember",
            "Lesser Eldritch Ichor",
            "Orb of Alchemy",
            "Orb of Binding",
            "Orb of Horizons",
            "Orb of Regret",
            "Orb of Scouring",
            "Orb of Unmaking",
            "Regal Orb",
            "Vaal Orb",
        ] {
            assert!(
                !block_has_base(b_floor, removed),
                "{removed} should not be in POE1_B_FLOOR_CURRENCY"
            );
        }

        // Standard keeps all map tiers visible (no Hide Below Tier) and quiet Contracts (no beam/sound).
        assert!(std_text.contains("# 5. Maps — Red Maps (T11+)"));
        assert!(std_text.contains("# 5. Maps — Yellow Maps (T6-T10)"));
        assert!(std_text.contains("# 5. Maps — White Maps (T1-T5)"));
        assert!(!std_text.contains("# 5. Maps — Hide Below Tier"));
        let std_contracts = std_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("5. Maps — Contracts"))
            .unwrap();
        assert!(!std_contracts.actions.iter().any(|a| matches!(
            a,
            StyleAction::PlayAlertSound { .. } | StyleAction::PlayEffect { .. }
        )));
        assert!(std_text.contains("# 5. Maps — Unique Contracts"));
        assert!(std_text.contains("# 5. Maps — Enchanted Contracts"));

        // Cluster Jewel S-tier pricing without EnchantmentPassiveNode caps at pal.gear_jewel (font 38, NOT S 45),
        // and sound-bearing ilvl 84+ fallbacks precede silent B-tier priced cluster blocks.
        let priced_cluster_idx = std_doc
            .blocks
            .iter()
            .position(|b| {
                b.comment.as_deref() == Some("4. Cluster Jewels — ilvl 84+")
                    && block_has_base(b, "Large Cluster Jewel")
            })
            .unwrap();
        let priced_cluster = &std_doc.blocks[priced_cluster_idx];
        assert!(
            priced_cluster
                .actions
                .contains(&StyleAction::SetFontSize(38)),
            "Node-unfiltered Cluster Jewel must cap at crafting/jewel tier (38px), not S · Tink (45px)"
        );
        assert!(
            priced_cluster
                .actions
                .iter()
                .any(|a| matches!(a, StyleAction::PlayAlertSound { .. }))
        );
        let ilvl84_fallback_idx = std_doc
            .blocks
            .iter()
            .position(|b| b.comment.as_deref() == Some("4. Cluster Jewels — ilvl 84+ Fallback"))
            .unwrap();
        let silent_b_cluster_idx = std_doc
            .blocks
            .iter()
            .position(|b| {
                b.comment.as_deref() == Some("4. Cluster Jewels — ilvl 84+")
                    && block_has_base(b, "Medium Cluster Jewel")
            })
            .unwrap();
        assert!(priced_cluster_idx < ilvl84_fallback_idx);
        assert!(ilvl84_fallback_idx < silent_b_cluster_idx);
        assert!(
            std_doc.blocks[silent_b_cluster_idx]
                .conditions
                .contains(&Condition::Rarity(CompareOp::Lte, Rarity::Rare)),
            "Priced cluster blocks must guard Rarity <= Rare so Unique Cluster Jewels aren't swallowed"
        );
        assert!(
            !std_doc.blocks[silent_b_cluster_idx]
                .actions
                .iter()
                .any(|a| matches!(a, StyleAction::PlayAlertSound { .. }))
        );

        // Unidentified 0-implicit Corrupted & Mirrored rares hidden BEFORE Step 10 Plain Rares on Standard.
        let hide_corr_pos = std_text
            .find("# 10. Plain Rares — Hide Unidentified Corrupted (0-Implicit)")
            .unwrap();
        let hide_mirr_pos = std_text
            .find("# 10. Plain Rares — Hide Unidentified Mirrored (0-Implicit)")
            .unwrap();
        let plain_jewellery_pos = std_text
            .find("# 10. Plain Rares — Jewellery (ilvl 82+)")
            .unwrap();
        assert!(hide_corr_pos < hide_mirr_pos && hide_mirr_pos < plain_jewellery_pos);
        assert!(std_text[hide_corr_pos..hide_mirr_pos].contains("Corrupted True"));
        assert!(std_text[hide_corr_pos..hide_mirr_pos].contains("Identified False"));
        assert!(std_text[hide_corr_pos..hide_mirr_pos].contains("CorruptedMods == 0"));
        assert!(std_text[hide_mirr_pos..plain_jewellery_pos].contains("Mirrored True"));
        assert!(std_text[hide_mirr_pos..plain_jewellery_pos].contains("Identified False"));
        assert!(std_text[hide_mirr_pos..plain_jewellery_pos].contains("CorruptedMods == 0"));

        // Strict/Uber: moved-out orbs hide as singles (with Step 7 stacks), ilvl 84+ clusters
        //    tighten to optimal passives (<= 8 / 12 Large, <= 5 Medium), and Contracts gate/hide.
        let strict = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        let strict_doc = build_filter_document(&board, &strict).unwrap();
        let strict_text = strict_doc.render().unwrap();
        let strict_stack = strict_text.find("# 7. Utility Currency Stacks").unwrap();
        let strict_hide = strict_text
            .find("# 9. Economy — Hide Below Threshold")
            .unwrap();
        assert!(strict_text[strict_stack..strict_hide].contains("\"Orb of Alchemy\""));
        assert!(strict_text[strict_hide..].contains("\"Orb of Alchemy\""));
        assert!(strict_text[strict_hide..].contains("\"Vaal Orb\""));
        assert!(!strict_text.contains("# 4. Cluster Jewels — ilvl 84+ Fallback"));
        assert!(
            strict_text.contains("# 4. Cluster Jewels — Optimal Large (<= 8 Passives) (ilvl 84+)")
        );
        assert!(
            strict_text.contains("# 4. Cluster Jewels — Optimal Large (12 Passives) (ilvl 84+)")
        );
        assert!(
            strict_text.contains("# 4. Cluster Jewels — Optimal Medium (<= 5 Passives) (ilvl 84+)")
        );
        assert!(strict_text.contains("# 5. Maps — Contracts (ilvl 83+)"));
        assert!(strict_text.contains("# 5. Maps — Hide Low Contracts (< ilvl 83)"));

        let uber = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Uber);
        let uber_text = compile_filter(&board, &uber).unwrap().text;
        assert!(uber_text.contains("# 5. Maps — Unique Contracts"));
        assert!(uber_text.contains("# 5. Maps — Enchanted Contracts"));
        assert!(uber_text.contains("# 5. Maps — Hide Ordinary Contracts (Uber)"));

        // Campaign leveling adds 5-Link, 6-Socket, and Quicksilver Flask rules below AreaLevel 68,
        //    endgame-gates overlapping Step 8 LeagueStart utility rules so campaign rules aren't shadowed,
        //    and rescues Contracts via Progression Drops on Strict.
        let mut ls_lvl = FilterProfile::for_preset(Game::Poe1, FilterStrictness::LeagueStart);
        ls_lvl.leveling.enabled = true;
        let lvl_doc = build_filter_document(&board, &ls_lvl).unwrap();
        let lvl_text = lvl_doc.render().unwrap();
        for shadowed_step8 in [
            "8. Utility — 5-Link Gear (League Start)",
            "8. Utility — 6-Socket Gear",
            "8. Utility — Chromatic RGB Links",
            "8. Utility — Quality Flasks (Bauble Recipe, >= 10%)",
            "8. Utility — Utility Flasks (League Start)",
            "8. Utility — Top Life & Mana Flasks (League Start)",
            "8. Utility — Tinctures (League Start)",
        ] {
            let matching: Vec<&RuleBlock> = lvl_doc
                .blocks
                .iter()
                .filter(|b| {
                    b.comment
                        .as_deref()
                        .is_some_and(|c| c.starts_with(shadowed_step8))
                })
                .collect();
            assert!(!matching.is_empty(), "missing {shadowed_step8}");
            for blk in matching {
                assert!(
                    blk.conditions
                        .contains(&Condition::AreaLevel(CompareOp::Gte, 68)),
                    "{shadowed_step8} must be gated to AreaLevel >= 68 when leveling is enabled"
                );
            }
        }
        let five_l = lvl_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("10b. Leveling — 5-Link Gear (AreaLevel < 68)"))
            .unwrap();
        assert!(
            five_l
                .conditions
                .contains(&Condition::LinkedSockets(CompareOp::Gte, 5))
        );
        assert!(
            five_l
                .conditions
                .contains(&Condition::Rarity(CompareOp::Lte, Rarity::Unique))
        );
        assert!(
            lvl_text
                .find("# 10b. Leveling — 5-Link Gear (AreaLevel < 68)")
                .unwrap()
                < lvl_text
                    .find("# 10b. Leveling — Uniques (AreaLevel < 68)")
                    .unwrap()
        );
        assert!(lvl_text.contains("# 10b. Leveling — 6-Socket Gear (AreaLevel < 68)"));
        let qs = lvl_doc
            .blocks
            .iter()
            .find(|b| {
                b.comment.as_deref() == Some("10b. Leveling — Quicksilver Flask (AreaLevel < 68)")
            })
            .unwrap();
        assert!(block_has_base(qs, "Quicksilver Flask"));
        assert!(
            lvl_text
                .find("# 10b. Leveling — Quicksilver Flask")
                .unwrap()
                < lvl_text
                    .find("# 10b. Leveling — Early Utility & Quicksilver Flasks")
                    .unwrap()
        );

        let mut std_lvl = std_profile;
        std_lvl.leveling.enabled = true;
        let std_lvl_doc = build_filter_document(&board, &std_lvl).unwrap();
        let std_q_flasks: Vec<&RuleBlock> = std_lvl_doc
            .blocks
            .iter()
            .filter(|b| {
                b.comment.as_deref().is_some_and(|c| {
                    c.starts_with("8. Utility — Quality Flasks (Bauble Recipe, >= 15%) [")
                })
            })
            .collect();
        assert_eq!(std_q_flasks.len(), 2);
        for blk in std_q_flasks {
            assert!(
                blk.conditions
                    .contains(&Condition::AreaLevel(CompareOp::Gte, 68))
            );
        }

        for (mut prof, hide_comment) in [
            (strict, "5. Maps — Hide Low Contracts (< ilvl 83)"),
            (uber, "5. Maps — Hide Ordinary Contracts (Uber)"),
        ] {
            prof.leveling.enabled = true;
            let pdoc = build_filter_document(&board, &prof).unwrap();
            let hide_contracts = pdoc
                .blocks
                .iter()
                .find(|b| b.comment.as_deref() == Some(hide_comment))
                .unwrap();
            assert!(
                hide_contracts
                    .conditions
                    .contains(&Condition::AreaLevel(CompareOp::Gte, 68))
            );
            let prog_drops = pdoc
                .blocks
                .iter()
                .find(|b| {
                    b.comment.as_deref()
                        == Some("10b. Leveling — Progression Drops (AreaLevel < 68)")
                })
                .unwrap();
            assert!(block_has_class(prog_drops, "Contracts"));
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe2_strictness_alignment_uncut_gems_jewellery_breach_relics_trials_and_tablets() {
        let mut board = sample_poe2_board(true);
        let dr = board.divine_rate.unwrap();
        // Add S-tier, B-tier, and cheap C-tier Precursor Tablets plus an unclassified Map item
        // (must NOT leak into flat economy).
        board.items.extend([
            mk_item(
                Game::Poe2,
                "Jackpot Precursor Tablet",
                FilterCategory::Map,
                "Tablet",
                180.0,
                dr,
                false,
            ),
            mk_item(
                Game::Poe2,
                "Mid Precursor Tablet",
                FilterCategory::Map,
                "Tablet",
                12.0,
                dr,
                false,
            ),
            mk_item(
                Game::Poe2,
                "Cheap Precursor Tablet",
                FilterCategory::Map,
                "Tablet",
                0.5,
                dr,
                false,
            ),
            FilterEconomyItem {
                name: "Unclassified Waystone".to_owned(),
                category: FilterCategory::Map,
                item_class: None,
                chaos_value: None,
                exalted_value: Some(200.0),
                divine_value: Some(200.0 / dr),
                cx_traded_price: Some(200.0),
                cx_volume_24h: Some(50.0),
                cx_gold_fee: Some(10.0),
                ninja_value: Some(200.0),
                ninja_listings: Some(100),
                thin: false,
                price_source: PriceSource::Ninja,
                stack_size: None,
            },
        ]);

        // Standard: keeps all Waystones (no Hide Below Tier), Breach Rings below ilvl 75 with Gear C-tier,
        //    Uncut Spirit & Support Gems visible (only low Uncut Skill Gems hidden),
        //    Relics toned down quietly, and Trial Keys keep < ilvl 75 quiet.
        let std_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let std_doc = build_filter_document(&board, &std_profile).unwrap();
        let std_text = std_doc.render().unwrap();
        assert!(std_text.contains("# 5. Waystones — Tier 11-14"));
        assert!(std_text.contains("# 5. Waystones — Tier 1-10"));
        assert!(!std_text.contains("# 5. Waystones — Hide Below Tier"));
        let breach_all = std_doc
            .blocks
            .iter()
            .find(|b| {
                b.comment.as_deref()
                    == Some("4. PoE 2 Crafting — Breach Rings (All Remaining) [Normal]")
            })
            .unwrap();
        assert!(
            breach_all
                .actions
                .iter()
                .any(|a| matches!(a, StyleAction::SetBorderColor(_))),
            "Breach Rings (All Remaining) must use pal.gear.c with drop-group border, not borderless c_low"
        );
        assert!(std_text.contains("# 4. Gems — Uncut Spirit Gems"));
        assert!(std_text.contains("# 4. Gems — Uncut Support Gems"));
        let std_skill_hide = std_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("4. Gems — Hide Low Uncut Skill Gems (< 17)"))
            .unwrap();
        assert!(block_has_class(std_skill_hide, "Uncut Skill Gems"));
        assert!(!block_has_class(std_skill_hide, "Uncut Spirit Gems"));

        let relics_blk = std_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("5. Endgame — Relics"))
            .unwrap();
        assert!(
            !relics_blk.actions.iter().any(|a| matches!(
                a,
                StyleAction::PlayAlertSound { .. } | StyleAction::PlayEffect { .. }
            )),
            "PoE 2 Relics must use quiet style without beam or alert sound"
        );
        assert!(std_text.contains("# 5. Endgame — Trial Keys (ilvl 75+)"));
        assert!(std_text.contains("# 5. Endgame — Low Trial Keys (< ilvl 75)"));

        // Strict: keeps Uncut Spirit & Support Gems visible, shows Top Rare Jewellery (< ilvl 82)
        //    alongside ilvl 82+ Rare Marquee Jewellery, hides < ilvl 75 Trial Keys, and tiers Tablets.
        let strict = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Strict);
        let strict_doc = build_filter_document(&board, &strict).unwrap();
        let strict_text = strict_doc.render().unwrap();
        assert!(strict_text.contains("# 4. Gems — Uncut Spirit Gems"));
        assert!(strict_text.contains("# 4. Gems — Uncut Support Gems"));
        assert!(strict_text.contains("# 4. Gems — Hide Low Uncut Skill Gems (< 19)"));
        assert!(!strict_text.contains("# 4. Gems — Hide Low Uncut Support Gems (Uber)"));
        assert!(strict_text.contains("# 10. Plain Rares — Top Jewellery"));
        assert!(!strict_text.contains("# 4. PoE 2 Crafting — Breach Rings (All Remaining)"));
        assert!(strict_text.contains("# 5. Endgame — Trial Keys (ilvl 80+)"));
        assert!(strict_text.contains("# 5. Endgame — Hide Low Trial Keys (< ilvl 75)"));
        assert!(!strict_text.contains("\"Unclassified Waystone\""));

        // Precursor Tablet economy tiering: S in Step 3 (`Rarity <= Rare` so Unique tablets aren't shadowed),
        // Unique protected in Step 5, B in Step 6, C in Step 8 (never hidden by default), unpriced in Step 10.
        let step3_maps_blk = strict_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("3. Economy — S · Tink (Maps & Endgame)"))
            .unwrap();
        assert!(
            step3_maps_blk
                .conditions
                .contains(&Condition::Rarity(CompareOp::Lte, Rarity::Rare))
        );
        let step3_maps = strict_text
            .find("# 3. Economy — S · Tink (Maps & Endgame)")
            .unwrap();
        let step5_uniq_tab = strict_text
            .find("# 5. Endgame — Unique Precursor Tablets")
            .unwrap();
        let step6_tab = strict_text
            .find("# 6. Economy — B · Maps & Tablets")
            .unwrap();
        let step8_tab = strict_text
            .find("# 8. Economy — C · Maps & Tablets")
            .unwrap();
        let step9_hide = strict_text
            .find("# 9. Economy — Hide Below Threshold")
            .unwrap();
        let step10_unpriced = strict_text
            .find("# 10. Endgame — Unpriced Precursor Tablets")
            .unwrap();
        assert!(step3_maps < step5_uniq_tab && step5_uniq_tab < step6_tab);
        assert!(step6_tab < step8_tab && step8_tab < step9_hide && step9_hide < step10_unpriced);
        assert!(strict_text[step3_maps..step5_uniq_tab].contains("\"Jackpot Precursor Tablet\""));
        assert!(strict_text[step6_tab..step8_tab].contains("\"Mid Precursor Tablet\""));
        assert!(strict_text[step8_tab..step9_hide].contains("\"Cheap Precursor Tablet\""));
        assert!(!strict_text[step9_hide..step10_unpriced].contains("\"Cheap Precursor Tablet\""));

        // When user explicitly enables `Map.allow_hiding`, cheap tablet hides in Step 9
        // (`Rarity == Normal`, `Corrupted False`) strictly BEFORE `10. Endgame - Unpriced Precursor Tablets`,
        // while thin-listed or stale-board tablets are never hidden.
        let mut hide_maps = strict.clone();
        hide_maps.categories.insert(
            FilterCategory::Map,
            CategoryRuleConfig {
                allow_hiding: true,
                c_tier_sound: false,
            },
        );
        let mut board_with_thin_tab = board.clone();
        board_with_thin_tab.items.push(mk_item(
            Game::Poe2,
            "Thin Cheap Precursor Tablet",
            FilterCategory::Map,
            "Tablet",
            0.2,
            dr,
            true,
        ));
        let hide_maps_doc = build_filter_document(&board_with_thin_tab, &hide_maps).unwrap();
        let tab_hide_idx = hide_maps_doc
            .blocks
            .iter()
            .position(|b| {
                b.comment.as_deref() == Some("9. Economy — Hide Below Threshold")
                    && block_has_base(b, "Cheap Precursor Tablet")
            })
            .unwrap();
        let unpriced_tab_idx = hide_maps_doc
            .blocks
            .iter()
            .position(|b| b.comment.as_deref() == Some("10. Endgame — Unpriced Precursor Tablets"))
            .unwrap();
        assert!(tab_hide_idx < unpriced_tab_idx);
        assert!(
            hide_maps_doc.blocks[tab_hide_idx]
                .conditions
                .contains(&Condition::Rarity(CompareOp::Exact, Rarity::Normal))
        );
        assert!(
            hide_maps_doc.blocks[tab_hide_idx]
                .conditions
                .contains(&Condition::Corrupted(false))
        );
        assert!(!block_has_base(
            &hide_maps_doc.blocks[tab_hide_idx],
            "Thin Cheap Precursor Tablet"
        ));

        let mut stale_tab_board = board_with_thin_tab;
        stale_tab_board.is_fresh = false;
        let stale_hide_text = compile_filter(&stale_tab_board, &hide_maps).unwrap().text;
        assert!(!stale_hide_text.contains("# 9. Economy — Hide Below Threshold"));

        let step8_c_tab_blk = strict_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("8. Economy — C · Maps & Tablets"))
            .unwrap();
        assert!(
            step8_c_tab_blk
                .conditions
                .contains(&Condition::Rarity(CompareOp::Exact, Rarity::Normal))
        );
        assert!(
            step8_c_tab_blk
                .conditions
                .contains(&Condition::Corrupted(false))
        );

        // Strict + leveling gates Trial Key hides to AreaLevel >= 65 and rescues them in Progression Drops.
        let mut strict_lvl = strict;
        strict_lvl.leveling.enabled = true;
        let strict_lvl_doc = build_filter_document(&board, &strict_lvl).unwrap();
        let hide_trial = strict_lvl_doc
            .blocks
            .iter()
            .find(|b| b.comment.as_deref() == Some("5. Endgame — Hide Low Trial Keys (< ilvl 75)"))
            .unwrap();
        assert!(
            hide_trial
                .conditions
                .contains(&Condition::AreaLevel(CompareOp::Gte, 65))
        );
        let prog_drops = strict_lvl_doc
            .blocks
            .iter()
            .find(|b| {
                b.comment.as_deref() == Some("10b. Leveling — Progression Drops (AreaLevel < 65)")
            })
            .unwrap();
        assert!(block_has_class(prog_drops, "Trial Coins"));
        assert!(block_has_class(prog_drops, "Inscribed Ultimatum"));

        // Uber: hides low Uncut Spirit & Support Gems and < ilvl 80 Trial Keys, while keeping
        //    ilvl 82+ Rare Marquee Jewellery visible; manual `min_uncut_gem_level = 1` rescues Support Gems too.
        let uber = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        let uber_text = compile_filter(&board, &uber).unwrap().text;
        assert!(uber_text.contains("# 4. Gems — Hide Low Uncut Skill & Spirit Gems (< 20)"));
        assert!(uber_text.contains("# 4. Gems — Hide Low Uncut Support Gems (Uber)"));
        assert!(uber_text.contains("# 4. PoE 2 Crafting — Rare Marquee Jewellery (ilvl 82+)"));
        assert!(uber_text.contains("# 5. Endgame — Hide Low Trial Keys (< ilvl 80)"));

        let mut uber_any_gems = uber;
        uber_any_gems.poe2.min_uncut_gem_level = 1;
        let uber_any_text = compile_filter(&board, &uber_any_gems).unwrap().text;
        assert!(uber_any_text.contains("# 4. Gems — Uncut Support Gems"));
        assert!(!uber_any_text.contains("# 4. Gems — Hide Low Uncut Support Gems (Uber)"));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn compilers_defend_against_cached_verisium_placeholder_and_invalid_base_types() {
        let mut p2_board = sample_poe2_board(true);
        let dr = p2_board.divine_rate.unwrap();
        p2_board.items.push(mk_item(
            Game::Poe2,
            "[Unused] Dev Currency",
            FilterCategory::Currency,
            "Stackable Currency",
            500.0,
            dr,
            false,
        ));
        p2_board.unique_bases.extend([
            UniqueBaseGroup {
                base_type: "Runemastered Torment Jacket".to_owned(),
                item_class: Some("Body Armours".to_owned()),
                unique_names: vec!["Zerphi's Serape".to_owned()],
                min_base_value: Some(25.0 * dr),
                max_base_value: Some(25.0 * dr),
                min_divine_value: Some(25.0),
                max_divine_value: Some(25.0),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            },
            UniqueBaseGroup {
                base_type: "Runeforged Garment".to_owned(),
                item_class: Some("Body Armours".to_owned()),
                unique_names: vec!["Skin of the Loyal".to_owned()],
                min_base_value: Some(3.0 * dr),
                max_base_value: Some(3.0 * dr),
                min_divine_value: Some(3.0),
                max_divine_value: Some(3.0),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            },
            UniqueBaseGroup {
                base_type: "Waystone (Tier 15)".to_owned(),
                item_class: Some("Waystones".to_owned()),
                unique_names: vec!["Synthetic".to_owned()],
                min_base_value: Some(20.0 * dr),
                max_base_value: Some(20.0 * dr),
                min_divine_value: Some(20.0),
                max_divine_value: Some(20.0),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            },
            UniqueBaseGroup {
                base_type: "Ring".to_owned(),
                item_class: Some("Rings".to_owned()),
                unique_names: vec!["Kalandra's Touch".to_owned()],
                min_base_value: Some(120.0 * dr),
                max_base_value: Some(120.0 * dr),
                min_divine_value: Some(120.0),
                max_divine_value: Some(120.0),
                is_ambiguous: false,
                has_unpriced_unique: false,
                thin: false,
                is_jewel: false,
                corrupted_price_only: false,
            },
        ]);
        p2_board.chancing_bases.push(ChancingBaseEntry {
            base_type: "Runemastered Heavy Belt".to_owned(),
            item_class: Some("Belts".to_owned()),
            top_unique_name: "Headhunter".to_owned(),
            top_unique_divine: 90.0,
            top_unique_base_value: 90.0 * dr,
            thin: false,
        });
        p2_board.crafting_bases.push(CraftingBaseEntry {
            base_type: "Runemastered Torment Jacket".to_owned(),
            item_class: Some("Body Armours".to_owned()),
            min_item_level: 82,
            influence: None,
            base_value: None,
            divine_value: None,
            listings: None,
            thin: false,
            drop_level: Some(65),
            defense_archetype: Some("dex_int".to_owned()),
            weapon_archetype: None,
            is_top_tier: true,
        });
        p2_board.base_catalog.extend([
            mk_catalog_entry(
                "Runeforged Cleaver",
                "One Hand Axe",
                "One Hand Axes",
                20,
                None,
                Some("one_hand_axe"),
            ),
            mk_catalog_entry("Zero Drop Wand", "Wand", "Wands", 0, None, Some("wand")),
        ]);
        p2_board.crafting_bases.push(CraftingBaseEntry {
            base_type: "Zero Drop Wand".to_owned(),
            item_class: Some("Wands".to_owned()),
            min_item_level: 81,
            influence: None,
            base_value: None,
            divine_value: None,
            listings: None,
            thin: false,
            drop_level: Some(0),
            defense_archetype: None,
            weapon_archetype: Some("wand".to_owned()),
            is_top_tier: true,
        });

        let mut p2_profile = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        p2_profile.leveling.enabled = true;
        let p2_text = compile_filter(&p2_board, &p2_profile).unwrap().text;
        assert!(!p2_text.contains("Runemastered"));
        assert!(!p2_text.contains("Runeforged"));
        assert!(!p2_text.contains("[Unused]"));
        assert!(!p2_text.contains("Waystone (Tier 15)"));
        assert!(!p2_text.contains("Zero Drop Wand"));
        // Kalandra's Touch (`Ring`) remains highlighted as a Unique drop.
        assert!(p2_text.contains("\"Ring\""));

        let mut p1_board = sample_poe1_board(true);
        let p1_dr = p1_board.divine_rate.unwrap();
        p1_board.cluster_jewels = vec![ClusterJewelEntry {
            base_type: "Cluster Jewel".to_owned(),
            enchant: "Synthetic".to_owned(),
            passives: Some(8),
            min_item_level: 84,
            chaos_value: 200.0,
            divine_value: Some(200.0 / p1_dr),
            listings: Some(20),
            thin: false,
        }];
        p1_board.crafting_bases.push(CraftingBaseEntry {
            base_type: "[TEMP] Test Plate".to_owned(),
            item_class: Some("Body Armours".to_owned()),
            min_item_level: 86,
            influence: None,
            base_value: Some(200.0),
            divine_value: Some(200.0 / p1_dr),
            listings: Some(20),
            thin: false,
            drop_level: Some(80),
            defense_archetype: Some("str".to_owned()),
            weapon_archetype: None,
            is_top_tier: true,
        });
        let p1_profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        let p1_text = compile_filter(&p1_board, &p1_profile).unwrap().text;
        assert!(!p1_text.contains("\"Cluster Jewel\""));
        assert!(!p1_text.contains("[TEMP] Test Plate"));
        assert!(!p1_text.contains("\"Reliquary Key\""));
        assert!(p1_text.contains("\"Voidborn Reliquary Key\""));
        assert!(p1_text.contains("Class == \"Vault Keys\""));

        // Fail-open: Strict/Uber must NOT emit suboptimal Cluster Jewel Hide when every
        // cached entry was filtered out as invalid (`"Cluster Jewel"`).
        let p1_strict = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        let p1_strict_text = compile_filter(&p1_board, &p1_strict).unwrap().text;
        assert!(
            !p1_strict_text
                .contains("# 4. Cluster Jewels — Hide Suboptimal Remaining (Strict / Uber)")
        );
    }

    fn assert_quiet_rarity_blocks(
        doc: &FilterDocument,
        pal: &crate::filter::themes::ThemePalette,
        checks: &[(&str, crate::filter::themes::PlateStyle, &[Rarity])],
    ) {
        for &(prefix, base_plate, rarities) in checks {
            for &rarity in rarities {
                let suffix = format!("[{}]", rarity.keyword());
                let blk = doc
                    .blocks
                    .iter()
                    .find(|b| {
                        b.comment
                            .as_deref()
                            .is_some_and(|c| c.starts_with(prefix) && c.ends_with(&suffix))
                    })
                    .unwrap_or_else(|| panic!("missing quiet rarity rule {prefix} {suffix}"));
                assert!(
                    blk.conditions
                        .contains(&Condition::Rarity(CompareOp::Exact, rarity))
                );
                assert_block_plate(blk, pal.quiet_rarity_plate(base_plate, rarity));
            }
        }
    }

    #[test]
    fn poe1_quiet_mixed_rarity_rules_differentiate_normal_magic_rare() {
        let mut p1_board = sample_poe1_board(true);
        p1_board.base_catalog.extend([
            mk_catalog_entry(
                "Small Life Flask",
                "LifeFlask",
                "Life Flasks",
                1,
                None,
                None,
            ),
            mk_catalog_entry("Short Bow", "Bow", "Bows", 5, None, Some("bow")),
        ]);
        let mut p1_prof = FilterProfile::for_preset(Game::Poe1, FilterStrictness::LeagueStart);
        p1_prof.leveling.enabled = true;
        let p1_doc = build_filter_document(&p1_board, &p1_prof).unwrap();
        let pal = crate::filter::themes::palette(p1_prof.theme);
        assert_quiet_rarity_blocks(
            &p1_doc,
            &pal,
            &[
                (
                    "4. Jewels — Normal & Magic Jewels (League Start)",
                    pal.gear_jewel_low.with_text(pal.gear_base_low.text),
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "8. Utility — 5-Link Gear (League Start)",
                    pal.gear_utility,
                    &[Rarity::Unique, Rarity::Rare, Rarity::Magic, Rarity::Normal],
                ),
                (
                    "8. Utility — 6-Socket Gear",
                    pal.gear_utility,
                    &[Rarity::Rare, Rarity::Magic, Rarity::Normal],
                ),
                (
                    "8. Utility — Utility Flasks (ilvl 84+)",
                    pal.gear_utility,
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "10b. Leveling — Early Normal & Magic Jewellery",
                    pal.c_low,
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "10b. Leveling — Bows Bases",
                    pal.c_low,
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "10b. Leveling — Early Act 1 Starter Gear",
                    pal.c_low,
                    &[Rarity::Rare, Rarity::Magic, Rarity::Normal],
                ),
            ],
        );
    }

    #[test]
    fn poe2_quiet_mixed_rarity_rules_differentiate_normal_magic_rare() {
        let mut p2_board = sample_poe2_board(true);
        p2_board.base_catalog.push(mk_catalog_entry(
            "Lesser Life Flask",
            "LifeFlask",
            "Life Flasks",
            1,
            None,
            None,
        ));
        let mut p2_prof = FilterProfile::for_preset(Game::Poe2, FilterStrictness::LeagueStart);
        p2_prof.poe2.salvage = SalvageMode::Show;
        p2_prof.leveling.enabled = true;
        let p2_doc = build_filter_document(&p2_board, &p2_prof).unwrap();
        let pal = crate::filter::themes::palette(p2_prof.theme);
        assert_quiet_rarity_blocks(
            &p2_doc,
            &pal,
            &[
                (
                    "4. Jewels — Normal & Magic Jewels",
                    pal.gear_jewel_low.with_text(pal.gear_base_low.text),
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "4. PoE 2 Crafting — Breach Rings (ilvl 75+)",
                    pal.gear.c.with_text(pal.gear_base_low.text),
                    &[Rarity::Rare, Rarity::Magic, Rarity::Normal],
                ),
                (
                    "4. PoE 2 Clean Crafting Bases (Normal/Magic, ilvl 80+)",
                    pal.gear_base_low,
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "8. Salvage — Socketed Gear",
                    pal.gear_utility,
                    &[Rarity::Rare, Rarity::Magic, Rarity::Normal],
                ),
                (
                    "8. Utility — Top Endgame Flasks (ilvl 83+)",
                    pal.gear_utility,
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "8. Utility — Marquee Charms",
                    pal.gear_utility,
                    &[Rarity::Magic, Rarity::Normal],
                ),
                (
                    "10b. Leveling — Socketed Salvage Gear",
                    pal.gear_utility,
                    &[Rarity::Rare, Rarity::Magic, Rarity::Normal],
                ),
                (
                    "10b. Leveling — Charms",
                    pal.gear_utility,
                    &[Rarity::Magic, Rarity::Normal],
                ),
            ],
        );
    }
}

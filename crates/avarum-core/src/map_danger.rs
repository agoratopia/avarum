//! Pure Path of Exile 1 Map and Path of Exile 2 Waystone danger-modifier matcher.
//!
//! Evaluates user-enabled built-in presets and custom case-insensitive phrases
//! against parsed map/waystone modifier lines so the price-check overlay and
//! workbench surface build-breaking rolls immediately without network or DB I/O.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item_parser::{ItemFlag, ParsedItem};

/// Built-in build-breaking Map (PoE 1) and Waystone (PoE 2) modifier presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DangerModPreset {
    /// Monsters reflect Elemental Damage (PoE 1).
    ElementalReflect,
    /// Monsters reflect Physical Damage (PoE 1).
    PhysicalReflect,
    /// Players cannot Regenerate Life, Mana or Energy Shield (PoE 1).
    NoRegen,
    /// Monsters cannot be Leeched from / Players cannot Leech (PoE 1).
    NoLeech,
    /// Players have less Recovery Rate of Life and Energy Shield (PoE 1 & PoE 2).
    LessRecovery,
    /// Players have reduced maximum Resistances (PoE 1 & PoE 2).
    MinusMaxRes,
    /// Monster damage penetrates Elemental Resistances (PoE 1 T17 & PoE 2).
    ElePenetration,
    /// Players are Cursed with Temporal Chains (PoE 1 & PoE 2).
    TemporalChains,
    /// Players gain reduced Flask Charges (PoE 1 & PoE 2).
    LessFlaskCharges,
    /// Monsters have a chance to Avoid Elemental Ailments (PoE 1 & PoE 2).
    AvoidAilments,
    /// Players have less Cooldown Recovery Rate (PoE 1 & PoE 2).
    LessCooldownRecovery,
    /// Players have reduced Chance to Block (PoE 1 & PoE 2).
    LessBlock,
    /// Monsters steal Power, Frenzy and Endurance charges on Hit (PoE 1).
    StealCharges,
    /// Area has patches of Burning Ground (PoE 1 & PoE 2).
    BurningGround,
}

impl DangerModPreset {
    /// All built-in danger-mod presets in canonical Settings display order.
    pub const ALL: [Self; 14] = [
        Self::ElementalReflect,
        Self::PhysicalReflect,
        Self::NoRegen,
        Self::NoLeech,
        Self::LessRecovery,
        Self::MinusMaxRes,
        Self::ElePenetration,
        Self::TemporalChains,
        Self::LessFlaskCharges,
        Self::AvoidAilments,
        Self::LessCooldownRecovery,
        Self::LessBlock,
        Self::StealCharges,
        Self::BurningGround,
    ];

    /// Default presets enabled for new configs.
    pub const DEFAULTS: [Self; 6] = [
        Self::ElementalReflect,
        Self::PhysicalReflect,
        Self::NoRegen,
        Self::NoLeech,
        Self::LessRecovery,
        Self::MinusMaxRes,
    ];

    /// Returns `true` when this preset applies to `game`.
    ///
    /// Path of Exile 2 waystones do not roll PoE 1-only reflect or charge-steal
    /// modifiers (`ElementalReflect`, `PhysicalReflect`, `StealCharges`).
    #[must_use]
    pub const fn applies_to(self, game: Game) -> bool {
        match game {
            Game::Poe1 => true,
            Game::Poe2 => !matches!(
                self,
                Self::ElementalReflect | Self::PhysicalReflect | Self::StealCharges
            ),
        }
    }

    /// Returns all built-in presets applicable to `game` in canonical display order.
    #[must_use]
    pub fn all_for(game: Game) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|preset| preset.applies_to(game))
            .collect()
    }

    /// Returns default presets applicable to `game` in canonical display order.
    #[must_use]
    pub fn defaults_for(game: Game) -> Vec<Self> {
        Self::DEFAULTS
            .into_iter()
            .filter(|preset| preset.applies_to(game))
            .collect()
    }

    /// Short display label used in Settings toggles and `RarityHeader` danger tags.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ElementalReflect => "Ele Reflect",
            Self::PhysicalReflect => "Phys Reflect",
            Self::NoRegen => "No Regen",
            Self::NoLeech => "No Leech",
            Self::LessRecovery => "Less Recovery",
            Self::MinusMaxRes => "-Max Res",
            Self::ElePenetration => "Ele Pen",
            Self::TemporalChains => "Temp Chains",
            Self::LessFlaskCharges => "Less Flasks",
            Self::AvoidAilments => "Avoid Ailments",
            Self::LessCooldownRecovery => "Less CDR",
            Self::LessBlock => "Less Block",
            Self::StealCharges => "Steal Charges",
            Self::BurningGround => "Burning Ground",
        }
    }

    /// Terse tooltip naming the modifier text matched by this preset.
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::ElementalReflect => "Monsters reflect Elemental Damage",
            Self::PhysicalReflect => "Monsters reflect Physical Damage",
            Self::NoRegen => "Players cannot Regenerate Life, Mana or Energy Shield",
            Self::NoLeech => "Monsters cannot be Leeched from",
            Self::LessRecovery => "Less Recovery Rate of Life and Energy Shield",
            Self::MinusMaxRes => "-% to maximum Player Resistances",
            Self::ElePenetration => "Monster Damage Penetrates Elemental Resistances",
            Self::TemporalChains => "Players are Cursed with Temporal Chains",
            Self::LessFlaskCharges => "Reduced Flask Charges gained",
            Self::AvoidAilments => "Monsters have chance to Avoid Elemental Ailments",
            Self::LessCooldownRecovery => "Players have less Cooldown Recovery Rate",
            Self::LessBlock => "Players have reduced Chance to Block",
            Self::StealCharges => "Monsters steal Power, Frenzy and Endurance charges on Hit",
            Self::BurningGround => "Area has patches of Burning Ground",
        }
    }

    /// Returns `true` when lowercase modifier text `lower` matches this preset.
    fn matches_lower(self, lower: &str) -> bool {
        match self {
            Self::ElementalReflect => {
                lower.contains("reflect") && lower.contains("elemental damage")
            }
            Self::PhysicalReflect => lower.contains("reflect") && lower.contains("physical damage"),
            Self::NoRegen => lower.contains("cannot regenerate"),
            Self::NoLeech => lower.contains("cannot leech") || lower.contains("cannot be leeched"),
            Self::LessRecovery => lower.contains("less recovery rate"),
            Self::MinusMaxRes => {
                !lower.contains("monsters")
                    && lower.contains("maximum")
                    && lower.contains("resistances")
                    && lower.contains('-')
            }
            Self::ElePenetration => {
                lower.contains("penetrate")
                    && (lower.contains("elemental resistance") || lower.contains("resistance"))
            }
            Self::TemporalChains => lower.contains("temporal chains"),
            Self::LessFlaskCharges => {
                (lower.contains("reduced") || lower.contains("less"))
                    && lower.contains("flask charges")
            }
            Self::AvoidAilments => lower.contains("avoid elemental ailments"),
            Self::LessCooldownRecovery => {
                (lower.contains("less") || lower.contains("reduced"))
                    && lower.contains("cooldown recovery")
            }
            Self::LessBlock => {
                (lower.contains("less") || lower.contains("reduced"))
                    && (lower.contains("chance to block") || lower.contains("block chance"))
            }
            Self::StealCharges => lower.contains("steal") && lower.contains("charges on hit"),
            Self::BurningGround => lower.contains("burning ground"),
        }
    }
}

/// User-configured Map & Waystone danger-modifier warning rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DangerModConfig {
    /// Enabled built-in danger-modifier presets.
    pub enabled_presets: Vec<DangerModPreset>,
    /// Optional user-defined case-insensitive substring phrases (e.g. `"hexproof"`).
    pub custom_phrases: Vec<String>,
}

impl Default for DangerModConfig {
    fn default() -> Self {
        Self {
            enabled_presets: DangerModPreset::DEFAULTS.to_vec(),
            custom_phrases: Vec::new(),
        }
    }
}

impl DangerModConfig {
    /// Returns `true` when `preset` is enabled.
    #[must_use]
    pub fn is_enabled(&self, preset: DangerModPreset) -> bool {
        self.enabled_presets.contains(&preset)
    }

    /// Returns a copy with `preset` toggled on or off, preserving canonical order.
    #[must_use]
    pub fn with_toggled(&self, preset: DangerModPreset) -> Self {
        let mut next = self.clone();
        if next.is_enabled(preset) {
            next.enabled_presets.retain(|p| *p != preset);
        } else {
            next.enabled_presets.push(preset);
            next.enabled_presets.sort();
            next.enabled_presets.dedup();
        }
        next
    }

    /// Formats `custom_phrases` as a comma-separated string for Settings inputs.
    #[must_use]
    pub fn format_custom_phrases(&self) -> String {
        self.custom_phrases.join(", ")
    }

    /// Parses comma- or newline-separated custom phrases, trimming whitespace
    /// and case-insensitively deduplicating while preserving entry order.
    #[must_use]
    pub fn parse_custom_phrases(raw: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for part in raw.split([',', '\n', '\r']) {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(trimmed.to_owned());
            }
        }
        out
    }
}

/// Danger-modifier evaluation summary for a parsed Map or Waystone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapDangerReport {
    /// Deduplicated short danger tags in display order for `RarityHeader`.
    pub tags: Vec<String>,
}

/// Returns `true` when `item` is a PoE 1 Map or PoE 2 Waystone eligible for
/// map danger-modifier warnings (excluding non-map items that merely carry
/// `Area Level:` or `Monster Level:`, such as Heist Contracts or Beasts).
#[must_use]
pub fn is_map_or_waystone(item: &ParsedItem) -> bool {
    matches!(item.item_class.as_str(), "Maps" | "Waystones")
        || item.map.as_ref().is_some_and(|m| {
            m.map_tier.is_some() || m.waystone_tier.is_some() || m.delirium_pct.is_some()
        })
        || item.has_flag(ItemFlag::Blighted)
        || item.has_flag(ItemFlag::BlightRavaged)
}

/// Matches a single modifier line against `cfg`, returning the short preset
/// label or custom phrase that triggered.
#[must_use]
pub fn match_danger_mod_text(mod_text: &str, cfg: &DangerModConfig) -> Option<String> {
    let lower = mod_text.to_ascii_lowercase();
    for preset in DangerModPreset::ALL {
        if cfg.is_enabled(preset) && preset.matches_lower(&lower) {
            return Some(preset.label().to_owned());
        }
    }
    for phrase in &cfg.custom_phrases {
        let trimmed = phrase.trim();
        if !trimmed.is_empty() && lower.contains(&trimmed.to_ascii_lowercase()) {
            return Some(trimmed.to_owned());
        }
    }
    None
}

/// Evaluates all modifier lines on `item` against `cfg`, returning an empty
/// report for non-map / non-waystone items.
#[must_use]
pub fn evaluate_map_danger(item: &ParsedItem, cfg: &DangerModConfig) -> MapDangerReport {
    if !is_map_or_waystone(item) {
        return MapDangerReport::default();
    }
    let mut seen = HashSet::new();
    let mut tags = Vec::new();
    for m in &item.mods {
        let lower = m.text.to_ascii_lowercase();
        for preset in DangerModPreset::ALL {
            if cfg.is_enabled(preset) && preset.matches_lower(&lower) {
                let lbl = preset.label();
                if seen.insert(lbl.to_ascii_lowercase()) {
                    tags.push(lbl.to_owned());
                }
            }
        }
        for phrase in &cfg.custom_phrases {
            let trimmed = phrase.trim();
            if !trimmed.is_empty() {
                let key = trimmed.to_ascii_lowercase();
                if lower.contains(&key) && seen.insert(key) {
                    tags.push(trimmed.to_owned());
                }
            }
        }
    }
    MapDangerReport { tags }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_parser::parse_item_text;

    #[test]
    fn matches_all_fourteen_presets_and_real_clipboard_fixtures() {
        let all_cfg = DangerModConfig {
            enabled_presets: DangerModPreset::ALL.to_vec(),
            custom_phrases: Vec::new(),
        };

        let cases = [
            (
                "Monsters reflect 18% of Elemental Damage",
                DangerModPreset::ElementalReflect,
            ),
            (
                "Monsters reflect 18% of Physical Damage",
                DangerModPreset::PhysicalReflect,
            ),
            (
                "Players cannot Regenerate Life, Mana or Energy Shield",
                DangerModPreset::NoRegen,
            ),
            ("Monsters cannot be Leeched from", DangerModPreset::NoLeech),
            (
                "Players cannot Leech from Monsters",
                DangerModPreset::NoLeech,
            ),
            (
                "Players have 40% less Recovery Rate of Life and Energy Shield",
                DangerModPreset::LessRecovery,
            ),
            (
                "Players have -12% to all maximum Resistances",
                DangerModPreset::MinusMaxRes,
            ),
            (
                "-10% maximum Player Resistances",
                DangerModPreset::MinusMaxRes,
            ),
            (
                "Monster Damage Penetrates 25% Elemental Resistances",
                DangerModPreset::ElePenetration,
            ),
            (
                "Players are Cursed with Temporal Chains",
                DangerModPreset::TemporalChains,
            ),
            (
                "Players gain 50% reduced Flask Charges",
                DangerModPreset::LessFlaskCharges,
            ),
            (
                "Monsters have 70% chance to Avoid Elemental Ailments",
                DangerModPreset::AvoidAilments,
            ),
            (
                "Players have 40% less Cooldown Recovery Rate",
                DangerModPreset::LessCooldownRecovery,
            ),
            (
                "Players have 40% reduced Chance to Block",
                DangerModPreset::LessBlock,
            ),
            (
                "Monsters steal Power, Frenzy and Endurance charges on Hit",
                DangerModPreset::StealCharges,
            ),
            (
                "Area has patches of Burning Ground",
                DangerModPreset::BurningGround,
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(
                match_danger_mod_text(line, &all_cfg).as_deref(),
                Some(expected.label()),
                "failed matching line: {line}"
            );
        }

        // Monster resistance mods must not trip MinusMaxRes.
        assert_eq!(
            match_danger_mod_text("Monsters have -10% to all maximum Resistances", &all_cfg),
            None
        );

        let default_cfg = DangerModConfig::default();
        let blighted = parse_item_text(include_str!(
            "../../../fixtures/clipboard/poe1/map_blighted.txt"
        ))
        .unwrap();
        assert!(is_map_or_waystone(&blighted));
        assert_eq!(
            evaluate_map_danger(&blighted, &default_cfg).tags,
            vec!["Ele Reflect", "-Max Res"]
        );

        let waystone = parse_item_text(include_str!(
            "../../../fixtures/clipboard/poe2/waystone_t15.txt"
        ))
        .unwrap();
        assert!(is_map_or_waystone(&waystone));
        assert_eq!(
            evaluate_map_danger(&waystone, &default_cfg).tags,
            vec!["Less Recovery"]
        );
    }

    #[test]
    fn ignores_non_map_and_area_level_items_even_when_mod_text_matches() {
        let cfg = DangerModConfig::default();
        let gear = parse_item_text(
            "Item Class: Body Armours\nRarity: Unique\nLoreweave\nElegant Ringmail\n--------\nItem Level: 80\n--------\nPlayers cannot Regenerate Life, Mana or Energy Shield\n+20 to all Attributes\n",
        )
        .unwrap();
        assert!(!is_map_or_waystone(&gear));
        assert_eq!(evaluate_map_danger(&gear, &cfg).tags, Vec::<String>::new());

        // Heist Contracts and Captured Beasts carry `Area Level:` / `Monster Level:` (populating
        // `item.map`) but are not Maps or Waystones.
        let contract = parse_item_text(
            "Item Class: Contracts\nRarity: Rare\nContract: Bunker\n--------\nArea Level: 83\n--------\nMonsters reflect 18% of Elemental Damage\n",
        )
        .unwrap();
        assert!(contract.map.is_some());
        assert!(!is_map_or_waystone(&contract));
        assert_eq!(
            evaluate_map_danger(&contract, &cfg).tags,
            Vec::<String>::new()
        );
    }

    #[test]
    fn parses_dedupes_and_matches_custom_phrases_case_insensitively() {
        let phrases = DangerModConfig::parse_custom_phrases(
            "  Hexproof, cannot be stunned \n hexproof , , Patches of Chilled Ground ",
        );
        assert_eq!(
            phrases,
            vec!["Hexproof", "cannot be stunned", "Patches of Chilled Ground"]
        );

        let cfg = DangerModConfig {
            enabled_presets: Vec::new(),
            custom_phrases: phrases,
        };
        assert_eq!(
            cfg.format_custom_phrases(),
            "Hexproof, cannot be stunned, Patches of Chilled Ground"
        );

        let map = parse_item_text(
            "Item Class: Maps\nRarity: Rare\nDread Grounds\nStrand Map\n--------\nMap Tier: 16\n--------\nMonsters are Hexproof\nMonsters cannot be Stunned\nMonsters are Hexproof\n",
        )
        .unwrap();
        let report = evaluate_map_danger(&map, &cfg);
        assert_eq!(report.tags, vec!["Hexproof", "cannot be stunned"]);
        assert_eq!(
            match_danger_mod_text("Monsters are Hexproof", &cfg).as_deref(),
            Some("Hexproof")
        );
    }

    #[test]
    fn toggle_dedupes_duplicates_and_serde_handles_partial_and_empty_configs() {
        let dup = DangerModConfig {
            enabled_presets: vec![
                DangerModPreset::ElementalReflect,
                DangerModPreset::ElementalReflect,
                DangerModPreset::NoLeech,
            ],
            custom_phrases: Vec::new(),
        };
        let toggled_off = dup.with_toggled(DangerModPreset::ElementalReflect);
        assert!(!toggled_off.is_enabled(DangerModPreset::ElementalReflect));
        assert_eq!(toggled_off.enabled_presets, vec![DangerModPreset::NoLeech]);

        let base = DangerModConfig::default();
        let json = serde_json::to_string(&base).unwrap();
        let parsed: DangerModConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, base);

        let partial: DangerModConfig =
            serde_json::from_str(r#"{"custom_phrases":["hexproof"]}"#).unwrap();
        assert_eq!(partial.enabled_presets, DangerModPreset::DEFAULTS.to_vec());
        assert_eq!(partial.custom_phrases, vec!["hexproof"]);

        let empty_presets: DangerModConfig =
            serde_json::from_str(r#"{"enabled_presets":[]}"#).unwrap();
        assert_eq!(empty_presets.enabled_presets, Vec::<DangerModPreset>::new());
    }

    #[test]
    fn preset_game_applicability_filters_poe1_only_mods_on_poe2() {
        for preset in DangerModPreset::ALL {
            assert!(preset.applies_to(Game::Poe1));
        }
        assert_eq!(
            DangerModPreset::all_for(Game::Poe1),
            DangerModPreset::ALL.to_vec()
        );
        assert_eq!(
            DangerModPreset::defaults_for(Game::Poe1),
            DangerModPreset::DEFAULTS.to_vec()
        );

        let poe1_only = [
            DangerModPreset::ElementalReflect,
            DangerModPreset::PhysicalReflect,
            DangerModPreset::StealCharges,
        ];
        for preset in DangerModPreset::ALL {
            let expected = !poe1_only.contains(&preset);
            assert_eq!(
                preset.applies_to(Game::Poe2),
                expected,
                "unexpected applies_to(Poe2) for {preset:?}"
            );
        }

        let poe2_all = DangerModPreset::all_for(Game::Poe2);
        assert_eq!(poe2_all.len(), DangerModPreset::ALL.len() - poe1_only.len());
        for excluded in poe1_only {
            assert!(!poe2_all.contains(&excluded));
        }

        let poe2_defaults = DangerModPreset::defaults_for(Game::Poe2);
        assert_eq!(
            poe2_defaults,
            vec![
                DangerModPreset::NoRegen,
                DangerModPreset::NoLeech,
                DangerModPreset::LessRecovery,
                DangerModPreset::MinusMaxRes,
            ]
        );
    }
}

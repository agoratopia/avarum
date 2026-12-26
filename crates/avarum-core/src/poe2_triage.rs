//! Pure Path of Exile 2 Precursor Tablet and Trial of the Sekhemas Relic
//! mod-combo triage evaluator.
//!
//! Performs zero network or database I/O so both the in-game Price Check
//! overlay and the Workbench dump-tab triage feed can classify Magic and Rare
//! Tablets and Relics into `Sell`, `Run`, or `Reforge` instantaneously, while
//! providing the single source of truth for Tablet and Relic modifier priority
//! ranks shared with [`crate::trade_query`].

use serde::{Deserialize, Serialize};

use crate::item_parser::{ItemFlag, ItemRarity, ModKind, ParsedItem};

/// Non-unique PoE 2 item family handled by [`evaluate_tablet_or_relic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabletRelicKind {
    /// Rolled PoE 2 Precursor Tablet.
    PrecursorTablet,
    /// Rolled PoE 2 Trial of the Sekhemas Relic.
    SekhemaRelic,
}

impl TabletRelicKind {
    /// Concise display label for UI strips.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PrecursorTablet => "Tablet",
            Self::SekhemaRelic => "Relic",
        }
    }
}

/// Actionable economic disposition for a rolled PoE 2 Tablet or Sekhema Relic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageVerdict {
    /// High-margin modifier combination worth listing on the Trade Site.
    Sell,
    /// Solid single-synergy or usable roll worth running yourself.
    Run,
    /// Low-value / junk rolls suited for the 3-to-1 Reforging Bench.
    Reforge,
}

impl TriageVerdict {
    /// Concise pill label shown in Price Check and Triage rows.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sell => "Sell",
            Self::Run => "Run",
            Self::Reforge => "Reforge 3:1",
        }
    }
}

/// Priority tier of one matched high-value Tablet or Relic modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageModTier {
    /// Primary market-driving multiplier (`Quant`, `Rare Mobs`, `Honour Res`, `Merchant`, etc.).
    Core,
    /// Secondary synergy or encounter roll (`Breach`, `Logbooks`, `Move Spd`, `Rooms`).
    Synergy,
}

/// One matched high-value modifier line summarized for compact UI chips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageModHit {
    /// Short human-readable stat label (e.g. `"Quant"`, `"Rare Mobs"`, `"Honour Res"`).
    pub label: String,
    /// Priority tier (`Core` vs `Synergy`).
    pub tier: TriageModTier,
    /// Primary rolled numeric value, if present.
    pub value: Option<f64>,
    /// Whether `value` represents a percentage roll.
    pub is_percent: bool,
}

impl TriageModHit {
    /// Formats a terse declarative chip label (e.g. `"Quant +7%"`, `"+2 Merchant"`, `"Breach +12%"`).
    #[must_use]
    pub fn chip_text(&self) -> String {
        match self.value {
            Some(v) if v.is_finite() && v > 0.0 => {
                let rounded = if (v - v.round()).abs() < 1.0e-6 {
                    format!("{:.0}", v.round())
                } else {
                    format!("{v:.1}")
                };
                if self.is_percent {
                    format!("{} +{rounded}%", self.label)
                } else {
                    format!("+{rounded} {}", self.label)
                }
            }
            _ => self.label.clone(),
        }
    }
}

/// Pure triage assessment for a rolled PoE 2 Precursor Tablet or Sekhema Relic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabletRelicTriage {
    /// Item family (`PrecursorTablet` or `SekhemaRelic`).
    pub kind: TabletRelicKind,
    /// Recommended action (`Sell`, `Run`, or `Reforge`).
    pub verdict: TriageVerdict,
    /// Remaining map uses parsed from Tablet implicit (`None` for Relics or missing implicit).
    pub uses_remaining: Option<u32>,
    /// Matched core & synergy modifiers sorted Core-first (up to 4 entries).
    pub highlights: Vec<TriageModHit>,
    /// Compact 1-2 item summary string for dump-tab rows (e.g. `"Quant + Rare Mobs"`).
    pub summary_tag: String,
}

/// Known non-unique PoE 2 Trial of the Sekhemas Relic base names.
const SEKHEMA_RELIC_BASES: &[&str] = &[
    "urn relic",
    "amphora relic",
    "vase relic",
    "seal relic",
    "coffer relic",
    "tapestry relic",
    "incense relic",
];

/// Matches `stem` on a word boundary inside `base_lc` after stripping any Magic
/// `" of <Suffix>"` tail (e.g. `"bountiful urn relic of speed"` -> `"urn relic"`).
fn matches_base_stem(base_lc: &str, stem: &str) -> bool {
    let before_of = base_lc.split(" of ").next().unwrap_or(base_lc).trim();
    before_of == stem
        || before_of
            .strip_suffix(stem)
            .is_some_and(|prefix| prefix.ends_with(' '))
}

/// Returns `true` when `item_class` or `base_type` identifies a PoE 2 Precursor Tablet.
#[must_use]
pub fn is_tablet_item(item_class: &str, base_type: &str) -> bool {
    if matches!(item_class, "Precursor Tablets" | "Tablets" | "Tablet") {
        return true;
    }
    let base_lc = base_type.to_ascii_lowercase();
    matches_base_stem(&base_lc, "precursor tablet") || matches_base_stem(&base_lc, "abyss tablet")
}

/// Returns `true` when `item_class` or `base_type` identifies a PoE 2 Trial of the Sekhemas Relic.
#[must_use]
pub fn is_sekhema_relic_item(item_class: &str, base_type: &str) -> bool {
    if matches!(item_class, "Relics" | "Sekhema Relics") {
        return true;
    }
    let base_lc = base_type.to_ascii_lowercase();
    SEKHEMA_RELIC_BASES
        .iter()
        .any(|stem| matches_base_stem(&base_lc, stem))
}

/// Priority tier (`0` = core map-juicing multiplier, `1` = encounter/mechanic
/// juicing, `2` = low-value/junk) for PoE 2 Precursor Tablet explicit modifiers.
#[must_use]
pub fn tablet_mod_priority_rank(lower: &str) -> u8 {
    match classify_tablet_explicit(lower, None) {
        Some(hit) if hit.tier == TriageModTier::Core => 0,
        Some(_) => 1,
        None => 2,
    }
}

/// Priority tier (`0` = core Sekhema multiplier, `1` = secondary synergy,
/// `2` = low-value/junk) for PoE 2 Trial of the Sekhemas Relic explicit modifiers.
#[must_use]
pub fn relic_mod_priority_rank(lower: &str) -> u8 {
    match classify_relic_explicit(lower, None) {
        Some(hit) if hit.tier == TriageModTier::Core => 0,
        Some(_) => 1,
        None => 2,
    }
}

/// Evaluates a rolled (`Magic` or `Rare`) PoE 2 Precursor Tablet or Sekhema
/// Relic for instant `Sell` / `Run` / `Reforge` triage.
///
/// Returns `None` for `Normal` (unrolled crafting bases), `Unique`,
/// `Unidentified`, `Currency`, `Gem`, or non-Tablet/non-Relic items.
#[must_use]
pub fn evaluate_tablet_or_relic(item: &ParsedItem) -> Option<TabletRelicTriage> {
    if !matches!(item.rarity, ItemRarity::Magic | ItemRarity::Rare)
        || item.has_flag(ItemFlag::Unidentified)
    {
        return None;
    }

    if is_tablet_item(&item.item_class, &item.base_type) {
        return Some(evaluate_tablet(item));
    }
    if is_sekhema_relic_item(&item.item_class, &item.base_type) {
        return Some(evaluate_relic(item));
    }
    None
}

fn parse_tablet_uses(item: &ParsedItem) -> Option<u32> {
    for m in &item.mods {
        if m.kind != ModKind::Implicit {
            continue;
        }
        let lower = m.text.to_ascii_lowercase();
        if (lower.contains("uses remaining") || lower.contains("use remaining"))
            && let Some(&val) = m.values.first()
            && val.is_finite()
            && val >= 0.0
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            return Some(val.round() as u32);
        }
    }
    None
}

fn classify_tablet_core(lower: &str, value: Option<f64>) -> Option<TriageModHit> {
    let is_pct = lower.contains('%');
    if lower.contains("quantity of items found") && lower.contains("increased") {
        return Some(TriageModHit {
            label: "Quant".to_owned(),
            tier: TriageModTier::Core,
            value,
            is_percent: true,
        });
    }
    if lower.contains("rarity of items found") && lower.contains("increased") {
        return Some(TriageModHit {
            label: "Rarity".to_owned(),
            tier: TriageModTier::Core,
            value,
            is_percent: true,
        });
    }
    if lower.contains("rare monsters") && lower.contains("additional modifier") {
        return Some(TriageModHit {
            label: "Extra Rare Mod".to_owned(),
            tier: TriageModTier::Core,
            value,
            is_percent: is_pct,
        });
    }
    if lower.contains("rare monsters")
        && !lower.contains("waystone")
        && !lower.contains("gold")
        && !lower.contains("drop")
        && (lower.contains("increased")
            || lower.contains("additional")
            || lower.contains("chance")
            || lower.contains("modifier"))
    {
        return Some(TriageModHit {
            label: "Rare Mobs".to_owned(),
            tier: TriageModTier::Core,
            value,
            is_percent: is_pct,
        });
    }
    if lower.contains("pack size") {
        return Some(TriageModHit {
            label: "Pack Size".to_owned(),
            tier: TriageModTier::Core,
            value,
            is_percent: true,
        });
    }
    None
}

fn classify_tablet_synergy_label(lower: &str) -> Option<&'static str> {
    if lower.contains("additional breach") {
        Some("Breach")
    } else if lower.contains("breach") && lower.contains("splinter") {
        Some("Breach Splinters")
    } else if lower.contains("breach")
        && (lower.contains("monster density")
            || lower.contains("clasped hand")
            || lower.contains("increased monsters"))
    {
        Some("Breach Density")
    } else if lower.contains("additional ritual") {
        Some("Ritual")
    } else if lower.contains("ritual") && lower.contains("omen") {
        Some("Ritual Omens")
    } else if lower.contains("ritual") && lower.contains("defer") {
        Some("Ritual Defer")
    } else if lower.contains("ritual") && lower.contains("reroll") {
        Some("Ritual Reroll")
    } else if lower.contains("ritual") && (lower.contains("tribute") || lower.contains("altar")) {
        Some("Ritual Tribute")
    } else if lower.contains("additional expedition") {
        Some("Expedition")
    } else if lower.contains("expedition") && lower.contains("logbook") {
        Some("Logbooks")
    } else if lower.contains("expedition") && lower.contains("artifact") {
        Some("Artifacts")
    } else if lower.contains("expedition")
        && (lower.contains("runic monster") || lower.contains("remnant"))
    {
        Some("Runic Mobs")
    } else if lower.contains("expedition") && lower.contains("explosive") {
        Some("Explosive Range")
    } else if lower.contains("simulacrum")
        || (lower.contains("delirium") && lower.contains("splinter"))
    {
        Some("Deli Splinters")
    } else if lower.contains("delirium") && lower.contains("reward") {
        Some("Deli Reward")
    } else if lower.contains("additional delirium")
        || lower.contains("delirium mirror")
        || (lower.contains("delirium") && lower.contains("additional"))
    {
        Some("Delirium")
    } else if lower.contains("abyss")
        && (lower.contains("increased monsters")
            || lower.contains("rewards")
            || lower.contains("additional abyss"))
    {
        Some("Abyss")
    } else if lower.contains("to monster level") {
        Some("Monster Lvl")
    } else if lower.contains("essence")
        && (lower.contains("additional") || lower.contains("contain"))
    {
        Some("Essence")
    } else if lower.contains("shrine")
        && (lower.contains("additional") || lower.contains("contain"))
    {
        Some("Shrine")
    } else if lower.contains("strongbox")
        && (lower.contains("additional") || lower.contains("contain"))
    {
        Some("Strongbox")
    } else if lower.contains("map boss")
        && (lower.contains("additional")
            || lower.contains("waystone")
            || lower.contains("drop")
            || lower.contains("guaranteed")
            || lower.contains("quantity")
            || lower.contains("rarity"))
    {
        Some("Boss Drops")
    } else if lower.contains("waystone")
        && (lower.contains("increased")
            || lower.contains("chance")
            || lower.contains("drop")
            || lower.contains("found"))
    {
        Some("Waystones")
    } else if lower.contains("experience") && lower.contains("increased") {
        Some("XP")
    } else {
        None
    }
}

fn classify_tablet_explicit(lower: &str, value: Option<f64>) -> Option<TriageModHit> {
    if lower.contains("gold found")
        || lower.contains("magic chest")
        || lower.contains("normal chest")
        || lower.contains("open and close")
        || lower.contains("stay open")
        || lower.contains("slower")
        || lower.contains("duration")
        || lower.contains("magic monsters")
        || lower.contains("effect of shrines")
    {
        return None;
    }

    if let Some(core) = classify_tablet_core(lower, value) {
        return Some(core);
    }

    classify_tablet_synergy_label(lower).map(|label| TriageModHit {
        label: label.to_owned(),
        tier: TriageModTier::Synergy,
        value,
        is_percent: lower.contains('%'),
    })
}

fn evaluate_tablet(item: &ParsedItem) -> TabletRelicTriage {
    let uses_remaining = parse_tablet_uses(item);
    let mut hits: Vec<TriageModHit> = item
        .mods
        .iter()
        .filter(|m| matches!(m.kind, ModKind::Explicit | ModKind::Fractured))
        .filter_map(|m| {
            classify_tablet_explicit(&m.text.to_ascii_lowercase(), m.values.first().copied())
        })
        .collect();

    hits.sort_by_key(|h| h.tier);
    let core_count = hits
        .iter()
        .filter(|h| h.tier == TriageModTier::Core)
        .count();
    let total_hits = hits.len();
    let has_high_quant = hits
        .iter()
        .any(|h| h.label == "Quant" && h.value.is_some_and(|v| v >= 7.0));
    let good_uses = uses_remaining.is_none_or(|u| u >= 7);
    let sellable_uses = uses_remaining.is_none_or(|u| u >= 4);
    let can_reforge = !item.has_flag(ItemFlag::Corrupted)
        && !item.has_flag(ItemFlag::Mirrored)
        && !item.has_flag(ItemFlag::Sanctified);

    let verdict = if (core_count >= 2 && sellable_uses)
        || (core_count >= 1 && total_hits >= 2 && good_uses)
        || (has_high_quant && uses_remaining.is_some_and(|u| u >= 8))
    {
        TriageVerdict::Sell
    } else if total_hits >= 1 || !can_reforge {
        TriageVerdict::Run
    } else {
        TriageVerdict::Reforge
    };

    hits.truncate(4);
    let summary_tag = build_summary_tag(verdict, &hits);
    TabletRelicTriage {
        kind: TabletRelicKind::PrecursorTablet,
        verdict,
        uses_remaining,
        highlights: hits,
        summary_tag,
    }
}

fn classify_relic_explicit(lower: &str, value: Option<f64>) -> Option<TriageModHit> {
    if lower.contains("honour restored")
        || lower.contains("restore ")
        || lower.contains("fountains")
        || lower.contains("sacred water")
        || lower.contains("dodge roll")
        || lower.contains("trap damage")
        || lower.contains("upgrade a key")
        || lower.contains("additional key")
        || lower.contains("life regeneration")
    {
        return None;
    }

    let (label, tier, is_percent) = if lower.contains("maximum honour resistance") {
        ("Max Honour Res", TriageModTier::Core, true)
    } else if lower.contains("to honour resistance") {
        ("Honour Res", TriageModTier::Core, true)
    } else if lower.contains("maximum honour") {
        ("Max Honour", TriageModTier::Core, true)
    } else if lower.contains("merchant") && lower.contains("additional choice") {
        ("Merchant", TriageModTier::Core, false)
    } else if lower.contains("bosses take") && lower.contains("increased damage") {
        ("Boss Dmg", TriageModTier::Core, true)
    } else if lower.contains("quantity of relics") && lower.contains("dropped") {
        ("Relic Qty", TriageModTier::Core, true)
    } else if lower.contains("increased movement speed") {
        ("Move Spd", TriageModTier::Synergy, true)
    } else if lower.contains("merchant prices") {
        ("Merchant Disc", TriageModTier::Synergy, true)
    } else if lower.contains("room") && lower.contains("revealed") {
        ("Rooms", TriageModTier::Synergy, false)
    } else if lower.contains("increased defences") {
        ("Defences", TriageModTier::Synergy, true)
    } else if lower.contains("avoid gaining an affliction") {
        ("Avoid Affliction", TriageModTier::Synergy, true)
    } else {
        return None;
    };

    Some(TriageModHit {
        label: label.to_owned(),
        tier,
        value,
        is_percent,
    })
}

fn evaluate_relic(item: &ParsedItem) -> TabletRelicTriage {
    let mut hits: Vec<TriageModHit> = item
        .mods
        .iter()
        .filter(|m| matches!(m.kind, ModKind::Explicit | ModKind::Fractured))
        .filter_map(|m| {
            classify_relic_explicit(&m.text.to_ascii_lowercase(), m.values.first().copied())
        })
        .collect();

    hits.sort_by_key(|h| h.tier);
    let core_count = hits
        .iter()
        .filter(|h| h.tier == TriageModTier::Core)
        .count();
    let total_hits = hits.len();
    let has_two_merchant = hits
        .iter()
        .any(|h| h.label == "Merchant" && h.value.is_some_and(|v| v >= 2.0));
    let base_lc = item.base_type.to_ascii_lowercase();
    let compact_shape =
        matches_base_stem(&base_lc, "urn relic") || matches_base_stem(&base_lc, "seal relic");
    let has_high_hres = hits
        .iter()
        .any(|h| h.label == "Honour Res" && h.value.is_some_and(|v| v >= 30.0));

    let can_reforge = !item.has_flag(ItemFlag::Corrupted)
        && !item.has_flag(ItemFlag::Mirrored)
        && !item.has_flag(ItemFlag::Sanctified);
    let verdict = if core_count >= 2
        || has_two_merchant
        || (core_count >= 1 && total_hits >= 2 && (compact_shape || has_high_hres))
    {
        TriageVerdict::Sell
    } else if total_hits >= 1 || !can_reforge {
        TriageVerdict::Run
    } else {
        TriageVerdict::Reforge
    };

    hits.truncate(4);
    let summary_tag = build_summary_tag(verdict, &hits);
    TabletRelicTriage {
        kind: TabletRelicKind::SekhemaRelic,
        verdict,
        uses_remaining: None,
        highlights: hits,
        summary_tag,
    }
}

fn build_summary_tag(verdict: TriageVerdict, hits: &[TriageModHit]) -> String {
    if hits.is_empty() {
        return verdict.label().to_owned();
    }
    hits.iter()
        .take(2)
        .map(|h| h.label.as_str())
        .collect::<Vec<_>>()
        .join(" + ")
}

#[cfg(test)]
mod tests {
    use crate::item_parser::parse_item_text;

    use super::*;

    #[test]
    fn evaluates_precursor_tablet_sell_run_reforge_and_skips_normal() {
        let sell_tablet = parse_item_text(include_str!(
            "../../../fixtures/clipboard/poe2/precursor_tablet_breach.txt"
        ))
        .unwrap();
        let res = evaluate_tablet_or_relic(&sell_tablet).expect("tablet triage");
        assert_eq!(res.kind, TabletRelicKind::PrecursorTablet);
        assert_eq!(res.verdict, TriageVerdict::Sell);
        assert_eq!(res.uses_remaining, Some(10));
        assert_eq!(res.summary_tag, "Quant + Rare Mobs");
        assert!(res.highlights.iter().any(|h| h.chip_text() == "Quant +7%"));
        assert!(
            res.highlights
                .iter()
                .any(|h| h.chip_text() == "Breach +12%")
        );

        // Verify flat vs percentage formatting and Ritual Omen / +Monster Level support.
        let flat_and_omen = parse_item_text(
            "\
Item Class: Precursor Tablets
Rarity: Rare
Rite Slab
Ritual Precursor Tablet
--------
Adds Ritual Altars to a Map (implicit)
9 uses remaining (implicit)
--------
6% increased Quantity of Items found in your Maps
Ritual Altars in your Maps have 30% increased chance to contain Omens
Your Maps contain 1 additional Strongbox
+1 to Monster Level of Area",
        )
        .unwrap();
        let fo_res = evaluate_tablet_or_relic(&flat_and_omen).expect("ritual omen tablet");
        assert_eq!(fo_res.verdict, TriageVerdict::Sell);
        assert_eq!(fo_res.summary_tag, "Quant + Ritual Omens");
        assert!(
            fo_res
                .highlights
                .iter()
                .any(|h| h.chip_text() == "+1 Strongbox")
        );
        assert!(
            fo_res
                .highlights
                .iter()
                .any(|h| h.chip_text() == "+1 Monster Lvl")
        );

        let run_tablet = parse_item_text(
            "\
Item Class: Precursor Tablets
Rarity: Magic
Bountiful Breach Precursor Tablet of Gold
--------
Adds Breaches to a Map (implicit)
6 uses remaining (implicit)
--------
5% increased Quantity of Items found in your Maps
18% increased Gold found in your Maps",
        )
        .unwrap();
        let run_res = evaluate_tablet_or_relic(&run_tablet).expect("run tablet");
        assert_eq!(run_res.verdict, TriageVerdict::Run);
        assert_eq!(run_res.uses_remaining, Some(6));

        let junk_tablet = parse_item_text(
            "\
Item Class: Tablet
Rarity: Magic
Gilded Breach Precursor Tablet of Prolonging
--------
Adds Breaches to a Map (implicit)
5 uses remaining (implicit)
--------
20% increased Gold found in your Maps
Breaches in your Maps open and close 16% slower",
        )
        .unwrap();
        let junk_res = evaluate_tablet_or_relic(&junk_tablet).expect("junk tablet");
        assert_eq!(junk_res.verdict, TriageVerdict::Reforge);
        assert_eq!(junk_res.summary_tag, "Reforge 3:1");
        assert_eq!(junk_res.highlights.len(), 0);

        // Unrolled Normal crafting bases return None instead of Reforge 3:1.
        let normal_tablet = parse_item_text(
            "\
Item Class: Tablet
Rarity: Normal
Breach Precursor Tablet
--------
Adds Breaches to a Map (implicit)
10 uses remaining (implicit)",
        )
        .unwrap();
        assert!(evaluate_tablet_or_relic(&normal_tablet).is_none());
    }

    #[test]
    fn evaluates_sekhema_relic_verdicts_compact_magic_suffixes_and_max_honour_res() {
        // Plain Ctrl+C Magic Urn Relic with "of Speed" suffix, 1 Core (<30% Honour Res)
        // + 1 Synergy still detects compact Urn shape and promotes to Sell.
        let compact_magic_urn = parse_item_text(
            "\
Item Class: Relics
Rarity: Magic
Resistant Urn Relic of Speed
--------
+24% to Honour Resistance
8% increased Movement Speed",
        )
        .unwrap();
        let urn_res = evaluate_tablet_or_relic(&compact_magic_urn).expect("compact urn relic");
        assert_eq!(urn_res.kind, TabletRelicKind::SekhemaRelic);
        assert_eq!(urn_res.verdict, TriageVerdict::Sell);
        assert_eq!(urn_res.summary_tag, "Honour Res + Move Spd");

        // Maximum Honour Resistance must not mislabel as Max Honour.
        let max_hres = parse_item_text(
            "\
Item Class: Relics
Rarity: Magic
Bulwark Seal Relic of the Merchant
--------
+2% to maximum Honour Resistance
The Merchant has 2 additional Choices",
        )
        .unwrap();
        let mh_res = evaluate_tablet_or_relic(&max_hres).expect("max honour res relic");
        assert_eq!(mh_res.verdict, TriageVerdict::Sell);
        assert_eq!(mh_res.highlights[0].chip_text(), "Max Honour Res +2%");
        assert_eq!(mh_res.highlights[1].chip_text(), "+2 Merchant");

        let run_relic = parse_item_text(
            "\
Item Class: Relics
Rarity: Magic
Fleet Amphora Relic
--------
8% increased Movement Speed
12% reduced Trap Damage taken",
        )
        .unwrap();
        let run_res = evaluate_tablet_or_relic(&run_relic).expect("run relic");
        assert_eq!(run_res.verdict, TriageVerdict::Run);
        assert_eq!(run_res.highlights.len(), 1);

        let reforge_relic = parse_item_text(
            "\
Item Class: Relics
Rarity: Magic
Flowing Coffer Relic
--------
Fountains have 12% chance to grant double Sacred Water
18% increased Honour restored",
        )
        .unwrap();
        let ref_res = evaluate_tablet_or_relic(&reforge_relic).expect("reforge relic");
        assert_eq!(ref_res.verdict, TriageVerdict::Reforge);
        assert_eq!(ref_res.highlights.len(), 0);

        let normal_relic = parse_item_text(
            "\
Item Class: Relics
Rarity: Normal
Urn Relic",
        )
        .unwrap();
        assert!(evaluate_tablet_or_relic(&normal_relic).is_none());

        let unique_relic = parse_item_text(
            "\
Item Class: Relics
Rarity: Unique
The Last Flame
Incense Relic
--------
Maximum Honour is 1",
        )
        .unwrap();
        assert!(evaluate_tablet_or_relic(&unique_relic).is_none());
    }

    #[test]
    fn enforces_uses_on_double_core_skips_corrupted_reforge_and_avoids_waystone_core_overmatch() {
        // 1-use double-core tablet must NOT get Sell.
        let one_use = parse_item_text(
            "Item Class: Precursor Tablets\nRarity: Rare\nSpent Slab\nBreach Precursor Tablet\n--------\n1 use remaining (implicit)\n--------\n7% increased Quantity of Items found in your Maps\n25% increased Rare Monsters in your Maps",
        )
        .unwrap();
        let one_use_res = evaluate_tablet_or_relic(&one_use).unwrap();
        assert_eq!(one_use_res.verdict, TriageVerdict::Run);

        // Corrupted/Mirrored junk tablet or relic must NOT recommend illegal 3:1 Reforge.
        let corr_junk = parse_item_text(
            "Item Class: Precursor Tablets\nRarity: Magic\nGilded Breach Precursor Tablet\n--------\n8 uses remaining (implicit)\n--------\n20% increased Gold found in your Maps\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            evaluate_tablet_or_relic(&corr_junk).unwrap().verdict,
            TriageVerdict::Run
        );

        let corr_relic = parse_item_text(
            "Item Class: Relics\nRarity: Magic\nFlowing Coffer Relic\n--------\n18% increased Honour restored\n--------\nCorrupted",
        )
        .unwrap();
        assert_eq!(
            evaluate_tablet_or_relic(&corr_relic).unwrap().verdict,
            TriageVerdict::Run
        );

        // "Rare Monsters have a 15% chance to drop an additional Waystone" is Synergy (Waystones), not Core.
        let waystone_drop = classify_tablet_explicit(
            "rare monsters in your maps have a 15% chance to drop an additional waystone",
            Some(15.0),
        )
        .expect("classified");
        assert_eq!(waystone_drop.tier, TriageModTier::Synergy);
        assert_eq!(waystone_drop.label, "Waystones");
    }
}

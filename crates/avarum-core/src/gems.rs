//! PoE 1 gem crafting & EV board wire DTOs, constants, and pure helpers.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::GemColour;

/// Maximum corrupted gem quality percentage (`23%`).
pub const MAX_QUALITY: u8 = 23;

/// Listing count below which a gem/material price is considered thin.
pub const THIN_LISTINGS: i64 = 5;

/// Thin-EV share (`25%`) at or above which a stochastic gem craft is marked thin.
pub const THIN_SHARE: f64 = 0.25;

/// Gemcutter's Prisms needed to raise an uncorrupted gem from 0% to 20% quality.
pub const QUALITY_PRISMS: u32 = 20;

/// Gemcutter's Prisms needed for the PoE 1 Support Gem vendor flip (`20/0 + 1x GCP -> 1/20`).
pub const VENDOR_FLIP_PRISMS: u32 = 1;

/// Required input level for the PoE 1 Support Gem vendor flip recipe.
pub const VENDOR_FLIP_LEVEL: u8 = 20;

/// Experience granted by one Wild Brambleback beast craft (`500M` XP, capped at level-up).
pub const BRAMBLEBACK_XP: u64 = 500_000_000;

/// poe.ninja item name for the Tier 3 Doryani's Institute Incursion temple.
pub const DORYANI_TEMPLE: &str = "Doryani's Institute (Tier 3)";

/// One priced PoE 1 gem variant from poe.ninja (optionally arbitrage-capped).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemPrice {
    /// Gem name.
    pub gem: String,
    /// poe.ninja details slug.
    pub details_id: String,
    /// Variant label (e.g. `"20/20"`).
    pub variant: String,
    /// Gem level.
    pub level: u8,
    /// Gem quality percentage.
    pub quality: u8,
    /// Whether this variant is corrupted.
    #[serde(default)]
    pub corrupted: bool,
    /// Chaos Orb price (after arbitrage monotonicity capping, if applied).
    pub chaos: f64,
    /// Listing count, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// Variant label of the cheaper dominating solid gem that capped this price, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capped_by: Option<String>,
    /// Original uncapped price when capped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<f64>,
}

/// Discrete gem state during Vaal Orb / Lapidary Lens corruption composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CorruptState {
    /// Gem destroyed (worth `0` Chaos).
    Destroyed,
    /// Surviving corrupted gem `(is_vaal, level, quality)`.
    Gem {
        /// `true` if transformed into the Vaal version.
        #[serde(default)]
        vaal: bool,
        /// Resulting gem level.
        level: u8,
        /// Resulting gem quality (`0..=23`).
        quality: u8,
    },
}

/// One discrete valued outcome of a Vaal Orb or Lapidary Lens craft.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CorruptOutcome {
    /// Resulting state.
    pub state: CorruptState,
    /// Exact branch probability in `(0.0, 1.0]`.
    pub chance: f64,
    /// Valued floor price in Chaos (`None` for destroyed or unpriced).
    pub chaos: Option<f64>,
    /// Listing count of the valued floor price, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
}

impl<'de> Deserialize<'de> for CorruptOutcome {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct LegacyPrice {
            chaos: f64,
            #[serde(default)]
            listings: Option<i64>,
        }

        #[derive(Deserialize)]
        struct Wire {
            state: CorruptState,
            chance: f64,
            #[serde(default)]
            chaos: Option<f64>,
            #[serde(default)]
            listings: Option<i64>,
            #[serde(default)]
            price: Option<LegacyPrice>,
        }

        let w = Wire::deserialize(deserializer)?;
        let (chaos, listings) = match (w.chaos, w.price) {
            (Some(c), _) => (Some(c), w.listings),
            (None, Some(legacy)) => (Some(legacy.chaos), w.listings.or(legacy.listings)),
            (None, None) => (None, w.listings),
        };
        Ok(Self {
            state: w.state,
            chance: w.chance,
            chaos,
            listings,
        })
    }
}

/// Evaluated stochastic corruption result (Vaal Orb or Doryani's Institute).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorruptResult {
    /// Sorted discrete outcomes (highest probability first).
    ///
    /// Serialized empty on the board list wire payload (`GET .../gems`) so pre-upgrade
    /// clients remain wire-compatible, and loaded on demand via `GET .../gems/outcomes`
    /// when opening a row's detail pane.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub outcomes: Vec<CorruptOutcome>,
    /// Expected Chaos value.
    pub value: f64,
    /// Probability of beating or matching total cost.
    pub pay_chance: f64,
    /// `true` when one paying outcome carries more than half of expected value.
    #[serde(default)]
    pub lottery: bool,
    /// `true` when inputs are thin or thin outcomes carry `>= 25%` of expected value.
    #[serde(default)]
    pub thin: bool,
    /// Fewest listings among inputs and carrying outcomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
}

/// Corruption craft kind for on-demand outcome distribution lookups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GemCorruptKind {
    /// Single Vaal Orb corruption.
    Vaal,
    /// Exact branch composition: Vaal Orb -> Doryani's Institute.
    VaalThenDoryani,
    /// Exact branch composition: 20 GCP -> Vaal Orb -> Doryani's Institute.
    QualityVaalDoryani,
}

impl GemCorruptKind {
    /// Returns the canonical query parameter slug for this corruption kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vaal => "vaal",
            Self::VaalThenDoryani => "vaal_then_doryani",
            Self::QualityVaalDoryani => "quality_vaal_doryani",
        }
    }

    /// Maps a [`DoryaniKind`] into the corresponding [`GemCorruptKind`].
    pub const fn from_doryani(kind: DoryaniKind) -> Self {
        match kind {
            DoryaniKind::VaalThenDoryani => Self::VaalThenDoryani,
            DoryaniKind::QualityVaalDoryani => Self::QualityVaalDoryani,
        }
    }

    /// Parses a canonical query parameter slug into a [`GemCorruptKind`].
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "vaal" => Some(Self::Vaal),
            "vaal_then_doryani" => Some(Self::VaalThenDoryani),
            "quality_vaal_doryani" => Some(Self::QualityVaalDoryani),
            _ => None,
        }
    }
}

/// Lookup key for a single stochastic gem corruption row's outcome breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GemOutcomesKey {
    /// Corruption craft kind.
    pub kind: GemCorruptKind,
    /// Gem name.
    pub gem: String,
    /// Starting uncorrupted variant label (e.g. `"20/20"`).
    pub variant: String,
}

/// On-demand outcome distribution payload returned by
/// `GET /api/v1/{game}/leagues/{league}/gems/outcomes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemOutcomesResponse {
    /// Sorted discrete corruption outcomes (highest probability first).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub outcomes: Vec<CorruptOutcome>,
}

/// One row on the Vaal Orb gem corruption board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaalRow {
    /// Gem name.
    pub gem: String,
    /// Starting uncorrupted gem price.
    pub start: GemPrice,
    /// Total cost (`start.chaos + vaal_orb`) in Chaos.
    pub cost: f64,
    /// Expected Chaos value.
    pub value: f64,
    /// Expected Chaos profit (`value - cost`).
    pub profit: f64,
    /// Full corruption evaluation.
    pub result: CorruptResult,
}

impl VaalRow {
    /// Canonical rollup way label used across the Avarum API and `avarum-desktop` drill-down matching.
    #[must_use]
    pub fn way_label(&self) -> String {
        format!("Vaal {}", self.start.variant)
    }
}

/// Kind of Doryani's Institute (Lapidary Lens) gem craft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoryaniKind {
    /// Exact branch composition: Vaal Orb -> Doryani's Institute.
    VaalThenDoryani,
    /// Exact branch composition: 20 GCP -> Vaal Orb -> Doryani's Institute.
    QualityVaalDoryani,
}

const fn default_expected_temples() -> f64 {
    1.0
}

/// One row on the Doryani's Institute board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DoryaniRow {
    /// Craft kind.
    pub kind: DoryaniKind,
    /// Gem name.
    pub gem: String,
    /// Starting uncorrupted gem price.
    pub start: GemPrice,
    /// Expected Chaos cost (`start + vaal + expected_temples * temple + optional 20 GCP`).
    pub cost: f64,
    /// Expected Chaos value under optimal state-by-state continuation.
    pub value: f64,
    /// Expected Chaos profit (`value - cost`).
    pub profit: f64,
    /// Expected Doryani's Institute temples consumed per gem (`(0.0, 1.0]`).
    #[serde(default = "default_expected_temples")]
    pub expected_temples: f64,
    /// Full corruption evaluation.
    pub result: CorruptResult,
}

impl DoryaniRow {
    /// Canonical rollup way label used across the Avarum API and `avarum-desktop` drill-down matching.
    #[must_use]
    pub fn way_label(&self) -> String {
        format!("Doryani {}", self.start.variant)
    }
}

/// One row on the Gem Levelling board (level 1 -> max priced uncorrupted level).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LevelRow {
    /// Gem name.
    pub gem: String,
    /// Starting level-1 uncorrupted gem price.
    pub from: GemPrice,
    /// Target max-level uncorrupted gem price.
    pub to: GemPrice,
    /// Chaos profit (`to.chaos - from.chaos`).
    pub profit: f64,
    /// Total experience needed from `from.level` to `to.level`, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experience: Option<u64>,
    /// Profit per 100M experience (`profit * 100_000_000 / experience`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    /// `true` when either `from` or `to` is thin.
    #[serde(default)]
    pub thin: bool,
}

impl LevelRow {
    /// Canonical rollup way label used across the Avarum API and `avarum-desktop` drill-down matching.
    #[must_use]
    pub fn way_label(&self) -> String {
        format!("Level {}→{}", self.from.level, self.to.level)
    }
}

/// One row on the 20% Quality board (`0% -> 20%` via 20 Gemcutter's Prisms).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QualityRow {
    /// Gem name.
    pub gem: String,
    /// Starting 0% quality uncorrupted gem.
    pub from: GemPrice,
    /// Target 20% quality uncorrupted gem.
    pub to: GemPrice,
    /// Total cost (`from.chaos + 20 * prism`) in Chaos.
    pub cost: f64,
    /// Chaos profit (`to.chaos - cost`).
    pub profit: f64,
    /// `true` when either `from` or `to` is thin.
    #[serde(default)]
    pub thin: bool,
}

impl QualityRow {
    /// Canonical rollup way label used across the Avarum API and `avarum-desktop` drill-down matching.
    #[must_use]
    pub fn way_label(&self) -> String {
        format!("Quality {} 0→20%", self.from.level)
    }
}

/// One row on the PoE 1 Support Gem Vendor Flip board (`20/0 + 1x GCP -> 1/20`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VendorFlipRow {
    /// Support gem name.
    pub gem: String,
    /// Starting uncorrupted 20/0 support gem.
    pub from: GemPrice,
    /// Target uncorrupted 1/20 support gem (arbitrage-capped).
    pub to: GemPrice,
    /// Total cost (`from.chaos + 1 * prism`) in Chaos.
    pub cost: f64,
    /// Chaos profit (`to.chaos - cost`).
    pub profit: f64,
    /// `true` when `from`, `to`, or Gemcutter's Prism is thin.
    #[serde(default)]
    pub thin: bool,
}

impl VendorFlipRow {
    /// Canonical rollup way label used across the Avarum API and `avarum-desktop` drill-down matching.
    #[must_use]
    pub fn way_label(&self) -> String {
        "Vendor Flip 20/0→1/20".to_owned()
    }
}

/// One row on the Wild Brambleback exceptional gem levelling board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BramblebackRow {
    /// Exceptional support gem name.
    pub gem: String,
    /// Starting uncorrupted gem.
    pub from: GemPrice,
    /// Target higher-level uncorrupted gem.
    pub to: GemPrice,
    /// Number of Wild Brambleback beasts required across consecutive level steps.
    pub beasts: u32,
    /// Total Chaos cost (`from.chaos + beasts * beast_price`).
    pub cost: f64,
    /// Chaos profit (`to.chaos - cost`).
    pub profit: f64,
    /// `true` when `from`, `to`, or the beast price is thin.
    #[serde(default)]
    pub thin: bool,
}

impl BramblebackRow {
    /// Canonical rollup way label used across the Avarum API and `avarum-desktop` drill-down matching.
    #[must_use]
    pub fn way_label(&self) -> String {
        format!("Brambleback {}→{}", self.from.level, self.to.level)
    }
}

/// One transfigured gem offer in a Divine Font summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontOffer {
    /// Transfigured gem name.
    pub gem: String,
    /// Chaos price if priced on poe.ninja.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chaos: Option<f64>,
    /// Listing count if priced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// Probability this offer is the best of 3 drawn without replacement (`None` for `by_pick`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chance: Option<f64>,
}

/// Labyrinth Divine Font "transform a gem to a random transfigured gem of the same colour" row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontColourRow {
    /// Gem socket colour.
    pub colour: GemColour,
    /// Evaluated gem level (`1` or `20`).
    pub level: u8,
    /// Evaluated gem quality (`0` or `20`).
    pub quality: u8,
    /// Cheapest base gem of this colour used as input (solid preferred over thin).
    pub input: GemPrice,
    /// Expected Chaos value of the best of 3 offers (floored at `input.chaos`).
    pub value: f64,
    /// Expected Chaos gain over `input.chaos`.
    pub profit: f64,
    /// Probability that at least one offer beats `input.chaos`.
    pub beat: f64,
    /// Median Chaos value of the best offer.
    pub median: f64,
    /// Total released transfigured gems in this colour pool.
    pub pool: usize,
    /// Count of pool gems unpriced on poe.ninja (valued at `input.chaos`).
    pub unpriced: usize,
    /// `true` when `input` is thin or thin offers carry `>= 25%` of expected gain.
    #[serde(default)]
    pub thin: bool,
    /// Top paying offers (`<= 6`).
    #[serde(default)]
    pub offers: Vec<FontOffer>,
}

/// Labyrinth Divine Font "transform into a transfigured version of the same gem" row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontPickRow {
    /// Gem socket colour.
    pub colour: GemColour,
    /// Base gem price at `(level, quality)`.
    pub base: GemPrice,
    /// Priciest transfigured version (solid preferred over thin).
    pub best: GemPrice,
    /// Chaos profit (`best.chaos - base.chaos`).
    pub profit: f64,
    /// `true` when `base` or `best` is thin.
    #[serde(default)]
    pub thin: bool,
    /// All transfigured versions of this base gem, priciest first.
    #[serde(default)]
    pub versions: Vec<FontOffer>,
}

impl FontPickRow {
    /// Canonical rollup way label used across the Avarum API and `avarum-desktop` drill-down matching.
    #[must_use]
    pub fn way_label(&self) -> String {
        format!("Font Pick {}", self.base.variant)
    }
}

/// Kind of winning craft way on the unified per-base Gem rollup board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GemWayKind {
    /// Vaal Orb corruption.
    Vaal,
    /// Levelling in gear.
    Level,
    /// 20% Quality with Gemcutter's Prisms.
    Quality,
    /// PoE 1 Support Gem vendor flip (`20/0 + 1x GCP -> 1/20`).
    VendorFlip,
    /// Divine Font by-pick transfiguration.
    Pick,
    /// Wild Brambleback exceptional gem levelling.
    Brambleback,
    /// Doryani's Institute (Lapidary Lens).
    Doryani,
    /// Forward-compatibility fallback for gem craft ways added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Summary of one craft way on the unified per-base Gem board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemWaySummary {
    /// Craft way kind.
    pub kind: GemWayKind,
    /// Specific gem name crafted.
    pub gem: String,
    /// Concise variant/label.
    pub label: String,
    /// Total Chaos cost.
    pub cost: f64,
    /// Expected Chaos profit.
    pub profit: f64,
    /// `true` when one paying stochastic outcome carries more than half of expected value.
    #[serde(default)]
    pub lottery: bool,
    /// `true` if thin.
    #[serde(default)]
    pub thin: bool,
}

/// Best craft summary per base gem family (`SkillGem.base`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemRollupRow {
    /// Base gem family name.
    pub base: String,
    /// Best craft way for this base gem.
    pub best: GemWaySummary,
    /// All candidate ways for this base gem, best first.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub ways: Vec<GemWaySummary>,
}

/// Complete set of all PoE 1 gem boards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GemsBoards {
    /// Newest `SkillGem` fetch timestamp (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    /// Unified per-base gem rollup.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub gem: Vec<GemRollupRow>,
    /// Vaal Orb corruption board.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub vaal: Vec<VaalRow>,
    /// Levelling board (ranked by profit per 100M XP).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub level: Vec<LevelRow>,
    /// 20% Quality board.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub quality: Vec<QualityRow>,
    /// PoE 1 Support Gem vendor flip board (`20/0 + 1x GCP -> 1/20`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub vendor_flip: Vec<VendorFlipRow>,
    /// Divine Font by-colour board.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub colour: Vec<FontColourRow>,
    /// Divine Font by-pick board.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub pick: Vec<FontPickRow>,
    /// Wild Brambleback exceptional support board.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub brambleback: Vec<BramblebackRow>,
    /// Doryani's Institute (`Vaal -> Doryani` and `20 GCP -> Vaal -> Doryani`) board.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub doryani: Vec<DoryaniRow>,
}

impl GemsBoards {
    /// Moves every stochastic corruption row's `outcomes` vector out of the board
    /// into an O(1) lookup table keyed by `(kind, gem, variant)`.
    ///
    /// Keeping outcomes out of the board list payload shrinks `GET .../gems` by
    /// an order of magnitude while allowing `GET .../gems/outcomes` to serve
    /// individual rows from cache with zero recomputation or cloning.
    pub fn split_outcomes(mut self) -> (Self, HashMap<GemOutcomesKey, Vec<CorruptOutcome>>) {
        let mut outcomes = HashMap::with_capacity(self.vaal.len() + self.doryani.len());
        for row in &mut self.vaal {
            let taken = std::mem::take(&mut row.result.outcomes);
            outcomes
                .entry(GemOutcomesKey {
                    kind: GemCorruptKind::Vaal,
                    gem: row.gem.clone(),
                    variant: row.start.variant.clone(),
                })
                .or_insert(taken);
        }
        for row in &mut self.doryani {
            let taken = std::mem::take(&mut row.result.outcomes);
            outcomes
                .entry(GemOutcomesKey {
                    kind: GemCorruptKind::from_doryani(row.kind),
                    gem: row.gem.clone(),
                    variant: row.start.variant.clone(),
                })
                .or_insert(taken);
        }
        (self, outcomes)
    }
}

/// Returns `true` when a listing count is missing or below [`THIN_LISTINGS`].
pub const fn is_thin_listings(listings: Option<i64>) -> bool {
    match listings {
        None => true,
        Some(n) => n < THIN_LISTINGS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_outcome_deserializes_compact_and_legacy_price_wire_shapes() {
        let compact = CorruptOutcome {
            state: CorruptState::Gem {
                vaal: false,
                level: 21,
                quality: 20,
            },
            chance: 0.125,
            chaos: Some(180.0),
            listings: Some(14),
        };
        let json = serde_json::to_string(&compact).unwrap();
        assert!(!json.contains("\"price\""));
        assert_eq!(
            serde_json::from_str::<CorruptOutcome>(&json).unwrap(),
            compact
        );

        let legacy_json = r#"{"state":{"Gem":{"vaal":false,"level":21,"quality":20}},"chance":0.125,"price":{"gem":"Arc","details_id":"arc-21-20c","variant":"21/20c","level":21,"quality":20,"corrupted":true,"chaos":180.0,"listings":14,"capped_by":null,"asked":null}}"#;
        assert_eq!(
            serde_json::from_str::<CorruptOutcome>(legacy_json).unwrap(),
            compact
        );

        let destroyed_legacy = r#"{"state":"Destroyed","chance":0.25,"price":null}"#;
        assert_eq!(
            serde_json::from_str::<CorruptOutcome>(destroyed_legacy).unwrap(),
            CorruptOutcome {
                state: CorruptState::Destroyed,
                chance: 0.25,
                chaos: None,
                listings: None,
            }
        );
    }

    #[test]
    fn corrupt_kind_slugs_and_thin_listings_work() {
        for kind in [
            GemCorruptKind::Vaal,
            GemCorruptKind::VaalThenDoryani,
            GemCorruptKind::QualityVaalDoryani,
        ] {
            assert_eq!(GemCorruptKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(GemCorruptKind::parse("twice_corrupt"), None);
        assert_eq!(
            GemCorruptKind::from_doryani(DoryaniKind::VaalThenDoryani),
            GemCorruptKind::VaalThenDoryani
        );
        assert_eq!(
            GemCorruptKind::from_doryani(DoryaniKind::QualityVaalDoryani),
            GemCorruptKind::QualityVaalDoryani
        );
        assert!(is_thin_listings(None));
        assert!(is_thin_listings(Some(4)));
        assert!(!is_thin_listings(Some(5)));
    }
}

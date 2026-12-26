//! Non-CX item listing-drain radar (PoE 1 & PoE 2) and PoE 1 Forbidden
//! Flame / Forbidden Flesh ascendancy pair board wire DTOs.

use serde::{Deserialize, Serialize};

use crate::Game;

/// Minimum distinct league-wide history hours before `Item Drain` marks `enough_history = true`.
pub const MIN_RADAR_HISTORY_HOURS: usize = 12;

/// Listing threshold below which a Forbidden Flame/Flesh half is considered thin.
pub const FORBIDDEN_THIN_LISTINGS: i64 = 5;

/// One compact point in an item's 7-day price & listing trajectory sparkline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RadarSparkPoint {
    /// Whole-hour UTC Unix timestamp (`hour % 3600 == 0`).
    pub hour: i64,
    /// Observed price in the item's native display unit.
    pub value: f64,
    /// Observed listing count, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
}

/// One non-CX item experiencing a liquid listing drawdown with flat-to-rising price.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDrainRow {
    /// Stable row identifier (`"<overview_type>:<line_id>"`).
    pub id: String,
    /// poe.ninja overview type (e.g. `"UniqueArmour"`, `"SkillGem"`, `"ImbuedGem"`).
    pub overview_type: String,
    /// Concise human-readable category label (e.g. `"Unique Armour"`, `"Skill Gem"`).
    pub category_label: String,
    /// Item display name.
    pub name: String,
    /// Optional base item type name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_type: Option<String>,
    /// Optional variant label (e.g. `"20/20"`, `"6L"`, `"8 passives"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// Short display unit (`"c"`, `"ex"`, or `"div"`).
    pub unit: String,
    /// Current price in `unit`.
    pub current_value: f64,
    /// Prior 7-day baseline median price in `unit`.
    pub baseline_value: f64,
    /// Relative price change `(current_value - baseline_value) / baseline_value`.
    pub price_change: f64,
    /// Current / recent 6-hour median listing count.
    pub current_listings: i64,
    /// Prior 7-day median listing count.
    pub baseline_listings: f64,
    /// Relative listing drawdown `(current_listings - baseline_listings) / baseline_listings` (`<= -0.25`).
    pub listing_change: f64,
    /// Current price expressed in Divine Orbs, if convertible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_value: Option<f64>,
    /// Composite drain score (`(-listing_change) * (1 + max(0, price_change)) * ln(baseline_listings)`).
    pub score: f64,
    /// Number of prior baseline hourly observations contributing to this row.
    pub history_hours: usize,
    /// Compact 7-day price & listing sparkline (chronological, `<= 28` points).
    #[serde(default)]
    pub sparkline: Vec<RadarSparkPoint>,
}

/// Which Forbidden Jewel half is cheaper in a matched Ascendancy notable pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForbiddenHalf {
    /// Forbidden Flame (Searing Exarch drop).
    Flame,
    /// Forbidden Flesh (Eater of Worlds drop).
    Flesh,
    /// Forward-compatibility fallback for jewel halves added by newer servers.
    #[serde(other)]
    Unknown,
}

impl ForbiddenHalf {
    /// Concise human-readable label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Flame => "Flame",
            Self::Flesh => "Flesh",
            Self::Unknown => "Other",
        }
    }
}

/// Price, listing count, and optional 24-hour move for one half of a Forbidden Jewel pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForbiddenHalfQuote {
    /// poe.ninja `line_id`.
    pub line_id: String,
    /// Current Chaos Orb price.
    pub value: f64,
    /// Current listing count, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listings: Option<i64>,
    /// Optional 24-hour price change ratio when `>= 24h` history exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_24h: Option<f64>,
}

/// One matched PoE 1 Forbidden Flame / Forbidden Flesh Ascendancy notable pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForbiddenPairRow {
    /// Ascendancy notable name (e.g. `"Liege of the Primordial"`, `"Overwhelm"`).
    pub notable: String,
    /// Forbidden Flame half (Exarch).
    pub flame: ForbiddenHalfQuote,
    /// Forbidden Flesh half (Eater).
    pub flesh: ForbiddenHalfQuote,
    /// Combined pair cost (`flame.value + flesh.value`) in Chaos Orbs.
    pub pair_total: f64,
    /// Combined pair cost in Divine Orbs, if Divine rate is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_div: Option<f64>,
    /// Price skew ratio (`max(flame, flesh) / min(flame, flesh) >= 1.0`).
    pub price_ratio: f64,
    /// Which half currently trades cheaper.
    pub cheap_half: ForbiddenHalf,
    /// Listing supply ratio (`cheap_listings / expensive_listings`), when both halves have positive listings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_ratio: Option<f64>,
    /// Optional 24-hour lead-lag divergence (`expensive_change_24h - cheap_change_24h`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_lag_24h: Option<f64>,
    /// `true` when either half has fewer than [`FORBIDDEN_THIN_LISTINGS`] listings.
    #[serde(default)]
    pub thin: bool,
}

/// Combined non-CX listing-drain radar and PoE 1 Forbidden Flame/Flesh pair board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadarBoard {
    /// Game this board belongs to.
    pub game: Game,
    /// Short base currency unit (`"c"` in PoE 1, `"ex"` in PoE 2).
    pub unit: String,
    /// Divine Orb price in base currency, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_rate: Option<f64>,
    /// Newest `NinjaEndpoint::Item` fetch timestamp (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<i64>,
    /// Distinct hourly snapshot buckets observed in `history`.
    pub history_hours: usize,
    /// `true` when `history_hours >= MIN_RADAR_HISTORY_HOURS`.
    #[serde(default)]
    pub enough_history: bool,
    /// Non-CX items experiencing a liquid listing drawdown with flat-to-rising price.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub drain: Vec<ItemDrainRow>,
    /// Matched PoE 1 Forbidden Flame / Flesh pairs (always empty on PoE 2).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub forbidden: Vec<ForbiddenPairRow>,
}

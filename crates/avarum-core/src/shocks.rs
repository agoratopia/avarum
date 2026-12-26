//! Shared wire DTOs and push-alert conviction helpers for the demand-squeeze
//! and supply-dump shock radar.

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::exchange::ResolvedMarket;
use crate::push::PushSeverity;

/// One market triggering the demand-squeeze radar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShockRow {
    /// Resolved market metadata.
    pub market: ResolvedMarket,
    /// Newest recent hour timestamp for this market (Unix seconds).
    pub hour: i64,
    /// Total traded volume over the recent 4-hour window in Divine Orbs.
    pub recent_divines: f64,
    /// Sustained recent hourly pricing volume.
    pub recent_vol: f64,
    /// 7-day baseline median hourly pricing volume.
    pub baseline_vol: f64,
    /// Volume surge ratio (`recent_vol / baseline_vol >= 2.0`).
    pub vol_ratio: f64,
    /// Sustained recent seller item stock midpoint.
    pub recent_stock: f64,
    /// 7-day baseline median seller item stock midpoint.
    pub baseline_stock: f64,
    /// Seller stock drawdown ratio (`recent_stock / baseline_stock <= 0.75`).
    pub stock_ratio: f64,
    /// Sustained recent traded price.
    pub recent_price: f64,
    /// 7-day baseline median traded price.
    pub baseline_price: f64,
    /// Relative price increase (`(recent - baseline) / baseline >= 0.05`).
    pub price_change: f64,
    /// Composite shock score (`vol_ratio * (1 / max(stock_ratio, 0.1)) * (1 + price_change)`).
    pub score: f64,
}

/// One market triggering the supply-dump / dip-buy radar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DumpRow {
    /// Resolved market metadata.
    pub market: ResolvedMarket,
    /// Newest recent hour timestamp for this market (Unix seconds).
    pub hour: i64,
    /// Total traded volume over the recent 4-hour window in Divine Orbs.
    pub recent_divines: f64,
    /// Sustained recent hourly pricing volume.
    pub recent_vol: f64,
    /// 7-day baseline median hourly pricing volume.
    pub baseline_vol: f64,
    /// Volume surge ratio (`recent_vol / baseline_vol >= 2.0`).
    pub vol_ratio: f64,
    /// Sustained recent seller item stock midpoint.
    pub recent_stock: f64,
    /// 7-day baseline median seller item stock midpoint.
    pub baseline_stock: f64,
    /// Seller stock buildup ratio (`recent_stock / baseline_stock >= 1.5`).
    pub stock_ratio: f64,
    /// Sustained recent traded price.
    pub recent_price: f64,
    /// 7-day baseline median traded price.
    pub baseline_price: f64,
    /// Relative price drop (`(recent - baseline) / baseline <= -0.10`).
    pub price_change: f64,
    /// Preceding 7-day baseline price drift comparing the late half median to the early half median.
    pub baseline_trend: f64,
    /// `true` when `baseline_trend <= -0.15`, indicating a multi-day secular downtrend rather than an abrupt liquidation dump.
    #[serde(default)]
    pub downtrend: bool,
    /// Composite dump score (`vol_ratio * min(stock_ratio, 10.0) * (1 - price_change)`).
    pub score: f64,
}

/// Complete demand-squeeze and supply-dump radar board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShocksBoard {
    /// Whether the league has at least 30 hours of history.
    #[serde(default)]
    pub enough: bool,
    /// Timestamp (Unix seconds) when the radar opens if `enough == false`.
    pub opens: Option<i64>,
    /// Newest exchange hour present in the snapshot (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Triggered demand-squeeze rows sorted by descending score.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<ShockRow>,
    /// Triggered supply-dump rows sorted with abrupt dumps first, then descending score.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub dumps: Vec<DumpRow>,
}

/// Minimum 4-hour Divine volume required before a squeeze or dump triggers a push alert.
pub const MIN_ALERT_RECENT_DIVINES: f64 = 10.0;

/// Minimum composite shock/dump score required before a squeeze or dump triggers a push alert.
pub const MIN_ALERT_SCORE: f64 = 6.0;

/// 4-hour Divine volume threshold for elevating a market dislocation to [`PushSeverity::Critical`].
pub const CRITICAL_ALERT_RECENT_DIVINES: f64 = 25.0;

/// Composite score threshold for elevating a market dislocation to [`PushSeverity::Critical`].
pub const CRITICAL_ALERT_SCORE: f64 = 15.0;

/// Signal direction for a qualifying market dislocation alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DislocationKind {
    /// Demand squeeze (`ShocksBoard.rows`).
    Squeeze,
    /// Abrupt supply dump (`ShocksBoard.dumps` where `!downtrend`).
    Dump,
}

impl DislocationKind {
    /// Stable lowercase slug used in deduplication keys.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Squeeze => "squeeze",
            Self::Dump => "dump",
        }
    }

    /// Concise card/notification tag (`"Squeeze"` or `"Dump"`).
    pub const fn tag_label(self) -> &'static str {
        match self {
            Self::Squeeze => "Squeeze",
            Self::Dump => "Dump",
        }
    }
}

/// Returns `true` when a shock or dump row clears the minimum conviction thresholds.
pub fn qualifies_for_alert(recent_divines: f64, score: f64) -> bool {
    recent_divines.is_finite()
        && score.is_finite()
        && recent_divines >= MIN_ALERT_RECENT_DIVINES
        && score >= MIN_ALERT_SCORE
}

/// Resolves push severity for a qualifying market dislocation (`Critical` for extreme
/// moves, otherwise `Opportunity`).
pub fn alert_push_severity(recent_divines: f64, score: f64) -> PushSeverity {
    if recent_divines.is_finite()
        && score.is_finite()
        && recent_divines >= CRITICAL_ALERT_RECENT_DIVINES
        && score >= CRITICAL_ALERT_SCORE
    {
        PushSeverity::Critical
    } else {
        PushSeverity::Opportunity
    }
}

/// Builds the canonical deduplication key scoped to `(game, league, kind, market_id, hour)`.
///
/// Shared by both `avarum-desktop` and the Avarum API server so local and 24/7 push alerts agree on
/// event identity.
pub fn shock_dedupe_key(
    game: Game,
    league: &str,
    kind: DislocationKind,
    market_id: i64,
    hour: i64,
) -> String {
    format!(
        "market:{}:{}:{}:{}:{}",
        game.as_str(),
        league,
        kind.slug(),
        market_id,
        hour
    )
}

/// Builds the canonical deduplication key for a newly detected public challenge league.
pub fn new_league_dedupe_key(game: Game, league: &str) -> String {
    format!("market:new-league:{}:{league}", game.as_str())
}

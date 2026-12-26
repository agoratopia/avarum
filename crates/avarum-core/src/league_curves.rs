//! Shared wire DTOs and date/currency helpers for cross-league Day-N curve
//! overlays and Historical Movers playbook boards.

use serde::{Deserialize, Serialize};

use crate::pricing::PricingCurrency;
use crate::{Game, LeagueMode};

/// Default maximum number of consecutive prior challenge leagues overlaid on Day-N charts
/// and included in Historical Movers calculations.
pub const DEFAULT_MAX_PRIOR_LEAGUES: usize = 3;

/// Default forward window in days for Historical Movers (`Day N -> Day N + 14`).
pub const DEFAULT_PLAYBOOK_WINDOW_DAYS: u32 = 14;

/// Minimum allowed forward window in days for Historical Movers.
pub const MIN_PLAYBOOK_WINDOW_DAYS: u32 = 3;

/// Maximum allowed forward window in days for Historical Movers.
pub const MAX_PLAYBOOK_WINDOW_DAYS: u32 = 60;

/// Maximum allowed starting day index for Historical Movers.
pub const MAX_PLAYBOOK_FROM_DAY: u32 = 180;

/// Seconds in one UTC day (`24 * 3600`).
pub const SECONDS_PER_DAY: i64 = 86_400;

/// One Day-N summary point for an item in a prior challenge league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayPoint {
    /// Zero-based day offset from league launch (`0 = launch day`).
    pub day: u32,
    /// Daily median price in Divine Orbs, if available.
    pub median_div: Option<f64>,
    /// Daily median price in primary base currency (`c` for PoE 1, `ex` for PoE 2).
    pub median_base: Option<f64>,
    /// Total daily traded volume denominated in primary base currency.
    pub volume_base: i64,
    /// Daily median item-side midpoint order-book stock.
    pub midpoint_stock: i64,
}

/// Day-N daily price and volume series for one prior challenge league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriorLeagueCurve {
    /// Prior challenge league name.
    pub league: String,
    /// Earliest observed hour of the prior league (Unix seconds).
    pub started_at: Option<i64>,
    /// Sorted daily points (`day ASC`).
    #[serde(default)]
    pub points: Vec<DayPoint>,
}

/// Cross-league Day-N overlay payload attached to single-market `League` detail responses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayNCurveOverlay {
    /// Current league's zero-based day index (`(newest_hour - started_at) / 86400`).
    pub current_day: u32,
    /// Anchor timestamp (`started_at` Unix seconds) used to align current league points to Day 0.
    pub current_league_start: i64,
    /// Pricing currency of the current market chart (`Chaos`, `Exalted`, or `Divine`).
    pub pricing_currency: PricingCurrency,
    /// Short unit suffix for the game's primary base currency (`"c"` or `"ex"`).
    pub base_unit: String,
    /// Matched consecutive prior same-mode challenge leagues (newest first).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub prior_leagues: Vec<PriorLeagueCurve>,
}

/// Per-league historical appreciation sample backing a [`HistoricalMoverRow`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoverLeagueSample {
    /// Prior challenge league name.
    pub league: String,
    /// Actual start day index used (`from_day`, or +/-1 day fallback).
    pub start_day: u32,
    /// Actual end day index used (`to_day`, or +/-1 day fallback).
    pub end_day: u32,
    /// Price at `start_day` in `price_unit`.
    pub start_price: f64,
    /// Price at `end_day` in `price_unit`.
    pub end_price: f64,
    /// Percentage change from `start_price` to `end_price` (`(end - start) / start * 100`).
    pub change_pct: f64,
    /// Average daily base-currency volume across `[start_day, end_day]`.
    pub avg_daily_volume_base: i64,
}

/// One item row on the cross-league Historical Movers playbook board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoricalMoverRow {
    /// Item RePoE metadata path.
    pub item_path: String,
    /// Human-readable item display name.
    pub item: String,
    /// Cached icon filename, if available.
    pub item_icon: Option<String>,
    /// Current-league primary `cx_markets.id` for 1-click chart navigation, if traded.
    pub market_id: Option<i64>,
    /// Requested window start day.
    pub from_day: u32,
    /// Requested window end day (`from_day + window_days`).
    pub to_day: u32,
    /// Unit in which historical appreciation is measured (`"div"` for items, `"c"`/`"ex"` for Divine Orb).
    pub price_unit: String,
    /// Number of prior matched challenge leagues with valid data across this window.
    pub prior_leagues_matched: usize,
    /// Number of matched prior leagues where the item appreciated (`change_pct > 0`).
    pub prior_leagues_up: usize,
    /// Median percentage appreciation across matched prior leagues.
    pub median_change_pct: f64,
    /// Minimum percentage change across matched prior leagues.
    pub min_change_pct: f64,
    /// Maximum percentage change across matched prior leagues.
    pub max_change_pct: f64,
    /// Individual prior-league breakdowns ordered newest prior league first.
    #[serde(default)]
    pub per_league: Vec<MoverLeagueSample>,
    /// Current-league 24h traded price in Divine Orbs, if available.
    pub current_price_div: Option<f64>,
    /// Current-league 24h traded price in primary base currency, if available.
    pub current_price_base: Option<f64>,
    /// Current-league 24h traded volume in primary base currency.
    pub current_volume_24h: i64,
    /// Short unit suffix for the game's primary base currency (`"c"` or `"ex"`).
    pub current_base_unit: String,
    /// `true` when current 24h liquidity or historical daily volume is thin.
    #[serde(default)]
    pub thin: bool,
}

/// Complete cross-league Historical Movers playbook board for a league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybookBoard {
    /// Active target league name.
    pub league: String,
    /// Economy mode of the target league (`SoftcoreChallenge`, `HardcoreChallenge`, etc.).
    pub league_mode: LeagueMode,
    /// Current zero-based day index of the target league.
    pub current_day: u32,
    /// Start day of the appreciation window.
    pub from_day: u32,
    /// End day of the appreciation window (`from_day + window_days`).
    pub to_day: u32,
    /// Window length in days (`to_day - from_day`).
    pub window_days: u32,
    /// Short unit suffix for the game's primary base currency (`"c"` or `"ex"`).
    pub base_unit: String,
    /// Names of matched consecutive prior same-mode challenge leagues (newest first).
    #[serde(default)]
    pub prior_leagues: Vec<String>,
    /// Ranked historical mover rows.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<HistoricalMoverRow>,
}

/// Primary base currency for `game` (`Chaos` for PoE 1, `Exalted` for PoE 2).
#[must_use]
pub const fn primary_base_currency(game: Game) -> PricingCurrency {
    match game {
        Game::Poe1 => PricingCurrency::Chaos,
        Game::Poe2 => PricingCurrency::Exalted,
    }
}

/// Computes the zero-based current day index of a league from its `(first_hour, newest_hour)`.
#[must_use]
pub fn league_day_index(started_at: Option<i64>, newest_hour: Option<i64>) -> u32 {
    let Some((start, newest)) = started_at.zip(newest_hour) else {
        return 0;
    };
    if newest <= start {
        return 0;
    }
    u32::try_from((newest - start) / SECONDS_PER_DAY).unwrap_or(0)
}

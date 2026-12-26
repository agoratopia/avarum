//! Shared wire DTOs for hour-of-day (daily) and day-of-week (weekly)
//! seasonality swing boards.

use serde::{Deserialize, Serialize};

use crate::exchange::ResolvedMarket;

/// One qualifying hour-of-day seasonal swing opportunity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailySwingRow {
    /// Resolved market metadata.
    pub market: ResolvedMarket,
    /// UTC hour-of-day (`0..24`) to buy.
    pub buy_hour: u8,
    /// UTC hour-of-day (`0..24`) to sell.
    pub sell_hour: u8,
    /// Hours between buy and sell (`1..=23`).
    pub wait_hours: u8,
    /// Median buy-hour taker ask price in the scoring window (falls back to traded price if unrated).
    pub buy_price: f64,
    /// Median sell-hour taker bid price in the scoring window (falls back to traded price if unrated).
    pub sell_price: f64,
    /// Net relative gain after bid-ask spread (`sell_price / buy_price - 1.0`).
    pub gain: f64,
    /// Number of scoring pairs where detrended net ask->bid return was positive.
    pub won: usize,
    /// Total scoring pairs evaluated.
    pub days: usize,
    /// Median traded pricing volume at the buy hour.
    pub buy_traded: f64,
    /// Median traded pricing volume at the sell hour.
    pub sell_traded: f64,
    /// Learned 24-hour relative deviation profile (`exp(dev) - 1`), indexed by UTC hour `0..24`.
    pub profile: [Option<f64>; 24],
}

/// Complete hour-of-day swings board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailySwingsBoard {
    /// Whether enough history exists to run the daily walk-forward split.
    #[serde(default)]
    pub enough: bool,
    /// Next timestamp (Unix seconds) when the board opens if `enough == false`.
    pub opens: Option<i64>,
    /// Newest exchange hour present in the snapshot (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Number of days in the learning window.
    pub learn_days: i64,
    /// Number of days in the scoring window.
    pub score_days: i64,
    /// Qualifying daily swing rows ranked by gain and win rate.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<DailySwingRow>,
}

/// One qualifying day-of-week seasonal swing opportunity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeeklySwingRow {
    /// Resolved market metadata.
    pub market: ResolvedMarket,
    /// UTC weekday (`0 = Monday .. 6 = Sunday`) to buy.
    pub buy_day: u8,
    /// UTC weekday (`0 = Monday .. 6 = Sunday`) to sell.
    pub sell_day: u8,
    /// Days between buy and sell (`1..=6`).
    pub wait_days: u8,
    /// Median buy-day taker ask price in the scoring window (falls back to traded price if unrated).
    pub buy_price: f64,
    /// Median sell-day taker bid price in the scoring window (falls back to traded price if unrated).
    pub sell_price: f64,
    /// Net relative gain after bid-ask spread (`sell_price / buy_price - 1.0`).
    pub gain: f64,
    /// Number of scoring weeks where detrended net ask->bid return was positive.
    pub won: usize,
    /// Total scoring weeks evaluated.
    pub weeks: usize,
    /// Median buy-day pricing volume.
    pub buy_traded: f64,
    /// Median sell-day pricing volume.
    pub sell_traded: f64,
    /// Learned 7-day relative deviation profile (`exp(dev) - 1`), indexed `0 = Mon .. 6 = Sun`.
    pub profile: [Option<f64>; 7],
}

/// Complete day-of-week swings board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeeklySwingsBoard {
    /// Whether enough history exists to run the weekly walk-forward split.
    #[serde(default)]
    pub enough: bool,
    /// Next timestamp (Unix seconds) when the board opens if `enough == false`.
    pub opens: Option<i64>,
    /// Newest exchange hour present in the snapshot (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Number of weeks in the learning window.
    pub learn_weeks: i64,
    /// Number of weeks in the scoring window.
    pub score_weeks: i64,
    /// Qualifying weekly swing rows ranked by gain and win rate.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<WeeklySwingRow>,
}

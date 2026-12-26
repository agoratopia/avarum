//! Shared wire DTOs for the 24-hour exchange rate board, chart series, and
//! poe.ninja reference price comparison.

use serde::{Deserialize, Serialize};

use crate::pricing::{Orientation, OrientedStock, PricingCurrency};

/// Resolved market metadata shown on exchange boards and downstream analytics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedMarket {
    /// Surrogate database ID (`cx_markets.id`).
    pub id: i64,
    /// Canonical GGG pair identifier (`"<base>|<quote>"`).
    pub ggg_id: String,
    /// Oriented pair metadata.
    pub orientation: Orientation,
    /// Human-readable item display name.
    pub item: String,
    /// Human-readable pricing item display name.
    pub pricing: String,
    /// Cached icon filename for the item, if available.
    pub item_icon: Option<String>,
    /// Cached icon filename for the pricing side, if available.
    pub pricing_icon: Option<String>,
}

impl ResolvedMarket {
    /// Returns the short pricing unit for known currencies (`"c"`, `"div"`, `"ex"`),
    /// or falls back to the human-readable `pricing` item name for item-for-item
    /// pairs and unrecognized future currencies.
    pub fn pricing_unit(&self) -> &str {
        self.orientation
            .currency
            .and_then(PricingCurrency::known_unit)
            .unwrap_or(&self.pricing)
    }
}

/// Optional outlier rates recorded on the newest rated hour of a board row.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct RowOutliers {
    /// Flagged `best` rate from the newest hour, if outlier.
    pub best: Option<f64>,
    /// Flagged `worst` rate from the newest hour, if outlier.
    pub worst: Option<f64>,
}

impl RowOutliers {
    /// Returns `true` if either `best` or `worst` was flagged as an outlier.
    pub const fn is_any(self) -> bool {
        self.best.is_some() || self.worst.is_some()
    }
}

/// One market row on the 24-hour exchange rate board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardRow {
    /// Resolved market metadata.
    pub market: ResolvedMarket,
    /// Timestamp of the newest rated hour in the 24-hour window (Unix seconds).
    pub hour: i64,
    /// Display `best` rate (from `usual` stand-in if newest hour had an outlier).
    pub best: Option<f64>,
    /// Display `worst` rate (from `usual` stand-in if newest hour had an outlier).
    pub worst: Option<f64>,
    /// Flagged outlier values on `hour`, if any.
    pub outliers: RowOutliers,
    /// Stand-in hour timestamp if `best`/`worst` came from an earlier usual hour.
    pub usual: Option<i64>,
    /// Oriented order-book stock from the newest rated hour.
    pub stock: OrientedStock,
    /// Total 24-hour traded volume on the pricing side (across rated hours).
    pub volume: i64,
    /// Total 24-hour traded volume on the item side (across rated hours).
    pub item_volume: i64,
    /// Volume-weighted 24-hour traded price (`volume / item_volume`).
    pub traded: Option<f64>,
}

/// One currency-grouped section of the exchange rate board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardGroup {
    /// Pricing currency for this group, or `None` for item-for-item pairs.
    pub currency: Option<PricingCurrency>,
    /// Rows sorted busiest first (`volume DESC, item ASC, id ASC`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub rows: Vec<BoardRow>,
}

/// Complete 24-hour exchange rate board for a league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExchangeBoard {
    /// Newest exchange hour present in the league (Unix seconds), if any.
    pub newest_hour: Option<i64>,
    /// Non-empty currency groups in canonical game priority order.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub groups: Vec<BoardGroup>,
}

impl ExchangeBoard {
    /// Iterates over every [`BoardRow`] across all groups.
    pub fn all_rows(&self) -> impl Iterator<Item = &BoardRow> {
        self.groups.iter().flat_map(|g| g.rows.iter())
    }
}

/// Granularity of an exchange history chart series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChartStep {
    /// One point per hour.
    Hour,
    /// One point per UTC day (medians for rates and stocks, sums for volume).
    Day,
    /// Forward-compatibility fallback for chart granularities added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Parallel-array exchange history series for charting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSeries {
    /// Hourly or daily bucket step.
    pub step: ChartStep,
    /// Bucket timestamps (Unix seconds), oldest first.
    #[serde(default)]
    pub hours: Vec<i64>,
    /// Usual `best` rate per bucket (`None` when missing or flagged outlier).
    #[serde(default)]
    pub best: Vec<Option<f64>>,
    /// Usual `worst` rate per bucket (`None` when missing or flagged outlier).
    #[serde(default)]
    pub worst: Vec<Option<f64>>,
    /// Outlier `best` rate per bucket (`Some` only on flagged hourly outliers).
    #[serde(default)]
    pub outlier_best: Vec<Option<f64>>,
    /// Outlier `worst` rate per bucket (`Some` only on flagged hourly outliers).
    #[serde(default)]
    pub outlier_worst: Vec<Option<f64>>,
    /// Pricing-side traded volume per bucket.
    #[serde(default)]
    pub volume: Vec<i64>,
    /// Item-side traded volume per bucket.
    #[serde(default)]
    pub item_volume: Vec<i64>,
    /// Oriented stock per bucket.
    #[serde(default)]
    pub stock: Vec<OrientedStock>,
    /// Timestamp when the league chart switches from hourly to daily medians
    /// (`Some(first + 7d)` when currently hourly on a league chart, else `None`).
    pub daily_from: Option<i64>,
}

/// Current poe.ninja reference price for a market's oriented pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NinjaComparison {
    /// Item price expressed in the market's pricing currency.
    pub price: f64,
    /// Item price expressed in Chaos Orbs (`0.0` when no Chaos conversion rate is available).
    pub chaos: f64,
    /// Fetch timestamp of the item's poe.ninja line (Unix seconds).
    pub fetched_at: i64,
}

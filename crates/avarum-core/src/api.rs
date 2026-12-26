//! Shared HTTP API wire types exchanged between the Avarum API server and `avarum-desktop`.

use serde::{Deserialize, Serialize};

use crate::exchange::{ChartSeries, ExchangeBoard, NinjaComparison, ResolvedMarket};
use crate::league_curves::DayNCurveOverlay;
use crate::shocks::ShocksBoard;
use crate::swings::{DailySwingsBoard, WeeklySwingsBoard};
use crate::{Game, Realm};

/// Error payload returned by JSON API routes on 4xx/5xx failures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// Human-readable sentence explaining the error.
    pub error: String,
}

impl ApiError {
    /// Constructs a new [`ApiError`] message.
    pub fn new(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
        }
    }
}

/// Summary metadata for a tracked Path of Exile league returned by `/api/v1/leagues`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeagueInfo {
    /// Surrogate database ID (`leagues.id`).
    pub id: i64,
    /// Game this league belongs to.
    pub game: Game,
    /// Realm this league runs on.
    pub realm: Realm,
    /// League name as reported by GGG / poe.ninja.
    pub name: String,
    /// Earliest exchange hour seen for this league (Unix seconds).
    pub started_at: Option<i64>,
    /// Newest exchange hour seen for this league (Unix seconds).
    pub last_seen_at: Option<i64>,
    /// Hour at which the sweep marked this league ended (Unix seconds).
    pub ended_at: Option<i64>,
    /// Number of markets with a rate in the league's latest 24-hour window.
    pub rated_markets: usize,
}

/// Response payload for `GET /api/v1/leagues`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaguesResponse {
    /// Active public PC leagues ordered PoE 1 first, busiest first within each game.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub leagues: Vec<LeagueInfo>,
}

/// Time-range selector for single-market exchange history charts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExchangeRange {
    /// Last 48 hours of hourly exchange data (default).
    #[default]
    #[serde(rename = "48h")]
    Hours48,
    /// Full league history (hourly while < 7 days, daily UTC medians after).
    League,
    /// Forward-compatibility fallback for chart ranges added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Board/resource category announced on `GET /api/v1/events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardEventKind {
    /// Active league list (`/api/v1/leagues`).
    Leagues,
    /// Exchange rate board.
    Exchange,
    /// Spreads flipping board.
    Spreads,
    /// Arbitrage loops board.
    Loops,
    /// Faustus best-execution router graph.
    Router,
    /// Daily and weekly seasonal swings board.
    Swings,
    /// Demand-squeeze shock radar board.
    Shocks,
    /// Non-CX listing-drain radar and PoE 1 Forbidden Flame/Flesh pair board.
    Radar,
    /// Cross-league Day-N playbook & historical movers board.
    Playbook,
    /// Unified `Best Crafts` board.
    BestCrafts,
    /// Unified `Invest` capital-deployment board.
    Invest,
    /// PoE 1 Conversions & Harvest board.
    Conversions,
    /// PoE 2 Reforge board.
    Reforge,
    /// PoE 2 Expedition Remnant / Runeshape recipes board.
    Remnants,
    /// PoE 2 Verisium Anvil Runeforging / Runemastered unique upgrade board.
    Runeforging,
    /// Boss & Encounter EV board (PoE 2 Trial of the Sekhemas & Trial of Chaos).
    Encounters,
    /// Break-even hit-rate gamble board (PoE 2 Orb of Chance & PoE 1 Tainted Mythic Orb).
    Gambles,
    /// PoE 1 Gems boards.
    Gems,
    /// PoE 1 6-Links board.
    Links,
    /// PoE 1 Bestiary board.
    Beasts,
    /// PoE 1 Divination Cards board.
    Cards,
    /// Instant price-checker index (`/price-index`).
    PriceIndex,
    /// Loot-filter economy snapshot (`/filter-economy`).
    FilterEconomy,
    /// Per-game craftable modifier `required_level` catalog (`/{game}/mod-levels`).
    ModLevels,
    /// Forward-compatibility fallback for event kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Server-Sent Event payload broadcast when a cached board refreshes or invalidates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardInvalidationEvent {
    /// Which board or resource changed.
    pub kind: BoardEventKind,
    /// Game affected by the update.
    pub game: Game,
    /// League name affected, or `None` for game-wide updates (e.g. `Leagues`).
    pub league: Option<String>,
    /// Monotonic server revision number after the update.
    pub revision: u64,
}

/// Response payload for `GET /api/v1/{game}/leagues/{league}/exchange`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExchangeResponse {
    /// Whether the league has been marked ended by the daily sweep.
    #[serde(default)]
    pub ended: bool,
    /// Exchange rate board grouped by pricing currency.
    pub board: ExchangeBoard,
    /// Demand-squeeze shock radar, omitted when the exchange board has no rated markets.
    pub shocks: Option<ShocksBoard>,
}

/// Response payload for `GET /api/v1/{game}/leagues/{league}/exchange/{market_id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketDetailResponse {
    /// Resolved market pair metadata and icon filenames.
    pub market: ResolvedMarket,
    /// Time range requested (`48h` or `league`).
    pub range: ExchangeRange,
    /// Chart series for the requested range, if the market traded in that window.
    pub series: Option<ChartSeries>,
    /// Optional poe.ninja reference price comparison.
    pub ninja: Option<NinjaComparison>,
    /// Optional cross-league Day-N comparison curves from prior same-mode challenge leagues
    /// (populated for `ExchangeRange::League` on currency-priced challenge-league markets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_n: Option<DayNCurveOverlay>,
}

/// Response payload for `GET /api/v1/{game}/leagues/{league}/swings`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwingsResponse {
    /// Hour-of-day seasonal swing board.
    pub daily: DailySwingsBoard,
    /// Day-of-week seasonal swing board.
    pub weekly: WeeklySwingsBoard,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pricing::{PricingCurrency, Side};

    #[test]
    fn exchange_range_and_market_detail_decode_unknown_variants() {
        let range: ExchangeRange = serde_json::from_str(r#""7d""#).expect("unknown exchange range");
        assert_eq!(range, ExchangeRange::Unknown);
        assert_eq!(
            serde_json::from_str::<ExchangeRange>(r#""48h""#).unwrap(),
            ExchangeRange::Hours48
        );
        assert_eq!(
            serde_json::from_str::<ExchangeRange>(r#""league""#).unwrap(),
            ExchangeRange::League
        );

        let detail: MarketDetailResponse = serde_json::from_str(
            r#"{
                "market": {
                    "id": 7,
                    "ggg_id": "item|future",
                    "orientation": {
                        "item": "Metadata/Items/A",
                        "pricing": "Metadata/Items/Currency/Future",
                        "currency": "regal",
                        "side": "future_side"
                    },
                    "item": "Sample Item",
                    "pricing": "Regal Orb",
                    "item_icon": null,
                    "pricing_icon": null
                },
                "range": "7d",
                "series": null,
                "ninja": null,
                "day_n": {
                    "current_day": 12,
                    "current_league_start": 1700000000,
                    "pricing_currency": "regal",
                    "base_unit": "c",
                    "prior_leagues": []
                }
            }"#,
        )
        .expect("market detail forward compat");
        assert_eq!(detail.range, ExchangeRange::Unknown);
        assert_eq!(
            detail.market.orientation.currency,
            Some(PricingCurrency::Unknown)
        );
        assert_eq!(detail.market.orientation.side, Side::Unknown);
        assert_eq!(
            detail.day_n.as_ref().unwrap().pricing_currency,
            PricingCurrency::Unknown
        );
    }
}

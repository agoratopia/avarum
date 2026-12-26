//! Shared wire DTOs and deterministic route ranking comparators for the
//! Faustus Currency Exchange best-execution router (1 to 3 legs).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::pricing::{self, DivineWorth};
use crate::quotes::RateKind;

/// Maximum number of legs evaluated by the router.
pub const MAX_ROUTE_LEGS: usize = 3;

/// Maximum candidate routes returned in [`RouterResponse::routes`].
pub const MAX_RETURNED_ROUTES: usize = 12;

/// Execution rate model for the Faustus router.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteRateMode {
    /// Immediate taker execution: Buy at `1 / best` (ask), Sell at `worst` (bid).
    #[default]
    Instant,
    /// Patient maker midpoint execution: Buy at `1 / mid`, Sell at `mid`,
    /// where `mid = (best + worst) / 2`.
    Maker,
}

impl RouteRateMode {
    /// Stable lowercase wire slug for query strings.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Instant => "instant",
            Self::Maker => "maker",
        }
    }
}

/// Ranking objective for the Faustus router.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteSort {
    /// Maximize discrete output received (default).
    #[default]
    Output,
    /// Minimize Currency Exchange gold fee per unit received among executable solid routes.
    Gold,
}

impl RouteSort {
    /// Stable lowercase wire slug for query strings.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Output => "output",
            Self::Gold => "gold",
        }
    }
}

/// Direction of a single Faustus Currency Exchange leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteLegSide {
    /// Spending the market's pricing side to buy the priced item.
    Buy,
    /// Selling the priced item to receive the market's pricing side.
    Sell,
    /// Forward-compatibility fallback for leg sides added by newer servers.
    #[serde(other)]
    Unknown,
}

/// One routable item in a league's Currency Exchange directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterItem {
    /// RePoE metadata path.
    pub path: String,
    /// Human-readable item display name.
    pub name: String,
    /// Optional cached icon filename (`/icons/{file}`).
    pub icon: Option<String>,
    /// Approximate worth of 1 unit in Divine Orbs, if known.
    pub worth_div: Option<f64>,
    /// Approximate worth of 1 unit in the game's primary base currency (Chaos/Exalted), if known.
    pub worth_base: Option<f64>,
    /// Total 24-hour Currency Exchange turnover across markets touching this item (in Divines).
    pub turnover_div: f64,
    /// Count of active Currency Exchange markets connected to this item.
    pub market_count: usize,
    /// `true` for core pricing currencies (Chaos, Divine, Exalted).
    #[serde(default)]
    pub is_currency: bool,
}

/// Response payload for `GET /api/v1/{game}/leagues/{league}/router/items`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterItemsResponse {
    /// Game this directory belongs to.
    pub game: Game,
    /// Newest exchange hour across the board (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Divine Orb worth in the game's primary base currency.
    pub divine_worth: Option<DivineWorth>,
    /// Routable items sorted core currencies first, then highest 24h turnover descending.
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub items: Vec<RouterItem>,
}

/// One directed execution leg inside an evaluated route.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteLeg {
    /// Surrogate database market ID (`cx_markets.id`) for 1-click Exchange chart navigation.
    pub market_id: i64,
    /// Whether this leg buys or sells the market's oriented item.
    pub side: RouteLegSide,
    /// Input item metadata path.
    pub from: String,
    /// Output item metadata path.
    pub to: String,
    /// Display name of `from`.
    pub from_name: String,
    /// Display name of `to`.
    pub to_name: String,
    /// Optional cached icon filename for `from`.
    pub from_icon: Option<String>,
    /// Optional cached icon filename for `to`.
    pub to_icon: Option<String>,
    /// Effective conversion factor under the chosen rate mode (`to` units per 1 `from` unit).
    pub rate: f64,
    /// Market's oriented `best` (ask) rate in pricing units per item.
    pub market_best: f64,
    /// Market's oriented `worst` (bid) rate in pricing units per item.
    pub market_worst: f64,
    /// Discrete whole-unit quantity entering this leg.
    pub in_amount: u64,
    /// Discrete whole-unit quantity exiting this leg.
    pub out_amount: u64,
    /// Liquidity cap for this leg in units of `from` (`min(24h turnover, listed stock)`).
    pub cap_units: f64,
    /// Liquidity cap for this leg in Divine Orbs, if known.
    pub cap_div: Option<f64>,
    /// 24-hour market turnover in Divine Orbs, if known.
    pub turnover_div: Option<f64>,
    /// `true` when `in_amount` exceeds `cap_units`.
    #[serde(default)]
    pub exceeds_cap: bool,
    /// `true` when this market has low volume, few usable hours, traded-only fallback, or far-off jump.
    #[serde(default)]
    pub thin: bool,
    /// `true` when this market's rate lies in the coarse integer-tick zone (`0.05 < rate < 20.0`).
    #[serde(default)]
    pub coarse: bool,
    /// `true` when this market's latest usable hour is >2h older than the board's newest hour.
    #[serde(default)]
    pub stale: bool,
    /// Live mirrored rate vs 24h traded fallback.
    pub rate_kind: RateKind,
    /// Timestamp of the hour this leg's rate reflects (Unix seconds).
    pub hour: i64,
    /// Estimated Currency Exchange gold fee for this leg (`None` when fee metadata is unavailable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<u64>,
}

/// One evaluated execution route from `from` to `to` (1 to 3 legs).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteOption {
    /// Stable deterministic identifier derived from legs (`"<market_id>:<b|s>|..."`).
    pub id: String,
    /// Ordered execution legs.
    #[serde(default)]
    pub legs: Vec<RouteLeg>,
    /// Requested starting quantity of `from`.
    pub in_amount: u64,
    /// Exact discrete output quantity of `to`.
    pub out_amount: u64,
    /// Ideal continuous output quantity before whole-item truncation.
    pub continuous_out: f64,
    /// Continuous product of leg rates (`to` per 1 `from`).
    pub continuous_rate: f64,
    /// Effective discrete rate (`out_amount / in_amount`).
    pub effective_rate: f64,
    /// Minimum whole units of `from` required to receive at least 1 unit of `to`.
    pub min_input_units: u64,
    /// Extra output units compared to the direct 1-leg route (`None` if no direct route exists).
    pub savings_units: Option<f64>,
    /// Relative savings ratio vs. direct (e.g. `0.045` = `+4.5%`; `None` if no direct route exists).
    pub savings_pct: Option<f64>,
    /// Savings value in Divine Orbs (`None` if no direct route or Divine worth unknown).
    pub savings_div: Option<f64>,
    /// Savings value in the game's primary base currency (Chaos/Exalted), if known.
    pub savings_base: Option<f64>,
    /// Tightest bottleneck liquidity cap translated into starting `from` units.
    pub bottleneck_cap_units: f64,
    /// Tightest bottleneck liquidity cap across all legs in Divine Orbs, if known.
    pub bottleneck_cap_div: Option<f64>,
    /// `true` if any leg's input exceeds its liquidity cap.
    #[serde(default)]
    pub exceeds_cap: bool,
    /// `true` if any leg is thin.
    #[serde(default)]
    pub thin: bool,
    /// `true` if any leg is in the coarse integer-tick zone.
    #[serde(default)]
    pub coarse: bool,
    /// `true` if any leg's latest rate is stale (>2h behind board).
    #[serde(default)]
    pub stale: bool,
    /// Total discrete items received across all Faustus orders (`sum(leg.out_amount)`).
    pub items_moved: u64,
    /// Total estimated Currency Exchange gold fee across all legs (`None` if any leg lacks fee metadata).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<u64>,
}

/// Response payload for `GET /api/v1/{game}/leagues/{league}/router`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterResponse {
    /// Game this result belongs to.
    pub game: Game,
    /// Newest exchange hour across the board (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Divine Orb worth in the game's primary base currency.
    pub divine_worth: Option<DivineWorth>,
    /// Execution rate mode used (`instant` or `maker`).
    pub mode: RouteRateMode,
    /// Ranking objective used (`output` or `gold`).
    #[serde(default)]
    pub sort: RouteSort,
    /// Optional maximum Currency Exchange gold fee cap applied to candidate routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_gold: Option<u64>,
    /// Maximum legs searched (`1..=3`).
    pub max_legs: usize,
    /// Requested input quantity.
    pub amount: u64,
    /// Resolved `from` item metadata.
    pub from: RouterItem,
    /// Resolved `to` item metadata.
    pub to: RouterItem,
    /// Direct 1-leg route between `from` and `to`, if one exists.
    pub direct: Option<RouteOption>,
    /// Ranked candidate routes (best overall first; always includes direct + best 2-leg + best 3-leg when available).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub routes: Vec<RouteOption>,
}

fn gold_per_out(gold: Option<u64>, out_amount: u64) -> Option<f64> {
    let g = gold?;
    (out_amount > 0).then(|| pricing::to_f64_u64(g) / pricing::to_f64_u64(out_amount))
}

/// Deterministic route ranking comparator supporting [`RouteSort::Output`]
/// (highest output first) and [`RouteSort::Gold`] (lowest gold fee per output unit first).
pub fn cmp_route_by(a: &RouteOption, b: &RouteOption, sort: RouteSort) -> Ordering {
    let a_exec = a.out_amount > 0;
    let b_exec = b.out_amount > 0;
    let base = b_exec
        .cmp(&a_exec)
        .then_with(|| a.exceeds_cap.cmp(&b.exceeds_cap))
        .then_with(|| a.thin.cmp(&b.thin))
        .then_with(|| a.stale.cmp(&b.stale));
    match sort {
        RouteSort::Output => base
            .then_with(|| b.out_amount.cmp(&a.out_amount))
            .then_with(|| b.continuous_out.total_cmp(&a.continuous_out))
            .then_with(|| a.legs.len().cmp(&b.legs.len()))
            .then_with(|| a.gold.unwrap_or(u64::MAX).cmp(&b.gold.unwrap_or(u64::MAX))),
        RouteSort::Gold => {
            let a_gpo = gold_per_out(a.gold, a.out_amount);
            let b_gpo = gold_per_out(b.gold, b.out_amount);
            base.then_with(|| a_gpo.is_none().cmp(&b_gpo.is_none()))
                .then_with(|| {
                    a_gpo
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&b_gpo.unwrap_or(f64::INFINITY))
                })
                .then_with(|| b.out_amount.cmp(&a.out_amount))
                .then_with(|| b.continuous_out.total_cmp(&a.continuous_out))
                .then_with(|| a.legs.len().cmp(&b.legs.len()))
                .then_with(|| a.gold.unwrap_or(u64::MAX).cmp(&b.gold.unwrap_or(u64::MAX)))
        }
    }
    .then_with(|| {
        b.bottleneck_cap_div
            .unwrap_or(0.0)
            .total_cmp(&a.bottleneck_cap_div.unwrap_or(0.0))
    })
    .then_with(|| a.id.cmp(&b.id))
}

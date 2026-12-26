//! Shared wire DTOs for multi-leg instant arbitrage loops and divination card
//! flip chains.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::exchange::ResolvedMarket;
use crate::pricing::DivineWorth;
use crate::quotes::GoldCost;

/// Minimum volume on each side of an hour for a leg to qualify as usable.
pub const MIN_ITEMS: i64 = 2;

/// Maximum number of legs in a discovered loop or card chain.
pub const MAX_LEGS: usize = 5;

/// Hourly best/worst rate snapshot for a loop leg.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LegRates {
    /// Highest rate (`best`, used for `:buy` legs as `1 / best`).
    pub best: f64,
    /// Lowest rate (`worst`, used for `:sell` / `:turn_in` / `:trade_site` legs).
    pub worst: f64,
}

/// Kind of leg in a loop or conversion chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopLegKind {
    /// Buy item on the Currency Exchange (spend `from`, receive `to` at `1 / best`).
    Buy,
    /// Sell item on the Currency Exchange (spend `from`, receive `to` at `worst`).
    Sell,
    /// Deterministic card/stack turn-in (`stack` of `from` -> `count` of `to`).
    TurnIn,
    /// Sell item on the trade site at poe.ninja chaos price.
    TradeSite,
    /// Forward-compatibility fallback for leg kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

/// One directed leg inside an arbitrage loop or divination card chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopLeg {
    /// Kind of execution leg.
    pub kind: LoopLegKind,
    /// Input item metadata path (or unique/gem key for trade-site legs).
    pub from: String,
    /// Output item metadata path.
    pub to: String,
    /// Display name of `from`.
    pub from_name: String,
    /// Display name of `to`.
    pub to_name: String,
    /// Underlying exchange market metadata (present for `Buy` and `Sell` legs).
    pub market: Option<ResolvedMarket>,
    /// Latest usable hour rates for instant valuation.
    pub latest: LegRates,
    /// 24-hour median rates (for exchange legs).
    pub day: LegRates,
    /// 24-hour turnover in Divine Orbs (`None` for non-exchange legs).
    pub turnover: Option<f64>,
    /// Listed liquidity cap in Divine Orbs (`None` for `TurnIn` legs).
    pub listed: Option<f64>,
    /// Usable hourly rates keyed by Unix timestamp (exchange legs only; cleared after evaluation).
    #[serde(default)]
    pub history: HashMap<i64, LegRates>,
    /// Timestamp of the latest usable hour (Unix seconds, exchange legs only).
    pub at: Option<i64>,
    /// Full stack size consumed per turn-in (`TurnIn` legs only).
    pub stack: u64,
    /// Output items produced per turn-in (`TurnIn` legs only).
    pub count: u64,
    /// Trade-site listing count (`TradeSite` legs only).
    pub listings: Option<i64>,
    /// Per-unit Currency Exchange gold fee paid when receiving `to` (`Buy`/`Sell` legs only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receive_gold_fee: Option<f64>,
}

impl LoopLeg {
    /// Returns the multiplicative conversion factor for this leg under `rates`.
    pub fn factor(&self, rates: LegRates) -> f64 {
        match self.kind {
            LoopLegKind::Buy => 1.0 / rates.best,
            LoopLegKind::Sell
            | LoopLegKind::TurnIn
            | LoopLegKind::TradeSite
            | LoopLegKind::Unknown => rates.worst,
        }
    }

    /// Returns `true` for Currency Exchange legs (`Buy` or `Sell`).
    pub const fn is_market(&self) -> bool {
        matches!(self.kind, LoopLegKind::Buy | LoopLegKind::Sell)
    }
}

/// Discrete whole-item execution trace for a loop at a specific starting capital.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopRun {
    /// Discrete unit amounts at each node `[paid_start, after_leg_1, ..., final_out]`.
    #[serde(default)]
    pub amounts: Vec<u64>,
    /// Net relative gain after discrete rounding (`final * conversion / paid - 1`).
    pub gain: f64,
    /// Net profit in Divine Orbs (`paid * start_worth * gain`).
    pub profit: f64,
}

/// Evaluated arbitrage loop or card flip chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopRow {
    /// Stable identifier derived from the sequence of leg sides and paths.
    pub id: String,
    /// Ordered sequence of legs from starting currency to ending currency.
    #[serde(default)]
    pub legs: Vec<LoopLeg>,
    /// Continuous instant relative gain (`prod(factors) * conversion - 1`).
    pub instant: f64,
    /// Ratio `worth[end] / worth[start]` bridging start and end currencies.
    pub conversion: f64,
    /// Worth of 1 unit of the starting currency in Divine Orbs.
    pub start_worth: f64,
    /// Bottleneck 24-hour market turnover in Divine Orbs.
    pub turnover: Option<f64>,
    /// Bottleneck listed stock cap in Divine Orbs.
    pub listed: Option<f64>,
    /// Minimum capital required in Divine Orbs to execute 1 discrete unit at the end.
    pub entry: f64,
    /// Executable whole-item pass trace within `min(turnover, listed)`.
    pub run: Option<LoopRun>,
    /// Net pass profit in Divine Orbs (`Some(0.0)` when executable yields 0; `None` when unexecutable).
    pub profit: Option<f64>,
    /// Estimated Currency Exchange gold cost and profit per 10k gold.
    #[serde(default)]
    pub gold: GoldCost,
    /// `true` when an active gold budget prevents sizing even the minimum executable loop run.
    #[serde(default)]
    pub gold_capped_out: bool,
    /// Count of common usable hours across all market legs in the last 24h.
    pub hours: usize,
    /// Count of those common hours where the chain had positive instant gain.
    pub held: usize,
    /// `true` when the chain only became profitable in the newest hour.
    #[serde(default)]
    pub is_new: bool,
}

/// Sort order for loop boards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoopSort {
    /// Rank profitable loops by highest instant percentage return.
    Instant,
    /// Rank profitable loops by highest pass profit.
    Profit,
    /// Rank profitable loops by highest pass profit per 10,000 gold spent.
    Gold,
}

/// Complete instant-arbitrage loops board for a league.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopsBoard {
    /// Newest exchange hour across the board (Unix seconds).
    pub newest_hour: Option<i64>,
    /// Divine Orb worth in base currency.
    pub divine_worth: Option<DivineWorth>,
    /// Ranked arbitrage loops (sorted by [`LoopSort::Profit`] by default).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub loops: Vec<LoopRow>,
}

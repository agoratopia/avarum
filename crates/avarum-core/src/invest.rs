//! Unified `Invest` capital-deployment board wire DTOs and constants.

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::best_crafts::{CraftAuxItem, CraftChainStep, CraftMarket};
use crate::exchange::ResolvedMarket;
use crate::loops::LoopLeg;
use crate::pricing::{DivineWorth, PricingCurrency};
use crate::quotes::{BookVelocity, GoldCost};
use crate::spreads::CrossSpreadRow;

/// Maximum Faustus Currency Exchange order slots supported by the allocator.
pub const MAX_FAUSTUS_SLOTS: usize = 10;

/// Maximum circular UTC hour distance from `buy_hour` for a Daily Swing to be
/// considered in its active buy window (`buy_hour - 1`, `buy_hour`, `buy_hour + 1`).
pub const DAILY_SWING_WINDOW_HOURS: u8 = 1;

/// Maximum tolerance above historical `buy_price` before a live Swing is skipped
/// as already chased (`+3%`).
pub const SWING_LIVE_CHASE_TOLERANCE: f64 = 1.03;

/// Minimum net upside required for an active-window Swing to qualify (`+2%`).
pub const SWING_MIN_UPSIDE: f64 = 0.02;

/// Kind of passive Faustus maker order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaustusKind {
    /// Single-market bid-ask spread (buy and sell in the same pricing currency).
    Direct,
    /// Cross-quote spread (buy in one pricing currency, sell in another).
    Cross,
    /// Forward-compatibility fallback for Faustus play kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

/// Backing spread payload carried for exact Faustus integer ratio solving in the detail pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FaustusBacking {
    /// Single-market spread details.
    Direct {
        /// Representative market `worst` rate.
        worst: f64,
        /// Representative market `best` rate.
        best: f64,
        /// Pricing currency worth in Divine Orbs.
        each: Option<f64>,
        /// 24-hour market volume in Divine Orbs.
        turnover: Option<f64>,
        /// Minimum buyer/seller midpoint stock in Divine Orbs.
        listed: Option<f64>,
        /// Pricing currency display name.
        pricing_name: String,
    },
    /// Cross-quote spread details.
    Cross {
        /// Full underlying cross-quote spread row for `solve_cross_spread_ratios`.
        row: Box<CrossSpreadRow>,
    },
}

/// One unified passive Faustus maker play (Direct or Cross-quote spread).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaustusPlay {
    /// Stable identifier (`"d:<market_id>"` or `"c:<buy_id>-><sell_id>"`).
    pub id: String,
    /// Direct vs Cross-quote spread.
    pub kind: FaustusKind,
    /// Item metadata path (used to guarantee non-overlapping slot allocation).
    pub item_path: String,
    /// Item display name.
    pub item: String,
    /// Optional cached icon filename.
    pub item_icon: Option<String>,
    /// Buy-leg CX market ID (`cx_markets.id`).
    pub buy_market_id: i64,
    /// Sell-leg CX market ID (`cx_markets.id`, equals `buy_market_id` for `Direct`).
    pub sell_market_id: i64,
    /// Buy-leg pricing currency.
    pub buy_currency: PricingCurrency,
    /// Sell-leg pricing currency.
    pub sell_currency: PricingCurrency,
    /// Buy order rate in `buy_currency`.
    pub buy_rate: f64,
    /// Sell order rate in `sell_currency`.
    pub sell_rate: f64,
    /// Order spread percentage (`sell / buy - 1`, FX-adjusted for Cross).
    pub spread: f64,
    /// Minimum capital required in Divine Orbs.
    pub entry_div: f64,
    /// Market liquidity cap in Divine Orbs (`min(turnover, listed)`).
    pub liquidity_cap_div: f64,
    /// Effective cap applied to this play (incorporating budget, gold, or slot allocation).
    pub effective_cap_div: Option<f64>,
    /// Actual capital deployed in Divine Orbs for the sized pass.
    pub capital_div: Option<f64>,
    /// Executable item count for the sized pass.
    pub items: Option<u64>,
    /// Net pass profit in Divine Orbs.
    pub pass_profit_div: Option<f64>,
    /// Expected daily profit in Divine Orbs (if computable).
    pub daily_div: Option<f64>,
    /// Estimated profit per hour per Faustus slot in Divine Orbs.
    pub est_profit_per_hour_div: Option<f64>,
    /// Estimated gold cost and profit per 10k gold (in Divine Orbs).
    pub gold: GoldCost,
    /// Order-book queue fill velocity.
    pub velocity: Option<BookVelocity>,
    /// `true` when maker sell queue clears `>= 3x` slower than buy queue and takes `>= 1h`.
    #[serde(default)]
    pub sell_trap: bool,
    /// Ratio of resting bid wall to resting ask wall on direct markets (`pricing_stock / (item_stock * traded)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bid_ask_wall_ratio: Option<f64>,
    /// Hours in the last 24h where this spread held.
    pub held: usize,
    /// Usable hours in the last 24h.
    pub hours: usize,
    /// `true` when buy or sell rate is far from neighboring hours.
    #[serde(default)]
    pub far: bool,
    /// `true` when liquidity or sample hours are thin.
    #[serde(default)]
    pub thin: bool,
    /// `true` when integer Faustus quantization eliminates positive spread.
    #[serde(default)]
    pub unexecutable: bool,
    /// `true` when even minimum entry exceeds the user's active gold budget.
    #[serde(default)]
    pub gold_capped_out: bool,
    /// 1-based slot number when assigned by [`FaustusSlotPlan`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_index: Option<usize>,
    /// Representative hour timestamp (Unix seconds).
    pub at: i64,
    /// Backing spread metadata for Faustus integer-ratio solving.
    pub backing: FaustusBacking,
}

/// Summary of a non-overlapping multi-slot Faustus order allocation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaustusSlotPlan {
    /// Number of slots requested by the user (`1..=10`).
    pub slots_requested: usize,
    /// Number of slots actually filled with executable positive-profit plays.
    pub slots_filled: usize,
    /// Total capital allocated across all filled slots (in Divine Orbs).
    pub total_capital_div: f64,
    /// Total estimated gold cost across all filled slots (sum of known fees).
    pub total_gold: Option<u64>,
    /// Total estimated hourly profit across all filled slots (in Divine Orbs).
    pub total_est_profit_per_hour_div: f64,
    /// Total single-pass profit across all filled slots (in Divine Orbs).
    pub total_pass_profit_div: f64,
    /// Ordered IDs of the allocated [`FaustusPlay`] rows (`slot_index = 1..=slots_filled`).
    #[serde(default)]
    pub play_ids: Vec<String>,
}

/// Signal category for actionable-now timed/directional holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuyNowKind {
    /// Daily or Weekly seasonal swing whose buy window is active right now.
    Swing,
    /// Abrupt 4-hour supply dump (`Shocks` dump) below 7-day median.
    Dump,
    /// 12-48h multi-day oversold pullback below 6-day baseline median.
    Dip,
    /// Base-quoted liquid market lagging a sharp `Div/Base` jump below its 6-day Divine peg.
    FxLag,
    /// 3-7d sustained Divine-denominated accumulation with rising volume & draining stock.
    Trend,
    /// Forward-compatibility fallback for signal categories added by newer servers.
    #[serde(other)]
    Unknown,
}

impl BuyNowKind {
    /// Terse human-readable pill label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Swing => "Swing",
            Self::Dump => "Dump",
            Self::Dip => "Dip",
            Self::FxLag => "FX Lag",
            Self::Trend => "Trend",
            Self::Unknown => "Other",
        }
    }
}

/// Signal-specific detail fields for the `Buy Now` docked detail pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BuyNowDetail {
    /// Active Daily hour-of-day seasonal swing.
    DailySwing {
        /// UTC hour (`0..24`) to buy.
        buy_hour: u8,
        /// UTC hour (`0..24`) to sell.
        sell_hour: u8,
        /// Hours between buy and sell (`1..=23`).
        wait_hours: u8,
        /// Historical median buy price in pricing currency.
        hist_buy_price: f64,
        /// Historical median sell price in pricing currency.
        hist_sell_price: f64,
        /// Backtested winning days.
        won: usize,
        /// Total scored days.
        days: usize,
    },
    /// Active Weekly day-of-week seasonal swing.
    WeeklySwing {
        /// UTC weekday (`0 = Mon .. 6 = Sun`) to buy.
        buy_day: u8,
        /// UTC weekday (`0 = Mon .. 6 = Sun`) to sell.
        sell_day: u8,
        /// Days between buy and sell (`1..=6`).
        wait_days: u8,
        /// Historical median buy price in pricing currency.
        hist_buy_price: f64,
        /// Historical median sell price in pricing currency.
        hist_sell_price: f64,
        /// Backtested winning weeks.
        won: usize,
        /// Total scored weeks.
        weeks: usize,
    },
    /// Abrupt 4-hour supply dump from `Shocks`.
    Dump {
        /// 4-hour volume surge ratio vs 7d baseline.
        vol_ratio: f64,
        /// Seller stock buildup ratio vs 7d baseline.
        stock_ratio: f64,
        /// 4-hour Divine volume.
        recent_4h_divines: f64,
        /// Preceding 7d baseline drift (`<= -0.15` = secular downtrend).
        baseline_trend: f64,
    },
    /// Multi-day 12-48h oversold pullback below 6d baseline.
    Dip {
        /// Recent-to-baseline daily volume ratio.
        vol_ratio: f64,
        /// Late-to-early seller stock ratio.
        stock_ratio: f64,
        /// Trailing 24h Divine volume.
        recent_24h_divines: f64,
        /// Prior 6d baseline drift.
        baseline_trend: f64,
    },
    /// Base-quoted item lagging a sharp `Div/Base` jump below its 6-day Divine peg.
    FxLag {
        /// Triggering `Div/Base` jump ratio (e.g. `0.08` = `+8%`).
        fx_move_pct: f64,
        /// Shock lookback window in hours (`24` or `48`).
        fx_window_hours: u8,
        /// Prior 6-day median Divine peg price.
        baseline_div_price: f64,
        /// Prior 6-day log-Divine IQR peg stability (`<= 0.12`).
        div_iqr: f64,
        /// Trailing 24h Divine volume.
        recent_24h_divines: f64,
        /// Prior 6-day Divine-denominated baseline drift.
        baseline_div_trend: f64,
    },
    /// Multi-day 3-7d sustained accumulation in Divines.
    Trend {
        /// Recent-to-early daily volume ratio.
        vol_ratio: f64,
        /// Late-to-early seller stock ratio (`< 1.0` = draining stock).
        stock_ratio: f64,
        /// Trailing 24h Divine volume.
        recent_24h_divines: f64,
        /// 7-day appreciation measured in Divine Orbs.
        move_7d_div_pct: f64,
    },
}

/// One actionable-right-now timed or directional investment play.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuyNowPlay {
    /// Stable identifier (`"sw-d:<id>"`, `"sw-w:<id>"`, `"dump:<id>"`, `"dip:<id>"`, `"fxlag:<id>"`, `"trend:<id>"`).
    pub id: String,
    /// Signal category (`Swing`, `Dump`, `Dip`, `FxLag`, `Trend`).
    pub kind: BuyNowKind,
    /// Resolved CX market metadata.
    pub market: ResolvedMarket,
    /// Live / recent entry price in the market's pricing currency.
    pub entry_price: f64,
    /// Concrete target exit price (`Some` for `Swing`/`Dump`/`Dip`; `None` for open-ended `Trend`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_price: Option<f64>,
    /// Pricing currency unit (`"c"`, `"div"`, `"ex"`).
    pub price_unit: String,
    /// Concrete reversion/swing upside (`Some` for `Swing`/`Dump`/`Dip`; `None` for `Trend`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upside_pct: Option<f64>,
    /// Observed relative move (`< 0` discount for `Dump`/`Dip`; `> 0` 7d Divine move for `Trend`; `0` for `Swing`).
    pub move_pct: f64,
    /// Liquidity cap in Divine Orbs (minimum of turnover and resting stock where known).
    pub liquidity_div: f64,
    /// Capital sized to user budget (or liquidity cap when unbudgeted) in Divine Orbs.
    pub sized_capital_div: f64,
    /// Estimated profit in Divine Orbs on `sized_capital_div` (`Some` when `upside_pct` is known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_profit_div: Option<f64>,
    /// Concise hold horizon label (`"7h"`, `"3d"`, `"4-24h"`, `"1-3d"`, `"3-7d"`).
    pub horizon: String,
    /// Concise reliability/context figure (`"6/7"`, `"-22.5%"`, `"+18.4% 7d"`).
    pub signal_note: String,
    /// `true` when this play is a secular downtrend or thin/risky signal (hidden by default).
    #[serde(default)]
    pub risky: bool,
    /// Newest data hour timestamp (Unix seconds).
    pub hour: i64,
    /// Signal-specific detail payload.
    pub detail: BuyNowDetail,
}

/// Kind of instant zero-hold-risk play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstantKind {
    /// Multi-leg Currency Exchange arbitrage loop.
    Loop,
    /// Deterministic Instant CX crafting / conversion chain.
    Craft,
    /// Forward-compatibility fallback for instant play kinds added by newer servers.
    #[serde(other)]
    Unknown,
}

impl InstantKind {
    /// Terse human-readable pill label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Loop => "Loop",
            Self::Craft => "Craft",
            Self::Unknown => "Other",
        }
    }
}

/// Execution detail payload for the `Instant` docked detail pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InstantDetail {
    /// Multi-leg CX arbitrage loop trace.
    Loop {
        /// Ordered execution legs.
        #[serde(default)]
        legs: Vec<LoopLeg>,
        /// Whole-item amounts at each leg node (`[start, after_leg_1, ..., final]`).
        #[serde(default)]
        amounts: Vec<u64>,
        /// Hours in the last 24h where this loop held positive gain.
        held: usize,
        /// Common usable hours in the last 24h.
        hours: usize,
        /// `true` when this loop only became profitable in the newest hour.
        #[serde(default)]
        is_new: bool,
    },
    /// Deterministic Instant CX crafting/conversion chain.
    Craft {
        /// Provider IDs that contributed to this craft.
        #[serde(default)]
        providers: Vec<String>,
        /// Input display name.
        from_name: String,
        /// Input quantity per craft.
        ratio: u32,
        /// Output display name.
        to_name: String,
        /// Output quantity per craft.
        out_qty: u32,
        /// Executable discrete runs in this sized pass.
        runs: u64,
        /// Single-run cost in base currency.
        unit_cost_base: f64,
        /// Single-run profit in base currency.
        unit_profit_base: f64,
        /// Auxiliary consumables per run.
        #[serde(default)]
        aux: Vec<CraftAuxItem>,
        /// Ordered intermediate chain steps (for `depth > 1`).
        #[serde(default)]
        steps: Vec<CraftChainStep>,
        /// Buy-leg CX market provenance.
        buy_market: Option<CraftMarket>,
        /// Sell-leg CX market provenance.
        sell_market: Option<CraftMarket>,
        /// Prerequisite tags (e.g. `"ilvl 50+"`).
        #[serde(default)]
        requirements: Vec<String>,
    },
}

/// One instant zero-hold-risk play (`Loop` or deterministic Instant CX `Craft`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstantPlay {
    /// Stable identifier (`"loop:<id>"` or `"craft:<id>"`).
    pub id: String,
    /// `Loop` or `Craft`.
    pub kind: InstantKind,
    /// Concise display label (`"Chaos -> Essence -> Divine -> Chaos"` or craft label).
    pub label: String,
    /// Number of execution legs / chain steps.
    pub steps_count: usize,
    /// Minimum capital required in Divine Orbs.
    pub entry_div: f64,
    /// Capital deployed for the sized pass in Divine Orbs.
    pub capital_div: f64,
    /// Net pass profit in Divine Orbs.
    pub pass_profit_div: f64,
    /// Relative return on deployed capital (`pass_profit / capital`).
    pub roi_pct: f64,
    /// Estimated gold cost and profit per 10k gold (in Divine Orbs).
    pub gold: GoldCost,
    /// Optional order-book fill velocity.
    pub velocity: Option<BookVelocity>,
    /// `true` when any leg relies on thin liquidity.
    #[serde(default)]
    pub thin: bool,
    /// Execution detail payload.
    pub detail: InstantDetail,
}

/// Complete unified `Invest` board payload returned by `GET /api/v1/{game}/leagues/{league}/invest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvestBoard {
    /// Game this board belongs to.
    pub game: Game,
    /// Game base pricing currency (`Chaos` for PoE 1, `Exalted` for PoE 2).
    pub base_currency: PricingCurrency,
    /// Divine Orb worth in base currency, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divine_worth: Option<DivineWorth>,
    /// Newest exchange hour in the league (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_hour: Option<i64>,
    /// UTC Unix timestamp used to evaluate active Swing buy windows.
    pub evaluated_at: i64,
    /// Passive Faustus maker plays (Direct + Cross-quote merged).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub faustus: Vec<FaustusPlay>,
    /// Optional non-overlapping multi-slot Faustus allocation plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_plan: Option<FaustusSlotPlan>,
    /// Actionable-now timed and directional holds (`Swing`, `Dump`, `Dip`, `FxLag`, `Trend`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub buy_now: Vec<BuyNowPlay>,
    /// Instant zero-hold-risk plays (`Loop` + deterministic Instant CX `Craft`).
    #[serde(default, deserialize_with = "crate::serde_util::deserialize_lossy_vec")]
    pub instant: Vec<InstantPlay>,
}

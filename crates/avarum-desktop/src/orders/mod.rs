//! Persistent local Active Faustus Orders store (`desktop.db`),
//! shared Dioxus context handle, board draft constructors, and live SSE `Exchange`
//! + `Shocks` band-drift evaluator controller.

pub mod evaluator;

use std::collections::HashMap;

use avarum_core::best_crafts::CraftRow;
use avarum_core::exchange::BoardRow;
use avarum_core::faustus_ratio;
use avarum_core::invest::FaustusPlay;
use avarum_core::orders::{
    ActiveOrder, LiveOrderMarket, MAX_FAUSTUS_SLOTS, NewOrderInput, OrderEvaluation,
    OrderHistoryOutcome, OrderOrigin, OrderSide, OrderUpdate, OrdersStore,
};
use avarum_core::positions::PositionOrigin;
use avarum_core::pricing::DivineWorth;
use avarum_core::shocks::ShocksBoard;
use avarum_core::spreads::{CrossSpreadRow, SpreadRow};
use avarum_core::swings::{DailySwingRow, WeeklySwingRow};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::config::{AppConfig, NotificationCategory};
use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};
use crate::notifications::{NotificationRequest, NotificationSender, NotificationSeverity};
use crate::orders::evaluator::{OrdersEvalOutput, evaluate_orders};
use crate::positions::{PositionDraft, unit_div_each_str};
use crate::routes::ToolId;

/// Computes a clean integer Faustus `(want_qty, have_qty)` pair for `rate` (pricing per 1 item)
/// and optional target item count `target_items`.
#[must_use]
pub fn integer_ratio_for_rate(side: OrderSide, rate: f64, target_items: Option<u64>) -> (u64, u64) {
    ratio_for_rate_inner(side, rate, target_items, false)
}

/// Computes an exact-stack Sell Faustus ratio for `filled_items` at target unit price `rate`
/// (preferring an exact in-band fit `have == filled_items` and falling back to clean multiples
/// when no non-dominated integer fits, such as cheap items priced in Divines).
///
/// Tries a tight band around `rate` first (`[0.99 * rate, 1.005 * rate]`). When no integer ratio
/// fits `filled_items` inside that tight band and `band_low_hint` supplies a lower profitable
/// floor `w < band_low` (such as the market's live bid or the Buy order's entry price), widens
/// first to `midpoint(w, rate)` and then to strictly above `w` so profitable partial stacks stay
/// flippable.
#[must_use]
pub fn exact_sell_ratio_for_rate(
    rate: f64,
    filled_items: u64,
    band_low_hint: Option<f64>,
) -> Option<faustus_ratio::RatioSolution> {
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let hint = band_low_hint.filter(|&w| w.is_finite() && w > 0.0 && w < rate);
    let default_low = rate * 0.99;
    let tight_low = hint.map_or(default_low, |w| w.max(rate * 0.98).min(default_low));
    let band_high = rate * 1.005;
    let tight =
        faustus_ratio::solve_ratio_for_exact_have(rate, tight_low, band_high, filled_items)?;
    if tight.executable {
        return Some(tight);
    }
    if let Some(floor) = hint
        && floor < tight_low
    {
        let mid_low = f64::midpoint(floor, rate).min(tight_low);
        if let Some(mid_sol) =
            faustus_ratio::solve_ratio_for_exact_have(rate, mid_low, band_high, filled_items)
            && mid_sol.executable
        {
            return Some(mid_sol);
        }
        let wide_low = (floor * (1.0 + 1.0e-12)).min(band_high);
        if wide_low <= band_high
            && let Some(wide_sol) =
                faustus_ratio::solve_ratio_for_exact_have(rate, wide_low, band_high, filled_items)
            && wide_sol.executable
        {
            return Some(wide_sol);
        }
    }
    Some(tight)
}

/// Computes an integer Faustus `(want_qty, have_qty)` pair strictly on the competitive side
/// of `rate` (`Buy`: effective `have / want >= rate`; `Sell`: effective `want / have <= rate`)
/// so re-posting at a live band edge never rounds back onto the undercut side.
#[must_use]
pub fn competitive_ratio_for_rate(
    side: OrderSide,
    rate: f64,
    target_items: Option<u64>,
) -> (u64, u64) {
    ratio_for_rate_inner(side, rate, target_items, true)
}

fn ratio_for_rate_inner(
    side: OrderSide,
    rate: f64,
    target_items: Option<u64>,
    competitive_only: bool,
) -> (u64, u64) {
    if !rate.is_finite() || rate <= 0.0 {
        return (1, 1);
    }
    let items_opt = target_items.filter(|&n| n > 0);
    let target_wf = match side {
        OrderSide::Buy => 1.0 / rate,
        OrderSide::Sell => rate,
    };
    let (band_low, band_high) = if competitive_only {
        (target_wf * 0.995, target_wf)
    } else {
        (target_wf * 0.995, target_wf * 1.005)
    };
    let reduced = faustus_ratio::simplest_rational_in_band(band_low, band_high, target_wf);
    match (side, reduced, items_opt) {
        (OrderSide::Buy, Some(pair), Some(target)) => {
            let mult = (target / pair.want).max(1);
            (
                pair.want.saturating_mul(mult),
                pair.have.saturating_mul(mult),
            )
        }
        (OrderSide::Sell, Some(pair), Some(target)) => {
            let mult = (target / pair.have).max(1);
            (
                pair.want.saturating_mul(mult),
                pair.have.saturating_mul(mult),
            )
        }
        (_, Some(pair), None) => (pair.want, pair.have),
        (OrderSide::Buy, None, _) => {
            let items = items_opt.unwrap_or(1);
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let raw = (items as f64) * rate;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let currency = if competitive_only {
                raw.ceil().max(1.0) as u64
            } else {
                raw.round().max(1.0) as u64
            };
            (items, currency)
        }
        (OrderSide::Sell, None, _) => {
            let items = items_opt.unwrap_or(1);
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let raw = (items as f64) * rate;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let currency = if competitive_only {
                raw.floor().max(1.0) as u64
            } else {
                raw.round().max(1.0) as u64
            };
            (currency, items)
        }
    }
}

/// Pre-filled draft carrying both Buy and Sell leg defaults so a user can toggle sides
/// cleanly inside the inline `Pin to Slot (1-10)` panel on any board.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderDraft {
    /// Target game.
    pub game: Game,
    /// Target league name.
    pub league: String,
    /// Source board.
    pub origin: OrderOrigin,
    /// Buy-leg (or shared) item display name.
    pub item: String,
    /// Optional distinct sell-leg item display name (e.g. `Best Crafts` output item).
    pub sell_item: Option<String>,
    /// Optional RePoE item metadata path.
    pub item_path: Option<String>,
    /// Optional cached server icon filename.
    pub icon: Option<String>,
    /// Buy-leg CX market ID.
    pub buy_market_id: i64,
    /// Buy-leg pricing currency unit (`"c"`, `"ex"`, `"div"`).
    pub buy_unit: String,
    /// Buy-leg suggested `(want_qty, have_qty)`.
    pub buy_pair: (u64, u64),
    /// Sell-leg CX market ID (`== buy_market_id` for single-market plays).
    pub sell_market_id: i64,
    /// Sell-leg pricing currency unit (`"c"`, `"ex"`, `"div"`).
    pub sell_unit: String,
    /// Sell-leg suggested `(want_qty, have_qty)`.
    pub sell_pair: (u64, u64),
    /// Sell-leg target unit price in `sell_unit`, when known.
    pub sell_rate: Option<f64>,
    /// Initial selected side in the inline pin form.
    pub default_side: OrderSide,
}

fn effective_sell_rate(sell_pair: Option<(u64, u64)>, fallback: f64) -> Option<f64> {
    if let Some((w, h)) = sell_pair
        && w > 0
        && h > 0
    {
        #[allow(clippy::cast_precision_loss)]
        let eff = (w as f64) / (h as f64);
        if eff.is_finite() && eff > 0.0 {
            return Some(eff);
        }
    }
    (fallback.is_finite() && fallback > 0.0).then_some(fallback)
}

impl OrderDraft {
    /// Returns the item display name belonging to `side`.
    #[must_use]
    pub fn leg_item(&self, side: OrderSide) -> &str {
        match side {
            OrderSide::Buy => self.item.as_str(),
            OrderSide::Sell => self.sell_item.as_deref().unwrap_or(self.item.as_str()),
        }
    }

    /// Returns `(market_id, unit, want_qty, have_qty)` for `side`.
    #[must_use]
    pub fn leg_for(&self, side: OrderSide) -> (i64, &str, u64, u64) {
        match side {
            OrderSide::Buy => (
                self.buy_market_id,
                self.buy_unit.as_str(),
                self.buy_pair.0,
                self.buy_pair.1,
            ),
            OrderSide::Sell => (
                self.sell_market_id,
                self.sell_unit.as_str(),
                self.sell_pair.0,
                self.sell_pair.1,
            ),
        }
    }

    /// Converts this draft + user-chosen slot/side/ratio into a [`NewOrderInput`].
    #[must_use]
    pub fn to_new_order(
        &self,
        slot: u8,
        side: OrderSide,
        want_qty: u64,
        have_qty: u64,
        alert_enabled: bool,
    ) -> NewOrderInput {
        let (market_id, unit, _, _) = self.leg_for(side);
        let leg_item_name = self.leg_item(side).to_owned();
        let same_item_exit = self
            .sell_item
            .as_deref()
            .is_none_or(|si| si.eq_ignore_ascii_case(&self.item));
        let (paired_sell_market_id, paired_sell_unit, paired_sell_rate) = match side {
            OrderSide::Buy if same_item_exit && self.sell_market_id > 0 => (
                Some(self.sell_market_id),
                Some(self.sell_unit.clone()),
                self.sell_rate.filter(|r| r.is_finite() && *r > 0.0),
            ),
            _ => (None, None, None),
        };
        let item_path = if side == OrderSide::Buy || same_item_exit {
            self.item_path.clone()
        } else {
            None
        };
        NewOrderInput {
            slot,
            game: self.game,
            realm: Realm::Pc,
            league: self.league.clone(),
            origin: self.origin,
            side,
            item: leg_item_name,
            item_path,
            icon: self.icon.clone(),
            market_id,
            unit: unit.to_owned(),
            want_qty,
            have_qty,
            paired_sell_market_id,
            paired_sell_unit,
            paired_sell_rate,
            alert_enabled,
        }
    }

    /// Builds a draft from an `Invest -> Faustus` maker play, optionally overriding with
    /// exact solved integer ratios from `FaustusRatioSection`.
    #[must_use]
    pub fn from_faustus(
        game: Game,
        league: &str,
        play: &FaustusPlay,
        buy_pair: Option<(u64, u64)>,
        sell_pair: Option<(u64, u64)>,
    ) -> Self {
        let bp = buy_pair
            .unwrap_or_else(|| integer_ratio_for_rate(OrderSide::Buy, play.buy_rate, play.items));
        let sp = sell_pair
            .unwrap_or_else(|| integer_ratio_for_rate(OrderSide::Sell, play.sell_rate, play.items));
        Self {
            game,
            league: league.to_owned(),
            origin: OrderOrigin::Faustus,
            item: play.item.clone(),
            sell_item: None,
            item_path: Some(play.item_path.clone()),
            icon: play.item_icon.clone(),
            buy_market_id: play.buy_market_id,
            buy_unit: play.buy_currency.unit().to_owned(),
            buy_pair: bp,
            sell_market_id: play.sell_market_id,
            sell_unit: play.sell_currency.unit().to_owned(),
            sell_pair: sp,
            sell_rate: effective_sell_rate(sell_pair, play.sell_rate),
            default_side: OrderSide::Buy,
        }
    }

    /// Builds a draft from a direct `Spreads` row.
    #[must_use]
    pub fn from_direct_spread(
        game: Game,
        league: &str,
        row: &SpreadRow,
        buy_pair: Option<(u64, u64)>,
        sell_pair: Option<(u64, u64)>,
    ) -> Self {
        let unit = row
            .market
            .orientation
            .currency
            .map_or("c", avarum_core::pricing::PricingCurrency::unit)
            .to_owned();
        let bp =
            buy_pair.unwrap_or_else(|| integer_ratio_for_rate(OrderSide::Buy, row.buy, row.items));
        let sp = sell_pair
            .unwrap_or_else(|| integer_ratio_for_rate(OrderSide::Sell, row.sell, row.items));
        Self {
            game,
            league: league.to_owned(),
            origin: OrderOrigin::Spreads,
            item: row.market.item.clone(),
            sell_item: None,
            item_path: Some(row.market.orientation.item.clone()),
            icon: row.market.item_icon.clone(),
            buy_market_id: row.market.id,
            buy_unit: unit.clone(),
            buy_pair: bp,
            sell_market_id: row.market.id,
            sell_unit: unit,
            sell_pair: sp,
            sell_rate: effective_sell_rate(sell_pair, row.sell),
            default_side: OrderSide::Buy,
        }
    }

    /// Builds a draft from a cross-quote `Spreads` row.
    #[must_use]
    pub fn from_cross_spread(
        game: Game,
        league: &str,
        row: &CrossSpreadRow,
        buy_pair: Option<(u64, u64)>,
        sell_pair: Option<(u64, u64)>,
    ) -> Self {
        let bp = buy_pair
            .unwrap_or_else(|| integer_ratio_for_rate(OrderSide::Buy, row.buy_rate, row.items));
        let sp = sell_pair
            .unwrap_or_else(|| integer_ratio_for_rate(OrderSide::Sell, row.sell_rate, row.items));
        Self {
            game,
            league: league.to_owned(),
            origin: OrderOrigin::Spreads,
            item: row.item.clone(),
            sell_item: None,
            item_path: Some(row.item_path.clone()),
            icon: row.item_icon.clone(),
            buy_market_id: row.buy_market_id,
            buy_unit: row.buy_currency.unit().to_owned(),
            buy_pair: bp,
            sell_market_id: row.sell_market_id,
            sell_unit: row.sell_currency.unit().to_owned(),
            sell_pair: sp,
            sell_rate: effective_sell_rate(sell_pair, row.sell_rate),
            default_side: OrderSide::Buy,
        }
    }

    /// Builds a draft from an `Exchange` board row (`worst` for Buy, `best` for Sell).
    #[must_use]
    pub fn from_exchange(game: Game, league: &str, row: &BoardRow) -> Self {
        let unit = row
            .market
            .orientation
            .currency
            .map_or("c", avarum_core::pricing::PricingCurrency::unit)
            .to_owned();
        let buy_rate = row.worst.or(row.traded).or(row.best).unwrap_or(1.0);
        let sell_rate = row.best.or(row.traded).or(row.worst).unwrap_or(buy_rate);
        Self {
            game,
            league: league.to_owned(),
            origin: OrderOrigin::Exchange,
            item: row.market.item.clone(),
            sell_item: None,
            item_path: Some(row.market.orientation.item.clone()),
            icon: row.market.item_icon.clone(),
            buy_market_id: row.market.id,
            buy_unit: unit.clone(),
            buy_pair: integer_ratio_for_rate(OrderSide::Buy, buy_rate, None),
            sell_market_id: row.market.id,
            sell_unit: unit,
            sell_pair: integer_ratio_for_rate(OrderSide::Sell, sell_rate, None),
            sell_rate: (sell_rate.is_finite() && sell_rate > 0.0).then_some(sell_rate),
            default_side: OrderSide::Buy,
        }
    }

    /// Builds a draft from a Daily `Swings` row.
    #[must_use]
    pub fn from_daily_swing(game: Game, league: &str, row: &DailySwingRow) -> Self {
        let unit = row
            .market
            .orientation
            .currency
            .map_or("c", avarum_core::pricing::PricingCurrency::unit)
            .to_owned();
        Self {
            game,
            league: league.to_owned(),
            origin: OrderOrigin::Swings,
            item: row.market.item.clone(),
            sell_item: None,
            item_path: Some(row.market.orientation.item.clone()),
            icon: row.market.item_icon.clone(),
            buy_market_id: row.market.id,
            buy_unit: unit.clone(),
            buy_pair: integer_ratio_for_rate(OrderSide::Buy, row.buy_price, None),
            sell_market_id: row.market.id,
            sell_unit: unit,
            sell_pair: integer_ratio_for_rate(OrderSide::Sell, row.sell_price, None),
            sell_rate: (row.sell_price.is_finite() && row.sell_price > 0.0)
                .then_some(row.sell_price),
            default_side: OrderSide::Buy,
        }
    }

    /// Builds a draft from a Weekly `Swings` row.
    #[must_use]
    pub fn from_weekly_swing(game: Game, league: &str, row: &WeeklySwingRow) -> Self {
        let unit = row
            .market
            .orientation
            .currency
            .map_or("c", avarum_core::pricing::PricingCurrency::unit)
            .to_owned();
        Self {
            game,
            league: league.to_owned(),
            origin: OrderOrigin::Swings,
            item: row.market.item.clone(),
            sell_item: None,
            item_path: Some(row.market.orientation.item.clone()),
            icon: row.market.item_icon.clone(),
            buy_market_id: row.market.id,
            buy_unit: unit.clone(),
            buy_pair: integer_ratio_for_rate(OrderSide::Buy, row.buy_price, None),
            sell_market_id: row.market.id,
            sell_unit: unit,
            sell_pair: integer_ratio_for_rate(OrderSide::Sell, row.sell_price, None),
            sell_rate: (row.sell_price.is_finite() && row.sell_price > 0.0)
                .then_some(row.sell_price),
            default_side: OrderSide::Buy,
        }
    }

    /// Builds a draft from a `Best Crafts` row when at least one leg has a Currency Exchange market.
    ///
    /// When both CX legs exist on different items (`from_name != to_name`), each side carries its own
    /// item name and market, and `to_new_order` suppresses cross-item `paired_sell_*` metadata.
    /// When only one CX leg exists, both sides default to that single CX item's market, unit, and price.
    #[must_use]
    pub fn from_best_craft(
        game: Game,
        league: &str,
        row: &CraftRow,
        base_unit: &str,
    ) -> Option<Self> {
        let buy_mkt = row.buy_market.as_ref();
        let sell_mkt = row.sell_market.as_ref();
        let buy_id = buy_mkt.and_then(|m| m.market_id).filter(|&id| id > 0);
        let sell_id = sell_mkt.and_then(|m| m.market_id).filter(|&id| id > 0);
        if buy_id.is_none() && sell_id.is_none() {
            return None;
        }
        let runs = row.pass_runs.filter(|&r| r > 0);
        let buy_items = runs.map(|r| r.saturating_mul(u64::from(row.ratio.max(1))));
        let sell_items = runs.map(|r| r.saturating_mul(u64::from(row.out_qty.max(1))));
        let out_name = row.to_name.clone().unwrap_or_else(|| row.label.clone());
        let buy_fallback =
            (row.input_cost.unwrap_or(row.cost) / f64::from(row.ratio.max(1))).max(0.0001);
        let sell_fallback = (row.value / f64::from(row.out_qty.max(1))).max(0.0001);

        match (buy_id, sell_id) {
            (Some(bid), Some(sid)) => {
                let (buy_unit, buy_rate) = craft_leg_quote(buy_mkt, base_unit, buy_fallback);
                let (sell_unit, sell_rate) = craft_leg_quote(sell_mkt, base_unit, sell_fallback);
                let sell_item =
                    (!out_name.eq_ignore_ascii_case(&row.from_name)).then_some(out_name);
                Some(Self {
                    game,
                    league: league.to_owned(),
                    origin: OrderOrigin::BestCrafts,
                    item: row.from_name.clone(),
                    sell_item,
                    item_path: None,
                    icon: None,
                    buy_market_id: bid,
                    buy_unit,
                    buy_pair: integer_ratio_for_rate(OrderSide::Buy, buy_rate, buy_items),
                    sell_market_id: sid,
                    sell_unit,
                    sell_pair: integer_ratio_for_rate(OrderSide::Sell, sell_rate, sell_items),
                    sell_rate: (sell_rate.is_finite() && sell_rate > 0.0).then_some(sell_rate),
                    default_side: OrderSide::Buy,
                })
            }
            (Some(bid), None) => {
                let (unit, rate) = craft_leg_quote(buy_mkt, base_unit, buy_fallback);
                Some(Self {
                    game,
                    league: league.to_owned(),
                    origin: OrderOrigin::BestCrafts,
                    item: row.from_name.clone(),
                    sell_item: None,
                    item_path: None,
                    icon: None,
                    buy_market_id: bid,
                    buy_unit: unit.clone(),
                    buy_pair: integer_ratio_for_rate(OrderSide::Buy, rate, buy_items),
                    sell_market_id: bid,
                    sell_unit: unit,
                    sell_pair: integer_ratio_for_rate(OrderSide::Sell, rate, buy_items),
                    sell_rate: None,
                    default_side: OrderSide::Buy,
                })
            }
            (None, Some(sid)) => {
                let (unit, rate) = craft_leg_quote(sell_mkt, base_unit, sell_fallback);
                Some(Self {
                    game,
                    league: league.to_owned(),
                    origin: OrderOrigin::BestCrafts,
                    item: out_name,
                    sell_item: None,
                    item_path: None,
                    icon: None,
                    buy_market_id: sid,
                    buy_unit: unit.clone(),
                    buy_pair: integer_ratio_for_rate(OrderSide::Buy, rate, sell_items),
                    sell_market_id: sid,
                    sell_unit: unit,
                    sell_pair: integer_ratio_for_rate(OrderSide::Sell, rate, sell_items),
                    sell_rate: (rate.is_finite() && rate > 0.0).then_some(rate),
                    default_side: OrderSide::Sell,
                })
            }
            (None, None) => None,
        }
    }
}

fn craft_leg_quote(
    market: Option<&avarum_core::best_crafts::CraftMarket>,
    base_unit: &str,
    fallback_rate: f64,
) -> (String, f64) {
    let unit = market
        .and_then(|m| m.currency)
        .map_or_else(|| base_unit.to_owned(), |c| c.unit().to_owned());
    let rate = market
        .and_then(|m| m.native_price)
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(fallback_rate);
    (unit, rate)
}

/// Converts a filled `Buy` [`ActiveOrder`] into a [`PositionDraft`] so the user can move
/// bought inventory into `Invest -> Positions` in one click.
#[must_use]
pub fn position_draft_from_order(
    order: &ActiveOrder,
    divine_worth: Option<DivineWorth>,
    unit_rates: &HashMap<String, f64>,
) -> PositionDraft {
    let sell_market_id = order.paired_sell_market_id.unwrap_or(order.market_id);
    let exit_unit = order
        .paired_sell_unit
        .clone()
        .unwrap_or_else(|| order.unit.clone());
    let entry_div_each = unit_div_each_str(&order.unit, divine_worth, unit_rates);
    let origin = match order.origin {
        OrderOrigin::Swings => PositionOrigin::Swing,
        OrderOrigin::Faustus | OrderOrigin::Spreads => PositionOrigin::Faustus,
        OrderOrigin::Exchange | OrderOrigin::BestCrafts | OrderOrigin::Manual => {
            PositionOrigin::Manual
        }
    };
    PositionDraft {
        game: order.game,
        league: order.league.clone(),
        origin,
        item: order.item.clone(),
        icon: order.icon.clone(),
        buy_market_id: order.market_id,
        sell_market_id,
        entry_unit: order.unit.clone(),
        exit_unit,
        entry_price: order.posted_rate,
        entry_div_each,
        quantity: order.quantity.max(1.0),
        target_exit_price: order.paired_sell_rate,
        sell_window: None,
    }
}

/// Deep-link target when jumping to `Invest -> Orders`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderFocusTarget {
    /// Switch to the `Orders` tab without forcing a specific row selection.
    Tab,
    /// Switch to the `Orders` tab and open `ActiveOrder.id`.
    Order(u64),
}

/// Shared reactive handle provided via Dioxus context so all boards, `Invest -> Orders`,
/// and the SSE evaluator share one persistent `desktop.db` orders store.
#[derive(Clone)]
pub struct OrdersHandle {
    /// Persisted active orders store signal.
    pub store: Signal<OrdersStore>,
    /// Latest live band-drift & shock evaluations keyed by `ActiveOrder.id`.
    pub evals: Signal<HashMap<u64, OrderEvaluation>>,
    /// Latest live Exchange quotes keyed by `cx_markets.id` (for paired sell markets and history).
    pub market_quotes: Signal<HashMap<i64, LiveOrderMarket>>,
    /// Latest live currency Divine factors (`unit -> 1 unit in div`) from Exchange.
    pub unit_div_rates: Signal<HashMap<String, f64>>,
    /// Bumped whenever orders mutate so the background evaluator refreshes immediately.
    pub eval_trigger_rev: Signal<u64>,
    /// Startup load error message when legacy `orders.json` or `desktop.db` could not be loaded.
    pub load_error: Signal<Option<String>>,
    /// Blocks background writes after a startup load failure to protect damaged legacy files.
    auto_persist_blocked: Signal<bool>,
    active_scope: Signal<(Game, Option<String>)>,
    db_ctx: DesktopDbContext,
    notif_sender: NotificationSender,
    on_open_orders: EventHandler<Option<u64>>,
}

impl PartialEq for OrdersHandle {
    fn eq(&self, other: &Self) -> bool {
        self.store == other.store && self.evals == other.evals
    }
}

impl OrdersHandle {
    fn enqueue(&self, op: DbWriteOp) {
        if *self.auto_persist_blocked.peek() {
            return;
        }
        if let Some(db) = &self.db_ctx.db {
            db.enqueue_write(op);
        }
    }

    fn reload_active_scope(&self) -> Result<(), String> {
        let Some(db) = &self.db_ctx.db else {
            return Err(self
                .db_ctx
                .init_error
                .clone()
                .unwrap_or_else(|| "Could not access the local database.".to_owned()));
        };
        db.flush_sync();
        let (game, league_opt) = self.active_scope.peek().clone();
        let loaded = load_scoped_orders(db, game, league_opt.as_deref())?;
        let mut store_sig = self.store;
        store_sig.set(loaded);
        Ok(())
    }

    /// Retries migrating/loading orders data after a startup load error.
    pub fn retry_load(&self) -> Result<(), String> {
        let Some(db) = &self.db_ctx.db else {
            let msg = self
                .db_ctx
                .init_error
                .clone()
                .unwrap_or_else(|| "Could not access the local database.".to_owned());
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg.clone()));
            return Err(msg);
        };
        if let Err(msg) = db.retry_legacy_import_sync(StoreKind::Orders) {
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg.clone()));
            return Err(msg);
        }
        match self.reload_active_scope() {
            Ok(()) => {
                let mut err_sig = self.load_error;
                let mut blocked_sig = self.auto_persist_blocked;
                err_sig.set(None);
                blocked_sig.set(false);
                self.bump_eval();
                Ok(())
            }
            Err(msg) => {
                let mut err_sig = self.load_error;
                err_sig.set(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    /// Explicitly clears a startup legacy load error (preserving the source as `.corrupt.bak`).
    pub fn reset_corrupt_store(&self) {
        let Some(db) = &self.db_ctx.db else {
            return;
        };
        if let Err(msg) = db.reset_corrupt_legacy_sync(StoreKind::Orders) {
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg));
            return;
        }
        let mut err_sig = self.load_error;
        let mut blocked_sig = self.auto_persist_blocked;
        match self.reload_active_scope() {
            Ok(()) => {
                err_sig.set(None);
                blocked_sig.set(false);
            }
            Err(msg) => {
                err_sig.set(Some(msg));
                blocked_sig.set(true);
            }
        }
    }

    /// Validates, inserts, and persists a new active Faustus order into an unoccupied slot `1..=10`.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error on slot collision or invalid quantities.
    pub fn add_order(&self, input: NewOrderInput) -> Result<u64, String> {
        let mut store_sig = self.store;
        let id = store_sig
            .write()
            .add_order(input, Utc::now().timestamp())?
            .id;
        if let Some(saved) = store_sig.peek().orders.iter().find(|o| o.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertOrder(saved));
        }
        self.bump_eval();
        Ok(id)
    }

    /// Pins a batch of drafts (e.g. an allocated `FaustusSlotPlan`) into available free slots,
    /// returning `(pinned_count, skipped_count)`.
    pub fn pin_slot_plan(&self, drafts: &[OrderDraft]) -> (usize, usize) {
        let now = Utc::now().timestamp();
        let mut store_sig = self.store;
        let mut pinned = 0usize;
        let mut skipped = 0usize;
        let mut added = Vec::new();
        {
            let mut guard = store_sig.write();
            for draft in drafts {
                let Some(slot) = guard.next_free_slot(draft.game, Realm::Pc, &draft.league) else {
                    skipped += 1;
                    continue;
                };
                let (_, _, want, have) = draft.leg_for(OrderSide::Buy);
                let input = draft.to_new_order(slot, OrderSide::Buy, want, have, true);
                if let Ok(saved) = guard.add_order(input, now) {
                    added.push(saved.clone());
                    pinned += 1;
                } else {
                    skipped += 1;
                }
            }
        }
        if !added.is_empty() {
            self.enqueue(DbWriteOp::UpsertOrders(added));
            self.bump_eval();
        }
        (pinned, skipped)
    }

    /// Updates an existing order's slot, side, ratio, or alert toggle and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or slot-collision message.
    pub fn update_order(&self, id: u64, update: OrderUpdate) -> Result<(), String> {
        let mut store_sig = self.store;
        let terms_changed = store_sig
            .peek()
            .orders
            .iter()
            .find(|o| o.id == id)
            .is_some_and(|o| {
                o.side != update.side
                    || o.want_qty != update.want_qty
                    || o.have_qty != update.have_qty
            });
        store_sig
            .write()
            .update_order(id, update, Utc::now().timestamp())?;
        if terms_changed {
            let mut evals_sig = self.evals;
            evals_sig.write().remove(&id);
        }
        if let Some(saved) = store_sig.peek().orders.iter().find(|o| o.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertOrder(saved));
        }
        self.bump_eval();
        Ok(())
    }

    /// Re-posts an undercut order at `new_rate` preserving its slot, side, and approximate item count,
    /// rounding strictly onto the competitive side of `new_rate` so the order lands back in-band.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error if the order is missing or `new_rate` is invalid.
    pub fn repost_at_rate(&self, id: u64, new_rate: f64) -> Result<(), String> {
        if !new_rate.is_finite() || new_rate <= 0.0 {
            return Err("Live re-post rate is unavailable.".to_owned());
        }
        let existing = self
            .store
            .peek()
            .orders
            .iter()
            .find(|o| o.id == id)
            .cloned()
            .ok_or_else(|| "That Faustus order no longer exists.".to_owned())?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let target_items = Some(existing.quantity.round().max(1.0) as u64);
        let (want_qty, have_qty) =
            competitive_ratio_for_rate(existing.side, new_rate, target_items);
        self.update_order(
            id,
            OrderUpdate {
                slot: existing.slot,
                side: existing.side,
                want_qty,
                have_qty,
                alert_enabled: existing.alert_enabled,
            },
        )
    }

    /// Navigates straight to `Invest -> Orders`, optionally focusing a specific active order ID.
    pub fn open_orders(&self, order_id: Option<u64>) {
        self.on_open_orders.call(order_id);
    }

    /// Flips an active `Buy` order in-place into its `Sell` leg in the same slot.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error if the order is missing or quantities are invalid.
    pub fn flip_buy_to_sell(
        &self,
        id: u64,
        want_qty: u64,
        have_qty: u64,
        sell_market_id: i64,
        sell_unit: &str,
    ) -> Result<(), String> {
        let mut store_sig = self.store;
        store_sig.write().flip_buy_to_sell(
            id,
            want_qty,
            have_qty,
            sell_market_id,
            sell_unit,
            Utc::now().timestamp(),
        )?;
        let mut evals_sig = self.evals;
        evals_sig.write().remove(&id);
        let (updated_order, hist_entry) = {
            let guard = store_sig.peek();
            (
                guard.orders.iter().find(|o| o.id == id).cloned(),
                guard.history.first().cloned(),
            )
        };
        if let (Some(updated_order), Some(history)) = (updated_order, hist_entry) {
            self.enqueue(DbWriteOp::FlipOrderWithHistory {
                updated_order,
                history,
            });
        }
        self.bump_eval();
        Ok(())
    }

    /// Pins `draft`'s `side` leg into the next unoccupied Faustus slot in one click,
    /// returning `(order_id, assigned_slot)` and emitting a confirmation toast.
    ///
    /// # Errors
    /// Returns a plain-sentence message when all 10 slots are occupied or quantities are invalid.
    pub fn pin_one_click(&self, draft: &OrderDraft, side: OrderSide) -> Result<(u64, u8), String> {
        let Some(slot) = self
            .store
            .peek()
            .next_free_slot(draft.game, Realm::Pc, &draft.league)
        else {
            return Err(format!(
                "All {MAX_FAUSTUS_SLOTS} Faustus slots are occupied. Free a slot in Orders first."
            ));
        };
        let (_, _, want, have) = draft.leg_for(side);
        let input = draft.to_new_order(slot, side, want, have, true);
        let item_name = draft.leg_item(side).to_owned();
        let id = self.add_order(input)?;
        self.emit_pinned_toast(&item_name, slot, side);
        Ok((id, slot))
    }

    /// Removes order `id` without recording a history entry (for rolling back failed
    /// multi-store handoffs) and deletes it from SQLite.
    pub fn discard_order(&self, id: u64) -> Option<ActiveOrder> {
        let mut store_sig = self.store;
        let removed = store_sig.write().remove_order(id)?;
        let mut evals_sig = self.evals;
        evals_sig.write().remove(&id);
        self.enqueue(DbWriteOp::DeleteOrder(id));
        Some(removed)
    }

    /// Removes order `id`, records an [`OrderHistoryEntry`] with `outcome`, and persists.
    pub fn remove_order_with_outcome(
        &self,
        id: u64,
        outcome: OrderHistoryOutcome,
    ) -> Option<ActiveOrder> {
        let mut store_sig = self.store;
        let removed =
            store_sig
                .write()
                .remove_order_with_outcome(id, outcome, Utc::now().timestamp())?;
        let mut evals_sig = self.evals;
        evals_sig.write().remove(&id);
        if let Some(history) = store_sig.peek().history.first().cloned() {
            self.enqueue(DbWriteOp::RemoveOrderWithHistory {
                order_id: id,
                history,
            });
        } else {
            self.enqueue(DbWriteOp::DeleteOrder(id));
        }
        Some(removed)
    }

    /// Removes a single history entry by `id` and deletes from SQLite.
    pub fn remove_history_entry(&self, id: u64) -> bool {
        let mut store_sig = self.store;
        if !store_sig.write().remove_history_entry(id) {
            return false;
        }
        self.enqueue(DbWriteOp::DeleteOrderHistory(id));
        true
    }

    /// Clears all order history for `(game, league)` and deletes from SQLite, returning removed count.
    pub fn clear_history(&self, game: Game, league: &str) -> usize {
        let mut store_sig = self.store;
        let removed = store_sig.write().clear_history(game, Realm::Pc, league);
        if removed > 0 {
            self.enqueue(DbWriteOp::ClearOrderHistoryScope {
                game,
                realm: Realm::Pc,
                league: league.to_owned(),
            });
        }
        removed
    }

    /// Restores a previously removed order and persists incrementally.
    pub fn restore_order(&self, order: ActiveOrder) -> bool {
        let order_id = order.id;
        let mut store_sig = self.store;
        let removed_hist_id = store_sig
            .peek()
            .history
            .iter()
            .find(|h| h.source_order_id == order_id && h.outcome != OrderHistoryOutcome::Flipped)
            .map(|h| h.id);
        if !store_sig.write().restore_order(order.clone()) {
            return false;
        }
        self.enqueue(DbWriteOp::UpsertOrder(order));
        if let Some(hist_id) = removed_hist_id
            && !store_sig.peek().history.iter().any(|h| h.id == hist_id)
        {
            self.enqueue(DbWriteOp::DeleteOrderHistory(hist_id));
        }
        self.bump_eval();
        true
    }

    /// Emits a brief ephemeral toast confirming an order was pinned to `slot`.
    pub fn emit_pinned_toast(&self, item: &str, slot: u8, side: OrderSide) {
        self.notif_sender.emit(
            NotificationRequest::click_through(
                NotificationCategory::Orders,
                NotificationSeverity::Info,
                format!("Slot #{slot} · {} {item}", side.label()),
            )
            .ephemeral(),
        );
    }

    /// Emits a brief ephemeral toast confirming a batch slot plan was pinned.
    pub fn emit_plan_pinned_toast(&self, pinned: usize, skipped: usize) {
        let title = if skipped == 0 {
            format!("Pinned {pinned} Faustus slots")
        } else {
            format!("Pinned {pinned} slots ({skipped} skipped — {MAX_FAUSTUS_SLOTS} slot cap)")
        };
        self.notif_sender.emit(
            NotificationRequest::click_through(
                NotificationCategory::Orders,
                NotificationSeverity::Info,
                title,
            )
            .ephemeral(),
        );
    }

    /// Emits a brief ephemeral toast confirming an order action (re-posted, flipped, or moved).
    pub fn emit_info_toast(&self, title: impl Into<String>) {
        self.notif_sender.emit(
            NotificationRequest::click_through(
                NotificationCategory::Orders,
                NotificationSeverity::Info,
                title,
            )
            .ephemeral(),
        );
    }

    /// Triggers an immediate live band/shock re-evaluation using ETag-cached reads.
    pub fn bump_eval(&self) {
        let mut rev = self.eval_trigger_rev;
        let next = rev.peek().wrapping_add(1);
        rev.set(next);
    }
}

/// Inputs required to mount the background SSE active orders controller.
pub struct OrdersControllerArgs {
    /// Reactive desktop configuration signal.
    pub cfg: Signal<AppConfig>,
    /// Active desktop tool view.
    pub active_tool: Signal<ToolId>,
    /// Active league name for the current game.
    pub active_league: Option<String>,
    /// Memoized server API client (ETag-cached).
    pub api_client: Option<ApiClient>,
    /// SSE revision signal for `Exchange`.
    pub exchange_rev: Signal<u64>,
    /// SSE revision signal for `Shocks`.
    pub shocks_rev: Signal<u64>,
    /// Notification bus sender.
    pub notif_sender: NotificationSender,
    /// Callback opening `Invest -> Orders` (and optionally focusing a specific order ID).
    pub on_open_orders: EventHandler<Option<u64>>,
}

fn evaluate_with_mute_guard<F>(
    orders_snapshot: &[ActiveOrder],
    alerts_enabled: bool,
    eval_fn: F,
) -> (Vec<ActiveOrder>, OrdersEvalOutput)
where
    F: FnOnce(&mut [ActiveOrder]) -> OrdersEvalOutput,
{
    let mut working = orders_snapshot.to_vec();
    let mut out = eval_fn(&mut working);
    if !alerts_enabled {
        out.alerts.clear();
        out.state_changed = false;
    }
    (working, out)
}

/// Merges mutated alert latch fields from `evaluated` back into `store.orders`
/// by `(id, revision)` so concurrent user edits or removals are never clobbered.
fn merge_eval_state(store: &mut OrdersStore, evaluated: &[ActiveOrder]) -> Vec<ActiveOrder> {
    let by_id: HashMap<u64, &ActiveOrder> = evaluated.iter().map(|o| (o.id, o)).collect();
    let mut changed = Vec::new();
    for order in &mut store.orders {
        let Some(updated) = by_id.get(&order.id).copied() else {
            continue;
        };
        if order.revision != updated.revision {
            continue;
        }
        if order.last_status_alert_key != updated.last_status_alert_key
            || order.last_alerted_status != updated.last_alerted_status
        {
            order
                .last_status_alert_key
                .clone_from(&updated.last_status_alert_key);
            order.last_alerted_status = updated.last_alerted_status;
            changed.push(order.clone());
        }
    }
    changed
}

fn load_scoped_orders(
    db: &crate::db::DesktopDb,
    game: Game,
    league: Option<&str>,
) -> Result<OrdersStore, String> {
    let lg_opt = league
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let db_clone = db.clone();
    db.block_on(async move {
        match lg_opt {
            Some(lg) => db_clone.load_orders_for(game, Realm::Pc, &lg).await,
            None => db_clone.load_all_orders().await,
        }
    })
    .map_err(|e| e.user_message(Some(StoreKind::Orders)))?
    .map_err(|e| e.user_message(Some(StoreKind::Orders)))
}

/// Loads the initial scoped orders store, emitting a startup toast only for store-specific errors.
pub(crate) fn load_initial_orders(
    db_ctx: &DesktopDbContext,
    game: Game,
    league: Option<&str>,
    notif_sender: &NotificationSender,
) -> (OrdersStore, Option<String>) {
    if let Some(msg) = db_ctx.startup_error_for(StoreKind::Orders) {
        if db_ctx.init_error.is_none() {
            notif_sender.emit(
                NotificationRequest::click_through(
                    NotificationCategory::System,
                    NotificationSeverity::Warning,
                    "Could not load orders",
                )
                .with_summary(msg.clone()),
            );
        }
        return (OrdersStore::default(), Some(msg));
    }
    match &db_ctx.db {
        Some(db) => match load_scoped_orders(db, game, league) {
            Ok(loaded) => (loaded, None),
            Err(msg) => {
                notif_sender.emit(
                    NotificationRequest::click_through(
                        NotificationCategory::System,
                        NotificationSeverity::Warning,
                        "Could not load orders",
                    )
                    .with_summary(msg.clone()),
                );
                (OrdersStore::default(), Some(msg))
            }
        },
        None => (OrdersStore::default(), db_ctx.init_error.clone()),
    }
}

struct OrdersEvalScope {
    handle: OrdersHandle,
    notif_sender: NotificationSender,
    api_client: Option<ApiClient>,
    active_game: Game,
    active_league: Option<String>,
    needs_fetch: bool,
    alerts_enabled: bool,
    trigger_rev: u64,
}

fn apply_orders_eval_output(
    handle: &OrdersHandle,
    out: OrdersEvalOutput,
    changed_orders: Vec<ActiveOrder>,
    alerts_enabled: bool,
    notif_sender: &NotificationSender,
) {
    if !out.evals.is_empty() {
        let mut evals_sig = handle.evals;
        let mut guard = evals_sig.write();
        for (id, ev) in out.evals {
            guard.insert(id, ev);
        }
    }
    if !out.market_quotes.is_empty() {
        let mut quotes_sig = handle.market_quotes;
        quotes_sig.set(out.market_quotes);
    }
    if !out.unit_div_rates.is_empty() {
        let mut rates_sig = handle.unit_div_rates;
        rates_sig.set(out.unit_div_rates);
    }
    if !changed_orders.is_empty() {
        handle.enqueue(DbWriteOp::UpsertOrders(changed_orders));
    }
    if alerts_enabled {
        for alert in out.alerts.into_iter().rev() {
            notif_sender.emit(alert);
        }
    }
}

fn use_orders_eval_watcher(scope: OrdersEvalScope) {
    let mut eval_task = use_signal(|| Option::<Task>::None);
    let mut eval_seq = use_signal(|| 0u64);
    let mut last_scope = use_signal(|| (scope.active_game, scope.active_league.clone()));
    let mut cached_shocks = use_signal(|| Option::<ShocksBoard>::None);
    let handle = scope.handle;
    let notif_sender = scope.notif_sender;

    use_effect(use_reactive(
        &(
            scope.api_client,
            scope.active_game,
            scope.active_league,
            scope.needs_fetch,
            scope.alerts_enabled,
            scope.trigger_rev,
        ),
        move |(client_opt, g, lg_opt, fetch_ok, enabled, _rev)| {
            if let Some(prev) = eval_task.write().take() {
                prev.cancel();
            }
            let seq = eval_seq.peek().wrapping_add(1);
            eval_seq.set(seq);

            let next_scope = (g, lg_opt.clone());
            if *last_scope.peek() != next_scope || client_opt.is_none() || lg_opt.is_none() {
                last_scope.set(next_scope);
                cached_shocks.set(None);
                let mut evals_sig = handle.evals;
                evals_sig.write().clear();
                let mut quotes_sig = handle.market_quotes;
                quotes_sig.write().clear();
                let mut rates_sig = handle.unit_div_rates;
                rates_sig.write().clear();
            }

            let (Some(client), Some(lg)) = (client_opt, lg_opt) else {
                return;
            };
            if !fetch_ok {
                return;
            }
            let h = handle.clone();
            let notif = notif_sender.clone();
            let task = spawn(async move {
                let (ex_res, sh_res) = tokio::join!(client.exchange(g, &lg), client.shocks(g, &lg));
                if *eval_seq.peek() != seq {
                    return;
                }
                let exchange_opt = match ex_res {
                    Ok(resp) => Some(resp.board),
                    Err(err) => {
                        tracing::warn!(%g, league = %lg, error = %err, "orders exchange eval fetch failed");
                        None
                    }
                };
                let shocks_opt = match sh_res {
                    Ok(sb) => {
                        cached_shocks.set(Some(sb.clone()));
                        Some(sb)
                    }
                    Err(err) => {
                        tracing::debug!(%g, league = %lg, error = %err, "orders shocks eval fetch failed");
                        cached_shocks.peek().clone()
                    }
                };

                // Preserve prior live band evaluations during transient Exchange fetch failures
                // so active slots are never wiped to `NoQuote`.
                let Some(exchange_board) = exchange_opt else {
                    return;
                };

                let orders_snapshot = h.store.peek().orders.clone();
                let (evaluated, out) =
                    evaluate_with_mute_guard(&orders_snapshot, enabled, |orders| {
                        evaluate_orders(
                            orders,
                            g,
                            Realm::Pc,
                            &lg,
                            Some(&exchange_board),
                            shocks_opt.as_ref(),
                        )
                    });
                let changed_orders = if enabled && out.state_changed {
                    let mut store_sig = h.store;
                    merge_eval_state(&mut store_sig.write(), &evaluated)
                } else {
                    Vec::new()
                };
                apply_orders_eval_output(&h, out, changed_orders, enabled, &notif);
            });
            eval_task.set(Some(task));
        },
    ));
}

/// Mounts the shared [`OrdersHandle`] provider and reactive SSE `Exchange` + `Shocks`
/// active Faustus order controller in `App`.
pub fn use_orders_controller(args: OrdersControllerArgs) -> OrdersHandle {
    let db_ctx = use_context::<DesktopDbContext>();
    let cfg = args.cfg;
    let active_game = cfg().last_game;
    let init_db_ctx = db_ctx.clone();
    let init_lg = args.active_league.clone();
    let init_notif = args.notif_sender.clone();
    let (initial_store, initial_load_err) = use_hook(move || {
        load_initial_orders(&init_db_ctx, active_game, init_lg.as_deref(), &init_notif)
    });
    let store = use_signal(move || initial_store);
    let load_error = use_signal(move || initial_load_err.clone());
    let auto_persist_blocked = use_signal(|| load_error.peek().is_some());
    let evals = use_signal(HashMap::<u64, OrderEvaluation>::new);
    let market_quotes = use_signal(HashMap::<i64, LiveOrderMarket>::new);
    let unit_div_rates = use_signal(HashMap::<String, f64>::new);
    let eval_trigger_rev = use_signal(|| 0u64);
    let mut active_scope = use_signal(|| (active_game, args.active_league.clone()));

    let handle = OrdersHandle {
        store,
        evals,
        market_quotes,
        unit_div_rates,
        eval_trigger_rev,
        load_error,
        auto_persist_blocked,
        active_scope,
        db_ctx,
        notif_sender: args.notif_sender.clone(),
        on_open_orders: args.on_open_orders,
    };
    use_context_provider({
        let provided = handle.clone();
        move || provided.clone()
    });

    let next_scope = (active_game, args.active_league.clone());
    if *active_scope.peek() != next_scope {
        active_scope.set(next_scope);
        if load_error.peek().is_none()
            && let Err(msg) = handle.reload_active_scope()
        {
            let mut err_sig = load_error;
            let mut blocked_sig = auto_persist_blocked;
            err_sig.set(Some(msg));
            blocked_sig.set(true);
        }
    }

    let viewing_invest = (args.active_tool)() == ToolId::Invest;
    let alerts_enabled_memo = use_memo(move || {
        let n = cfg().notifications;
        n.enabled && n.category_prefs(NotificationCategory::Orders).enabled
    });

    let has_active = args.active_league.as_deref().is_some_and(|lg| {
        !store
            .read()
            .orders_for(active_game, Realm::Pc, lg)
            .is_empty()
    });

    let trigger_rev = (args.exchange_rev)()
        .wrapping_add((args.shocks_rev)())
        .wrapping_add(eval_trigger_rev());
    use_orders_eval_watcher(OrdersEvalScope {
        handle: handle.clone(),
        notif_sender: args.notif_sender,
        api_client: args.api_client,
        active_game,
        active_league: args.active_league,
        needs_fetch: has_active || viewing_invest,
        alerts_enabled: alerts_enabled_memo(),
        trigger_rev,
    });

    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sqlite_round_trips_orders_and_history() {
        let db = crate::db::DesktopDb::connect_in_memory().await.unwrap();
        db.migrate().await.unwrap();

        let mut store = OrdersStore::default();
        store
            .add_order(
                NewOrderInput {
                    slot: 1,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Mirage".to_owned(),
                    origin: OrderOrigin::Faustus,
                    side: OrderSide::Buy,
                    item: "Chaos Orb".to_owned(),
                    item_path: None,
                    icon: None,
                    market_id: 7,
                    unit: "div".to_owned(),
                    want_qty: 100,
                    have_qty: 1,
                    paired_sell_market_id: Some(7),
                    paired_sell_unit: Some("div".to_owned()),
                    paired_sell_rate: Some(0.011),
                    alert_enabled: true,
                },
                1_700_000_000,
            )
            .unwrap();

        db.upsert_order(&store.orders[0]).await.unwrap();
        let loaded = db
            .load_orders_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(loaded.orders.len(), 1);
        assert_eq!(loaded.orders[0].slot, 1);
        assert_eq!(loaded.orders[0].item, "Chaos Orb");
    }

    #[test]
    fn merge_eval_state_skips_modified_revisions() {
        let mut store = OrdersStore::default();
        let id = store
            .add_order(
                NewOrderInput {
                    slot: 1,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Mirage".to_owned(),
                    origin: OrderOrigin::Spreads,
                    side: OrderSide::Buy,
                    item: "Veiled Chaos Orb".to_owned(),
                    item_path: None,
                    icon: None,
                    market_id: 10,
                    unit: "c".to_owned(),
                    want_qty: 10,
                    have_qty: 500,
                    paired_sell_market_id: None,
                    paired_sell_unit: None,
                    paired_sell_rate: None,
                    alert_enabled: true,
                },
                1_700_000_000,
            )
            .unwrap()
            .id;

        let mut evaluated = store.orders.clone();
        evaluated[0].last_status_alert_key = Some("k1".to_owned());

        // Simulate concurrent user edit bumping revision.
        store
            .update_order(
                id,
                OrderUpdate {
                    slot: 2,
                    side: OrderSide::Buy,
                    want_qty: 10,
                    have_qty: 520,
                    alert_enabled: true,
                },
                1_700_000_500,
            )
            .unwrap();

        assert_eq!(merge_eval_state(&mut store, &evaluated), Vec::new());
        assert!(store.orders[0].last_status_alert_key.is_none());
    }

    #[test]
    fn competitive_ratio_lands_in_band_on_buy_and_sell_repost_edges() {
        use avarum_core::orders::{
            LiveOrderMarket, OrderBandState, evaluate_order, rate_and_quantity_from_ratio,
        };

        // Buy edge at 10.04c: naive +/-0.5% rounding would pick 10:100 (10.0c < 10.04c -> Undercut).
        let (bw, bh) = competitive_ratio_for_rate(OrderSide::Buy, 10.04, Some(10));
        let (b_rate, b_qty) = rate_and_quantity_from_ratio(OrderSide::Buy, bw, bh).unwrap();
        assert!(
            b_rate >= 10.04,
            "reposted buy rate {b_rate} must be >= 10.04"
        );
        let buy_order = ActiveOrder {
            id: 1,
            revision: 2,
            slot: 1,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: OrderOrigin::Faustus,
            side: OrderSide::Buy,
            item: "Essence".to_owned(),
            item_path: None,
            icon: None,
            market_id: 1,
            unit: "c".to_owned(),
            want_qty: bw,
            have_qty: bh,
            posted_rate: b_rate,
            quantity: b_qty,
            paired_sell_market_id: None,
            paired_sell_unit: None,
            paired_sell_rate: None,
            posted_at: 2_000,
            alert_enabled: true,
            last_status_alert_key: None,
            last_alerted_status: None,
        };
        let buy_eval = evaluate_order(
            &buy_order,
            Some(&LiveOrderMarket {
                best: Some(11.0),
                worst: Some(10.04),
                traded: Some(10.5),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(buy_eval.state, OrderBandState::InBand);

        // Sell edge at 10.47c: naive +/-0.5% rounding would pick 21:2 (10.50c > 10.47c -> Undercut).
        let (sw, sh) = competitive_ratio_for_rate(OrderSide::Sell, 10.47, Some(10));
        let (s_rate, s_qty) = rate_and_quantity_from_ratio(OrderSide::Sell, sw, sh).unwrap();
        assert!(
            s_rate <= 10.47,
            "reposted sell rate {s_rate} must be <= 10.47"
        );
        let sell_order = ActiveOrder {
            side: OrderSide::Sell,
            want_qty: sw,
            have_qty: sh,
            posted_rate: s_rate,
            quantity: s_qty,
            ..buy_order
        };
        let sell_eval = evaluate_order(
            &sell_order,
            Some(&LiveOrderMarket {
                best: Some(10.47),
                worst: Some(9.5),
                traded: Some(10.0),
                updated_at: Some(2_000),
                shock: None,
            }),
        );
        assert_eq!(sell_eval.state, OrderBandState::InBand);
    }

    #[test]
    fn from_best_craft_separates_input_output_items_and_handles_single_cx_leg() {
        use avarum_core::Venue;
        use avarum_core::best_crafts::{CraftKind, CraftMarket, CraftRow, CraftVenue};
        use avarum_core::pricing::PricingCurrency;
        use avarum_core::quotes::GoldCost;

        let base_row = CraftRow {
            id: "oil-3-to-1".to_owned(),
            label: "3× Silver Oil → Golden Oil".to_owned(),
            providers: vec!["oils".to_owned()],
            venues: vec![Venue::Exchange],
            venue: Venue::Exchange,
            execution_venue: CraftVenue::InstantCx,
            kind: CraftKind::Deterministic,
            depth: 1,
            from: avarum_core::ItemKey::Metadata {
                path: std::sync::Arc::from("Metadata/Items/Oils/SilverOil"),
            },
            from_name: "Silver Oil".to_owned(),
            ratio: 3,
            to: Some(avarum_core::ItemKey::Metadata {
                path: std::sync::Arc::from("Metadata/Items/Oils/GoldenOil"),
            }),
            to_name: Some("Golden Oil".to_owned()),
            out_qty: 1,
            input_cost: Some(90.0),
            cost: 90.0,
            value: 110.0,
            profit: 20.0,
            margin: 0.22,
            pass_runs: Some(10),
            pass_profit: Some(200.0),
            pay_chance: 1.0,
            lottery: false,
            gold: GoldCost::default(),
            velocity: None,
            est_profit_per_hour: None,
            thin: false,
            aux: Vec::new(),
            steps: Vec::new(),
            buy_market: Some(CraftMarket {
                venue: Venue::Exchange,
                currency: Some(PricingCurrency::Chaos),
                market_id: Some(101),
                settlement: None,
                native_price: Some(30.0),
            }),
            sell_market: Some(CraftMarket {
                venue: Venue::Exchange,
                currency: Some(PricingCurrency::Divine),
                market_id: Some(202),
                settlement: None,
                native_price: Some(1.1),
            }),
            requirements: Vec::new(),
            unique_range: None,
        };

        let draft = OrderDraft::from_best_craft(Game::Poe1, "Mirage", &base_row, "c").unwrap();
        assert_eq!(draft.leg_item(OrderSide::Buy), "Silver Oil");
        assert_eq!(draft.leg_item(OrderSide::Sell), "Golden Oil");
        // Cross-item Buy order must suppress paired_sell_* so Flip to Sell never mislabels Silver as Golden.
        let buy_in = draft.to_new_order(1, OrderSide::Buy, 30, 900, true);
        assert_eq!(buy_in.item, "Silver Oil");
        assert_eq!(buy_in.market_id, 101);
        assert!(buy_in.paired_sell_market_id.is_none());

        let sell_in = draft.to_new_order(2, OrderSide::Sell, 11, 10, true);
        assert_eq!(sell_in.item, "Golden Oil");
        assert_eq!(sell_in.market_id, 202);
        assert_eq!(sell_in.unit, "div");

        // Buy-only CX craft keeps both sides on Silver Oil's market & unit.
        let mut buy_only = base_row.clone();
        buy_only.sell_market = None;
        let bo_draft = OrderDraft::from_best_craft(Game::Poe1, "Mirage", &buy_only, "c").unwrap();
        assert_eq!(bo_draft.leg_item(OrderSide::Sell), "Silver Oil");
        assert_eq!(bo_draft.sell_market_id, 101);
        assert_eq!(bo_draft.sell_unit, "c");

        // No CX markets returns None.
        let mut no_cx = base_row;
        no_cx.buy_market = None;
        no_cx.sell_market = None;
        assert!(OrderDraft::from_best_craft(Game::Poe1, "Mirage", &no_cx, "c").is_none());
    }

    #[test]
    fn position_draft_from_order_preserves_paired_exit_and_divine_rate() {
        let mut rates = HashMap::new();
        rates.insert("c".to_owned(), 0.01);
        let order = ActiveOrder {
            id: 5,
            revision: 1,
            slot: 3,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: OrderOrigin::Faustus,
            side: OrderSide::Buy,
            item: "Scarab".to_owned(),
            item_path: None,
            icon: None,
            market_id: 10,
            unit: "c".to_owned(),
            want_qty: 20,
            have_qty: 200,
            posted_rate: 10.0,
            quantity: 20.0,
            paired_sell_market_id: Some(11),
            paired_sell_unit: Some("div".to_owned()),
            paired_sell_rate: Some(0.12),
            posted_at: 1_000,
            alert_enabled: true,
            last_status_alert_key: None,
            last_alerted_status: None,
        };
        let draft = position_draft_from_order(&order, None, &rates);
        assert_eq!(draft.buy_market_id, 10);
        assert_eq!(draft.sell_market_id, 11);
        assert_eq!(draft.entry_unit, "c");
        assert_eq!(draft.exit_unit, "div");
        assert_eq!(draft.entry_div_each, Some(0.01));
        assert_eq!(draft.target_exit_price, Some(0.12));
        assert!((draft.quantity - 20.0).abs() < 1e-9);
    }

    #[test]
    fn exact_sell_ratio_for_rate_fits_exact_stack_and_falls_back_on_coarse_divines() {
        // Whole-number rate: 7 items at 245 ex -> 1715 : 7.
        let whole = exact_sell_ratio_for_rate(245.0, 7, Some(202.0)).unwrap();
        assert!(whole.executable);
        assert_eq!(
            whole.scaled,
            Some(faustus_ratio::RatioPair {
                want: 1715,
                have: 7
            })
        );

        // Fractional rate: 37 items at 1.39 c -> 51 : 37 (1.378 c).
        let frac = exact_sell_ratio_for_rate(1.39, 37, Some(1.35)).unwrap();
        assert!(frac.executable);
        assert_eq!(
            frac.scaled,
            Some(faustus_ratio::RatioPair { want: 51, have: 37 })
        );

        // Divine rate 0.05 (1 : 20): 53 items -> 2 : 40 (13 left), 15 items -> unexecutable.
        let div_53 = exact_sell_ratio_for_rate(0.05, 53, None).unwrap();
        assert!(div_53.executable);
        assert_eq!(
            div_53.scaled,
            Some(faustus_ratio::RatioPair { want: 2, have: 40 })
        );
        let div_15 = exact_sell_ratio_for_rate(0.05, 15, None).unwrap();
        assert!(!div_15.executable);
        assert_eq!(div_15.scaled, None);

        // Profitable fractional-rate stack (buy 0.05 div, sell 0.07 div, 15 items):
        // widens from tight [0.0686, 0.07035] to midpoint/above-buy so 1 : 15 (0.0667 div) executes!
        let widened = exact_sell_ratio_for_rate(0.07, 15, Some(0.05)).unwrap();
        assert!(widened.executable);
        assert_eq!(
            widened.scaled,
            Some(faustus_ratio::RatioPair { want: 1, have: 15 })
        );
    }

    #[test]
    fn effective_sell_rate_prefers_solved_pair_and_falls_back_cleanly() {
        assert_eq!(effective_sell_rate(Some((1_744, 40)), 43.0), Some(43.6));
        assert_eq!(effective_sell_rate(Some((0, 40)), 43.0), Some(43.0));
        assert_eq!(effective_sell_rate(Some((100, 0)), 43.0), Some(43.0));
        assert_eq!(effective_sell_rate(None, 43.0), Some(43.0));
        assert_eq!(effective_sell_rate(None, 0.0), None);
        assert_eq!(effective_sell_rate(None, f64::NAN), None);
    }
}

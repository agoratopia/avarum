//! Pure evaluation engine for pinned active Faustus orders against live
//! Exchange `best`/`worst`/`traded` bands and 4-hour `Shocks`.

use std::collections::HashMap;
use std::time::Duration;

use avarum_core::exchange::{BoardRow, ExchangeBoard};
use avarum_core::orders::{
    ActiveOrder, LiveOrderMarket, OrderBandState, OrderEvaluation, OrderShockSignal, OrderSide,
    evaluate_order,
};
use avarum_core::shocks::ShocksBoard;
use avarum_core::{Game, Realm};

use crate::config::NotificationCategory;
use crate::format::{format_amount, format_signed_percent};
use crate::notifications::{
    MetricTone, NotificationAction, NotificationMetric, NotificationNavTarget, NotificationRequest,
    NotificationSeverity,
};
use crate::positions::evaluator::unit_div_rates_from_exchange;
use crate::routes::ToolId;

/// Bus deduplication window per active order alert event key.
const ORDER_BUS_DEDUPE: Duration = Duration::from_hours(24);

/// Output produced by evaluating active Faustus orders against live Exchange & Shocks boards.
#[derive(Debug, Default)]
pub struct OrdersEvalOutput {
    /// Newly triggered `Orders` notifications ready to emit into `NotificationBus`.
    pub alerts: Vec<NotificationRequest>,
    /// Live band/shock evaluations keyed by `ActiveOrder.id`.
    pub evals: HashMap<u64, OrderEvaluation>,
    /// Live Exchange quotes keyed by `cx_markets.id` for active orders and paired sell markets.
    pub market_quotes: HashMap<i64, LiveOrderMarket>,
    /// Worth of 1 unit of each currency slug (lowercase, e.g. `"c"`, `"ex"`, `"div"`) in Divines.
    pub unit_div_rates: HashMap<String, f64>,
    /// `true` when at least one order's persisted alert-tracking latches changed.
    pub state_changed: bool,
}

fn order_nav_target(order: &ActiveOrder) -> NotificationNavTarget {
    NotificationNavTarget {
        game: Some(order.game),
        league: Some(order.league.clone()),
        tool: ToolId::Invest,
        focus_market_id: None,
        focus_position_id: None,
        focus_order_id: Some(order.id),
    }
}

fn latch_snapshot(order: &ActiveOrder) -> (Option<String>, Option<OrderBandState>) {
    (
        order.last_status_alert_key.clone(),
        order.last_alerted_status,
    )
}

fn build_order_alert(
    order: &ActiveOrder,
    row: Option<&BoardRow>,
    eval: &OrderEvaluation,
    event_key: &str,
) -> Option<NotificationRequest> {
    let slot_tag = format!("Slot #{}", order.slot);
    let posted_str = format!("{} {}", format_amount(order.posted_rate), order.unit);

    let (severity, tag, summary, metric) = match eval.state {
        OrderBandState::Shocked => {
            let shock = eval.shock?;
            let dir = shock.label();
            let pct = format_signed_percent(shock.price_change());
            let tone = match shock {
                OrderShockSignal::Squeeze { .. } => MetricTone::Warn,
                OrderShockSignal::Dump { .. } => MetricTone::Loss,
            };
            let summary = format!(
                "{dir} {pct} · {:.1}× vol · {} {posted_str}",
                shock.vol_ratio(),
                order.side.label(),
            );
            (
                NotificationSeverity::Warning,
                format!("{slot_tag} · Shocked"),
                summary,
                NotificationMetric::new(pct, tone),
            )
        }
        OrderBandState::Undercut => {
            let drift = eval.drift_pct.unwrap_or(0.0);
            let edge_label = match order.side {
                OrderSide::Buy => "Bid",
                OrderSide::Sell => "Ask",
            };
            let live_str = eval.suggested_rate.map_or_else(
                || "—".to_owned(),
                |r| format!("{} {}", format_amount(r), order.unit),
            );
            (
                NotificationSeverity::Warning,
                format!("{slot_tag} · Undercut"),
                format!(
                    "{} {posted_str} · Live {edge_label} {live_str}",
                    order.side.label()
                ),
                NotificationMetric::new(format_signed_percent(drift), MetricTone::Warn),
            )
        }
        OrderBandState::LikelyFilled => {
            let edge_str = match order.side {
                OrderSide::Buy => eval.live_best,
                OrderSide::Sell => eval.live_worst,
            }
            .or(eval.live_traded)
            .map_or_else(
                || "—".to_owned(),
                |r| format!("{} {}", format_amount(r), order.unit),
            );
            (
                NotificationSeverity::Opportunity,
                format!("{slot_tag} · Likely Filled"),
                format!(
                    "{} {posted_str} crossed · Live {edge_str}",
                    order.side.label()
                ),
                NotificationMetric::new("Check Faustus", MetricTone::Profit),
            )
        }
        OrderBandState::InBand | OrderBandState::NoQuote => return None,
    };

    let mut req = NotificationRequest::interactive(
        NotificationCategory::Orders,
        severity,
        order.item.clone(),
    )
    .with_tag(tag)
    .with_summary(summary)
    .with_metric(metric)
    .with_action(NotificationAction::navigate(
        "open-faustus-order",
        "Open Orders",
        order_nav_target(order),
    ))
    .with_dedupe(
        format!("order:{}:{}:{event_key}", order.id, order.revision),
        ORDER_BUS_DEDUPE,
    );

    if let Some(icon) = row
        .and_then(|r| r.market.item_icon.as_deref())
        .or(order.icon.as_deref())
    {
        req = req.with_icon(icon);
    }
    Some(req)
}

/// Evaluates all pinned active Faustus orders in `(game, realm, league)` against
/// live Exchange quotes and 4-hour Shocks, updating rising-edge alert latches in place.
pub fn evaluate_orders(
    orders: &mut [ActiveOrder],
    game: Game,
    realm: Realm,
    league: &str,
    exchange: Option<&ExchangeBoard>,
    shocks: Option<&ShocksBoard>,
) -> OrdersEvalOutput {
    let mut out = OrdersEvalOutput::default();
    let rows_by_id: HashMap<i64, &BoardRow> = exchange.map_or_else(HashMap::new, |b| {
        b.all_rows().map(|r| (r.market.id, r)).collect()
    });
    if let Some(b) = exchange {
        out.unit_div_rates = unit_div_rates_from_exchange(b);
    }

    let mut shocks_by_market: HashMap<i64, OrderShockSignal> = HashMap::new();
    if let Some(sb) = shocks {
        for r in &sb.rows {
            shocks_by_market.insert(
                r.market.id,
                OrderShockSignal::Squeeze {
                    price_change: r.price_change,
                    vol_ratio: r.vol_ratio,
                },
            );
        }
        for d in &sb.dumps {
            shocks_by_market
                .entry(d.market.id)
                .or_insert(OrderShockSignal::Dump {
                    price_change: d.price_change,
                    vol_ratio: d.vol_ratio,
                });
        }
    }

    for (&market_id, row) in &rows_by_id {
        out.market_quotes.insert(
            market_id,
            LiveOrderMarket {
                best: row.best,
                worst: row.worst,
                traded: row.traded,
                updated_at: Some(row.hour),
                shock: shocks_by_market.get(&market_id).copied(),
            },
        );
    }

    for order in orders.iter_mut() {
        if order.game != game || order.realm != realm || order.league != league {
            continue;
        }
        let row = rows_by_id.get(&order.market_id).copied();
        let shock = shocks_by_market.get(&order.market_id).copied();
        let live_market = if row.is_some() || shock.is_some() {
            Some(LiveOrderMarket {
                best: row.and_then(|r| r.best),
                worst: row.and_then(|r| r.worst),
                traded: row.and_then(|r| r.traded),
                updated_at: row.map(|r| r.hour),
                shock,
            })
        } else {
            None
        };

        let eval = evaluate_order(order, live_market.as_ref());
        let before = latch_snapshot(order);

        let hour_stamp = eval
            .updated_at
            .or_else(|| exchange.and_then(|b| b.newest_hour))
            .or_else(|| shocks.and_then(|s| s.newest_hour))
            .unwrap_or(0);
        let event_key = format!("cx:{}:{hour_stamp}:{:?}", order.market_id, eval.state);
        if order.record_status_eval(&eval, Some(&event_key))
            && let Some(alert) = build_order_alert(order, row, &eval, &event_key)
        {
            out.alerts.push(alert);
        }

        if latch_snapshot(order) != before {
            out.state_changed = true;
        }
        out.evals.insert(order.id, eval);
    }

    out
}

#[cfg(test)]
mod tests {
    use avarum_core::exchange::{BoardGroup, ResolvedMarket, RowOutliers};
    use avarum_core::orders::OrderOrigin;
    use avarum_core::pricing::{CHAOS_PATH, Orientation, OrientedStock, PricingCurrency, Side};
    use avarum_core::shocks::ShockRow;

    use super::*;

    fn sample_market(id: i64) -> ResolvedMarket {
        ResolvedMarket {
            id,
            ggg_id: "c|essence".to_owned(),
            orientation: Orientation {
                pricing: CHAOS_PATH.to_owned(),
                item: "Metadata/Items/Essence".to_owned(),
                currency: Some(PricingCurrency::Chaos),
                side: Side::Base,
            },
            item: "Deafening Essence of Loathing".to_owned(),
            pricing: "Chaos Orb".to_owned(),
            item_icon: Some("essence.png".to_owned()),
            pricing_icon: None,
        }
    }

    fn sample_exchange(best: f64, worst: f64, traded: f64, hour: i64) -> ExchangeBoard {
        ExchangeBoard {
            newest_hour: Some(hour),
            groups: vec![BoardGroup {
                currency: Some(PricingCurrency::Chaos),
                rows: vec![BoardRow {
                    market: sample_market(42),
                    hour,
                    best: Some(best),
                    worst: Some(worst),
                    outliers: RowOutliers::default(),
                    usual: None,
                    stock: OrientedStock::default(),
                    volume: 50_000,
                    item_volume: 4_000,
                    traded: Some(traded),
                }],
            }],
        }
    }

    fn sample_order(side: OrderSide, want_qty: u64, have_qty: u64) -> ActiveOrder {
        let (posted_rate, quantity) =
            avarum_core::orders::rate_and_quantity_from_ratio(side, want_qty, have_qty).unwrap();
        ActiveOrder {
            id: 1,
            revision: 1,
            slot: 2,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: OrderOrigin::Faustus,
            side,
            item: "Deafening Essence of Loathing".to_owned(),
            item_path: Some("Metadata/Items/Essence".to_owned()),
            icon: Some("essence.png".to_owned()),
            market_id: 42,
            unit: "c".to_owned(),
            want_qty,
            have_qty,
            posted_rate,
            quantity,
            paired_sell_market_id: Some(42),
            paired_sell_unit: Some("c".to_owned()),
            paired_sell_rate: Some(12.0),
            posted_at: 1_700_000_000,
            alert_enabled: true,
            last_status_alert_key: None,
            last_alerted_status: None,
        }
    }

    #[test]
    fn evaluates_undercut_and_fires_orders_alert_once() {
        // Buy at 10.0c (want 10, have 100); live worst rose to 10.5c -> -4.76% undercut.
        let board = sample_exchange(12.0, 10.5, 11.2, 1_700_003_600);
        let mut orders = vec![sample_order(OrderSide::Buy, 10, 100)];

        let out = evaluate_orders(
            &mut orders,
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            Some(&board),
            None,
        );
        assert!(out.state_changed);
        assert_eq!(out.alerts.len(), 1);
        assert_eq!(out.alerts[0].category, NotificationCategory::Orders);
        assert_eq!(out.alerts[0].tag.as_deref(), Some("Slot #2 · Undercut"));
        assert_eq!(out.evals[&1].state, OrderBandState::Undercut);

        // Same hour repeat fires no duplicate.
        let out2 = evaluate_orders(
            &mut orders,
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            Some(&board),
            None,
        );
        assert!(!out2.state_changed);
        assert_eq!(out2.alerts, Vec::new());
    }

    #[test]
    fn evaluates_shock_signal_and_likely_filled() {
        let board = sample_exchange(9.5, 9.0, 9.2, 1_700_003_600);
        let shocks = ShocksBoard {
            enough: true,
            opens: None,
            newest_hour: Some(1_700_003_600),
            rows: vec![ShockRow {
                market: sample_market(42),
                hour: 1_700_003_600,
                recent_divines: 12.0,
                recent_vol: 3_000.0,
                baseline_vol: 1_000.0,
                vol_ratio: 3.0,
                recent_stock: 200.0,
                baseline_stock: 400.0,
                stock_ratio: 0.5,
                recent_price: 12.0,
                baseline_price: 10.0,
                price_change: 0.20,
                score: 7.2,
            }],
            dumps: Vec::new(),
        };
        let mut orders = vec![sample_order(OrderSide::Buy, 10, 100)];

        // Shock takes precedence over band state.
        let out = evaluate_orders(
            &mut orders,
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            Some(&board),
            Some(&shocks),
        );
        assert_eq!(out.evals[&1].state, OrderBandState::Shocked);
        assert_eq!(out.evals[&1].band_state, OrderBandState::LikelyFilled);
        assert_eq!(out.alerts.len(), 1);
        assert_eq!(out.alerts[0].tag.as_deref(), Some("Slot #2 · Shocked"));
    }
}

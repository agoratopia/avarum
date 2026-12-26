//! Pure evaluation engine for Held Positions against live Exchange quotes
//! (`worst` sell-at-once with `traded` fallback) and UTC sell windows.

use std::collections::HashMap;
use std::time::Duration;

use avarum_core::exchange::{BoardRow, ExchangeBoard};
use avarum_core::positions::{
    HeldPosition, LiveExitQuote, PositionMarkToMarket, SellWindow, evaluate_position_mtm,
};
use avarum_core::pricing::{DIVINE_PATH, PricingCurrency};
use avarum_core::{Game, Realm};
use chrono::{DateTime, Datelike, Timelike, Utc};

use crate::config::NotificationCategory;
use crate::format::{format_amount, format_local_hour, format_signed_percent, weekday_short};
use crate::notifications::{
    MetricTone, NotificationAction, NotificationMetric, NotificationNavTarget, NotificationRequest,
    NotificationSeverity,
};
use crate::routes::ToolId;

/// Bus deduplication window per position alert event key.
const POSITION_BUS_DEDUPE: Duration = Duration::from_hours(24);

/// Output produced by evaluating open positions against the latest Exchange board and UTC clock.
#[derive(Debug, Default)]
pub struct PositionsEvalOutput {
    /// Newly triggered `Orders` notifications ready to emit into `NotificationBus`.
    pub alerts: Vec<NotificationRequest>,
    /// Live mark-to-market snapshots keyed by `HeldPosition.id`.
    pub mtms: HashMap<u64, PositionMarkToMarket>,
    /// Worth of 1 unit of each currency slug (lowercase, e.g. `"c"`, `"ex"`, `"div"`) in Divines.
    pub unit_div_rates: HashMap<String, f64>,
    /// `true` when at least one position's persisted alert-tracking latches changed.
    pub state_changed: bool,
}

fn row_reference_rate(row: &BoardRow) -> Option<f64> {
    row.traded
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| match (row.best, row.worst) {
            (Some(b), Some(w)) if b.is_finite() && w.is_finite() && b > 0.0 && w > 0.0 => {
                Some(f64::midpoint(b, w))
            }
            (Some(b), _) if b.is_finite() && b > 0.0 => Some(b),
            (_, Some(w)) if w.is_finite() && w > 0.0 => Some(w),
            _ => None,
        })
}

fn currency_unit_for_path(path: &str) -> Option<&'static str> {
    for c in [
        PricingCurrency::Divine,
        PricingCurrency::Chaos,
        PricingCurrency::Exalted,
    ] {
        if c.path() == path {
            return Some(c.unit());
        }
    }
    None
}

/// Derives per-currency Divine conversion factors (`1 unit = x div`) from an [`ExchangeBoard`],
/// propagating transitively across currency-to-currency pairs (such as PoE 2 `Exalted|Chaos`
/// + `Exalted|Divine`) when a direct `*|Divine` row is absent.
#[must_use]
pub fn unit_div_rates_from_exchange(board: &ExchangeBoard) -> HashMap<String, f64> {
    let mut rates = HashMap::new();
    rates.insert("div".to_owned(), 1.0);

    // Pass 1: direct pairs priced against Divine Orb (orientation.item == DIVINE_PATH).
    for row in board.all_rows() {
        if row.market.orientation.item != DIVINE_PATH {
            continue;
        }
        let Some(currency) = row
            .market
            .orientation
            .currency
            .filter(|&c| c != PricingCurrency::Unknown)
        else {
            continue;
        };
        if let Some(rate) = row_reference_rate(row) {
            rates.insert(currency.unit().to_ascii_lowercase(), 1.0 / rate);
        }
    }

    // Pass 2: propagate across currency-to-currency pairs for any still-missing unit.
    // `rate` is pricing units per 1 item unit, so `item_div = rate * pricing_div`.
    for _ in 0..2 {
        let mut progressed = false;
        for row in board.all_rows() {
            let Some(item_unit) = currency_unit_for_path(&row.market.orientation.item) else {
                continue;
            };
            let Some(pricing_currency) = row
                .market
                .orientation
                .currency
                .filter(|&c| c != PricingCurrency::Unknown)
            else {
                continue;
            };
            let Some(rate) = row_reference_rate(row) else {
                continue;
            };
            let item_key = item_unit.to_ascii_lowercase();
            let pricing_key = pricing_currency.unit().to_ascii_lowercase();
            if !rates.contains_key(&item_key)
                && let Some(&pricing_div) = rates.get(&pricing_key)
            {
                let item_div = rate * pricing_div;
                if item_div.is_finite() && item_div > 0.0 {
                    rates.insert(item_key, item_div);
                    progressed = true;
                }
            } else if !rates.contains_key(&pricing_key)
                && let Some(&item_div) = rates.get(&item_key)
            {
                let pricing_div = item_div / rate;
                if pricing_div.is_finite() && pricing_div > 0.0 {
                    rates.insert(pricing_key, pricing_div);
                    progressed = true;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    rates
}

/// Resolves a [`LiveExitQuote`] for `pos` from Exchange board rows and currency Divine factors.
#[must_use]
pub fn quote_for_position(
    pos: &HeldPosition,
    rows_by_id: &HashMap<i64, &BoardRow>,
    unit_rates: &HashMap<String, f64>,
) -> Option<LiveExitQuote> {
    let row = rows_by_id.get(&pos.sell_market_id).copied()?;
    let exit_key = pos.exit_unit.to_ascii_lowercase();
    let entry_key = pos.entry_unit.to_ascii_lowercase();
    Some(LiveExitQuote {
        sell_at_once: row.worst,
        traded: row.traded,
        exit_div_each: unit_rates.get(&exit_key).copied(),
        entry_div_each: unit_rates.get(&entry_key).copied(),
        updated_at: Some(row.hour),
    })
}

/// Formats a concise display label for a [`SellWindow`].
#[must_use]
pub fn format_sell_window(window: SellWindow) -> String {
    match window {
        SellWindow::Daily { sell_hour } => format!("Daily {}", format_local_hour(sell_hour)),
        SellWindow::Weekly { sell_day } => format!("Weekly {}", weekday_short(sell_day)),
    }
}

fn position_nav_target(pos: &HeldPosition) -> NotificationNavTarget {
    NotificationNavTarget {
        game: Some(pos.game),
        league: Some(pos.league.clone()),
        tool: ToolId::Invest,
        focus_market_id: None,
        focus_position_id: Some(pos.id),
        focus_order_id: None,
    }
}

fn latch_snapshot(pos: &HeldPosition) -> (Option<String>, Option<String>, bool, bool) {
    (
        pos.last_target_alert_key.clone(),
        pos.last_window_alert_key.clone(),
        pos.target_was_met,
        pos.window_was_open,
    )
}

fn build_target_alert(
    pos: &HeldPosition,
    row: Option<&BoardRow>,
    mtm: &PositionMarkToMarket,
    live: f64,
    target: f64,
    target_key: &str,
) -> NotificationRequest {
    let metric_val = mtm.pnl_pct.map_or_else(
        || format!("{} {}", format_amount(live), pos.exit_unit),
        format_signed_percent,
    );
    let metric_tone = if mtm.pnl_pct.is_some_and(|p| p < 0.0) {
        MetricTone::Loss
    } else {
        MetricTone::Profit
    };
    let mut req = NotificationRequest::interactive(
        NotificationCategory::Orders,
        NotificationSeverity::Opportunity,
        pos.item.clone(),
    )
    .with_tag("Target Hit")
    .with_summary(format!(
        "Sell {} {} · Target {} {}",
        format_amount(live),
        pos.exit_unit,
        format_amount(target),
        pos.exit_unit
    ))
    .with_metric(NotificationMetric::new(metric_val, metric_tone))
    .with_action(NotificationAction::navigate(
        "open-position-target",
        "Open Positions",
        position_nav_target(pos),
    ))
    .with_dedupe(
        format!("position:target:{}:{}:{target_key}", pos.id, pos.revision),
        POSITION_BUS_DEDUPE,
    );
    if let Some(icon) = row
        .and_then(|r| r.market.item_icon.as_deref())
        .or(pos.icon.as_deref())
    {
        req = req.with_icon(icon);
    }
    req
}

fn build_window_alert(
    pos: &HeldPosition,
    row: Option<&BoardRow>,
    mtm: &PositionMarkToMarket,
    window: SellWindow,
    win_key: &str,
) -> NotificationRequest {
    let (metric_val, metric_tone) = match mtm.pnl_pct {
        Some(pct) => (
            format_signed_percent(pct),
            if pct >= 0.0 {
                MetricTone::Profit
            } else {
                MetricTone::Loss
            },
        ),
        None => ("Sell Now".to_owned(), MetricTone::Sell),
    };
    let mut req = NotificationRequest::interactive(
        NotificationCategory::Orders,
        NotificationSeverity::Opportunity,
        pos.item.clone(),
    )
    .with_tag("Sell Window")
    .with_summary(format!("{} open", format_sell_window(window)))
    .with_metric(NotificationMetric::new(metric_val, metric_tone))
    .with_action(NotificationAction::navigate(
        "open-position-window",
        "Open Positions",
        position_nav_target(pos),
    ))
    .with_dedupe(
        format!("position:window:{}:{}:{win_key}", pos.id, pos.revision),
        POSITION_BUS_DEDUPE,
    );
    if let Some(icon) = row
        .and_then(|r| r.market.item_icon.as_deref())
        .or(pos.icon.as_deref())
    {
        req = req.with_icon(icon);
    }
    req
}

/// Evaluates all open positions in `(game, realm, league)` against `board` (when available)
/// and `now_utc`, updating edge-trigger alert latches in place and building `Orders` alerts.
pub fn evaluate_positions(
    positions: &mut [HeldPosition],
    game: Game,
    realm: Realm,
    league: &str,
    board: Option<&ExchangeBoard>,
    now_utc: DateTime<Utc>,
) -> PositionsEvalOutput {
    let mut out = PositionsEvalOutput::default();
    let rows_by_id: HashMap<i64, &BoardRow> = board.map_or_else(HashMap::new, |b| {
        b.all_rows().map(|r| (r.market.id, r)).collect()
    });
    if let Some(b) = board {
        out.unit_div_rates = unit_div_rates_from_exchange(b);
    }

    let utc_hour = u8::try_from(now_utc.hour()).unwrap_or(0);
    let utc_weekday = u8::try_from(now_utc.weekday().num_days_from_monday()).unwrap_or(0);

    for pos in positions.iter_mut() {
        if !pos.is_open() || pos.game != game || pos.realm != realm || pos.league != league {
            continue;
        }

        let row = rows_by_id.get(&pos.sell_market_id).copied();
        let quote = board.and_then(|_| quote_for_position(pos, &rows_by_id, &out.unit_div_rates));
        let mtm = evaluate_position_mtm(pos, quote.as_ref(), utc_hour, utc_weekday);
        let before = latch_snapshot(pos);

        if let (Some(live), Some(target)) = (mtm.live_price, pos.target_exit_price) {
            let hour_stamp = mtm.updated_at.unwrap_or(now_utc.timestamp() / 3_600);
            let target_key = format!("cx:{}:{hour_stamp}", pos.sell_market_id);
            if pos.record_target_eval(mtm.target_hit, Some(&target_key)) {
                out.alerts.push(build_target_alert(
                    pos,
                    row,
                    &mtm,
                    live,
                    target,
                    &target_key,
                ));
            }
        }

        if let Some(window) = pos.sell_window {
            let win_key =
                window.event_key(now_utc.year(), now_utc.month(), now_utc.day(), utc_hour);
            if pos.record_window_eval(mtm.sell_window_open, Some(&win_key)) {
                out.alerts
                    .push(build_window_alert(pos, row, &mtm, window, &win_key));
            }
        }

        if latch_snapshot(pos) != before {
            out.state_changed = true;
        }
        out.mtms.insert(pos.id, mtm);
    }

    out
}

#[cfg(test)]
mod tests {
    use avarum_core::exchange::{BoardGroup, ResolvedMarket, RowOutliers};
    use avarum_core::positions::{PositionOrigin, PositionStatus};
    use avarum_core::pricing::{CHAOS_PATH, Orientation, OrientedStock, PricingCurrency, Side};
    use chrono::TimeZone;

    use super::*;

    fn sample_board(worst: Option<f64>, traded: Option<f64>, div_chaos: f64) -> ExchangeBoard {
        let div_row = BoardRow {
            market: ResolvedMarket {
                id: 1,
                ggg_id: format!("{CHAOS_PATH}|{DIVINE_PATH}"),
                orientation: Orientation {
                    pricing: CHAOS_PATH.to_owned(),
                    item: DIVINE_PATH.to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Base,
                },
                item: "Divine Orb".to_owned(),
                pricing: "Chaos Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            hour: 1_700_003_600,
            best: Some(div_chaos),
            worst: Some(div_chaos),
            outliers: RowOutliers::default(),
            usual: None,
            stock: OrientedStock::default(),
            volume: 100_000,
            item_volume: 1_000,
            traded: Some(div_chaos),
        };
        let item_row = BoardRow {
            market: ResolvedMarket {
                id: 42,
                ggg_id: "c|veiled".to_owned(),
                orientation: Orientation {
                    pricing: CHAOS_PATH.to_owned(),
                    item: "Metadata/Items/Veiled".to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Base,
                },
                item: "Veiled Chaos Orb".to_owned(),
                pricing: "Chaos Orb".to_owned(),
                item_icon: Some("veiled.png".to_owned()),
                pricing_icon: None,
            },
            hour: 1_700_003_600,
            best: Some(66.0),
            worst,
            outliers: RowOutliers::default(),
            usual: None,
            stock: OrientedStock::default(),
            volume: 50_000,
            item_volume: 800,
            traded,
        };
        ExchangeBoard {
            newest_hour: Some(1_700_003_600),
            groups: vec![BoardGroup {
                currency: Some(PricingCurrency::Chaos),
                rows: vec![div_row, item_row],
            }],
        }
    }

    fn sample_pos() -> HeldPosition {
        HeldPosition {
            id: 7,
            revision: 1,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: PositionOrigin::Swing,
            item: "Veiled Chaos Orb".to_owned(),
            icon: None,
            buy_market_id: 42,
            sell_market_id: 42,
            entry_unit: "c".to_owned(),
            exit_unit: "c".to_owned(),
            entry_price: 50.0,
            entry_div_each: Some(0.01),
            quantity: 10.0,
            target_exit_price: Some(60.0),
            sell_window: Some(SellWindow::Daily { sell_hour: 18 }),
            opened_at: 1_700_000_000,
            alert_enabled: true,
            last_target_alert_key: None,
            last_window_alert_key: None,
            target_was_met: false,
            window_was_open: false,
            status: PositionStatus::Open,
        }
    }

    #[test]
    fn evaluates_mtm_and_fires_orders_alerts_once_per_edge() {
        let board = sample_board(Some(62.0), Some(58.0), 100.0);
        let mut positions = vec![sample_pos()];
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 18, 0, 0).unwrap();

        let out = evaluate_positions(
            &mut positions,
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            Some(&board),
            now,
        );
        assert!(out.state_changed);
        assert_eq!(out.alerts.len(), 2);
        assert!(
            out.alerts
                .iter()
                .all(|a| a.category == NotificationCategory::Orders)
        );
        let mtm = out.mtms.get(&7).unwrap();
        assert_eq!(mtm.live_price, Some(62.0));
        assert!(mtm.target_hit);
        assert!(mtm.sell_window_open);
        assert!((mtm.pnl_div.unwrap() - 1.2).abs() < 1e-9);

        // Re-evaluating same board & hour fires zero duplicate alerts.
        let out2 = evaluate_positions(
            &mut positions,
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            Some(&board),
            now,
        );
        assert!(!out2.state_changed);
        assert_eq!(out2.alerts, Vec::new());
    }

    #[test]
    fn evaluates_sell_window_offline_and_derives_poe2_multi_currency_divine_rates() {
        use avarum_core::pricing::EXALTED_PATH;

        let mut positions = vec![sample_pos()];
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 18, 0, 0).unwrap();
        let out = evaluate_positions(&mut positions, Game::Poe1, Realm::Pc, "Mirage", None, now);
        assert!(out.state_changed);
        assert_eq!(out.alerts.len(), 1);
        assert_eq!(out.alerts[0].tag.as_deref(), Some("Sell Window"));
        assert!(out.mtms.get(&7).unwrap().sell_window_open);
        assert_eq!(out.mtms.get(&7).unwrap().live_price, None);

        let ex_div_row = BoardRow {
            market: ResolvedMarket {
                id: 2,
                ggg_id: format!("{EXALTED_PATH}|{DIVINE_PATH}"),
                orientation: Orientation {
                    pricing: EXALTED_PATH.to_owned(),
                    item: DIVINE_PATH.to_owned(),
                    currency: Some(PricingCurrency::Exalted),
                    side: Side::Base,
                },
                item: "Divine Orb".to_owned(),
                pricing: "Exalted Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            hour: 1_700_003_600,
            best: Some(260.0),
            worst: Some(240.0),
            outliers: RowOutliers::default(),
            usual: None,
            stock: OrientedStock::default(),
            volume: 500_000,
            item_volume: 2_000,
            traded: None,
        };
        let mut board = sample_board(Some(60.0), Some(58.0), 100.0);
        board.groups.push(BoardGroup {
            currency: Some(PricingCurrency::Exalted),
            rows: vec![ex_div_row.clone()],
        });
        let rates = unit_div_rates_from_exchange(&board);
        assert_eq!(rates.get("div"), Some(&1.0));
        assert!((rates["c"] - 0.01).abs() < 1e-9);
        assert!((rates["ex"] - (1.0 / 250.0)).abs() < 1e-9);

        // Indirect PoE 2 hop: Exalted|Divine (250 ex/div) + Exalted|Chaos (25 ex/c) without Chaos|Divine.
        let ex_chaos_row = BoardRow {
            market: ResolvedMarket {
                id: 3,
                ggg_id: format!("{EXALTED_PATH}|{CHAOS_PATH}"),
                orientation: Orientation {
                    pricing: EXALTED_PATH.to_owned(),
                    item: CHAOS_PATH.to_owned(),
                    currency: Some(PricingCurrency::Exalted),
                    side: Side::Base,
                },
                item: "Chaos Orb".to_owned(),
                pricing: "Exalted Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            hour: 1_700_003_600,
            best: Some(25.0),
            worst: Some(25.0),
            outliers: RowOutliers::default(),
            usual: None,
            stock: OrientedStock::default(),
            volume: 200_000,
            item_volume: 8_000,
            traded: Some(25.0),
        };
        let indirect_board = ExchangeBoard {
            newest_hour: Some(1_700_003_600),
            groups: vec![BoardGroup {
                currency: Some(PricingCurrency::Exalted),
                rows: vec![ex_div_row, ex_chaos_row],
            }],
        };
        let indirect_rates = unit_div_rates_from_exchange(&indirect_board);
        assert!((indirect_rates["ex"] - (1.0 / 250.0)).abs() < 1e-9);
        assert!((indirect_rates["c"] - 0.1).abs() < 1e-9);
    }

    #[test]
    fn unit_div_rates_from_exchange_skips_unknown_pricing_currency() {
        let unknown_div_row = BoardRow {
            market: ResolvedMarket {
                id: 4,
                ggg_id: format!("Metadata/Items/Currency/Future|{DIVINE_PATH}"),
                orientation: Orientation {
                    pricing: "Metadata/Items/Currency/Future".to_owned(),
                    item: DIVINE_PATH.to_owned(),
                    currency: Some(PricingCurrency::Unknown),
                    side: Side::Base,
                },
                item: "Divine Orb".to_owned(),
                pricing: "Future Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            hour: 1_700_003_600,
            best: Some(50.0),
            worst: Some(50.0),
            outliers: RowOutliers::default(),
            usual: None,
            stock: OrientedStock::default(),
            volume: 10_000,
            item_volume: 200,
            traded: Some(50.0),
        };
        let unknown_board = ExchangeBoard {
            newest_hour: Some(1_700_003_600),
            groups: vec![BoardGroup {
                currency: Some(PricingCurrency::Unknown),
                rows: vec![unknown_div_row],
            }],
        };
        let unknown_rates = unit_div_rates_from_exchange(&unknown_board);
        assert_eq!(unknown_rates.get("?"), None);
        assert_eq!(unknown_rates.get("div"), Some(&1.0));
    }
}

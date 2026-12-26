//! Pure evaluation engine for Watchlist rules against cached board responses.
//!
//! Evaluates all five [`WatchCondition`] variants (`ExchangeRate`, `Shock`,
//! `SwingWindow`, `Spread`, `BestCraft`), mutating each rule's persistent
//! re-arm state in place, producing ready-to-emit [`NotificationRequest`]s, and
//! reporting compact live readings for the `Watchlist` board.

use std::collections::HashMap;
use std::time::Duration;

use avarum_core::api::SwingsResponse;
use avarum_core::best_crafts::{BestCraftsBoard, CraftRow};
use avarum_core::exchange::{BoardRow, ExchangeBoard};
use avarum_core::shocks::ShocksBoard;
use avarum_core::spreads::{SpreadRow, SpreadsBoard};
use avarum_core::watchlist::{
    CraftWatchMetric, DEFAULT_WILDCARD_SHOCK_DIVINES, DEFAULT_WILDCARD_SHOCK_SCORE,
    ExchangeRateMetric, ShockWatchKind, SpreadWatchMetric, SwingAlertTiming, SwingCadence,
    SwingSide, WatchCondition, WatchlistRule,
};
use avarum_core::{Game, Realm};
use chrono::{DateTime, Datelike, Timelike, Utc};

use crate::config::NotificationCategory;
use crate::format::{format_amount, format_local_hour, format_signed, format_signed_percent};
use crate::notifications::market_radar::alert_severity;
use crate::notifications::{
    MetricTone, NotificationAction, NotificationMetric, NotificationNavTarget, NotificationRequest,
    NotificationSeverity,
};
use crate::routes::ToolId;

/// Belt-and-suspenders bus deduplication window per `(rule_id, event_key)`.
const WATCHLIST_BUS_DEDUPE: Duration = Duration::from_hours(24);

/// Weekday names indexed `0 = Mon .. 6 = Sun` matching `WeeklySwingRow`.
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Live status reading computed for one [`WatchlistRule`] from the latest board snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleLiveStatus {
    /// Concise formatted live reading shown in the Watchlist `Live` column.
    pub reading: String,
    /// `true` when the rule's target condition currently holds on the latest board.
    pub met: bool,
    /// `true` when the watched market or craft was found on the latest board.
    pub available: bool,
    /// Newest board timestamp (Unix seconds), if available.
    pub updated_at: Option<i64>,
}

impl RuleLiveStatus {
    fn unavailable(updated_at: Option<i64>) -> Self {
        Self {
            reading: "Off-board".to_owned(),
            met: false,
            available: false,
            updated_at,
        }
    }
}

/// Output produced by evaluating one board snapshot across matching rules.
#[derive(Debug, Default)]
pub struct WatchlistEvalOutput {
    /// Newly triggered notifications ready to emit into `NotificationBus`.
    pub alerts: Vec<NotificationRequest>,
    /// Live readings keyed by `WatchlistRule.id`.
    pub statuses: HashMap<u64, RuleLiveStatus>,
    /// `true` when at least one rule's persisted tracking fields changed and should be saved.
    pub state_changed: bool,
}

/// Formats a concise tabular target summary for display in the `Watchlist` board
/// and notification cards (for example `"Buy <= 150 c"` or `"Daily Buy · 1h before"`).
pub fn format_condition_target(condition: &WatchCondition) -> String {
    match condition {
        WatchCondition::ExchangeRate {
            unit,
            metric,
            direction,
            threshold,
            ..
        } => format!(
            "{} {} {} {}",
            metric.label(),
            direction.symbol(),
            format_amount(*threshold),
            unit
        ),
        WatchCondition::Shock {
            shock_kind,
            min_score,
            min_divines,
            market_id,
            ..
        } => {
            let mut parts = vec![shock_kind.label().to_owned()];
            let effective_score = if market_id.is_none() {
                Some(min_score.unwrap_or(DEFAULT_WILDCARD_SHOCK_SCORE))
            } else {
                *min_score
            };
            let effective_div = if market_id.is_none() {
                Some(min_divines.unwrap_or(DEFAULT_WILDCARD_SHOCK_DIVINES))
            } else {
                *min_divines
            };
            if let Some(s) = effective_score.filter(|&v| v > 0.0) {
                parts.push(format!("score ≥ {}", format_amount(s)));
            }
            if let Some(d) = effective_div.filter(|&v| v > 0.0) {
                parts.push(format!("≥ {} div", format_amount(d)));
            }
            parts.join(" · ")
        }
        WatchCondition::SwingWindow {
            cadence,
            side,
            timing,
            ..
        } => format!("{} {} · {}", cadence.label(), side.label(), timing.label()),
        WatchCondition::Spread {
            metric, min_value, ..
        } => match metric {
            SpreadWatchMetric::SpreadPct => format!("Spread ≥ {min_value:.1}%"),
            SpreadWatchMetric::PassProfitDiv => {
                format!("Pass ≥ {} div", format_amount(*min_value))
            }
            SpreadWatchMetric::DailyProfitDiv => {
                format!("Daily ≥ {} div", format_amount(*min_value))
            }
        },
        WatchCondition::BestCraft {
            unit,
            metric,
            min_value,
            ..
        } => match metric {
            CraftWatchMetric::Profit => {
                format!("Profit ≥ {} {}", format_amount(*min_value), unit)
            }
            CraftWatchMetric::MarginPct => format!("Margin ≥ {min_value:.1}%"),
            CraftWatchMetric::PassProfit => {
                format!("Pass ≥ {} {}", format_amount(*min_value), unit)
            }
        },
    }
}

/// Returns the secondary context label for a rule (pricing currency or scope).
pub fn format_condition_context(condition: &WatchCondition) -> Option<String> {
    match condition {
        WatchCondition::ExchangeRate { pricing_label, .. }
        | WatchCondition::SwingWindow { pricing_label, .. }
        | WatchCondition::Spread { pricing_label, .. } => Some(pricing_label.clone()),
        WatchCondition::Shock {
            market_id,
            pricing_label,
            ..
        } => match (market_id, pricing_label.as_deref()) {
            (Some(_), Some(p)) if !p.is_empty() => Some(p.to_owned()),
            (None, Some(p)) if !p.is_empty() => Some(format!("Any in {p}")),
            (None, _) => Some("Any market".to_owned()),
            _ => None,
        },
        WatchCondition::BestCraft { .. } => Some("Best Crafts".to_owned()),
    }
}

/// Returns the destination [`NotificationNavTarget`] for a watchlist rule.
pub fn rule_nav_target(rule: &WatchlistRule) -> NotificationNavTarget {
    let (tool, focus_market_id) = match &rule.condition {
        WatchCondition::ExchangeRate { market_id, .. } => (ToolId::Exchange, Some(*market_id)),
        WatchCondition::Shock { market_id, .. } => (ToolId::Shocks, *market_id),
        WatchCondition::SwingWindow { market_id, .. } => (ToolId::Swings, Some(*market_id)),
        WatchCondition::Spread { market_id, .. } => (ToolId::Spreads, Some(*market_id)),
        WatchCondition::BestCraft { .. } => (ToolId::BestCrafts, None),
    };
    NotificationNavTarget {
        game: Some(rule.game),
        league: Some(rule.league.clone()),
        tool,
        focus_market_id,
        focus_position_id: None,
        focus_order_id: None,
    }
}

fn rule_open_label(tool: ToolId) -> &'static str {
    match tool {
        ToolId::Exchange => "Open Chart",
        ToolId::Shocks => "Open Shocks",
        ToolId::Swings => "Open Swings",
        ToolId::Spreads => "Open Spreads",
        ToolId::BestCrafts => "Open Crafts",
        _ => "Open",
    }
}

fn rule_state_snapshot(rule: &WatchlistRule) -> (bool, Option<i64>, Option<String>, bool) {
    (
        rule.enabled,
        rule.last_triggered_at,
        rule.last_triggered_key.clone(),
        rule.condition_was_met,
    )
}

/// Evaluates all `ExchangeRate` rules for `(game, realm, league)` against `board`.
pub fn evaluate_exchange_rules(
    rules: &mut [WatchlistRule],
    game: Game,
    realm: Realm,
    league: &str,
    board: &ExchangeBoard,
    now_utc: DateTime<Utc>,
) -> WatchlistEvalOutput {
    let mut out = WatchlistEvalOutput::default();
    let rows_by_id: HashMap<i64, &BoardRow> =
        board.all_rows().map(|row| (row.market.id, row)).collect();
    let now_unix = now_utc.timestamp();

    for rule in rules.iter_mut() {
        if rule.game != game || rule.realm != realm || rule.league != league {
            continue;
        }
        let WatchCondition::ExchangeRate {
            market_id,
            pricing_label,
            unit,
            metric,
            direction,
            threshold,
        } = &rule.condition
        else {
            continue;
        };

        let Some(row) = rows_by_id.get(market_id).copied() else {
            out.statuses
                .insert(rule.id, RuleLiveStatus::unavailable(board.newest_hour));
            continue;
        };

        let live_value = match metric {
            ExchangeRateMetric::Buy => row.best,
            ExchangeRateMetric::Sell => row.worst,
            ExchangeRateMetric::Traded => row.traded,
        };
        let Some(val) = live_value.filter(|v| v.is_finite()) else {
            out.statuses
                .insert(rule.id, RuleLiveStatus::unavailable(Some(row.hour)));
            continue;
        };

        let met = direction.matches(val, *threshold);
        let live_unit: &str = match row.market.orientation.currency {
            Some(c) => c.unit(),
            None => unit.as_str(),
        };
        let reading = format!("{} {live_unit}", format_amount(val));
        out.statuses.insert(
            rule.id,
            RuleLiveStatus {
                reading: reading.clone(),
                met,
                available: true,
                updated_at: Some(row.hour),
            },
        );

        let before = rule_state_snapshot(rule);
        let event_key = format!("cx:{}:{}", row.market.id, row.hour);
        let pricing_copy = pricing_label.clone();
        let target_text = format_condition_target(&rule.condition);
        let metric_tone = match direction {
            avarum_core::watchlist::ThresholdDirection::AtOrBelow => MetricTone::Buy,
            avarum_core::watchlist::ThresholdDirection::AtOrAbove => MetricTone::Sell,
        };

        if rule.record_evaluation(met, Some(&event_key), now_unix) {
            let mut req = NotificationRequest::interactive(
                NotificationCategory::Watchlist,
                NotificationSeverity::Opportunity,
                rule.label.clone(),
            )
            .with_tag("Rate")
            .with_summary(format!("{pricing_copy} · {target_text}"))
            .with_metric(NotificationMetric::new(reading, metric_tone))
            .with_action(NotificationAction::navigate(
                "open-watchlist-target",
                rule_open_label(ToolId::Exchange),
                rule_nav_target(rule),
            ))
            .with_dedupe(
                format!("watchlist:{}:{}:{event_key}", rule.id, rule.revision),
                WATCHLIST_BUS_DEDUPE,
            );
            if let Some(icon) = row.market.item_icon.as_deref().or(rule.icon.as_deref()) {
                req = req.with_icon(icon);
            }
            out.alerts.push(req);
        }
        if rule_state_snapshot(rule) != before {
            out.state_changed = true;
        }
    }

    out
}

struct MatchedShock<'a> {
    is_squeeze: bool,
    market: &'a avarum_core::exchange::ResolvedMarket,
    hour: i64,
    recent_divines: f64,
    vol_ratio: f64,
    price_change: f64,
    score: f64,
}

fn find_best_shock<'a>(
    board: &'a ShocksBoard,
    market_id: Option<i64>,
    pricing_label: Option<&str>,
    shock_kind: ShockWatchKind,
    min_score: Option<f64>,
    min_divines: Option<f64>,
) -> Option<MatchedShock<'a>> {
    let floor_score = if market_id.is_none() {
        min_score.unwrap_or(DEFAULT_WILDCARD_SHOCK_SCORE)
    } else {
        min_score.unwrap_or(0.0)
    };
    let floor_div = if market_id.is_none() {
        min_divines.unwrap_or(DEFAULT_WILDCARD_SHOCK_DIVINES)
    } else {
        min_divines.unwrap_or(0.0)
    };

    let matches_scope = |m: &avarum_core::exchange::ResolvedMarket| -> bool {
        if let Some(id) = market_id {
            return m.id == id;
        }
        if let Some(pricing) = pricing_label.map(str::trim).filter(|s| !s.is_empty()) {
            return m.pricing.eq_ignore_ascii_case(pricing);
        }
        true
    };

    let mut best: Option<MatchedShock<'a>> = None;

    let mut consider = |cand: MatchedShock<'a>| {
        if !cand.score.is_finite()
            || !cand.recent_divines.is_finite()
            || cand.score < floor_score
            || cand.recent_divines < floor_div
        {
            return;
        }
        let replace = best.as_ref().is_none_or(|prev| {
            cand.score
                .total_cmp(&prev.score)
                .then_with(|| cand.recent_divines.total_cmp(&prev.recent_divines))
                .is_gt()
        });
        if replace {
            best = Some(cand);
        }
    };

    if matches!(shock_kind, ShockWatchKind::Any | ShockWatchKind::Squeeze) {
        for row in &board.rows {
            if matches_scope(&row.market) {
                consider(MatchedShock {
                    is_squeeze: true,
                    market: &row.market,
                    hour: row.hour,
                    recent_divines: row.recent_divines,
                    vol_ratio: row.vol_ratio,
                    price_change: row.price_change,
                    score: row.score,
                });
            }
        }
    }

    if matches!(shock_kind, ShockWatchKind::Any | ShockWatchKind::Dump) {
        for row in &board.dumps {
            if !row.downtrend && matches_scope(&row.market) {
                consider(MatchedShock {
                    is_squeeze: false,
                    market: &row.market,
                    hour: row.hour,
                    recent_divines: row.recent_divines,
                    vol_ratio: row.vol_ratio,
                    price_change: row.price_change,
                    score: row.score,
                });
            }
        }
    }

    best
}

fn build_shock_alert(
    rule: &WatchlistRule,
    hit: &MatchedShock<'_>,
    is_specific_market: bool,
    kind_tag: &'static str,
    event_key: &str,
) -> NotificationRequest {
    let severity = alert_severity(hit.recent_divines, hit.score);
    let metric_tone = if hit.is_squeeze {
        MetricTone::Profit
    } else {
        MetricTone::Loss
    };
    let title = if is_specific_market {
        rule.label.clone()
    } else {
        hit.market.item.clone()
    };
    let mut req =
        NotificationRequest::interactive(NotificationCategory::Watchlist, severity, title)
            .with_tag(kind_tag)
            .with_summary(format!(
                "{} · {} div · {:.1}x vol",
                hit.market.pricing,
                format_amount(hit.recent_divines),
                hit.vol_ratio
            ))
            .with_metric(NotificationMetric::new(
                format_signed_percent(hit.price_change),
                metric_tone,
            ))
            .with_action(NotificationAction::navigate(
                "open-watchlist-target",
                rule_open_label(ToolId::Shocks),
                NotificationNavTarget {
                    game: Some(rule.game),
                    league: Some(rule.league.clone()),
                    tool: ToolId::Shocks,
                    focus_market_id: Some(hit.market.id),
                    focus_position_id: None,
                    focus_order_id: None,
                },
            ))
            .with_dedupe(
                format!("watchlist:{}:{event_key}", rule.id),
                WATCHLIST_BUS_DEDUPE,
            );
    if let Some(icon) = hit.market.item_icon.as_deref().or(rule.icon.as_deref()) {
        req = req.with_icon(icon);
    }
    req
}

/// Evaluates all `Shock` rules for `(game, realm, league)` against `board`.
pub fn evaluate_shock_rules(
    rules: &mut [WatchlistRule],
    game: Game,
    realm: Realm,
    league: &str,
    board: &ShocksBoard,
    now_utc: DateTime<Utc>,
) -> WatchlistEvalOutput {
    let mut out = WatchlistEvalOutput::default();
    let now_unix = now_utc.timestamp();

    for rule in rules.iter_mut() {
        if rule.game != game || rule.realm != realm || rule.league != league {
            continue;
        }
        let WatchCondition::Shock {
            market_id,
            pricing_label,
            shock_kind,
            min_score,
            min_divines,
        } = &rule.condition
        else {
            continue;
        };

        let is_specific_market = market_id.is_some();
        let matched = find_best_shock(
            board,
            *market_id,
            pricing_label.as_deref(),
            *shock_kind,
            *min_score,
            *min_divines,
        );

        let before = rule_state_snapshot(rule);
        if let Some(hit) = matched {
            let kind_slug = if hit.is_squeeze { "squeeze" } else { "dump" };
            let kind_tag = if hit.is_squeeze { "Squeeze" } else { "Dump" };
            let reading = format!(
                "{kind_tag} {} ({:.1}x)",
                format_signed_percent(hit.price_change),
                hit.vol_ratio
            );
            out.statuses.insert(
                rule.id,
                RuleLiveStatus {
                    reading,
                    met: true,
                    available: true,
                    updated_at: Some(hit.hour),
                },
            );

            let event_key = format!("shock:{kind_slug}:{}:{}", hit.market.id, hit.hour);
            if rule.record_evaluation(true, Some(&event_key), now_unix) {
                out.alerts.push(build_shock_alert(
                    rule,
                    &hit,
                    is_specific_market,
                    kind_tag,
                    &event_key,
                ));
            }
        } else {
            out.statuses.insert(
                rule.id,
                RuleLiveStatus {
                    reading: "Quiet".to_owned(),
                    met: false,
                    available: true,
                    updated_at: board.newest_hour,
                },
            );
            let _ = rule.record_evaluation(false, None, now_unix);
        }
        if rule_state_snapshot(rule) != before {
            out.state_changed = true;
        }
    }

    out
}

/// Computes hours remaining from `now_hour` (`0..24`) until `target_hour` (`0..24`).
fn hours_until_utc_hour(now_hour: u8, target_hour: u8) -> u8 {
    (target_hour + 24 - now_hour) % 24
}

/// Computes whole days remaining from `now_day` (`0..7`) until `target_day` (`0..7`).
fn days_until_utc_day(now_day: u8, target_day: u8) -> u8 {
    (target_day + 7 - now_day) % 7
}

fn build_swing_alert(
    rule: &WatchlistRule,
    market: &avarum_core::exchange::ResolvedMarket,
    summary: String,
    gain: f64,
    tone: MetricTone,
    event_key: &str,
) -> NotificationRequest {
    let mut req = NotificationRequest::interactive(
        NotificationCategory::Watchlist,
        NotificationSeverity::Opportunity,
        rule.label.clone(),
    )
    .with_tag("Swing")
    .with_summary(summary)
    .with_metric(NotificationMetric::new(format_signed_percent(gain), tone))
    .with_action(NotificationAction::navigate(
        "open-watchlist-target",
        rule_open_label(ToolId::Swings),
        rule_nav_target(rule),
    ))
    .with_dedupe(
        format!("watchlist:{}:{}:{event_key}", rule.id, rule.revision),
        WATCHLIST_BUS_DEDUPE,
    );
    if let Some(icon) = market.item_icon.as_deref().or(rule.icon.as_deref()) {
        req = req.with_icon(icon);
    }
    req
}

fn evaluate_daily_swing_rule(
    rule: &mut WatchlistRule,
    market_id: i64,
    side: SwingSide,
    timing: SwingAlertTiming,
    swings: &SwingsResponse,
    now_utc: DateTime<Utc>,
    out: &mut WatchlistEvalOutput,
) {
    let Some(row) = swings.daily.rows.iter().find(|r| r.market.id == market_id) else {
        out.statuses.insert(
            rule.id,
            RuleLiveStatus::unavailable(swings.daily.newest_hour),
        );
        return;
    };

    let now_unix = now_utc.timestamp();
    let now_hour = u8::try_from(now_utc.hour()).unwrap_or(0);
    let check_buy = matches!(side, SwingSide::Buy | SwingSide::Both);
    let check_sell = matches!(side, SwingSide::Sell | SwingSide::Both);
    let buy_wait = hours_until_utc_hour(now_hour, row.buy_hour);
    let sell_wait = hours_until_utc_hour(now_hour, row.sell_hour);
    let target_wait = match timing {
        SwingAlertTiming::OnOpen => 0u8,
        SwingAlertTiming::HeadsUp1h => 1u8,
    };

    let triggered_leg: Option<(&'static str, u8, MetricTone)> =
        if check_buy && buy_wait == target_wait {
            Some(("Buy", row.buy_hour, MetricTone::Buy))
        } else if check_sell && sell_wait == target_wait {
            Some(("Sell", row.sell_hour, MetricTone::Sell))
        } else {
            None
        };

    let (next_label, next_wait) = match (check_buy, check_sell) {
        (true, true) => {
            if buy_wait <= sell_wait {
                ("Buy", buy_wait)
            } else {
                ("Sell", sell_wait)
            }
        }
        (false, true) => ("Sell", sell_wait),
        (_, false) => ("Buy", buy_wait),
    };

    let reading = if next_wait == 0 {
        format!("{next_label} now")
    } else {
        format!("{next_label} in {next_wait}h")
    };

    out.statuses.insert(
        rule.id,
        RuleLiveStatus {
            reading,
            met: triggered_leg.is_some(),
            available: true,
            updated_at: swings.daily.newest_hour,
        },
    );

    if let Some((leg_name, target_utc_hour, tone)) = triggered_leg {
        let target_dt = if target_wait == 1 {
            now_utc + chrono::TimeDelta::hours(1)
        } else {
            now_utc
        };
        let timing_slug = match timing {
            SwingAlertTiming::HeadsUp1h => "1h",
            SwingAlertTiming::OnOpen => "open",
        };
        let event_key = format!(
            "daily-{timing_slug}:{}T{:02}:{}",
            target_dt.format("%Y-%m-%d"),
            target_utc_hour,
            leg_name.to_ascii_lowercase()
        );
        if rule.record_evaluation(true, Some(&event_key), now_unix) {
            let when_text = match timing {
                SwingAlertTiming::HeadsUp1h => {
                    format!("in 1h ({})", format_local_hour(target_utc_hour))
                }
                SwingAlertTiming::OnOpen => {
                    format!("now ({})", format_local_hour(target_utc_hour))
                }
            };
            let summary = format!("{} · Daily {leg_name} {when_text}", row.market.pricing);
            out.alerts.push(build_swing_alert(
                rule,
                &row.market,
                summary,
                row.gain,
                tone,
                &event_key,
            ));
        }
    } else {
        let _ = rule.record_evaluation(false, None, now_unix);
    }
}

fn evaluate_weekly_swing_rule(
    rule: &mut WatchlistRule,
    market_id: i64,
    side: SwingSide,
    timing: SwingAlertTiming,
    swings: &SwingsResponse,
    now_utc: DateTime<Utc>,
    out: &mut WatchlistEvalOutput,
) {
    let Some(row) = swings.weekly.rows.iter().find(|r| r.market.id == market_id) else {
        out.statuses.insert(
            rule.id,
            RuleLiveStatus::unavailable(swings.weekly.newest_hour),
        );
        return;
    };

    let now_unix = now_utc.timestamp();
    let now_hour = u8::try_from(now_utc.hour()).unwrap_or(0);
    let now_day = u8::try_from(now_utc.weekday().num_days_from_monday()).unwrap_or(0);
    let check_buy = matches!(side, SwingSide::Buy | SwingSide::Both);
    let check_sell = matches!(side, SwingSide::Sell | SwingSide::Both);
    let buy_days = days_until_utc_day(now_day, row.buy_day);
    let sell_days = days_until_utc_day(now_day, row.sell_day);

    let matches_weekly = |days_away: u8| -> bool {
        match timing {
            SwingAlertTiming::OnOpen => days_away == 0,
            SwingAlertTiming::HeadsUp1h => days_away == 1 && now_hour == 23,
        }
    };

    let triggered_leg: Option<(&'static str, u8, MetricTone)> =
        if check_buy && matches_weekly(buy_days) {
            Some(("Buy", row.buy_day, MetricTone::Buy))
        } else if check_sell && matches_weekly(sell_days) {
            Some(("Sell", row.sell_day, MetricTone::Sell))
        } else {
            None
        };

    let (next_label, next_days) = match (check_buy, check_sell) {
        (true, true) => {
            if buy_days <= sell_days {
                ("Buy", buy_days)
            } else {
                ("Sell", sell_days)
            }
        }
        (false, true) => ("Sell", sell_days),
        (_, false) => ("Buy", buy_days),
    };

    let reading = if next_days == 0 {
        format!("{next_label} today")
    } else if next_days == 1 && now_hour == 23 {
        format!("{next_label} in 1h")
    } else {
        format!("{next_label} in {next_days}d")
    };

    out.statuses.insert(
        rule.id,
        RuleLiveStatus {
            reading,
            met: triggered_leg.is_some(),
            available: true,
            updated_at: swings.weekly.newest_hour,
        },
    );

    if let Some((leg_name, target_day, tone)) = triggered_leg {
        let target_dt = match timing {
            SwingAlertTiming::HeadsUp1h => now_utc + chrono::TimeDelta::hours(1),
            SwingAlertTiming::OnOpen => now_utc,
        };
        let iso = target_dt.iso_week();
        let timing_slug = match timing {
            SwingAlertTiming::HeadsUp1h => "1h",
            SwingAlertTiming::OnOpen => "open",
        };
        let event_key = format!(
            "weekly-{timing_slug}:{}-W{:02}:{target_day}:{}",
            iso.year(),
            iso.week(),
            leg_name.to_ascii_lowercase()
        );
        if rule.record_evaluation(true, Some(&event_key), now_unix) {
            let day_name = WEEKDAYS
                .get(usize::from(target_day))
                .copied()
                .unwrap_or("Day");
            let when_text = match timing {
                SwingAlertTiming::HeadsUp1h => format!("in 1h ({day_name} UTC)"),
                SwingAlertTiming::OnOpen => format!("today ({day_name} UTC)"),
            };
            let summary = format!("{} · Weekly {leg_name} {when_text}", row.market.pricing);
            out.alerts.push(build_swing_alert(
                rule,
                &row.market,
                summary,
                row.gain,
                tone,
                &event_key,
            ));
        }
    } else {
        let _ = rule.record_evaluation(false, None, now_unix);
    }
}

/// Evaluates all `SwingWindow` rules for `(game, realm, league)` against `swings`
/// at UTC wall-clock time `now_utc`.
pub fn evaluate_swing_rules(
    rules: &mut [WatchlistRule],
    game: Game,
    realm: Realm,
    league: &str,
    swings: &SwingsResponse,
    now_utc: DateTime<Utc>,
) -> WatchlistEvalOutput {
    let mut out = WatchlistEvalOutput::default();
    for rule in rules.iter_mut() {
        if rule.game != game || rule.realm != realm || rule.league != league {
            continue;
        }
        let WatchCondition::SwingWindow {
            market_id,
            cadence,
            side,
            timing,
            ..
        } = rule.condition
        else {
            continue;
        };

        let before = rule_state_snapshot(rule);
        match cadence {
            SwingCadence::Daily => {
                evaluate_daily_swing_rule(rule, market_id, side, timing, swings, now_utc, &mut out);
            }
            SwingCadence::Weekly => {
                evaluate_weekly_swing_rule(
                    rule, market_id, side, timing, swings, now_utc, &mut out,
                );
            }
        }
        if rule_state_snapshot(rule) != before {
            out.state_changed = true;
        }
    }
    out
}

/// Evaluates all `Spread` rules for `(game, realm, league)` against `board`.
pub fn evaluate_spread_rules(
    rules: &mut [WatchlistRule],
    game: Game,
    realm: Realm,
    league: &str,
    board: &SpreadsBoard,
    now_utc: DateTime<Utc>,
) -> WatchlistEvalOutput {
    let mut out = WatchlistEvalOutput::default();
    let rows_by_id: HashMap<i64, &SpreadRow> =
        board.rows.iter().map(|r| (r.market.id, r)).collect();
    let now_unix = now_utc.timestamp();

    for rule in rules.iter_mut() {
        if rule.game != game || rule.realm != realm || rule.league != league {
            continue;
        }
        let WatchCondition::Spread {
            market_id,
            pricing_label,
            metric,
            min_value,
            skip_thin,
        } = &rule.condition
        else {
            continue;
        };

        let Some(row) = rows_by_id.get(market_id).copied() else {
            out.statuses
                .insert(rule.id, RuleLiveStatus::unavailable(board.newest_hour));
            continue;
        };

        let raw_val = match metric {
            SpreadWatchMetric::SpreadPct => Some(row.spread * 100.0),
            SpreadWatchMetric::PassProfitDiv => row.margin,
            SpreadWatchMetric::DailyProfitDiv => row.daily,
        };
        let Some(val) = raw_val.filter(|v| v.is_finite()) else {
            out.statuses
                .insert(rule.id, RuleLiveStatus::unavailable(Some(row.hour)));
            continue;
        };

        let blocked_thin = *skip_thin && row.thin;
        let met = !blocked_thin && !row.unexecutable && val >= *min_value;
        let reading = match metric {
            SpreadWatchMetric::SpreadPct => format!("{val:.1}%"),
            SpreadWatchMetric::PassProfitDiv | SpreadWatchMetric::DailyProfitDiv => {
                format!("{} div", format_signed(val))
            }
        };
        let display_reading = if blocked_thin {
            format!("{reading} · thin")
        } else {
            reading.clone()
        };

        out.statuses.insert(
            rule.id,
            RuleLiveStatus {
                reading: display_reading,
                met,
                available: true,
                updated_at: Some(row.hour),
            },
        );

        let before = rule_state_snapshot(rule);
        let event_key = format!("spread:{}:{}", row.market.id, row.hour);
        let pricing_copy = pricing_label.clone();
        let target_text = format_condition_target(&rule.condition);

        if rule.record_evaluation(met, Some(&event_key), now_unix) {
            let mut req = NotificationRequest::interactive(
                NotificationCategory::Watchlist,
                NotificationSeverity::Opportunity,
                rule.label.clone(),
            )
            .with_tag("Spread")
            .with_summary(format!("{pricing_copy} · {target_text}"))
            .with_metric(NotificationMetric::new(reading, MetricTone::Profit))
            .with_action(NotificationAction::navigate(
                "open-watchlist-target",
                rule_open_label(ToolId::Spreads),
                rule_nav_target(rule),
            ))
            .with_dedupe(
                format!("watchlist:{}:{}:{event_key}", rule.id, rule.revision),
                WATCHLIST_BUS_DEDUPE,
            );
            if let Some(icon) = row.market.item_icon.as_deref().or(rule.icon.as_deref()) {
                req = req.with_icon(icon);
            }
            out.alerts.push(req);
        }
        if rule_state_snapshot(rule) != before {
            out.state_changed = true;
        }
    }

    out
}

/// Evaluates all `BestCraft` rules for `(game, realm, league)` against `board`.
pub fn evaluate_craft_rules(
    rules: &mut [WatchlistRule],
    game: Game,
    realm: Realm,
    league: &str,
    board: &BestCraftsBoard,
    now_utc: DateTime<Utc>,
) -> WatchlistEvalOutput {
    let mut out = WatchlistEvalOutput::default();
    let rows_by_id: HashMap<&str, &CraftRow> =
        board.rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let now_unix = now_utc.timestamp();
    let hour_stamp = board
        .newest_hour
        .unwrap_or_else(|| now_unix.div_euclid(3_600) * 3_600);

    for rule in rules.iter_mut() {
        if rule.game != game || rule.realm != realm || rule.league != league {
            continue;
        }
        let WatchCondition::BestCraft {
            craft_id,
            unit,
            metric,
            min_value,
            skip_thin,
        } = &rule.condition
        else {
            continue;
        };

        let Some(row) = rows_by_id.get(craft_id.as_str()).copied() else {
            out.statuses
                .insert(rule.id, RuleLiveStatus::unavailable(board.newest_hour));
            continue;
        };

        let raw_val = match metric {
            CraftWatchMetric::Profit => Some(row.profit),
            CraftWatchMetric::MarginPct => Some(row.margin * 100.0),
            CraftWatchMetric::PassProfit => row.pass_profit,
        };
        let Some(val) = raw_val.filter(|v| v.is_finite()) else {
            out.statuses
                .insert(rule.id, RuleLiveStatus::unavailable(board.newest_hour));
            continue;
        };

        let blocked_thin = *skip_thin && row.thin;
        let met = !blocked_thin && val >= *min_value;
        let reading = match metric {
            CraftWatchMetric::Profit | CraftWatchMetric::PassProfit => {
                format!("{} {}", format_signed(val), unit)
            }
            CraftWatchMetric::MarginPct => format_signed_percent(row.margin),
        };
        let display_reading = if blocked_thin {
            format!("{reading} · thin")
        } else {
            reading.clone()
        };

        out.statuses.insert(
            rule.id,
            RuleLiveStatus {
                reading: display_reading,
                met,
                available: true,
                updated_at: board.newest_hour,
            },
        );

        let before = rule_state_snapshot(rule);
        let event_key = format!("craft:{}:{hour_stamp}", row.id);
        let target_text = format_condition_target(&rule.condition);

        if rule.record_evaluation(met, Some(&event_key), now_unix) {
            let mut req = NotificationRequest::interactive(
                NotificationCategory::Watchlist,
                NotificationSeverity::Opportunity,
                rule.label.clone(),
            )
            .with_tag("Craft")
            .with_summary(target_text)
            .with_metric(NotificationMetric::new(reading, MetricTone::Profit))
            .with_action(NotificationAction::navigate(
                "open-watchlist-target",
                rule_open_label(ToolId::BestCrafts),
                rule_nav_target(rule),
            ))
            .with_dedupe(
                format!("watchlist:{}:{}:{event_key}", rule.id, rule.revision),
                WATCHLIST_BUS_DEDUPE,
            );
            if let Some(icon) = rule.icon.as_deref() {
                req = req.with_icon(icon);
            }
            out.alerts.push(req);
        }
        if rule_state_snapshot(rule) != before {
            out.state_changed = true;
        }
    }

    out
}

/// Computes seconds remaining until the next UTC top-of-hour (+2s margin) so
/// Swing window alerts fire promptly even if an exchange digest arrives late.
pub fn secs_until_next_utc_hour(now_utc: DateTime<Utc>) -> u64 {
    let rem = 3_600 - now_utc.timestamp().rem_euclid(3_600);
    u64::try_from(rem.max(1)).unwrap_or(1).saturating_add(2)
}

#[cfg(test)]
mod tests {
    use avarum_core::ItemKey;
    use avarum_core::Venue;
    use avarum_core::best_crafts::{CraftKind, CraftVenue};
    use avarum_core::exchange::{BoardGroup, ResolvedMarket, RowOutliers};
    use avarum_core::pricing::{Orientation, OrientedStock, PricingCurrency, Side};
    use avarum_core::quotes::GoldCost;
    use avarum_core::shocks::{DumpRow, ShockRow};
    use avarum_core::spreads::FarFlags;
    use avarum_core::swings::{DailySwingRow, DailySwingsBoard, WeeklySwingRow, WeeklySwingsBoard};
    use avarum_core::watchlist::{RearmMode, ThresholdDirection};
    use chrono::TimeZone;

    use super::*;

    fn sample_market(id: i64, item: &str) -> ResolvedMarket {
        ResolvedMarket {
            id,
            ggg_id: format!("item-{id}|chaos"),
            orientation: Orientation {
                item: format!("Metadata/Items/{id}"),
                pricing: "Metadata/Items/Currency/CurrencyRerollRare".to_owned(),
                currency: Some(PricingCurrency::Chaos),
                side: Side::Quote,
            },
            item: item.to_owned(),
            pricing: "Chaos Orb".to_owned(),
            item_icon: Some("divine.png".to_owned()),
            pricing_icon: None,
        }
    }

    fn base_rule(id: u64, condition: WatchCondition, rearm: RearmMode) -> WatchlistRule {
        WatchlistRule {
            id,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            enabled: true,
            label: "Divine Orb".to_owned(),
            icon: Some("divine.png".to_owned()),
            condition,
            rearm,
            created_at: 1_700_000_000,
            last_triggered_at: None,
            last_triggered_key: None,
            condition_was_met: false,
            revision: 0,
        }
    }

    #[test]
    fn exchange_rate_rule_triggers_and_records_one_shot_pause() {
        let board = ExchangeBoard {
            newest_hour: Some(1_700_003_600),
            groups: vec![BoardGroup {
                currency: Some(PricingCurrency::Chaos),
                rows: vec![BoardRow {
                    market: sample_market(42, "Divine Orb"),
                    hour: 1_700_003_600,
                    best: Some(148.0),
                    worst: Some(145.0),
                    outliers: RowOutliers::default(),
                    usual: None,
                    stock: OrientedStock::default(),
                    volume: 50_000,
                    item_volume: 340,
                    traded: Some(147.0),
                }],
            }],
        };
        let mut rules = vec![base_rule(
            1,
            WatchCondition::ExchangeRate {
                market_id: 42,
                pricing_label: "Chaos Orb".to_owned(),
                unit: "c".to_owned(),
                metric: ExchangeRateMetric::Buy,
                direction: ThresholdDirection::AtOrBelow,
                threshold: 150.0,
            },
            RearmMode::OneShot,
        )];
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 5, 0).unwrap();
        let res = evaluate_exchange_rules(&mut rules, Game::Poe1, Realm::Pc, "Mirage", &board, now);

        assert_eq!(res.alerts.len(), 1);
        assert_eq!(res.alerts[0].category, NotificationCategory::Watchlist);
        assert_eq!(res.alerts[0].tag.as_deref(), Some("Rate"));
        assert!(!rules[0].enabled);
        assert!(res.state_changed);
        assert!(res.statuses[&1].met);
        assert_eq!(res.statuses[&1].reading, "148 c");
    }

    #[test]
    fn swing_window_evaluates_heads_up_and_on_open_for_daily_and_weekly() {
        let swings = SwingsResponse {
            daily: DailySwingsBoard {
                enough: true,
                opens: None,
                newest_hour: Some(1_700_003_600),
                learn_days: 14,
                score_days: 7,
                rows: vec![DailySwingRow {
                    market: sample_market(42, "Divine Orb"),
                    buy_hour: 14,
                    sell_hour: 20,
                    wait_hours: 6,
                    buy_price: 145.0,
                    sell_price: 160.0,
                    gain: 0.103,
                    won: 6,
                    days: 7,
                    buy_traded: 1000.0,
                    sell_traded: 1000.0,
                    profile: [None; 24],
                }],
            },
            weekly: WeeklySwingsBoard {
                enough: true,
                opens: None,
                newest_hour: Some(1_700_003_600),
                learn_weeks: 4,
                score_weeks: 2,
                rows: vec![WeeklySwingRow {
                    market: sample_market(42, "Divine Orb"),
                    buy_day: 2,  // Wednesday
                    sell_day: 5, // Saturday
                    wait_days: 3,
                    buy_price: 140.0,
                    sell_price: 165.0,
                    gain: 0.178,
                    won: 2,
                    weeks: 2,
                    buy_traded: 5000.0,
                    sell_traded: 5000.0,
                    profile: [None; 7],
                }],
            },
        };

        let mut rules = vec![
            base_rule(
                1,
                WatchCondition::SwingWindow {
                    market_id: 42,
                    pricing_label: "Chaos Orb".to_owned(),
                    cadence: SwingCadence::Daily,
                    side: SwingSide::Buy,
                    timing: SwingAlertTiming::HeadsUp1h,
                },
                RearmMode::default(),
            ),
            base_rule(
                2,
                WatchCondition::SwingWindow {
                    market_id: 42,
                    pricing_label: "Chaos Orb".to_owned(),
                    cadence: SwingCadence::Weekly,
                    side: SwingSide::Buy,
                    timing: SwingAlertTiming::HeadsUp1h,
                },
                RearmMode::default(),
            ),
        ];

        // Tuesday 13:00 UTC: Daily Buy (14:00) is 1h away -> rule 1 fires; Weekly Buy (Wed 00:00) is not yet 23:00 Tue.
        let tue_13 = Utc.with_ymd_and_hms(2026, 12, 22, 13, 0, 5).unwrap();
        let res1 =
            evaluate_swing_rules(&mut rules, Game::Poe1, Realm::Pc, "Mirage", &swings, tue_13);
        assert_eq!(res1.alerts.len(), 1);
        assert_eq!(res1.alerts[0].tag.as_deref(), Some("Swing"));
        assert_eq!(res1.statuses[&1].reading, "Buy in 1h");
        assert!(!res1.statuses[&2].met);

        // Tuesday 23:00 UTC: Weekly Buy (Wednesday 00:00 UTC) is 1h away -> rule 2 fires!
        let tue_23 = Utc.with_ymd_and_hms(2026, 12, 22, 23, 0, 5).unwrap();
        let res2 =
            evaluate_swing_rules(&mut rules, Game::Poe1, Realm::Pc, "Mirage", &swings, tue_23);
        assert_eq!(res2.alerts.len(), 1);
        assert_eq!(res2.statuses[&2].reading, "Buy in 1h");
    }

    #[test]
    fn shock_rule_matches_watched_market_and_ignores_secular_downtrend_dumps() {
        let board = ShocksBoard {
            enough: true,
            opens: None,
            newest_hour: Some(1_700_003_600),
            rows: vec![ShockRow {
                market: sample_market(42, "Divine Orb"),
                hour: 1_700_003_600,
                recent_divines: 30.0,
                recent_vol: 2000.0,
                baseline_vol: 500.0,
                vol_ratio: 4.0,
                recent_stock: 80.0,
                baseline_stock: 200.0,
                stock_ratio: 0.4,
                recent_price: 170.0,
                baseline_price: 145.0,
                price_change: 0.172,
                score: 18.0,
            }],
            dumps: vec![DumpRow {
                market: sample_market(99, "Fading Scarab"),
                hour: 1_700_003_600,
                recent_divines: 20.0,
                recent_vol: 1000.0,
                baseline_vol: 300.0,
                vol_ratio: 3.3,
                recent_stock: 400.0,
                baseline_stock: 150.0,
                stock_ratio: 2.6,
                recent_price: 10.0,
                baseline_price: 14.0,
                price_change: -0.28,
                baseline_trend: -0.25,
                downtrend: true,
                score: 12.0,
            }],
        };

        let mut rules = vec![
            base_rule(
                1,
                WatchCondition::Shock {
                    market_id: Some(42),
                    pricing_label: Some("Chaos Orb".to_owned()),
                    shock_kind: ShockWatchKind::Any,
                    min_score: None,
                    min_divines: None,
                },
                RearmMode::default(),
            ),
            base_rule(
                2,
                WatchCondition::Shock {
                    market_id: Some(99),
                    pricing_label: Some("Chaos Orb".to_owned()),
                    shock_kind: ShockWatchKind::Dump,
                    min_score: None,
                    min_divines: None,
                },
                RearmMode::default(),
            ),
        ];

        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();
        let res = evaluate_shock_rules(&mut rules, Game::Poe1, Realm::Pc, "Mirage", &board, now);
        assert_eq!(res.alerts.len(), 1);
        assert_eq!(res.alerts[0].severity, NotificationSeverity::Critical);
        assert_eq!(res.alerts[0].tag.as_deref(), Some("Squeeze"));
        assert!(!res.statuses[&2].met);
    }

    #[test]
    fn spread_rule_respects_skip_thin_guard() {
        let spread_board = SpreadsBoard {
            divine_worth: None,
            newest_hour: Some(1_700_003_600),
            rows: vec![SpreadRow {
                market: sample_market(42, "Divine Orb"),
                at: 1_700_003_600,
                hour: 1_700_003_600,
                best: 160.0,
                worst: 140.0,
                buy: 142.0,
                sell: 158.0,
                spread: 0.14,
                middle: (0.11, 0.16),
                now: Some(0.14),
                hours: 12,
                held: 10,
                far: FarFlags::default(),
                each: Some(0.006),
                turnover: Some(10.0),
                listed: Some(8.0),
                entry: Some(1.0),
                items: Some(50),
                margin: Some(2.5),
                daily: Some(1.0),
                buy_gold_fee: None,
                sell_gold_fee: None,
                gold: GoldCost::default(),
                velocity: None,
                est_profit_per_hour: None,
                sell_trap: false,
                bid_ask_wall_ratio: None,
                thin: true,
                unexecutable: false,
                gold_capped_out: false,
                effective_cap_div: None,
                day: Vec::new(),
            }],
            cross: Vec::new(),
        };

        let mut spread_rules = vec![base_rule(
            1,
            WatchCondition::Spread {
                market_id: 42,
                pricing_label: "Chaos Orb".to_owned(),
                metric: SpreadWatchMetric::SpreadPct,
                min_value: 10.0,
                skip_thin: true,
            },
            RearmMode::default(),
        )];
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();
        let spread_res = evaluate_spread_rules(
            &mut spread_rules,
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            &spread_board,
            now,
        );
        assert_eq!(spread_res.alerts, Vec::new());
        assert!(!spread_res.statuses[&1].met);
        assert!(spread_res.statuses[&1].reading.contains("thin"));
    }

    #[test]
    fn craft_rule_fires_when_solid_profit_clears_floor() {
        let now = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();
        let craft_board = BestCraftsBoard {
            game: Game::Poe1,
            base_currency: PricingCurrency::Chaos,
            divine_worth: None,
            newest_hour: Some(1_700_003_600),
            rows: vec![CraftRow {
                id: "craft:test".to_owned(),
                label: "Vaal Empower".to_owned(),
                providers: vec!["gems".to_owned()],
                venues: vec![Venue::Hideout],
                venue: Venue::Hideout,
                execution_venue: CraftVenue::TradeSite,
                kind: CraftKind::Stochastic,
                depth: 1,
                from: ItemKey::Destroyed,
                from_name: "Empower".to_owned(),
                ratio: 1,
                to: None,
                to_name: None,
                input_cost: Some(100.0),
                cost: 105.0,
                value: 165.0,
                profit: 60.0,
                margin: 0.57,
                pass_runs: Some(10),
                pass_profit: Some(600.0),
                pay_chance: 0.5,
                lottery: false,
                gold: GoldCost::default(),
                velocity: None,
                est_profit_per_hour: None,
                thin: false,
                aux: Vec::new(),
                steps: Vec::new(),
                buy_market: None,
                sell_market: None,
                requirements: Vec::new(),
                unique_range: None,
                out_qty: 1,
            }],
        };

        let mut craft_rules = vec![base_rule(
            2,
            WatchCondition::BestCraft {
                craft_id: "craft:test".to_owned(),
                unit: "c".to_owned(),
                metric: CraftWatchMetric::Profit,
                min_value: 50.0,
                skip_thin: true,
            },
            RearmMode::default(),
        )];
        let craft_res = evaluate_craft_rules(
            &mut craft_rules,
            Game::Poe1,
            Realm::Pc,
            "Mirage",
            &craft_board,
            now,
        );
        assert_eq!(craft_res.alerts.len(), 1);
        assert_eq!(craft_res.alerts[0].tag.as_deref(), Some("Craft"));
        assert!(craft_res.statuses[&2].met);
    }

    #[test]
    fn secs_until_next_utc_hour_bounds_cleanly() {
        let mid = Utc.with_ymd_and_hms(2026, 12, 22, 12, 30, 0).unwrap();
        assert_eq!(secs_until_next_utc_hour(mid), 1_802);

        let exact = Utc.with_ymd_and_hms(2026, 12, 22, 12, 0, 0).unwrap();
        assert_eq!(secs_until_next_utc_hour(exact), 3_602);
    }
}

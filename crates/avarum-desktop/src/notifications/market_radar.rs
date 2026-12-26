//! Live SSE Market radar alert evaluators for demand squeezes, abrupt supply
//! dumps, and newly detected public challenge leagues.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use avarum_core::api::LeagueInfo;
use avarum_core::push::PushSeverity;
pub use avarum_core::shocks::{
    DislocationKind as RadarKind, new_league_dedupe_key, qualifies_for_alert, shock_dedupe_key,
};
use avarum_core::shocks::{DumpRow, ShockRow, ShocksBoard, alert_push_severity};
use avarum_core::{Game, is_permanent_league};

use crate::config::NotificationCategory;
use crate::format::{format_amount, format_signed_percent};
use crate::notifications::{
    MetricTone, NotificationAction, NotificationMetric, NotificationNavTarget, NotificationRequest,
    NotificationSeverity,
};
use crate::routes::ToolId;

/// Bus-level deduplication window per `(game, league, kind, market_id, hour)`.
const SHOCK_ALERT_COOLDOWN: Duration = Duration::from_hours(24);

/// Bus-level deduplication window per newly detected public challenge league.
const NEW_LEAGUE_COOLDOWN: Duration = Duration::from_hours(24 * 7);

/// Maximum `(game, league, kind, market_id, hour)` keys retained in local seen-hour history.
const MAX_SEEN_HOURS: usize = 512;

/// Resolves severity for a qualifying market dislocation (`Critical` for extreme
/// moves, otherwise `Opportunity`).
pub fn alert_severity(recent_divines: f64, score: f64) -> NotificationSeverity {
    match alert_push_severity(recent_divines, score) {
        PushSeverity::Critical => NotificationSeverity::Critical,
        _ => NotificationSeverity::Opportunity,
    }
}

struct DislocationAlert<'a> {
    game: Game,
    league: &'a str,
    kind: RadarKind,
    market: &'a avarum_core::exchange::ResolvedMarket,
    hour: i64,
    recent_divines: f64,
    vol_ratio: f64,
    price_change: f64,
    score: f64,
}

fn build_market_dislocation_request(params: &DislocationAlert<'_>) -> NotificationRequest {
    let severity = alert_severity(params.recent_divines, params.score);
    let metric_tone = match params.kind {
        RadarKind::Squeeze => MetricTone::Profit,
        RadarKind::Dump => MetricTone::Loss,
    };
    let mut req = NotificationRequest::interactive(
        NotificationCategory::Market,
        severity,
        params.market.item.clone(),
    )
    .with_tag(params.kind.tag_label())
    .with_summary(format!(
        "{} · {} div · {:.1}x vol",
        params.market.pricing,
        format_amount(params.recent_divines),
        params.vol_ratio,
    ))
    .with_metric(NotificationMetric::new(
        format_signed_percent(params.price_change),
        metric_tone,
    ))
    .with_action(NotificationAction::navigate(
        "open-shocks",
        "Open Shocks",
        NotificationNavTarget {
            game: Some(params.game),
            league: Some(params.league.to_owned()),
            tool: ToolId::Shocks,
            focus_market_id: Some(params.market.id),
            focus_position_id: None,
            focus_order_id: None,
        },
    ))
    .with_dedupe(
        shock_dedupe_key(
            params.game,
            params.league,
            params.kind,
            params.market.id,
            params.hour,
        ),
        SHOCK_ALERT_COOLDOWN,
    );

    if let Some(icon) = params.market.item_icon.as_deref() {
        req = req.with_icon(icon);
    }
    req
}

fn build_squeeze_notification(game: Game, league: &str, row: &ShockRow) -> NotificationRequest {
    build_market_dislocation_request(&DislocationAlert {
        game,
        league,
        kind: RadarKind::Squeeze,
        market: &row.market,
        hour: row.hour,
        recent_divines: row.recent_divines,
        vol_ratio: row.vol_ratio,
        price_change: row.price_change,
        score: row.score,
    })
}

fn build_dump_notification(game: Game, league: &str, row: &DumpRow) -> NotificationRequest {
    build_market_dislocation_request(&DislocationAlert {
        game,
        league,
        kind: RadarKind::Dump,
        market: &row.market,
        hour: row.hour,
        recent_divines: row.recent_divines,
        vol_ratio: row.vol_ratio,
        price_change: row.price_change,
        score: row.score,
    })
}

fn build_new_league_notification(game: Game, league_name: &str) -> NotificationRequest {
    NotificationRequest::interactive(
        NotificationCategory::Market,
        NotificationSeverity::Info,
        format!("New league live: {league_name}"),
    )
    .with_summary(game.label())
    .with_action(NotificationAction::navigate(
        "switch-league",
        "Switch",
        NotificationNavTarget {
            game: Some(game),
            league: Some(league_name.to_owned()),
            tool: ToolId::Exchange,
            focus_market_id: None,
            focus_position_id: None,
            focus_order_id: None,
        },
    ))
    .with_dedupe(
        new_league_dedupe_key(game, league_name),
        NEW_LEAGUE_COOLDOWN,
    )
}

type SeenHourKey = (Game, String, RadarKind, i64, i64);

/// Stateful pure diff evaluator for live [`ShocksBoard`] SSE updates.
///
/// Seeds baseline state on the first board received after boot, reconnect/resync,
/// or `(game, league)` change without emitting historical notifications. On
/// subsequent updates for the same scope, emits alerts only for newly entered
/// qualifying squeezes and abrupt (`!downtrend`) supply dumps while preventing
/// the same `(game, league, kind, market_id, hour)` from ever re-firing.
#[derive(Debug, Default)]
pub struct ShocksRadarEvaluator {
    scope: Option<(Game, String)>,
    seeded: bool,
    active_qualifying: HashSet<(RadarKind, i64)>,
    seen_hours: HashSet<SeenHourKey>,
    seen_order: VecDeque<SeenHourKey>,
}

impl ShocksRadarEvaluator {
    /// Marks the evaluator unseeded so the next fetched board establishes a fresh
    /// baseline without emitting alerts (used on SSE reconnect/resync or toggle-on).
    ///
    /// Preserves `seen_hours` so a reconnect can never re-fire an already-seen hour.
    pub fn reset_baseline(&mut self) {
        self.seeded = false;
        self.active_qualifying.clear();
    }

    fn record_seen_hour(
        &mut self,
        game: Game,
        league: &str,
        kind: RadarKind,
        market_id: i64,
        hour: i64,
    ) -> bool {
        let key = (game, league.to_owned(), kind, market_id, hour);
        if !self.seen_hours.insert(key.clone()) {
            return false;
        }
        self.seen_order.push_back(key);
        while self.seen_order.len() > MAX_SEEN_HOURS {
            if let Some(evicted) = self.seen_order.pop_front() {
                self.seen_hours.remove(&evicted);
            }
        }
        true
    }

    /// Evaluates `board` for `(game, league)` and returns any newly triggered
    /// high-conviction squeeze or abrupt supply-dump notifications ordered from
    /// highest to lowest conviction (`Critical` before `Opportunity`, then score
    /// descending, then 4h Divine volume descending).
    ///
    /// Callers pushing a multi-alert burst into a FIFO-evicting, History-prepending
    /// [`crate::notifications::NotificationBus`] should emit in reverse order
    /// (`alerts.into_iter().rev()`) so the highest-conviction alert lands on top
    /// and wins coalesced HUD audio.
    pub fn evaluate(
        &mut self,
        game: Game,
        league: &str,
        board: &ShocksBoard,
    ) -> Vec<NotificationRequest> {
        let same_scope = self
            .scope
            .as_ref()
            .is_some_and(|(g, lg)| *g == game && lg == league);
        if !same_scope {
            self.scope = Some((game, league.to_owned()));
            self.seeded = false;
            self.active_qualifying.clear();
        }

        let mut current_active = HashSet::new();
        let mut qualifying_squeezes = Vec::new();
        let mut qualifying_dumps = Vec::new();

        for row in &board.rows {
            if qualifies_for_alert(row.recent_divines, row.score) {
                current_active.insert((RadarKind::Squeeze, row.market.id));
                qualifying_squeezes.push(row);
            }
        }
        for row in &board.dumps {
            if !row.downtrend && qualifies_for_alert(row.recent_divines, row.score) {
                current_active.insert((RadarKind::Dump, row.market.id));
                qualifying_dumps.push(row);
            }
        }

        if !self.seeded {
            for row in qualifying_squeezes {
                self.record_seen_hour(game, league, RadarKind::Squeeze, row.market.id, row.hour);
            }
            for row in qualifying_dumps {
                self.record_seen_hour(game, league, RadarKind::Dump, row.market.id, row.hour);
            }
            self.active_qualifying = current_active;
            self.seeded = true;
            return Vec::new();
        }

        let mut ranked: Vec<(u8, f64, f64, i64, NotificationRequest)> = Vec::new();
        for row in qualifying_squeezes {
            let entry = (RadarKind::Squeeze, row.market.id);
            let is_new_hour =
                self.record_seen_hour(game, league, RadarKind::Squeeze, row.market.id, row.hour);
            if !self.active_qualifying.contains(&entry) && is_new_hour {
                let req = build_squeeze_notification(game, league, row);
                let sev_rank = u8::from(req.severity == NotificationSeverity::Critical);
                ranked.push((sev_rank, row.score, row.recent_divines, row.market.id, req));
            }
        }
        for row in qualifying_dumps {
            let entry = (RadarKind::Dump, row.market.id);
            let is_new_hour =
                self.record_seen_hour(game, league, RadarKind::Dump, row.market.id, row.hour);
            if !self.active_qualifying.contains(&entry) && is_new_hour {
                let req = build_dump_notification(game, league, row);
                let sev_rank = u8::from(req.severity == NotificationSeverity::Critical);
                ranked.push((sev_rank, row.score, row.recent_divines, row.market.id, req));
            }
        }

        ranked.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| a.3.cmp(&b.3))
        });

        self.active_qualifying = current_active;
        ranked.into_iter().map(|(_, _, _, _, req)| req).collect()
    }
}

/// Pure tracker detecting newly appearing public challenge leagues on
/// `BoardEventKind::Leagues` SSE updates without emitting on boot or resync.
#[derive(Debug, Default)]
pub struct NewLeagueTracker {
    seeded: bool,
    known_leagues: HashSet<(Game, String)>,
}

impl NewLeagueTracker {
    /// Resets baseline seeding (called on `ApiClient` change or SSE reconnect/resync)
    /// while retaining previously seen leagues so no known league can ever re-fire.
    pub fn reset_baseline(&mut self) {
        self.seeded = false;
    }

    /// Returns `true` when `league` is an active, non-permanent public challenge league.
    pub fn is_public_challenge_league(league: &LeagueInfo) -> bool {
        let name = league.name.trim();
        !name.is_empty() && league.ended_at.is_none() && !is_permanent_league(name)
    }

    /// Evaluates the latest `/api/v1/leagues` snapshot and returns notifications for
    /// any brand-new non-permanent public challenge league belonging to `active_game`.
    pub fn evaluate(
        &mut self,
        active_game: Game,
        leagues: &[LeagueInfo],
    ) -> Vec<NotificationRequest> {
        if leagues.is_empty() {
            return Vec::new();
        }

        if !self.seeded {
            for lg in leagues {
                if Self::is_public_challenge_league(lg) {
                    self.known_leagues
                        .insert((lg.game, lg.name.trim().to_owned()));
                }
            }
            self.seeded = true;
            return Vec::new();
        }

        let mut alerts = Vec::new();
        for lg in leagues {
            if !Self::is_public_challenge_league(lg) {
                continue;
            }
            let name = lg.name.trim().to_owned();
            if self.known_leagues.insert((lg.game, name.clone())) && lg.game == active_game {
                alerts.push(build_new_league_notification(active_game, &name));
            }
        }
        alerts
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::Realm;
    use avarum_core::exchange::ResolvedMarket;
    use avarum_core::pricing::{Orientation, PricingCurrency, Side};

    use super::*;
    use crate::notifications::{NotificationActionKind, NotificationInteraction};

    fn sample_market(id: i64, item: &str, icon: Option<&str>) -> ResolvedMarket {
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
            item_icon: icon.map(str::to_owned),
            pricing_icon: None,
        }
    }

    fn sample_squeeze(
        id: i64,
        item: &str,
        hour: i64,
        recent_divines: f64,
        price_change: f64,
        score: f64,
    ) -> ShockRow {
        ShockRow {
            market: sample_market(id, item, Some("icon-squeeze.png")),
            hour,
            recent_divines,
            recent_vol: 1_000.0,
            baseline_vol: 300.0,
            vol_ratio: 3.3,
            recent_stock: 100.0,
            baseline_stock: 250.0,
            stock_ratio: 0.4,
            recent_price: 124.1,
            baseline_price: 100.0,
            price_change,
            score,
        }
    }

    fn sample_dump(
        id: i64,
        item: &str,
        hour: i64,
        recent_divines: f64,
        price_change: f64,
        score: f64,
        downtrend: bool,
    ) -> DumpRow {
        DumpRow {
            market: sample_market(id, item, Some("icon-dump.png")),
            hour,
            recent_divines,
            recent_vol: 1_200.0,
            baseline_vol: 350.0,
            vol_ratio: 3.4,
            recent_stock: 400.0,
            baseline_stock: 150.0,
            stock_ratio: 2.67,
            recent_price: 81.6,
            baseline_price: 100.0,
            price_change,
            baseline_trend: if downtrend { -0.25 } else { 0.02 },
            downtrend,
            score,
        }
    }

    fn board_with(rows: Vec<ShockRow>, dumps: Vec<DumpRow>) -> ShocksBoard {
        ShocksBoard {
            enough: true,
            opens: None,
            newest_hour: Some(1_700_000_000),
            rows,
            dumps,
        }
    }

    fn sample_league(id: i64, game: Game, name: &str, ended_at: Option<i64>) -> LeagueInfo {
        LeagueInfo {
            id,
            game,
            realm: Realm::Pc,
            name: name.to_owned(),
            started_at: Some(1_700_000_000),
            last_seen_at: Some(1_700_003_600),
            ended_at,
            rated_markets: 120,
        }
    }

    #[test]
    fn thresholds_and_severity_escalation_follow_owner_rules() {
        assert!(!qualifies_for_alert(9.99, 10.0));
        assert!(!qualifies_for_alert(15.0, 5.99));
        assert!(!qualifies_for_alert(f64::NAN, 10.0));
        assert!(!qualifies_for_alert(15.0, f64::INFINITY));
        assert!(qualifies_for_alert(10.0, 6.0));

        assert_eq!(alert_severity(10.0, 6.0), NotificationSeverity::Opportunity);
        assert_eq!(
            alert_severity(24.9, 20.0),
            NotificationSeverity::Opportunity
        );
        assert_eq!(
            alert_severity(30.0, 14.9),
            NotificationSeverity::Opportunity
        );
        assert_eq!(alert_severity(25.0, 15.0), NotificationSeverity::Critical);
    }

    #[test]
    fn shocks_evaluator_seeds_silently_and_emits_only_newly_entered_qualifying_signals() {
        let mut eval = ShocksRadarEvaluator::default();

        // Boot seed: historical qualifying squeeze & dump must NOT emit.
        let seed_board = board_with(
            vec![sample_squeeze(1, "Divine Orb", 1000, 18.0, 0.241, 9.5)],
            vec![sample_dump(
                2,
                "Fracturing Orb",
                1000,
                14.0,
                -0.184,
                8.2,
                false,
            )],
        );
        assert_eq!(eval.evaluate(Game::Poe1, "Mirage", &seed_board), Vec::new());

        // Subsequent SSE event:
        // - market 1 still squeezing -> no repeat
        // - market 3 newly entered squeeze (Opportunity) -> EMIT
        // - market 4 below div threshold -> skip
        // - market 5 abrupt extreme dump (Critical) -> EMIT
        // - market 6 secular downtrend dump -> skip
        let next_board = board_with(
            vec![
                sample_squeeze(1, "Divine Orb", 4600, 20.0, 0.26, 10.0),
                sample_squeeze(3, "Awakened Sextant", 4600, 12.5, 0.241, 7.5),
                sample_squeeze(4, "Low Vol Orb", 4600, 5.0, 0.30, 12.0),
            ],
            vec![
                sample_dump(2, "Fracturing Orb", 4600, 14.0, -0.184, 8.2, false),
                sample_dump(5, "Veiled Orb", 4600, 32.0, -0.225, 18.0, false),
                sample_dump(6, "Fading Scarab", 4600, 40.0, -0.25, 22.0, true),
            ],
        );
        let alerts = eval.evaluate(Game::Poe1, "Mirage", &next_board);
        assert_eq!(alerts.len(), 2);

        // Highest-conviction Critical alert ranks first regardless of squeeze vs dump kind.
        let dump = &alerts[0];
        assert_eq!(dump.category, NotificationCategory::Market);
        assert_eq!(dump.tag.as_deref(), Some("Dump"));
        assert_eq!(dump.severity, NotificationSeverity::Critical);
        assert_eq!(dump.title, "Veiled Orb");
        assert_eq!(dump.icon.as_deref(), Some("icon-dump.png"));
        assert_eq!(
            dump.metric,
            Some(NotificationMetric::new("−22.5%", MetricTone::Loss))
        );
        assert_eq!(
            dump.dedupe_key.as_deref(),
            Some("market:poe1:Mirage:dump:5:4600")
        );
        assert!(matches!(
            &dump.actions[0].kind,
            NotificationActionKind::Navigate(NotificationNavTarget {
                game: Some(Game::Poe1),
                league: Some(lg),
                tool: ToolId::Shocks,
                focus_market_id: Some(5),
                ..
            }) if lg == "Mirage"
        ));

        let squeeze = &alerts[1];
        assert_eq!(squeeze.category, NotificationCategory::Market);
        assert_eq!(squeeze.tag.as_deref(), Some("Squeeze"));
        assert_eq!(squeeze.severity, NotificationSeverity::Opportunity);
        assert_eq!(squeeze.interaction, NotificationInteraction::Interactive);
        assert_eq!(squeeze.title, "Awakened Sextant");
        assert_eq!(squeeze.icon.as_deref(), Some("icon-squeeze.png"));
        assert_eq!(
            squeeze.metric,
            Some(NotificationMetric::new("+24.1%", MetricTone::Profit))
        );
        assert_eq!(
            squeeze.dedupe_key.as_deref(),
            Some("market:poe1:Mirage:squeeze:3:4600")
        );
        assert!(matches!(
            &squeeze.actions[0].kind,
            NotificationActionKind::Navigate(NotificationNavTarget {
                game: Some(Game::Poe1),
                league: Some(lg),
                tool: ToolId::Shocks,
                focus_market_id: Some(3),
                ..
            }) if lg == "Mirage"
        ));
    }

    #[test]
    fn shocks_evaluator_never_refires_same_hour_and_re_seeds_on_switch_or_resync() {
        let mut eval = ShocksRadarEvaluator::default();
        assert_eq!(
            eval.evaluate(Game::Poe1, "Mirage", &board_with(vec![], vec![])),
            Vec::new()
        );

        // Market 7 triggers at hour 4600.
        let trig = board_with(
            vec![sample_squeeze(7, "Mirror Shard", 4600, 15.0, 0.12, 8.0)],
            vec![],
        );
        assert_eq!(eval.evaluate(Game::Poe1, "Mirage", &trig).len(), 1);

        // Market 7 briefly leaves, then returns with the exact SAME hour 4600 -> suppressed.
        assert_eq!(
            eval.evaluate(Game::Poe1, "Mirage", &board_with(vec![], vec![])),
            Vec::new()
        );
        assert_eq!(eval.evaluate(Game::Poe1, "Mirage", &trig), Vec::new());

        // Market 7 returns at a NEW hour 8200 after having left -> allowed.
        let new_hour = board_with(
            vec![sample_squeeze(7, "Mirror Shard", 8200, 15.0, 0.14, 8.5)],
            vec![],
        );
        assert_eq!(
            eval.evaluate(Game::Poe1, "Mirage", &board_with(vec![], vec![])),
            Vec::new()
        );
        assert_eq!(eval.evaluate(Game::Poe1, "Mirage", &new_hour).len(), 1);

        // Reconnect resync resets baseline so existing rows on the next board do not emit.
        eval.reset_baseline();
        let after_resync = board_with(
            vec![sample_squeeze(
                8,
                "Hinekora's Lock",
                11_800,
                50.0,
                0.30,
                20.0,
            )],
            vec![],
        );
        assert_eq!(
            eval.evaluate(Game::Poe1, "Mirage", &after_resync),
            Vec::new()
        );

        // Switching league or game re-seeds silently without flooding historical rows.
        let other_league = board_with(
            vec![sample_squeeze(9, "Exalted Orb", 11_800, 20.0, 0.18, 9.0)],
            vec![],
        );
        assert_eq!(
            eval.evaluate(Game::Poe2, "Dawn of the Hunt", &other_league),
            Vec::new()
        );
    }

    #[test]
    fn shocks_evaluator_records_continuous_hours_and_ranks_bursts_by_conviction() {
        let mut eval = ShocksRadarEvaluator::default();
        // Seed with market 10 already active at hour H1 = 1000.
        let h1 = board_with(
            vec![sample_squeeze(10, "Sacred Orb", 1000, 14.0, 0.12, 7.5)],
            vec![],
        );
        assert_eq!(eval.evaluate(Game::Poe1, "Mirage", &h1), Vec::new());

        // Market 10 stays continuously active at hour H2 = 4600 -> does not emit,
        // AND must still record H2 in `seen_hours`.
        let h2 = board_with(
            vec![sample_squeeze(10, "Sacred Orb", 4600, 14.0, 0.15, 8.0)],
            vec![],
        );
        assert_eq!(eval.evaluate(Game::Poe1, "Mirage", &h2), Vec::new());

        // Market 10 dips below threshold, then returns on the exact same H2 -> still suppressed.
        assert_eq!(
            eval.evaluate(Game::Poe1, "Mirage", &board_with(vec![], vec![])),
            Vec::new()
        );
        assert_eq!(eval.evaluate(Game::Poe1, "Mirage", &h2), Vec::new());

        // Multi-row burst: Critical ranks above Opportunity regardless of kind,
        // then higher score, then higher recent_divines.
        let burst = board_with(
            vec![
                sample_squeeze(20, "Opp High Div", 8200, 30.0, 0.20, 10.0),
                sample_squeeze(21, "Opp Low Div", 8200, 12.0, 0.20, 10.0),
                sample_squeeze(22, "Crit Squeeze", 8200, 28.0, 0.35, 16.0),
            ],
            vec![
                sample_dump(23, "Crit Dump Top", 8200, 35.0, -0.30, 22.0, false),
                sample_dump(24, "Opp Dump Mid", 8200, 18.0, -0.18, 12.0, false),
            ],
        );
        let ordered: Vec<String> = eval
            .evaluate(Game::Poe1, "Mirage", &burst)
            .into_iter()
            .map(|r| r.title)
            .collect();
        assert_eq!(
            ordered,
            vec![
                "Crit Dump Top",
                "Crit Squeeze",
                "Opp Dump Mid",
                "Opp High Div",
                "Opp Low Div",
            ]
        );
    }

    #[test]
    fn new_league_tracker_seeds_silently_filters_permanent_and_emits_once() {
        let mut tracker = NewLeagueTracker::default();

        // Empty list does not prematurely seed.
        assert_eq!(tracker.evaluate(Game::Poe1, &[]), Vec::new());

        // Boot load seeds both games silently.
        let boot = vec![
            sample_league(1, Game::Poe1, "Standard", None),
            sample_league(2, Game::Poe1, "Mirage", None),
            sample_league(3, Game::Poe2, "Standard", None),
            sample_league(4, Game::Poe2, "Dawn of the Hunt", None),
        ];
        assert_eq!(tracker.evaluate(Game::Poe1, &boot), Vec::new());

        // Subsequent SSE update adds a permanent league, an ended league, a PoE 2 league,
        // and a brand-new PoE 1 challenge league -> only the new PoE 1 challenge league fires.
        let mut updated = boot;
        updated.push(sample_league(5, Game::Poe1, "Hardcore", None));
        updated.push(sample_league(
            6,
            Game::Poe1,
            "Old Ended",
            Some(1_700_000_000),
        ));
        updated.push(sample_league(7, Game::Poe2, "Fate of the Vaal", None));
        updated.push(sample_league(8, Game::Poe1, "Settlers 2", None));

        let alerts = tracker.evaluate(Game::Poe1, &updated);
        assert_eq!(alerts.len(), 1);
        let alert = &alerts[0];
        assert_eq!(alert.category, NotificationCategory::Market);
        assert_eq!(alert.severity, NotificationSeverity::Info);
        assert_eq!(alert.title, "New league live: Settlers 2");
        assert_eq!(alert.summary.as_deref(), Some("PoE 1"));
        assert_eq!(
            alert.dedupe_key.as_deref(),
            Some("market:new-league:poe1:Settlers 2")
        );
        assert!(matches!(
            &alert.actions[0].kind,
            NotificationActionKind::Navigate(NotificationNavTarget {
                game: Some(Game::Poe1),
                league: Some(lg),
                tool: ToolId::Exchange,
                focus_market_id: None,
                ..
            }) if lg == "Settlers 2"
        ));

        // Repeating the same list never re-fires, even after reset_baseline (reconnect/resync).
        assert_eq!(tracker.evaluate(Game::Poe1, &updated), Vec::new());
        tracker.reset_baseline();
        updated.push(sample_league(9, Game::Poe1, "While Offline", None));
        assert_eq!(tracker.evaluate(Game::Poe1, &updated), Vec::new());
    }
}

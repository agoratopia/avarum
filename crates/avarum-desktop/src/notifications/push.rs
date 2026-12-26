//! Non-blocking outbound mobile push sink (`ntfy`) for `avarum-desktop`.
//!
//! Routes high-conviction notifications from [`super::NotificationBus`] to the user's
//! iPhone via `ntfy` (`https://ntfy.sh` by default or any self-hosted `ntfy` server)
//! without blocking UI rendering, honoring delivery policy (`WhenUnfocused`, `WhenAfk`,
//! `Always`), minimum severity, per-category `push` toggles, DND, and feed/game-aware
//! desktop<->server `Market` deduplication when 24/7 server push is enabled.

use std::time::Duration;

use avarum_core::Game;
use avarum_core::push::{
    NtfyValidationError, PushMessage, PushPriority, PushSeverity, build_ntfy_json_payload,
    classify_ntfy_http_status, normalize_ntfy_token, normalize_ntfy_topic, parse_ntfy_endpoint,
};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, USER_AGENT};
use tokio::sync::{mpsc, watch};

use crate::config::{
    NotificationCategory, NotificationConfig, PushDeliveryPolicy, PushNotificationConfig,
};
use crate::notifications::{
    DeliveryOverride, NotificationRequest, NotificationSeverity, PlayerDeliveryContext,
};

const PUSH_QUEUE_CAPACITY: usize = 32;
const PUSH_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PUSH_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Converts desktop [`NotificationSeverity`] into the shared ordered [`PushSeverity`].
pub const fn severity_to_push_severity(severity: NotificationSeverity) -> PushSeverity {
    match severity {
        NotificationSeverity::Info => PushSeverity::Info,
        NotificationSeverity::Opportunity => PushSeverity::Opportunity,
        NotificationSeverity::Warning => PushSeverity::Warning,
        NotificationSeverity::Critical => PushSeverity::Critical,
    }
}

enum MarketDedupeTarget {
    NewLeague(Game),
    Dislocation(Game),
}

fn parse_market_dedupe_target(dedupe_key: Option<&str>) -> Option<MarketDedupeTarget> {
    let key = dedupe_key?;
    if let Some(rest) = key.strip_prefix("market:new-league:") {
        let game_slug = rest.split(':').next()?;
        return game_slug
            .parse::<Game>()
            .ok()
            .map(MarketDedupeTarget::NewLeague);
    }
    if let Some(rest) = key.strip_prefix("market:") {
        let mut parts = rest.split(':');
        let game = parts.next()?.parse::<Game>().ok()?;
        let _league = parts.next()?;
        let kind = parts.next()?;
        if matches!(kind, "squeeze" | "dump") {
            return Some(MarketDedupeTarget::Dislocation(game));
        }
    }
    None
}

fn server_covers_market_alert(
    req: &NotificationRequest,
    push_cfg: &PushNotificationConfig,
    server_connected: bool,
) -> bool {
    if !push_cfg.server_24x7_enabled
        || !server_connected
        || req.category != NotificationCategory::Market
    {
        return false;
    }
    match parse_market_dedupe_target(req.dedupe_key.as_deref()) {
        Some(MarketDedupeTarget::NewLeague(game)) => {
            push_cfg.server_notify_new_leagues && push_cfg.server_games.contains(&game)
        }
        Some(MarketDedupeTarget::Dislocation(game)) => {
            push_cfg.server_notify_shocks
                && push_cfg.server_games.contains(&game)
                && severity_to_push_severity(req.severity) >= push_cfg.min_severity
        }
        None => false,
    }
}

/// Pure routing gate deciding whether `req` should be dispatched as a mobile push.
///
/// Runs independently of desktop `suppress_when_afk` and mid-map HUD batching so a user
/// who mutes desktop popups/audio while AFK still receives urgent mobile pushes on their
/// phone. Newly detected public challenge leagues (`market:new-league:*`) are exempt from
/// `min_severity` to match 24/7 server new-league alerts.
pub fn should_send_mobile_push(
    req: &NotificationRequest,
    cfg: &NotificationConfig,
    main_focused: bool,
    activity: PlayerDeliveryContext,
    server_connected: bool,
) -> bool {
    if req.preview_overrides.is_some()
        || req.delivery != DeliveryOverride::Auto
        || !req.record_in_history
    {
        return false;
    }

    let push_cfg = &cfg.push;
    if !cfg.enabled || !push_cfg.enabled {
        return false;
    }

    let cat = cfg.category_prefs(req.category);
    if !cat.enabled || !cat.push {
        return false;
    }

    if cfg.dnd && !req.bypass_dnd {
        return false;
    }

    let is_new_league = matches!(
        parse_market_dedupe_target(req.dedupe_key.as_deref()),
        Some(MarketDedupeTarget::NewLeague(_))
    );
    if !is_new_league && severity_to_push_severity(req.severity) < push_cfg.min_severity {
        return false;
    }

    // Avoid duplicate Market alerts only when 24/7 server push actually covers this exact feed + game.
    if server_covers_market_alert(req, push_cfg, server_connected) {
        return false;
    }

    let policy_ok = match push_cfg.delivery_policy {
        PushDeliveryPolicy::Always => true,
        PushDeliveryPolicy::WhenUnfocused => !main_focused,
        PushDeliveryPolicy::WhenAfk => activity.afk,
    };
    if !policy_ok {
        return false;
    }

    parse_ntfy_endpoint(&push_cfg.ntfy_base_url, false).is_ok()
        && normalize_ntfy_topic(&push_cfg.ntfy_topic).is_ok()
}

/// Formats a desktop [`NotificationRequest`] into a concise, secret-free [`PushMessage`]
/// tuned for iOS `ntfy` banners.
pub fn build_push_message(req: &NotificationRequest) -> PushMessage {
    let title = match req.metric.as_ref() {
        Some(m) if !m.value.trim().is_empty() => {
            format!("{} · {}", req.title.trim(), m.value.trim())
        }
        _ => req.title.trim().to_owned(),
    };

    let tag_label = req
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| req.category.label());

    let body = match req
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(summary) => format!("{tag_label} · {summary}"),
        None => tag_label.to_owned(),
    };

    let is_new_league = matches!(
        parse_market_dedupe_target(req.dedupe_key.as_deref()),
        Some(MarketDedupeTarget::NewLeague(_))
    );

    let mut tags = Vec::with_capacity(2);
    if is_new_league {
        tags.push("sparkles".to_owned());
    } else if let Some(tag) = req.tag.as_deref() {
        if tag.eq_ignore_ascii_case("squeeze") {
            tags.push("chart_with_upwards_trend".to_owned());
        } else if tag.eq_ignore_ascii_case("dump") {
            tags.push("chart_with_downwards_trend".to_owned());
        }
    }
    if tags.is_empty() {
        let cat_tag = match req.category {
            NotificationCategory::Watchlist => "bell",
            NotificationCategory::Orders => "scales",
            NotificationCategory::Trade => "coin",
            NotificationCategory::Filter => "funnel",
            NotificationCategory::Market => "chart_with_upwards_trend",
            NotificationCategory::Bosses => "crossed_swords",
            NotificationCategory::System => "gear",
        };
        tags.push(cat_tag.to_owned());
    }
    if req.severity == NotificationSeverity::Critical {
        tags.push("rotating_light".to_owned());
    } else if req.severity == NotificationSeverity::Warning {
        tags.push("warning".to_owned());
    }

    let priority = if is_new_league {
        PushPriority::Default
    } else {
        severity_to_push_severity(req.severity).default_priority()
    };

    PushMessage {
        title,
        body,
        priority,
        tags,
        dedupe_key: req.dedupe_key.clone(),
    }
}

struct PushDispatchJob {
    base_url: String,
    topic: String,
    token: Option<String>,
    message: PushMessage,
}

/// Non-blocking handle to the background mobile push worker task.
#[derive(Clone)]
pub struct DesktopPushWorker {
    tx: mpsc::Sender<PushDispatchJob>,
}

impl DesktopPushWorker {
    /// Spawns a bounded background worker task that delivers queued `ntfy` pushes
    /// until `shutdown` signals `true` or all handles are dropped.
    pub fn spawn(shutdown: watch::Receiver<bool>) -> Self {
        Self::spawn_inner(shutdown, false).0
    }

    #[cfg(test)]
    fn spawn_with_handle(
        shutdown: watch::Receiver<bool>,
        allow_private_endpoints: bool,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        Self::spawn_inner(shutdown, allow_private_endpoints)
    }

    fn spawn_inner(
        mut shutdown: watch::Receiver<bool>,
        #[cfg_attr(not(test), allow(unused_variables))] allow_private_endpoints: bool,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        let (tx, mut rx) = mpsc::channel::<PushDispatchJob>(PUSH_QUEUE_CAPACITY);
        let handle = tokio::spawn(async move {
            let Ok(http) = build_ntfy_http_client() else {
                tracing::warn!("failed to initialize desktop ntfy HTTP client");
                return;
            };
            loop {
                let job = tokio::select! {
                    maybe_job = rx.recv() => match maybe_job {
                        Some(j) => j,
                        None => break,
                    },
                    res = shutdown.changed() => {
                        if res.is_err() || *shutdown.borrow() {
                            break;
                        }
                        continue;
                    }
                };
                tokio::select! {
                    res = async {
                        #[cfg(test)]
                        if allow_private_endpoints {
                            let endpoint = parse_ntfy_endpoint(&job.base_url, true)
                                .map_err(|e| e.to_string())?
                                .publish_url;
                            return publish_ntfy_to_endpoint(
                                &http,
                                &endpoint,
                                &job.topic,
                                job.token.as_deref(),
                                &job.message,
                            )
                            .await;
                        }
                        publish_ntfy(
                            &http,
                            &job.base_url,
                            &job.topic,
                            job.token.as_deref(),
                            &job.message,
                        )
                        .await
                    } => {
                        if let Err(err) = res {
                            tracing::warn!(error = %err, "desktop mobile push delivery failed");
                        }
                    }
                    res = shutdown.changed() => {
                        if res.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                }
            }
        });
        (Self { tx }, handle)
    }

    /// Attempts to enqueue `req` for outbound `ntfy` delivery without blocking the UI.
    pub fn try_enqueue(&self, cfg: &PushNotificationConfig, req: &NotificationRequest) {
        let job = PushDispatchJob {
            base_url: cfg.ntfy_base_url.clone(),
            topic: cfg.ntfy_topic.clone(),
            token: (!cfg.ntfy_token.trim().is_empty()).then(|| cfg.ntfy_token.clone()),
            message: build_push_message(req),
        };
        if let Err(err) = self.tx.try_send(job) {
            tracing::warn!(error = %err, "desktop push queue full or closed; dropping notification");
        }
    }
}

fn build_ntfy_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(PUSH_CONNECT_TIMEOUT)
        .timeout(PUSH_REQUEST_TIMEOUT)
        .user_agent(format!("avarum/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "Could not initialize the push notification network client.".to_owned())
}

async fn publish_ntfy(
    http: &reqwest::Client,
    base_url: &str,
    topic: &str,
    token: Option<&str>,
    msg: &PushMessage,
) -> Result<(), String> {
    let endpoint = parse_ntfy_endpoint(base_url, false)
        .map_err(|e| e.to_string())?
        .publish_url;
    publish_ntfy_to_endpoint(http, &endpoint, topic, token, msg).await
}

async fn publish_ntfy_to_endpoint(
    http: &reqwest::Client,
    endpoint: &str,
    topic: &str,
    token: Option<&str>,
    msg: &PushMessage,
) -> Result<(), String> {
    let clean_token = normalize_ntfy_token(token).map_err(|e| e.to_string())?;
    let payload = build_ntfy_json_payload(topic, msg).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec(&payload)
        .map_err(|_| "Could not encode the push notification payload.".to_owned())?;

    let mut req = http
        .post(endpoint)
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
        .header(
            USER_AGENT,
            HeaderValue::from_static(concat!("avarum/", env!("CARGO_PKG_VERSION"))),
        )
        .body(body);

    if let Some(tok) = clean_token {
        let header = HeaderValue::from_str(&format!("Bearer {tok}"))
            .map_err(|_| NtfyValidationError::InvalidToken.to_string())?;
        req = req.header(AUTHORIZATION, header);
    }

    let resp = req.send().await.map_err(|_| {
        "Could not reach the ntfy server. Check your internet connection and server URL.".to_owned()
    })?;

    if resp.status().is_success() {
        Ok(())
    } else {
        Err(classify_ntfy_http_status(resp.status().as_u16()).to_owned())
    }
}

/// Sends an immediate verification notification directly from `avarum-desktop` to the
/// configured `ntfy` server and topic.
///
/// # Errors
/// Returns a plain-sentence error string suitable for inline display in Settings.
pub async fn send_desktop_test_push(cfg: &PushNotificationConfig) -> Result<String, String> {
    let http = build_ntfy_http_client()?;
    let token = (!cfg.ntfy_token.trim().is_empty()).then_some(cfg.ntfy_token.as_str());
    let msg = PushMessage {
        title: "Avarum desktop push connected".to_owned(),
        body: "Mobile alerts from Avarum are ready for this topic.".to_owned(),
        priority: PushSeverity::Opportunity.default_priority(),
        tags: vec!["white_check_mark".to_owned()],
        dedupe_key: None,
    };
    publish_ntfy(&http, &cfg.ntfy_base_url, &cfg.ntfy_topic, token, &msg).await?;
    Ok("Desktop test notification sent via ntfy.".to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use avarum_core::push::{NtfyJsonPayload, PushPriority};
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::{Json, Router};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;
    use crate::config::CategoryNotificationPrefs;
    use crate::notifications::{MetricTone, NotificationMetric};

    fn enabled_push_cfg() -> NotificationConfig {
        let mut cfg = NotificationConfig::default();
        cfg.push.enabled = true;
        cfg.push.ntfy_base_url = "https://ntfy.test.invalid".to_owned();
        cfg.push.ntfy_topic = "avarum-test123".to_owned();
        cfg.push.delivery_policy = PushDeliveryPolicy::WhenUnfocused;
        cfg.push.min_severity = PushSeverity::Opportunity;
        cfg
    }

    #[allow(clippy::too_many_lines)]
    #[test]
    fn should_send_mobile_push_honors_policy_severity_categories_dnd_and_server_dedupe() {
        let req = NotificationRequest::interactive(
            NotificationCategory::Watchlist,
            NotificationSeverity::Opportunity,
            "Divine Orb hit target",
        )
        .with_metric(NotificationMetric::new("165 c", MetricTone::Profit));

        let mut cfg = enabled_push_cfg();

        // Focused window suppresses WhenUnfocused push; unfocused delivers.
        assert!(!should_send_mobile_push(
            &req,
            &cfg,
            true,
            PlayerDeliveryContext::default(),
            true
        ));
        assert!(should_send_mobile_push(
            &req,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));

        // WhenAfk only fires when AFK - even if desktop suppress_when_afk is also on.
        cfg.push.delivery_policy = PushDeliveryPolicy::WhenAfk;
        assert!(!should_send_mobile_push(
            &req,
            &cfg,
            false,
            PlayerDeliveryContext {
                afk: false,
                suppress_when_afk: true,
                ..PlayerDeliveryContext::default()
            },
            true
        ));
        assert!(should_send_mobile_push(
            &req,
            &cfg,
            false,
            PlayerDeliveryContext {
                afk: true,
                suppress_when_afk: true,
                ..PlayerDeliveryContext::default()
            },
            true
        ));

        // Always delivers even when focused.
        cfg.push.delivery_policy = PushDeliveryPolicy::Always;
        assert!(should_send_mobile_push(
            &req,
            &cfg,
            true,
            PlayerDeliveryContext::default(),
            true
        ));

        // Minimum severity filter blocks Opportunity when set to Warning+,
        // while new-league alerts remain eligible regardless of min_severity.
        cfg.push.min_severity = PushSeverity::Warning;
        assert!(!should_send_mobile_push(
            &req,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));
        let new_league_req = NotificationRequest::interactive(
            NotificationCategory::Market,
            NotificationSeverity::Info,
            "New league live: Settlers 2",
        )
        .with_dedupe(
            "market:new-league:poe1:Settlers 2",
            Duration::from_hours(24),
        );
        assert!(should_send_mobile_push(
            &new_league_req,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));
        cfg.push.min_severity = PushSeverity::Opportunity;

        // Default category prefs keep System & Filter push off until opted in.
        let sys_req = NotificationRequest::click_through(
            NotificationCategory::System,
            NotificationSeverity::Critical,
            "Disconnected",
        );
        assert!(!should_send_mobile_push(
            &sys_req,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));
        cfg.set_category_prefs(
            NotificationCategory::System,
            CategoryNotificationPrefs {
                enabled: true,
                hud: true,
                sound: true,
                push: true,
            },
        );
        assert!(should_send_mobile_push(
            &sys_req,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));

        // 24/7 server push dedupes Market shocks ONLY for games & feeds the server actually covers.
        let poe1_dump = NotificationRequest::interactive(
            NotificationCategory::Market,
            NotificationSeverity::Critical,
            "Veiled Orb",
        )
        .with_dedupe("market:poe1:Mirage:dump:5:4600", Duration::from_hours(24));
        let poe2_dump = NotificationRequest::interactive(
            NotificationCategory::Market,
            NotificationSeverity::Critical,
            "Exalted Orb",
        )
        .with_dedupe("market:poe2:Dawn:dump:9:4600", Duration::from_hours(24));

        cfg.push.server_24x7_enabled = true;
        cfg.push.server_notify_shocks = true;
        cfg.push.server_notify_new_leagues = false;
        cfg.push.server_games = vec![Game::Poe1];

        // Server monitors PoE 1 shocks -> desktop suppresses PoE 1 dump while connected.
        assert!(!should_send_mobile_push(
            &poe1_dump,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));
        // Server does NOT monitor PoE 2 -> desktop still pushes PoE 2 dump.
        assert!(should_send_mobile_push(
            &poe2_dump,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));
        // Server has notify_new_leagues = false -> desktop still pushes new league alert.
        assert!(should_send_mobile_push(
            &new_league_req,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            true
        ));
        // If disconnected from server, desktop fallback still pushes PoE 1 dump.
        assert!(should_send_mobile_push(
            &poe1_dump,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            false
        ));

        // Ephemeral and DND alerts are suppressed unless bypass_dnd is set.
        assert!(!should_send_mobile_push(
            &req.clone().ephemeral(),
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            false
        ));
        cfg.dnd = true;
        assert!(!should_send_mobile_push(
            &req,
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            false
        ));
        assert!(should_send_mobile_push(
            &req.clone().with_bypass_dnd(true),
            &cfg,
            false,
            PlayerDeliveryContext::default(),
            false
        ));
    }

    #[test]
    fn build_push_message_formats_metric_tag_and_priority() {
        let req = NotificationRequest::interactive(
            NotificationCategory::Market,
            NotificationSeverity::Critical,
            "Veiled Orb",
        )
        .with_tag("Dump")
        .with_summary("Chaos Orb · 32 div · 3.4x vol")
        .with_metric(NotificationMetric::new("−22.5%", MetricTone::Loss))
        .with_dedupe("market:poe1:Mirage:dump:5:4600", Duration::from_hours(24));

        let msg = build_push_message(&req);
        assert_eq!(msg.title, "Veiled Orb · −22.5%");
        assert_eq!(msg.body, "Dump · Chaos Orb · 32 div · 3.4x vol");
        assert_eq!(msg.priority, PushPriority::Urgent);
        assert_eq!(
            msg.tags,
            vec!["chart_with_downwards_trend", "rotating_light"]
        );
        assert_eq!(
            msg.dedupe_key.as_deref(),
            Some("market:poe1:Mirage:dump:5:4600")
        );

        let league_req = NotificationRequest::interactive(
            NotificationCategory::Market,
            NotificationSeverity::Info,
            "New league live: Settlers 2",
        )
        .with_summary("PoE 1")
        .with_dedupe(
            "market:new-league:poe1:Settlers 2",
            Duration::from_hours(24),
        );
        let league_msg = build_push_message(&league_req);
        assert_eq!(league_msg.priority, PushPriority::Default);
        assert_eq!(league_msg.tags, vec!["sparkles"]);
    }

    #[tokio::test]
    async fn publish_ntfy_and_routing_reject_private_loopback_and_metadata_endpoints() {
        type CapturedPushes = Arc<Mutex<Vec<(Option<String>, NtfyJsonPayload)>>>;
        let received: CapturedPushes = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/",
                post(
                    |State(rec): State<CapturedPushes>,
                     headers: HeaderMap,
                     Json(payload): Json<NtfyJsonPayload>| async move {
                        let auth = headers
                            .get(AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        rec.lock().await.push((auth, payload));
                        StatusCode::OK
                    },
                ),
            )
            .with_state(received.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let loopback_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let http = build_ntfy_http_client().unwrap();
        let msg = PushMessage {
            title: "Test".to_owned(),
            body: "Body".to_owned(),
            priority: PushPriority::Default,
            tags: vec![],
            dedupe_key: None,
        };
        let req = NotificationRequest::interactive(
            NotificationCategory::Watchlist,
            NotificationSeverity::Opportunity,
            "Divine Orb hit target",
        );

        let disallowed_urls = [
            loopback_url.as_str(),
            "https://127.0.0.1:2586",
            "https://localhost:2586",
            "https://[::1]:2586",
            "https://10.0.0.5",
            "https://172.16.0.1",
            "https://192.168.1.10",
            "https://169.254.169.254",
            "https://100.64.0.1",
            "http://ntfy.test.invalid",
        ];

        for bad_url in disallowed_urls {
            let err = publish_ntfy(&http, bad_url, "avarum-test123", Some("tk_secret"), &msg)
                .await
                .expect_err("private or non-HTTPS ntfy endpoint must be rejected");
            assert!(
                !err.is_empty(),
                "rejection for {bad_url} should return an error message"
            );

            let mut notif_cfg = enabled_push_cfg();
            notif_cfg.push.ntfy_base_url = bad_url.to_owned();
            assert!(
                !should_send_mobile_push(
                    &req,
                    &notif_cfg,
                    false,
                    PlayerDeliveryContext::default(),
                    false
                ),
                "should_send_mobile_push must reject {bad_url}"
            );
        }

        // send_desktop_test_push and production DesktopPushWorker::spawn must also refuse
        // a hand-edited loopback endpoint without touching the local listener.
        let bad_cfg = PushNotificationConfig {
            enabled: true,
            ntfy_base_url: loopback_url,
            ntfy_topic: "avarum-desktest".to_owned(),
            ntfy_token: "tk_desk_123".to_owned(),
            ..PushNotificationConfig::default()
        };
        assert!(send_desktop_test_push(&bad_cfg).await.is_err());

        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        let (worker, worker_handle) = DesktopPushWorker::spawn_with_handle(shutdown_rx, false);
        worker.try_enqueue(&bad_cfg, &req);
        drop(worker);
        tokio::time::timeout(Duration::from_secs(2), worker_handle)
            .await
            .expect("timed out waiting for production DesktopPushWorker drain")
            .expect("DesktopPushWorker task panicked");
        assert!(
            received.lock().await.is_empty(),
            "loopback mock server must not receive any request from production push paths"
        );

        server.abort();
    }

    #[tokio::test]
    async fn publish_ntfy_wire_format_and_worker_deliver_json_to_mock_ntfy_server() {
        type CapturedPushes = Arc<Mutex<Vec<(Option<String>, NtfyJsonPayload)>>>;
        let received: CapturedPushes = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/",
                post(
                    |State(rec): State<CapturedPushes>,
                     headers: HeaderMap,
                     Json(payload): Json<NtfyJsonPayload>| async move {
                        let auth = headers
                            .get(AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        rec.lock().await.push((auth, payload));
                        StatusCode::OK
                    },
                ),
            )
            .with_state(received.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let http = build_ntfy_http_client().unwrap();
        let endpoint = parse_ntfy_endpoint(&url, true).unwrap().publish_url;
        let test_msg = PushMessage {
            title: "Avarum desktop push connected".to_owned(),
            body: "Mobile alerts from Avarum are ready for this topic.".to_owned(),
            priority: PushSeverity::Opportunity.default_priority(),
            tags: vec!["white_check_mark".to_owned()],
            dedupe_key: None,
        };
        publish_ntfy_to_endpoint(
            &http,
            &endpoint,
            "avarum-desktest",
            Some("tk_desk_123"),
            &test_msg,
        )
        .await
        .unwrap();

        let cfg = PushNotificationConfig {
            enabled: true,
            ntfy_base_url: url,
            ntfy_topic: "avarum-desktest".to_owned(),
            ntfy_token: "tk_desk_123".to_owned(),
            ..PushNotificationConfig::default()
        };

        // Exercise the non-blocking DesktopPushWorker queue end to end against the mock server.
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (worker, _worker_handle) = DesktopPushWorker::spawn_with_handle(shutdown_rx, true);
        let req = NotificationRequest::interactive(
            NotificationCategory::Watchlist,
            NotificationSeverity::Opportunity,
            "Divine Orb hit target",
        )
        .with_metric(NotificationMetric::new("165 c", MetricTone::Profit));
        worker.try_enqueue(&cfg, &req);

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if received.lock().await.len() >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("timed out waiting for DesktopPushWorker delivery");

        let captured = received.lock().await;
        assert_eq!(captured.len(), 2);
        assert_eq!(captured[0].0.as_deref(), Some("Bearer tk_desk_123"));
        assert_eq!(captured[0].1.topic, "avarum-desktest");
        assert_eq!(captured[0].1.title, "Avarum desktop push connected");
        assert_eq!(captured[1].0.as_deref(), Some("Bearer tk_desk_123"));
        assert_eq!(captured[1].1.title, "Divine Orb hit target · 165 c");

        let _ = shutdown_tx.send(true);
        server.abort();
    }
}

//! Typed HTTP JSON client with `If-None-Match` `ETag` caching and Server-Sent
//! Events (`/api/v1/events`) streaming for the Avarum API server.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use avarum_core::Venue;
use avarum_core::api::{
    ApiError, BoardEventKind, BoardInvalidationEvent, ExchangeRange, LeaguesResponse,
};
use avarum_core::api::{ExchangeResponse, MarketDetailResponse, SwingsResponse};
use avarum_core::beasts::BeastsBoard;
use avarum_core::best_crafts::{BestCraftsBoard, BestCraftsFilter, CraftVenue};
use avarum_core::cards::CardsBoard;
use avarum_core::conversions::{ConversionsBoard, ReforgeBoard};
use avarum_core::encounters::EncountersBoard;
use avarum_core::encounters::{
    CreateDropSubmissionRequest, DropSubmissionRecord, DropSubmissionsResponse,
    RetractDropSubmissionRequest,
};
use avarum_core::filter_economy::FilterEconomyBoard;
use avarum_core::gambles::GamblesBoard;
use avarum_core::gems::{GemCorruptKind, GemOutcomesResponse, GemsBoards};
use avarum_core::invest::InvestBoard;
use avarum_core::league_curves::PlaybookBoard;
use avarum_core::links::LinksBoard;
use avarum_core::loops::{LoopSort, LoopsBoard};
use avarum_core::poe2_craft_inspector::ModLevelCatalogResponse;
use avarum_core::price_check::PriceIndexResponse;
use avarum_core::pricing::PricingCurrency;
use avarum_core::push::{
    PushChannelDto, PushProviderKind, TestPushRequest, TestPushResponse, UpsertPushChannelRequest,
};
use avarum_core::radar::RadarBoard;
use avarum_core::remnants::RemnantsBoard;
use avarum_core::router::{RouteRateMode, RouteSort, RouterItemsResponse, RouterResponse};
use avarum_core::runeforging::RuneforgingBoard;
use avarum_core::shocks::ShocksBoard;
use avarum_core::spreads::{SpreadSort, SpreadsBoard};
use avarum_core::{
    Game, HEADER_CLIENT_VERSION, HEADER_MIN_CLIENT_VERSION, HEADER_PROTOCOL_VERSION,
    HealthResponse, WIRE_PROTOCOL_VERSION, is_client_version_below_min,
};
use reqwest::StatusCode;
use reqwest::header::{
    ACCEPT, AUTHORIZATION, CONTENT_TYPE, ETAG, HeaderMap, HeaderName, HeaderValue, IF_NONE_MATCH,
    RETRY_AFTER,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::sync::watch;
use url::Url;

use crate::config::normalize_server_url;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const SSE_READ_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CACHE_ENTRIES: usize = 128;
const MAX_API_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const MAX_API_ERROR_BYTES: usize = 64 * 1024;
const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
const MAX_SSE_FRAME_BYTES: usize = 512 * 1024;

/// Errors returned by [`ApiClient`] operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ApiClientError {
    /// Server URL configuration is invalid.
    #[error("{0}")]
    InvalidUrl(String),
    /// Bearer token contains characters invalid for HTTP headers.
    #[error("{0}")]
    InvalidToken(String),
    /// Server rejected the bearer token (`401 Unauthorized`).
    #[error("The API token was rejected by the server. Check Settings.")]
    Unauthorized,
    /// Server denied access to the requested resource (`403 Forbidden`).
    #[error("Access was denied by the server. Check your credentials or permissions in Settings.")]
    Forbidden,
    /// Server requires a newer desktop client version (`426 Upgrade Required` or minimum-version header).
    #[error("Avarum update required: {message}")]
    UpgradeRequired {
        /// Minimum compatible desktop client semver advertised by the server, if provided.
        min_version: Option<String>,
        /// Human-readable server message or status reason.
        message: String,
    },
    /// Server returned `404 Not Found`.
    #[error("{0}")]
    NotFound(String),
    /// Server returned `400 Bad Request`.
    #[error("{0}")]
    BadRequest(String),
    /// Server returned another non-success HTTP status.
    #[error("Server returned HTTP {status}: {message}")]
    HttpStatus {
        /// HTTP status code.
        status: u16,
        /// Human-readable server message or status reason.
        message: String,
    },
    /// Network or TLS transport failure.
    #[error("Could not reach the server: {0}")]
    Transport(String),
    /// JSON decoding failure.
    #[error("Server returned an unexpected response: {0}")]
    Decode(String),
}

impl ApiClientError {
    /// Returns a plain, actionable human-readable sentence suitable for UI
    /// banners and notifications without exposing transport or decoder internals.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::InvalidUrl(_) => {
                "Server URL is invalid. Check your server address in Settings.".to_owned()
            }
            Self::InvalidToken(_) => {
                "API token is invalid. Check your token in Settings.".to_owned()
            }
            Self::Unauthorized => {
                "The API token was rejected by the server. Check Settings.".to_owned()
            }
            Self::Forbidden | Self::HttpStatus { status: 403, .. } => {
                "Access was denied by the server. Check your credentials or permissions in Settings."
                    .to_owned()
            }
            Self::UpgradeRequired { min_version, .. } => match min_version
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                Some(min_ver) => {
                    let clean = min_ver.strip_prefix('v').unwrap_or(min_ver);
                    format!(
                        "This version of Avarum is no longer supported by the server. Update to Avarum v{clean} or later to continue."
                    )
                }
                None => "This version of Avarum is no longer supported by the server. Update to the latest release to continue."
                    .to_owned(),
            },
            Self::NotFound(_) => {
                "The requested data could not be found on the server.".to_owned()
            }
            Self::BadRequest(_) => {
                "The server rejected this request. Refresh or check your inputs.".to_owned()
            }
            Self::HttpStatus { status: 429, .. } => {
                "The server is rate-limiting requests. Wait a moment and try again.".to_owned()
            }
            Self::HttpStatus {
                status: 500..=599, ..
            } => "The server encountered an internal error. Try again shortly.".to_owned(),
            Self::HttpStatus { .. } => {
                "The server returned an unexpected error. Try again shortly.".to_owned()
            }
            Self::Transport(_) => {
                "Could not reach the server. Check that the Avarum server is running and reachable."
                    .to_owned()
            }
            Self::Decode(_) => {
                "The server returned an unexpected response. Try again or check server compatibility."
                    .to_owned()
            }
        }
    }
}

/// Authentication or permission failure that pauses automatic SSE retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseAuthFailure {
    /// Server rejected the bearer token (`401 Unauthorized`).
    Unauthorized,
    /// Server denied access (`403 Forbidden`).
    Forbidden,
}

/// Live connection status of the `/api/v1/events` SSE subscriber.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// Not configured or intentionally disconnected.
    Disconnected,
    /// Opening the initial SSE connection.
    Connecting,
    /// Connected and receiving keep-alives / invalidation events.
    Live,
    /// Waiting to reconnect after a dropped connection or error.
    Reconnecting {
        /// Consecutive reconnect attempt number (1-based).
        attempt: u32,
        /// Human-readable summary of the last failure.
        last_error: String,
        /// Auth/permission failure (`401` / `403`) that paused automatic retries, if any.
        auth_failure: Option<SseAuthFailure>,
    },
    /// Paused because the server requires a newer version of Avarum (`426 Upgrade Required`).
    UpgradeRequired {
        /// Plain-sentence user-facing update prompt.
        message: String,
    },
}

impl ConnectionState {
    /// Canonical `(label, color_class)` pair shared by the titlebar, sidebar,
    /// and Settings status display so connection wording never drifts.
    pub const fn status_display(&self) -> (&'static str, &'static str) {
        match self {
            Self::Live => ("Live", "text-profit"),
            Self::Connecting => ("Connecting", "text-warn"),
            Self::Reconnecting {
                auth_failure: Some(SseAuthFailure::Unauthorized),
                ..
            } => ("Auth error", "text-loss"),
            Self::Reconnecting {
                auth_failure: Some(SseAuthFailure::Forbidden),
                ..
            } => ("Access denied", "text-loss"),
            Self::Reconnecting {
                auth_failure: None, ..
            } => ("Reconnecting", "text-warn"),
            Self::UpgradeRequired { .. } => ("Update required", "text-loss"),
            Self::Disconnected => ("Offline", "text-faint"),
        }
    }

    /// Canonical `(label, color_class)` pair shared by the titlebar, sidebar,
    /// and Settings status display, distinguishing an unconfigured desktop
    /// client (`"Not connected"`) from a configured server that is unreachable
    /// (`"Offline"`).
    pub const fn status_display_for_config(
        &self,
        configured: bool,
    ) -> (&'static str, &'static str) {
        match self {
            Self::Disconnected if !configured => ("Not connected", "text-faint"),
            _ => self.status_display(),
        }
    }

    /// Concise tooltip/accessible status label shown on the `TitleBar` status button.
    pub const fn status_tooltip(&self) -> &'static str {
        match self {
            Self::Live => "Connection: Live — open Settings",
            Self::Connecting => "Connection: Connecting — open Settings",
            Self::Reconnecting {
                auth_failure: Some(SseAuthFailure::Unauthorized),
                ..
            } => "API token rejected — open Settings",
            Self::Reconnecting {
                auth_failure: Some(SseAuthFailure::Forbidden),
                ..
            } => "Access denied by server — open Settings",
            Self::Reconnecting {
                auth_failure: None, ..
            } => "Connection: Reconnecting — open Settings",
            Self::UpgradeRequired { .. } => "Avarum update required — open Settings",
            Self::Disconnected => "Connection: Offline — open Settings",
        }
    }

    /// Tooltip/accessible status label distinguishing unconfigured clients
    /// from configured clients that are currently offline.
    pub const fn status_tooltip_for_config(&self, configured: bool) -> &'static str {
        match self {
            Self::Disconnected if !configured => "Server not connected — open Settings",
            _ => self.status_tooltip(),
        }
    }

    /// Returns `true` when automatic SSE retries are paused due to `401` or `403`.
    pub const fn is_auth_paused(&self) -> bool {
        matches!(
            self,
            Self::Reconnecting {
                auth_failure: Some(_),
                ..
            }
        )
    }

    /// Returns `true` when the stream is paused because the server requires a newer client version.
    pub const fn is_upgrade_required(&self) -> bool {
        matches!(self, Self::UpgradeRequired { .. })
    }
}

/// Parsed event received from `GET /api/v1/events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerEvent {
    /// A specific board or league list changed on the server.
    Board(BoardInvalidationEvent),
    /// The server reported lagged events and requests a full board reload.
    Resync,
}

fn current_utc_hour() -> i64 {
    chrono::Utc::now().timestamp().div_euclid(3_600)
}

fn response_utc_hour(resp: &reqwest::Response, fallback_hour: i64) -> i64 {
    resp.headers()
        .get(reqwest::header::DATE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| chrono::DateTime::parse_from_rfc2822(s).ok())
        .map_or(fallback_hour, |dt| dt.timestamp().div_euclid(3_600))
}

#[derive(Debug, Clone)]
struct CachedBody {
    etag: String,
    decoded: Arc<dyn Any + Send + Sync>,
    kind: BoardEventKind,
    fresh: bool,
    cached_utc_hour: i64,
    last_used: u64,
}

#[derive(Debug, Default)]
struct EtagCache {
    clock: u64,
    global_gen: u64,
    kind_gens: HashMap<BoardEventKind, u64>,
    entries: HashMap<String, CachedBody>,
}

impl EtagCache {
    fn gen_for(&self, kind: BoardEventKind) -> (u64, u64) {
        (
            self.global_gen,
            self.kind_gens.get(&kind).copied().unwrap_or(0),
        )
    }

    fn get_fresh_arc_at<T: Send + Sync + 'static>(
        &mut self,
        key: &str,
        now_utc_hour: i64,
    ) -> Option<Arc<T>> {
        let entry = self.entries.get(key)?;
        if !entry.fresh {
            return None;
        }
        // `Invest` embeds current-hour Swing windows, so roll entries over on UTC hour boundaries.
        if entry.kind == BoardEventKind::Invest && entry.cached_utc_hour != now_utc_hour {
            return None;
        }
        let val = Arc::downcast::<T>(Arc::clone(&entry.decoded)).ok()?;
        self.touch(key);
        Some(val)
    }

    fn get_etag_and_arc<T: Send + Sync + 'static>(&self, key: &str) -> Option<(String, Arc<T>)> {
        let entry = self.entries.get(key)?;
        let val = Arc::downcast::<T>(Arc::clone(&entry.decoded)).ok()?;
        Some((entry.etag.clone(), val))
    }

    fn touch_and_mark_fresh(&mut self, key: &str, fresh: bool, now_utc_hour: i64) {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some(entry) = self.entries.get_mut(key) {
            if entry.kind == BoardEventKind::Invest && entry.cached_utc_hour > now_utc_hour {
                return;
            }
            entry.last_used = tick;
            entry.fresh = fresh;
            entry.cached_utc_hour = now_utc_hour;
        }
    }

    fn touch(&mut self, key: &str) {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used = tick;
        }
    }

    fn invalidate_kind(&mut self, kind: BoardEventKind) {
        let next = self
            .kind_gens
            .get(&kind)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.kind_gens.insert(kind, next);
        for entry in self.entries.values_mut() {
            if entry.kind == kind {
                entry.fresh = false;
            }
        }
    }

    fn invalidate_all(&mut self) {
        self.global_gen = self.global_gen.wrapping_add(1);
        for entry in self.entries.values_mut() {
            entry.fresh = false;
        }
    }

    fn insert(
        &mut self,
        key: String,
        etag: String,
        decoded: Arc<dyn Any + Send + Sync>,
        kind: BoardEventKind,
        fresh: bool,
        now_utc_hour: i64,
    ) {
        if kind == BoardEventKind::Invest
            && self.entries.get(&key).is_some_and(|existing| {
                existing.kind == BoardEventKind::Invest && existing.cached_utc_hour > now_utc_hour
            })
        {
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if !self.entries.contains_key(&key)
            && self.entries.len() >= MAX_CACHE_ENTRIES
            && let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest_key);
        }
        self.entries.insert(
            key,
            CachedBody {
                etag,
                decoded,
                kind,
                fresh,
                cached_utc_hour: now_utc_hour,
                last_used: tick,
            },
        );
    }
}

type SharedAny = Arc<dyn Any + Send + Sync>;
type InFlightResult = Result<SharedAny, ApiClientError>;

/// Singleflight coalescing key isolating concurrent fetches by URL, decoded
/// response type, invalidation generation, and `Invest` UTC hour bucket.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct InFlightKey {
    url: String,
    type_id: TypeId,
    inv_gen: (u64, u64),
    hour_bucket: i64,
}

/// Active singleflight slot shared with follower tasks awaiting a leader fetch.
struct InFlightEntry {
    id: u64,
    rx: watch::Receiver<Option<InFlightResult>>,
}

/// Combined `ETag` cache and in-flight singleflight map guarded by one mutex so
/// cache lookups, flight registration, and completion updates happen atomically.
#[derive(Default)]
struct ClientCacheState {
    cache: EtagCache,
    next_flight_id: u64,
    in_flight: HashMap<InFlightKey, InFlightEntry>,
}

/// RAII guard owned by the leader of an in-flight request; removes the slot and
/// wakes followers on completion or cancellation.
struct InFlightGuard {
    state: Arc<Mutex<ClientCacheState>>,
    key: InFlightKey,
    entry_id: u64,
    tx: Option<watch::Sender<Option<InFlightResult>>>,
}

impl InFlightGuard {
    fn finish(mut self, result: InFlightResult) {
        if let Ok(mut guard) = self.state.lock()
            && guard
                .in_flight
                .get(&self.key)
                .is_some_and(|entry| entry.id == self.entry_id)
        {
            guard.in_flight.remove(&self.key);
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result));
        }
    }

    fn finish_with_cache_update<F>(mut self, result: InFlightResult, update_cache: F)
    where
        F: FnOnce(&mut EtagCache),
    {
        if let Ok(mut guard) = self.state.lock() {
            update_cache(&mut guard.cache);
            if guard
                .in_flight
                .get(&self.key)
                .is_some_and(|entry| entry.id == self.entry_id)
            {
                guard.in_flight.remove(&self.key);
            }
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result));
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.tx.is_some()
            && let Ok(mut guard) = self.state.lock()
            && guard
                .in_flight
                .get(&self.key)
                .is_some_and(|entry| entry.id == self.entry_id)
        {
            guard.in_flight.remove(&self.key);
        }
    }
}

/// Decision returned from the atomic cache and singleflight lookup.
enum CacheLookup<T> {
    Fresh(Arc<T>),
    Join(watch::Receiver<Option<InFlightResult>>),
    Lead {
        was_live: bool,
        start_gen: (u64, u64),
        cached: Option<(String, Arc<T>)>,
        flight: Option<InFlightGuard>,
    },
}

/// Decoded HTTP result returned by [`ApiClient::fetch_cached_json_arc`].
enum FetchOutcome<T> {
    NotModified {
        val: Arc<T>,
        stamped_hour: i64,
    },
    Fresh {
        val: Arc<T>,
        etag: Option<String>,
        stamped_hour: i64,
    },
}

struct SseLiveGuard {
    client: ApiClient,
}

impl Drop for SseLiveGuard {
    fn drop(&mut self) {
        self.client.mark_sse_disrupted();
        self.client.set_sse_live(false);
    }
}

enum StreamOutcome {
    Shutdown,
    Eof {
        was_live: bool,
    },
    Error {
        err: ApiClientError,
        was_live: bool,
        retry_after: Option<Duration>,
        capacity_rejected: bool,
    },
}

const DEFAULT_SSE_FALLBACK_POLL_INTERVAL: Duration = Duration::from_secs(60);
const MAX_RETRY_AFTER_SECS: u64 = 300;
const MAX_RETRY_AFTER_JITTER: Duration = Duration::from_secs(5);
const SSE_LIVE_RECONNECT_MIN_DELAY: Duration = Duration::from_secs(1);
const SSE_LIVE_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(8);
/// Maximum random delay added after UTC top-of-hour rollovers to spread fleet traffic.
pub(crate) const UTC_HOUR_ROLLOVER_MAX_JITTER: Duration = Duration::from_secs(30);
/// Maximum random delay before dispatching a `ServerEvent::Resync` board reload.
pub(crate) const RESYNC_DISPATCH_MAX_JITTER: Duration = Duration::from_secs(3);
/// Maximum random delay before dispatching a `ServerEvent::Board` invalidation refetch.
pub(crate) const BOARD_INVALIDATION_MAX_JITTER: Duration = Duration::from_secs(5);

/// Authenticated HTTP client for the Avarum API server with bounded in-memory `ETag` caching.
#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    sse_http: reqwest::Client,
    base_url: Url,
    token: String,
    auth_header: Option<HeaderValue>,
    cache: Arc<Mutex<ClientCacheState>>,
    sse_live: Arc<AtomicBool>,
    sse_needs_invalidation: Arc<AtomicBool>,
}

impl PartialEq for ApiClient {
    fn eq(&self, other: &Self) -> bool {
        self.base_url == other.base_url && self.token == other.token
    }
}

impl ApiClient {
    /// Constructs a new [`ApiClient`] targeting `server_url` with bearer `token`.
    ///
    /// # Errors
    /// Returns [`ApiClientError::InvalidUrl`] or [`ApiClientError::InvalidToken`]
    /// if the URL or bearer token is invalid.
    pub fn new(server_url: &str, token: &str) -> Result<Self, ApiClientError> {
        let normalized = normalize_server_url(server_url)
            .map_err(|e| ApiClientError::InvalidUrl(e.to_string()))?;
        let base_url =
            Url::parse(&normalized).map_err(|e| ApiClientError::InvalidUrl(e.to_string()))?;
        let trimmed_token = token.trim().to_owned();
        let auth_header = if trimmed_token.is_empty() {
            None
        } else {
            let val = HeaderValue::from_str(&format!("Bearer {trimmed_token}")).map_err(|_| {
                ApiClientError::InvalidToken(
                    "API token contains characters that cannot be sent in an HTTP header."
                        .to_owned(),
                )
            })?;
            Some(val)
        };

        let user_agent = format!("avarum-desktop/{}", env!("CARGO_PKG_VERSION"));
        let mut default_headers = HeaderMap::new();
        if let Ok(val) = HeaderValue::from_str(env!("CARGO_PKG_VERSION")) {
            default_headers.insert(HeaderName::from_static(HEADER_CLIENT_VERSION), val);
        }
        if let Ok(val) = HeaderValue::from_str(&WIRE_PROTOCOL_VERSION.to_string()) {
            default_headers.insert(HeaderName::from_static(HEADER_PROTOCOL_VERSION), val);
        }

        let http = reqwest::Client::builder()
            .user_agent(user_agent.clone())
            .default_headers(default_headers.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;

        let sse_http = reqwest::Client::builder()
            .user_agent(user_agent)
            .default_headers(default_headers)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(SSE_READ_TIMEOUT)
            .build()
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;

        Ok(Self {
            http,
            sse_http,
            base_url,
            token: trimmed_token,
            auth_header,
            cache: Arc::new(Mutex::new(ClientCacheState::default())),
            sse_live: Arc::new(AtomicBool::new(false)),
            sse_needs_invalidation: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Returns `true` when this client carries a non-empty bearer token for
    /// authenticated server routes.
    #[must_use]
    pub const fn is_authenticated(&self) -> bool {
        self.auth_header.is_some()
    }

    /// Marks cached entries for `kind` stale so the next read revalidates with
    /// `If-None-Match` (preserving `ETag` values and decoded payloads for `304 Not Modified`).
    pub fn invalidate_board(&self, kind: BoardEventKind) {
        if kind == BoardEventKind::Unknown {
            return;
        }
        if let Ok(mut state) = self.cache.lock() {
            state.cache.invalidate_kind(kind);
            if kind == BoardEventKind::Shocks {
                state.cache.invalidate_kind(BoardEventKind::Exchange);
            }
        }
    }

    /// Marks every cached entry stale so subsequent reads revalidate with `If-None-Match`.
    pub fn invalidate_all(&self) {
        if let Ok(mut state) = self.cache.lock() {
            state.cache.invalidate_all();
        }
    }

    fn is_sse_live(&self) -> bool {
        self.sse_live.load(Ordering::Acquire)
    }

    fn mark_sse_disrupted(&self) {
        self.sse_needs_invalidation.store(true, Ordering::Release);
    }

    fn set_sse_live(&self, live: bool) {
        self.set_sse_live_with_invalidation(live, true);
    }

    fn set_sse_live_with_invalidation(&self, live: bool, invalidate: bool) {
        self.sse_live.store(live, Ordering::Release);
        if invalidate {
            self.invalidate_all();
        }
    }

    /// Builds an unauthenticated icon URL served by the Avarum API server (`/icons/{file}`).
    pub fn icon_url(&self, file: &str) -> String {
        let mut url = self.base_url.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.pop_if_empty();
            segments.push("icons");
            segments.push(file);
        }
        url.into()
    }

    /// Calls `GET /health` to verify server reachability (attaching the optional bearer token
    /// when configured so authenticated admins receive the server version).
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on network failure or non-200 response.
    pub async fn health(&self) -> Result<HealthResponse, ApiClientError> {
        let url = self.build_url(&["health"], &[])?;
        let mut req = self.http.get(url);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        let health: HealthResponse = parse_response_json(resp).await?;
        if let Some(min_ver) = health.min_client_version.as_deref()
            && is_client_version_below_min(env!("CARGO_PKG_VERSION"), min_ver)
        {
            return Err(upgrade_required_for_min_version(min_ver));
        }
        Ok(health)
    }

    /// Calls `GET /api/v1/leagues`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn leagues(&self) -> Result<LeaguesResponse, ApiClientError> {
        let url = self.build_url(&["api", "v1", "leagues"], &[])?;
        self.get_cached_json(url, BoardEventKind::Leagues).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/best-crafts`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, validation, network, or decode failure.
    pub async fn best_crafts(
        &self,
        game: Game,
        league: &str,
        filter: &BestCraftsFilter,
    ) -> Result<BestCraftsBoard, ApiClientError> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(budget) = filter.budget {
            query.push(("budget", format!("{budget}")));
        }
        let venues: Vec<&str> = filter
            .venues
            .iter()
            .copied()
            .filter(|&v| v != Venue::Unknown)
            .map(venue_slug)
            .collect();
        if !venues.is_empty() {
            query.push(("venues", venues.join(",")));
        }
        if !filter.providers.is_empty() {
            query.push(("providers", filter.providers.join(",")));
        }
        if !filter.include_thin {
            query.push(("include_thin", "false".to_owned()));
        }
        if let Some(depth) = filter.max_depth {
            query.push(("max_depth", depth.to_string()));
        }
        if let Some(ev) = filter.execution_venue {
            let slug = match ev {
                CraftVenue::InstantCx => Some("instant_cx"),
                CraftVenue::TradeSite => Some("trade_site"),
                CraftVenue::Unknown => None,
            };
            if let Some(slug) = slug {
                query.push(("execution_venue", slug.to_owned()));
            }
        }
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "best-crafts"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::BestCrafts).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/exchange`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn exchange(
        &self,
        game: Game,
        league: &str,
    ) -> Result<ExchangeResponse, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "exchange"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Exchange).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/exchange/{market_id}`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn market_detail(
        &self,
        game: Game,
        league: &str,
        market_id: i64,
        range: ExchangeRange,
    ) -> Result<MarketDetailResponse, ApiClientError> {
        let market_str = market_id.to_string();
        let range_str = match range {
            ExchangeRange::Hours48 | ExchangeRange::Unknown => "48h",
            ExchangeRange::League => "league",
        };
        let url = self.build_url(
            &[
                "api",
                "v1",
                game.as_str(),
                "leagues",
                league,
                "exchange",
                &market_str,
            ],
            &[("range", range_str.to_owned())],
        )?;
        self.get_cached_json(url, BoardEventKind::Exchange).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/playbook`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, validation, network, or decode failure.
    pub async fn playbook(
        &self,
        game: Game,
        league: &str,
        from_day: Option<u32>,
        window_days: Option<u32>,
    ) -> Result<PlaybookBoard, ApiClientError> {
        let mut query = Vec::new();
        if let Some(d) = from_day {
            query.push(("from_day", d.to_string()));
        }
        if let Some(w) = window_days {
            query.push(("window", w.to_string()));
        }
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "playbook"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Playbook).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/invest`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, validation, network, or decode failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn invest(
        &self,
        game: Game,
        league: &str,
        budget_div: Option<f64>,
        gold_budget: Option<u64>,
        slots: Option<usize>,
        min_profit_per_10k_gold: Option<f64>,
        exclude_markets: &[i64],
        hide_traps: bool,
        currencies: &[PricingCurrency],
    ) -> Result<InvestBoard, ApiClientError> {
        let mut query = Vec::new();
        if let Some(b) = budget_div {
            query.push(("budget", format!("{b}")));
        }
        if let Some(g) = gold_budget {
            query.push(("gold", g.to_string()));
        }
        if let Some(s) = slots {
            query.push(("slots", s.to_string()));
        }
        if let Some(mp) = min_profit_per_10k_gold.filter(|v| v.is_finite() && *v > 0.0) {
            query.push(("min_profit_per_10k_gold", format!("{mp}")));
        }
        if !exclude_markets.is_empty() {
            let mut sorted: Vec<i64> = exclude_markets
                .iter()
                .copied()
                .filter(|&id| id > 0)
                .collect();
            sorted.sort_unstable();
            sorted.dedup();
            if !sorted.is_empty() {
                let csv = sorted
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                query.push(("exclude_markets", csv));
            }
        }
        if hide_traps {
            query.push(("hide_traps", "true".to_owned()));
        }
        if !currencies.is_empty() {
            let mut units = Vec::with_capacity(3);
            for ccy in [
                PricingCurrency::Exalted,
                PricingCurrency::Chaos,
                PricingCurrency::Divine,
            ] {
                if currencies.contains(&ccy) {
                    units.push(ccy.unit());
                }
            }
            if !units.is_empty() {
                query.push(("currencies", units.join(",")));
            }
        }
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "invest"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Invest).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/spreads`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn spreads(
        &self,
        game: Game,
        league: &str,
        budget: Option<f64>,
        gold_budget: Option<u64>,
        sort: SpreadSort,
    ) -> Result<SpreadsBoard, ApiClientError> {
        let mut query = Vec::new();
        if let Some(b) = budget {
            query.push(("budget", format!("{b}")));
        }
        if let Some(g) = gold_budget {
            query.push(("gold", g.to_string()));
        }
        let sort_val = match sort {
            SpreadSort::Margin => "margin",
            SpreadSort::Spread => "spread",
            SpreadSort::Gold => "gold",
            SpreadSort::ProfitPerHour => "profit_per_hour",
        };
        query.push(("sort", sort_val.to_owned()));
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "spreads"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Spreads).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/loops`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn loops(
        &self,
        game: Game,
        league: &str,
        budget: Option<f64>,
        gold_budget: Option<u64>,
        sort: LoopSort,
    ) -> Result<LoopsBoard, ApiClientError> {
        let mut query = Vec::new();
        if let Some(b) = budget {
            query.push(("budget", format!("{b}")));
        }
        if let Some(g) = gold_budget {
            query.push(("gold", g.to_string()));
        }
        let sort_val = match sort {
            LoopSort::Profit => "profit",
            LoopSort::Instant => "instant",
            LoopSort::Gold => "gold",
        };
        query.push(("sort", sort_val.to_owned()));
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "loops"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Loops).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/router/items`, returning a
    /// shared `Arc` from the `ETag` cache.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn router_items(
        &self,
        game: Game,
        league: &str,
    ) -> Result<Arc<RouterItemsResponse>, ApiClientError> {
        let url = self.build_url(
            &[
                "api",
                "v1",
                game.as_str(),
                "leagues",
                league,
                "router",
                "items",
            ],
            &[],
        )?;
        self.get_cached_json_arc(url, BoardEventKind::Router).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/router` for a specific conversion query.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, validation, network, or decode failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn router(
        &self,
        game: Game,
        league: &str,
        from: &str,
        to: &str,
        amount: u64,
        mode: RouteRateMode,
        max_legs: usize,
        max_gold: Option<u64>,
        sort: RouteSort,
    ) -> Result<RouterResponse, ApiClientError> {
        let mut query = vec![
            ("from", from.to_owned()),
            ("to", to.to_owned()),
            ("amount", amount.to_string()),
            ("mode", mode.as_str().to_owned()),
            ("max_legs", max_legs.to_string()),
        ];
        if let Some(g) = max_gold {
            query.push(("max_gold", g.to_string()));
        }
        if sort != RouteSort::Output {
            query.push(("sort", sort.as_str().to_owned()));
        }
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "router"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Router).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/swings`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn swings(&self, game: Game, league: &str) -> Result<SwingsResponse, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "swings"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Swings).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/shocks`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn shocks(&self, game: Game, league: &str) -> Result<ShocksBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "shocks"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Shocks).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/radar`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn radar(&self, game: Game, league: &str) -> Result<RadarBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "radar"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Radar).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/conversions`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn conversions(
        &self,
        game: Game,
        league: &str,
        budget: Option<f64>,
    ) -> Result<ConversionsBoard, ApiClientError> {
        let query = budget.map_or_default(|b| vec![("budget", format!("{b}"))]);
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "conversions"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Conversions).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/reforge`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn reforge(
        &self,
        game: Game,
        league: &str,
        budget: Option<f64>,
    ) -> Result<ReforgeBoard, ApiClientError> {
        let query = budget.map_or_default(|b| vec![("budget", format!("{b}"))]);
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "reforge"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Reforge).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/gems`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn gems(&self, game: Game, league: &str) -> Result<GemsBoards, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "gems"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Gems).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/gems/outcomes` for one stochastic
    /// corruption row on demand, sharing `ETag` invalidation with [`BoardEventKind::Gems`].
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, validation, network, or decode failure.
    pub async fn gem_outcomes(
        &self,
        game: Game,
        league: &str,
        kind: GemCorruptKind,
        gem: &str,
        variant: &str,
    ) -> Result<GemOutcomesResponse, ApiClientError> {
        let query = vec![
            ("kind", kind.as_str().to_owned()),
            ("gem", gem.to_owned()),
            ("variant", variant.to_owned()),
        ];
        let url = self.build_url(
            &[
                "api",
                "v1",
                game.as_str(),
                "leagues",
                league,
                "gems",
                "outcomes",
            ],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Gems).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/links`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn links(&self, game: Game, league: &str) -> Result<LinksBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "links"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Links).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/beasts`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn beasts(&self, game: Game, league: &str) -> Result<BeastsBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "beasts"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Beasts).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/remnants`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn remnants(
        &self,
        game: Game,
        league: &str,
    ) -> Result<RemnantsBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "remnants"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Remnants).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/runeforging`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn runeforging(
        &self,
        game: Game,
        league: &str,
    ) -> Result<RuneforgingBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "runeforging"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Runeforging).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/encounters`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn encounters(
        &self,
        game: Game,
        league: &str,
    ) -> Result<EncountersBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "encounters"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Encounters).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/encounters/submissions`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn list_drop_submissions(
        &self,
        game: Game,
        league: &str,
        encounter_id: Option<&str>,
        limit: Option<u32>,
    ) -> Result<DropSubmissionsResponse, ApiClientError> {
        if !self.is_authenticated() {
            return Err(ApiClientError::Unauthorized);
        }
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(enc) = encounter_id.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("encounter_id", enc.to_owned()));
        }
        if let Some(lim) = limit {
            query.push(("limit", lim.to_string()));
        }
        let url = self.build_url(
            &[
                "api",
                "v1",
                game.as_str(),
                "leagues",
                league,
                "encounters",
                "submissions",
            ],
            &query,
        )?;
        let mut req = self.http.get(url);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        parse_response_json(resp).await
    }

    /// Calls `POST /api/v1/{game}/leagues/{league}/encounters/submissions` and
    /// invalidates the local `Encounters` `ETag` cache.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, validation, network, or decode failure.
    pub async fn create_drop_submission(
        &self,
        game: Game,
        league: &str,
        payload: &CreateDropSubmissionRequest,
    ) -> Result<DropSubmissionRecord, ApiClientError> {
        if !self.is_authenticated() {
            return Err(ApiClientError::Unauthorized);
        }
        let url = self.build_url(
            &[
                "api",
                "v1",
                game.as_str(),
                "leagues",
                league,
                "encounters",
                "submissions",
            ],
            &[],
        )?;
        let record: DropSubmissionRecord = self.post_json(url, payload).await?;
        self.invalidate_board(BoardEventKind::Encounters);
        Ok(record)
    }

    /// Calls `POST /api/v1/{game}/leagues/{league}/encounters/submissions/{id}/retract`
    /// and invalidates the local `Encounters` `ETag` cache.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or server error.
    pub async fn retract_drop_submission(
        &self,
        game: Game,
        league: &str,
        submission_id: i64,
        reason: Option<&str>,
    ) -> Result<(), ApiClientError> {
        if !self.is_authenticated() {
            return Err(ApiClientError::Unauthorized);
        }
        let id_str = submission_id.to_string();
        let url = self.build_url(
            &[
                "api",
                "v1",
                game.as_str(),
                "leagues",
                league,
                "encounters",
                "submissions",
                &id_str,
                "retract",
            ],
            &[],
        )?;
        let body = RetractDropSubmissionRequest {
            reason: reason.map(ToOwned::to_owned),
        };
        let bytes = serde_json::to_vec(&body).map_err(|e| ApiClientError::Decode(e.to_string()))?;
        let mut req = self
            .http
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .body(bytes);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(classify_error_response(resp).await);
        }
        check_min_client_version_header(resp.headers())?;
        self.invalidate_board(BoardEventKind::Encounters);
        Ok(())
    }

    async fn post_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        url: Url,
        body: &B,
    ) -> Result<T, ApiClientError> {
        let bytes = serde_json::to_vec(body).map_err(|e| ApiClientError::Decode(e.to_string()))?;
        let mut req = self
            .http
            .post(url)
            .header(CONTENT_TYPE, "application/json")
            .body(bytes);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        parse_response_json(resp).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/gambles`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn gambles(&self, game: Game, league: &str) -> Result<GamblesBoard, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "gambles"],
            &[],
        )?;
        self.get_cached_json(url, BoardEventKind::Gambles).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/cards`.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn cards(
        &self,
        game: Game,
        league: &str,
        budget: Option<f64>,
    ) -> Result<CardsBoard, ApiClientError> {
        let query = budget.map_or_default(|b| vec![("budget", format!("{b}"))]);
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "cards"],
            &query,
        )?;
        self.get_cached_json(url, BoardEventKind::Cards).await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/price-index`, returning a
    /// shared `Arc` straight from the `ETag` cache without cloning entries.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn price_index(
        &self,
        game: Game,
        league: &str,
    ) -> Result<Arc<PriceIndexResponse>, ApiClientError> {
        let url = self.build_url(
            &["api", "v1", game.as_str(), "leagues", league, "price-index"],
            &[],
        )?;
        self.get_cached_json_arc(url, BoardEventKind::PriceIndex)
            .await
    }

    /// Calls `GET /api/v1/{game}/mod-levels`, returning a shared `Arc` straight
    /// from the `ETag` cache without cloning modifier entries.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn mod_levels(
        &self,
        game: Game,
    ) -> Result<Arc<ModLevelCatalogResponse>, ApiClientError> {
        let url = self.build_url(&["api", "v1", game.as_str(), "mod-levels"], &[])?;
        self.get_cached_json_arc(url, BoardEventKind::ModLevels)
            .await
    }

    /// Calls `GET /api/v1/{game}/leagues/{league}/filter-economy`, returning a
    /// shared `Arc` straight from the `ETag` cache without cloning the catalog.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn filter_economy(
        &self,
        game: Game,
        league: &str,
    ) -> Result<Arc<FilterEconomyBoard>, ApiClientError> {
        let url = self.build_url(
            &[
                "api",
                "v1",
                game.as_str(),
                "leagues",
                league,
                "filter-economy",
            ],
            &[],
        )?;
        self.get_cached_json_arc(url, BoardEventKind::FilterEconomy)
            .await
    }

    /// Calls `PUT /api/v1/push/channels` to save or update the server-side 24/7 push channel.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on validation, auth, network, or decode failure.
    pub async fn upsert_push_channel(
        &self,
        payload: &UpsertPushChannelRequest,
    ) -> Result<PushChannelDto, ApiClientError> {
        if !self.is_authenticated() {
            return Err(ApiClientError::Unauthorized);
        }
        let url = self.build_url(&["api", "v1", "push", "channels"], &[])?;
        let body =
            serde_json::to_vec(payload).map_err(|e| ApiClientError::Decode(e.to_string()))?;
        let mut req = self
            .http
            .put(url)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ApiClientError::Unauthorized);
        }
        if resp.status() == StatusCode::FORBIDDEN {
            return Err(ApiClientError::Forbidden);
        }
        if !resp.status().is_success() {
            return Err(classify_error_response(resp).await);
        }
        check_min_client_version_header(resp.headers())?;
        let bytes = read_bounded_bytes(resp, MAX_API_RESPONSE_BYTES).await?;
        serde_json::from_slice(&bytes).map_err(|e| ApiClientError::Decode(e.to_string()))
    }

    /// Calls `DELETE /api/v1/push/channels/{provider}` to remove a server-side push channel.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth or network failure.
    pub async fn delete_push_channel(
        &self,
        provider: PushProviderKind,
    ) -> Result<(), ApiClientError> {
        if !self.is_authenticated() {
            return Err(ApiClientError::Unauthorized);
        }
        let url = self.build_url(&["api", "v1", "push", "channels", provider.as_str()], &[])?;
        let mut req = self.http.delete(url);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ApiClientError::Unauthorized);
        }
        if resp.status() == StatusCode::FORBIDDEN {
            return Err(ApiClientError::Forbidden);
        }
        if resp.status() == StatusCode::NOT_FOUND || resp.status().is_success() {
            check_min_client_version_header(resp.headers())?;
            return Ok(());
        }
        Err(classify_error_response(resp).await)
    }

    /// Calls `POST /api/v1/push/test` to verify outbound `ntfy` delivery from the Avarum API server.
    ///
    /// # Errors
    /// Returns [`ApiClientError`] on auth, network, or decode failure.
    pub async fn test_server_push(
        &self,
        payload: &TestPushRequest,
    ) -> Result<TestPushResponse, ApiClientError> {
        if !self.is_authenticated() {
            return Err(ApiClientError::Unauthorized);
        }
        let url = self.build_url(&["api", "v1", "push", "test"], &[])?;
        let body =
            serde_json::to_vec(payload).map_err(|e| ApiClientError::Decode(e.to_string()))?;
        let mut req = self
            .http
            .post(url)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(ApiClientError::Unauthorized);
        }
        if resp.status() == StatusCode::FORBIDDEN {
            return Err(ApiClientError::Forbidden);
        }
        if !resp.status().is_success() {
            return Err(classify_error_response(resp).await);
        }
        check_min_client_version_header(resp.headers())?;
        let bytes = read_bounded_bytes(resp, MAX_API_RESPONSE_BYTES).await?;
        serde_json::from_slice(&bytes).map_err(|e| ApiClientError::Decode(e.to_string()))
    }

    /// Runs a resilient `/api/v1/events` SSE loop until `shutdown` signals `true`
    /// or its sender drops, reporting state changes and parsed [`ServerEvent`]s.
    ///
    /// When SSE is unavailable (e.g. server connection cap `429`/`503`), honors
    /// `Retry-After` backoff and periodically emits [`ServerEvent::Resync`] so open
    /// views keep refreshing via conditional `If-None-Match` HTTP polling.
    pub async fn run_event_stream<FState, FEvent>(
        &self,
        shutdown: watch::Receiver<bool>,
        on_state: FState,
        on_event: FEvent,
    ) where
        FState: FnMut(ConnectionState),
        FEvent: FnMut(ServerEvent),
    {
        self.run_event_stream_with_poll_interval(
            shutdown,
            DEFAULT_SSE_FALLBACK_POLL_INTERVAL,
            on_state,
            on_event,
        )
        .await;
    }

    async fn run_event_stream_with_poll_interval<FState, FEvent>(
        &self,
        shutdown: watch::Receiver<bool>,
        fallback_poll_interval: Duration,
        on_state: FState,
        on_event: FEvent,
    ) where
        FState: FnMut(ConnectionState),
        FEvent: FnMut(ServerEvent),
    {
        self.run_event_stream_with_timing(
            shutdown,
            fallback_poll_interval,
            (SSE_LIVE_RECONNECT_MIN_DELAY, SSE_LIVE_RECONNECT_MAX_DELAY),
            on_state,
            on_event,
        )
        .await;
    }

    #[allow(clippy::too_many_lines)]
    async fn run_event_stream_with_timing<FState, FEvent>(
        &self,
        mut shutdown: watch::Receiver<bool>,
        fallback_poll_interval: Duration,
        live_reconnect_bounds: (Duration, Duration),
        mut on_state: FState,
        mut on_event: FEvent,
    ) where
        FState: FnMut(ConnectionState),
        FEvent: FnMut(ServerEvent),
    {
        let mut attempt: u32 = 0;
        let mut next_fallback_poll: Option<Instant> = None;

        loop {
            if *shutdown.borrow() {
                on_state(ConnectionState::Disconnected);
                return;
            }

            if attempt == 0 {
                on_state(ConnectionState::Connecting);
            }

            let is_reconnect = attempt > 0;
            let outcome = self
                .stream_events_once(&mut shutdown, is_reconnect, &mut on_state, &mut on_event)
                .await;

            let (was_live, retry_after, allow_fallback_poll) = match outcome {
                StreamOutcome::Shutdown => {
                    on_state(ConnectionState::Disconnected);
                    return;
                }
                StreamOutcome::Eof { was_live } => {
                    self.mark_sse_disrupted();
                    if was_live {
                        next_fallback_poll =
                            Some(Instant::now() + jitter_fallback_interval(fallback_poll_interval));
                    }
                    attempt = if was_live {
                        1
                    } else {
                        attempt.saturating_add(1)
                    };
                    on_state(ConnectionState::Reconnecting {
                        attempt,
                        last_error: "Event stream closed by server.".to_owned(),
                        auth_failure: None,
                    });
                    (was_live, None, false)
                }
                StreamOutcome::Error {
                    err: err @ (ApiClientError::Unauthorized | ApiClientError::Forbidden),
                    ..
                } => {
                    self.mark_sse_disrupted();
                    let failure = if matches!(err, ApiClientError::Forbidden) {
                        tracing::warn!("SSE event stream forbidden (HTTP 403)");
                        SseAuthFailure::Forbidden
                    } else {
                        tracing::warn!("SSE event stream unauthorized (HTTP 401)");
                        SseAuthFailure::Unauthorized
                    };
                    attempt = attempt.saturating_add(1);
                    on_state(ConnectionState::Reconnecting {
                        attempt,
                        last_error: err.user_message(),
                        auth_failure: Some(failure),
                    });
                    // Pause auto-retries until credentials/settings change (which shuts down this
                    // stream and starts a fresh client), the user clicks Reconnect, or the app exits.
                    wait_for_shutdown(&mut shutdown).await;
                    on_state(ConnectionState::Disconnected);
                    return;
                }
                StreamOutcome::Error {
                    err: err @ ApiClientError::UpgradeRequired { .. },
                    ..
                } => {
                    self.mark_sse_disrupted();
                    tracing::warn!(error = %err, "SSE event stream requires client upgrade");
                    on_state(ConnectionState::UpgradeRequired {
                        message: err.user_message(),
                    });
                    wait_for_shutdown(&mut shutdown).await;
                    on_state(ConnectionState::Disconnected);
                    return;
                }
                StreamOutcome::Error {
                    err,
                    was_live,
                    retry_after,
                    capacity_rejected,
                } => {
                    self.mark_sse_disrupted();
                    tracing::warn!(error = %err, "SSE event stream error");
                    if was_live {
                        next_fallback_poll =
                            Some(Instant::now() + jitter_fallback_interval(fallback_poll_interval));
                    }
                    attempt = if was_live {
                        1
                    } else {
                        attempt.saturating_add(1)
                    };
                    on_state(ConnectionState::Reconnecting {
                        attempt,
                        last_error: err.user_message(),
                        auth_failure: None,
                    });
                    (was_live, retry_after, capacity_rejected)
                }
            };

            let delay = sse_reconnect_delay_in(
                attempt,
                was_live,
                retry_after,
                live_reconnect_bounds.0,
                live_reconnect_bounds.1,
            );
            if self
                .wait_for_reconnect_with_fallback(
                    &mut shutdown,
                    delay,
                    allow_fallback_poll,
                    fallback_poll_interval,
                    &mut next_fallback_poll,
                    &mut on_event,
                )
                .await
            {
                on_state(ConnectionState::Disconnected);
                return;
            }
        }
    }

    async fn wait_for_reconnect_with_fallback<FEvent>(
        &self,
        shutdown: &mut watch::Receiver<bool>,
        delay: Duration,
        allow_fallback_poll: bool,
        fallback_poll_interval: Duration,
        next_fallback_poll: &mut Option<Instant>,
        on_event: &mut FEvent,
    ) -> bool
    where
        FEvent: FnMut(ServerEvent),
    {
        let reconnect_at = Instant::now() + delay;
        if allow_fallback_poll && next_fallback_poll.is_none() {
            *next_fallback_poll =
                Some(Instant::now() + jitter_fallback_interval(fallback_poll_interval));
        }

        loop {
            let now = Instant::now();
            if now >= reconnect_at {
                return false;
            }
            let remaining = reconnect_at.saturating_duration_since(now);
            let sleep_dur = if allow_fallback_poll && let Some(next_poll_at) = *next_fallback_poll {
                if now >= next_poll_at {
                    *next_fallback_poll =
                        Some(now + jitter_fallback_interval(fallback_poll_interval));
                    self.invalidate_all();
                    on_event(ServerEvent::Resync);
                    continue;
                }
                remaining.min(next_poll_at.saturating_duration_since(now))
            } else {
                remaining
            };

            if wait_or_shutdown(shutdown, sleep_dur).await {
                return true;
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn stream_events_once<FState, FEvent>(
        &self,
        shutdown: &mut watch::Receiver<bool>,
        is_reconnect: bool,
        on_state: &mut FState,
        on_event: &mut FEvent,
    ) -> StreamOutcome
    where
        FState: FnMut(ConnectionState),
        FEvent: FnMut(ServerEvent),
    {
        let url = match self.build_url(&["api", "v1", "events"], &[]) {
            Ok(u) => u,
            Err(err) => {
                return StreamOutcome::Error {
                    err,
                    was_live: false,
                    retry_after: None,
                    capacity_rejected: false,
                };
            }
        };

        let mut req = self.sse_http.get(url).header(ACCEPT, "text/event-stream");
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }

        let mut resp = tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return StreamOutcome::Shutdown;
                }
                return StreamOutcome::Shutdown;
            }
            res = req.send() => match res {
                Ok(r) => r,
                Err(e) => return StreamOutcome::Error {
                    err: ApiClientError::Transport(e.to_string()),
                    was_live: false,
                    retry_after: None,
                    capacity_rejected: false,
                },
            }
        };

        let status = resp.status();
        if let Some(err) = match status {
            StatusCode::UNAUTHORIZED => Some(ApiClientError::Unauthorized),
            StatusCode::FORBIDDEN => Some(ApiClientError::Forbidden),
            _ => None,
        } {
            return StreamOutcome::Error {
                err,
                was_live: false,
                retry_after: None,
                capacity_rejected: false,
            };
        }
        if !status.is_success() {
            let retry_after = parse_retry_after_header(resp.headers());
            let capacity_rejected = matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            );
            return StreamOutcome::Error {
                err: classify_error_response(resp).await,
                was_live: false,
                retry_after,
                capacity_rejected,
            };
        }
        if let Err(err) = check_min_client_version_header(resp.headers()) {
            return StreamOutcome::Error {
                err,
                was_live: false,
                retry_after: None,
                capacity_rejected: false,
            };
        }

        let should_invalidate =
            is_reconnect || self.sse_needs_invalidation.swap(false, Ordering::AcqRel);
        self.set_sse_live_with_invalidation(true, should_invalidate);
        let _live_guard = SseLiveGuard {
            client: self.clone(),
        };
        on_state(ConnectionState::Live);
        let mut parser = SseFrameParser::default();

        loop {
            let chunk = tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return StreamOutcome::Shutdown;
                    }
                    continue;
                }
                next = resp.chunk() => match next {
                    Ok(c) => c,
                    Err(e) => return StreamOutcome::Error {
                        err: ApiClientError::Transport(e.to_string()),
                        was_live: true,
                        retry_after: None,
                        capacity_rejected: false,
                    },
                }
            };
            let Some(bytes) = chunk else {
                return StreamOutcome::Eof { was_live: true };
            };
            for msg in parser.push(&bytes) {
                if let Some(ev) = parse_server_event(&msg) {
                    match &ev {
                        ServerEvent::Resync => self.invalidate_all(),
                        ServerEvent::Board(b) => self.invalidate_board(b.kind),
                    }
                    on_event(ev);
                }
            }
        }
    }

    fn build_url(
        &self,
        segments: &[&str],
        query: &[(&str, String)],
    ) -> Result<Url, ApiClientError> {
        let mut url = self.base_url.clone();
        {
            let mut path = url.path_segments_mut().map_err(|()| {
                ApiClientError::InvalidUrl("Base URL cannot have path segments.".to_owned())
            })?;
            path.pop_if_empty();
            for seg in segments {
                path.push(seg);
            }
        }
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }
        Ok(url)
    }

    async fn get_cached_json<T: DeserializeOwned + Clone + Send + Sync + 'static>(
        &self,
        url: Url,
        kind: BoardEventKind,
    ) -> Result<T, ApiClientError> {
        self.get_cached_json_arc::<T>(url, kind)
            .await
            .map(|arc| (*arc).clone())
    }

    /// Atomically returns a fresh cached payload, joins an equivalent in-flight
    /// request, or registers this caller as the singleflight leader.
    fn lookup_or_register_flight<T: Send + Sync + 'static>(
        &self,
        cache_key: &str,
        kind: BoardEventKind,
        req_utc_hour: i64,
    ) -> CacheLookup<T> {
        let hour_bucket = if kind == BoardEventKind::Invest {
            req_utc_hour
        } else {
            0
        };
        let live = self.is_sse_live();
        let Ok(mut state) = self.cache.lock() else {
            return CacheLookup::Lead {
                was_live: live,
                start_gen: (0, 0),
                cached: None,
                flight: None,
            };
        };
        if live && let Some(fresh_val) = state.cache.get_fresh_arc_at::<T>(cache_key, req_utc_hour)
        {
            return CacheLookup::Fresh(fresh_val);
        }
        let inv_gen = state.cache.gen_for(kind);
        let key = InFlightKey {
            url: cache_key.to_owned(),
            type_id: TypeId::of::<T>(),
            inv_gen,
            hour_bucket,
        };
        if let Some(existing) = state.in_flight.get(&key) {
            return CacheLookup::Join(existing.rx.clone());
        }
        let prev = state.cache.get_etag_and_arc::<T>(cache_key);
        state.next_flight_id = state.next_flight_id.wrapping_add(1);
        let entry_id = state.next_flight_id;
        let (tx, rx) = watch::channel(None);
        state
            .in_flight
            .insert(key.clone(), InFlightEntry { id: entry_id, rx });
        let flight = InFlightGuard {
            state: Arc::clone(&self.cache),
            key,
            entry_id,
            tx: Some(tx),
        };
        CacheLookup::Lead {
            was_live: live,
            start_gen: inv_gen,
            cached: prev,
            flight: Some(flight),
        }
    }

    async fn get_cached_json_arc<T: DeserializeOwned + Send + Sync + 'static>(
        &self,
        url: Url,
        kind: BoardEventKind,
    ) -> Result<Arc<T>, ApiClientError> {
        let cache_key = url.as_str().to_owned();

        loop {
            let req_utc_hour = current_utc_hour();
            match self.lookup_or_register_flight::<T>(&cache_key, kind, req_utc_hour) {
                CacheLookup::Fresh(val) => return Ok(val),
                CacheLookup::Join(mut rx) => {
                    if let Some(res) = await_in_flight::<T>(&mut rx).await {
                        return res;
                    }
                }
                CacheLookup::Lead {
                    was_live,
                    start_gen,
                    cached,
                    flight,
                } => {
                    return self
                        .complete_flight(
                            url,
                            cache_key,
                            kind,
                            req_utc_hour,
                            was_live,
                            start_gen,
                            cached,
                            flight,
                        )
                        .await;
                }
            }
        }
    }

    /// Executes a singleflight leader HTTP fetch, updates the `ETag` cache
    /// atomically with removing the flight entry, and broadcasts the result.
    #[allow(clippy::too_many_arguments)]
    async fn complete_flight<T: DeserializeOwned + Send + Sync + 'static>(
        &self,
        url: Url,
        cache_key: String,
        kind: BoardEventKind,
        req_utc_hour: i64,
        was_live: bool,
        start_gen: (u64, u64),
        cached: Option<(String, Arc<T>)>,
        flight: Option<InFlightGuard>,
    ) -> Result<Arc<T>, ApiClientError> {
        match self.fetch_cached_json_arc(url, req_utc_hour, cached).await {
            Ok(FetchOutcome::NotModified { val, stamped_hour }) => {
                let cloned_for_waiters: Arc<T> = Arc::clone(&val);
                let shared_any: SharedAny = cloned_for_waiters;
                if let Some(flight) = flight {
                    flight.finish_with_cache_update(Ok(shared_any), |cache| {
                        if cache.gen_for(kind) == start_gen {
                            let still_fresh = was_live && self.is_sse_live();
                            cache.touch_and_mark_fresh(&cache_key, still_fresh, stamped_hour);
                        }
                    });
                }
                Ok(val)
            }
            Ok(FetchOutcome::Fresh {
                val,
                etag,
                stamped_hour,
            }) => {
                let cloned_for_waiters: Arc<T> = Arc::clone(&val);
                let shared_any: SharedAny = cloned_for_waiters;
                if let Some(flight) = flight {
                    flight.finish_with_cache_update(Ok(shared_any), |cache| {
                        if let Some(etag) = etag
                            && cache.gen_for(kind) == start_gen
                        {
                            let still_fresh = was_live && self.is_sse_live();
                            let cloned: Arc<T> = Arc::clone(&val);
                            let erased: SharedAny = cloned;
                            cache.insert(cache_key, etag, erased, kind, still_fresh, stamped_hour);
                        }
                    });
                }
                Ok(val)
            }
            Err(err) => {
                if let Some(flight) = flight {
                    flight.finish(Err(err.clone()));
                }
                Err(err)
            }
        }
    }

    /// Performs the underlying conditional HTTP GET (`If-None-Match`) and
    /// bounded JSON decode for a singleflight leader.
    async fn fetch_cached_json_arc<T: DeserializeOwned + Send + Sync + 'static>(
        &self,
        url: Url,
        req_utc_hour: i64,
        cached: Option<(String, Arc<T>)>,
    ) -> Result<FetchOutcome<T>, ApiClientError> {
        const BLOCKING_DECODE_THRESHOLD: usize = 64 * 1024;

        let mut req = self.http.get(url);
        if let Some(auth) = &self.auth_header {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        if let Some((etag, _)) = &cached {
            req = req.header(IF_NONE_MATCH, etag);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| ApiClientError::Transport(e.to_string()))?;
        let stamped_hour = response_utc_hour(&resp, req_utc_hour);

        if resp.status() == StatusCode::NOT_MODIFIED {
            check_min_client_version_header(resp.headers())?;
            let (_, val) = cached.ok_or_else(|| {
                ApiClientError::Decode("Server returned 304 without cached response.".to_owned())
            })?;
            return Ok(FetchOutcome::NotModified { val, stamped_hour });
        }

        if !resp.status().is_success() {
            return Err(classify_error_response(resp).await);
        }
        check_min_client_version_header(resp.headers())?;

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = read_bounded_bytes(resp, MAX_API_RESPONSE_BYTES).await?;
        let decoded: T = if bytes.len() >= BLOCKING_DECODE_THRESHOLD {
            tokio::task::spawn_blocking(move || serde_json::from_slice::<T>(&bytes))
                .await
                .map_err(|e| ApiClientError::Decode(e.to_string()))?
                .map_err(|e| ApiClientError::Decode(e.to_string()))?
        } else {
            serde_json::from_slice(&bytes).map_err(|e| ApiClientError::Decode(e.to_string()))?
        };
        Ok(FetchOutcome::Fresh {
            val: Arc::new(decoded),
            etag,
            stamped_hour,
        })
    }
}

/// Awaits a leader's broadcast result on a singleflight watch channel,
/// returning `None` if the leader was cancelled before completing.
async fn await_in_flight<T: Send + Sync + 'static>(
    rx: &mut watch::Receiver<Option<InFlightResult>>,
) -> Option<Result<Arc<T>, ApiClientError>> {
    let res = loop {
        if let Some(res) = rx.borrow().clone() {
            break res;
        }
        if rx.changed().await.is_err() {
            break rx.borrow().clone()?;
        }
    };
    Some(match res {
        Ok(shared) => Arc::downcast::<T>(shared)
            .map_err(|_| ApiClientError::Decode("Coalesced response type mismatch.".to_owned())),
        Err(err) => Err(err),
    })
}

/// Converts a [`Venue`] into its query parameter slug expected by the Avarum API server.
pub const fn venue_slug(venue: Venue) -> &'static str {
    match venue {
        Venue::Exchange => "exchange",
        Venue::Hideout => "hideout",
        Venue::ReforgingBench => "reforging_bench",
        Venue::StackAssembly => "stack_assembly",
        Venue::Harvest => "harvest",
        Venue::Menagerie => "menagerie",
        Venue::Temple => "temple",
        Venue::TradeSite => "trade_site",
        Venue::Unknown => "unknown",
    }
}

fn header_min_client_version(headers: &HeaderMap) -> Option<String> {
    headers
        .get(HEADER_MIN_CLIENT_VERSION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn upgrade_required_for_min_version(min_ver: &str) -> ApiClientError {
    let trimmed = min_ver.trim();
    let clean = trimmed.strip_prefix('v').unwrap_or(trimmed);
    ApiClientError::UpgradeRequired {
        min_version: Some(clean.to_owned()),
        message: format!("Server requires Avarum v{clean} or later."),
    }
}

fn check_min_client_version_header(headers: &HeaderMap) -> Result<(), ApiClientError> {
    if let Some(min_ver) = header_min_client_version(headers)
        && is_client_version_below_min(env!("CARGO_PKG_VERSION"), &min_ver)
    {
        return Err(upgrade_required_for_min_version(&min_ver));
    }
    Ok(())
}

fn parse_retry_after_header(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let secs = raw.parse::<u64>().ok()?;
    Some(Duration::from_secs(secs.clamp(1, MAX_RETRY_AFTER_SECS)))
}

fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        return u64::from_le_bytes(bytes);
    }
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::from(d.subsec_nanos())),
    );
    hasher.finish()
}

fn jitter_range_with_sample(min: Duration, max: Duration, sample: u64) -> Duration {
    if max <= min {
        return min;
    }
    let span_ms = u64::try_from(max.saturating_sub(min).as_millis()).unwrap_or(u64::MAX);
    if span_ms == 0 {
        return min;
    }
    let offset_ms = sample % (span_ms.saturating_add(1));
    min.saturating_add(Duration::from_millis(offset_ms))
}

/// Returns a random duration in `[Duration::ZERO, max_extra]` to spread
/// synchronized client wakeups across a fleet.
pub(crate) fn random_jitter_up_to(max_extra: Duration) -> Duration {
    jitter_range_with_sample(Duration::ZERO, max_extra, random_u64())
}

fn board_invalidation_jitter_with_sample(sample: u64) -> Duration {
    jitter_range_with_sample(Duration::ZERO, BOARD_INVALIDATION_MAX_JITTER, sample)
}

/// Returns a bounded random delay in `[Duration::ZERO, BOARD_INVALIDATION_MAX_JITTER]`
/// before dispatching a `ServerEvent::Board` invalidation refetch.
pub(crate) fn board_invalidation_jitter() -> Duration {
    board_invalidation_jitter_with_sample(random_u64())
}

fn jitter_around_with_sample(base: Duration, sample: u64) -> Duration {
    let half = base / 2;
    jitter_range_with_sample(base.saturating_sub(half), base.saturating_add(half), sample)
}

/// Applies symmetric 50%..=150% jitter around a retry backoff duration.
pub(crate) fn jitter_backoff_duration(base: Duration) -> Duration {
    jitter_around_with_sample(base, random_u64())
}

fn jitter_fallback_interval_with_sample(base: Duration, sample: u64) -> Duration {
    let quarter = base / 4;
    jitter_range_with_sample(
        base.saturating_sub(quarter),
        base.saturating_add(quarter),
        sample,
    )
}

fn jitter_fallback_interval(base: Duration) -> Duration {
    jitter_fallback_interval_with_sample(base, random_u64())
}

fn jitter_retry_after_with_sample(retry_after: Duration, sample: u64) -> Duration {
    let max_extra = (retry_after / 4).min(MAX_RETRY_AFTER_JITTER);
    jitter_range_with_sample(retry_after, retry_after.saturating_add(max_extra), sample)
}

fn backoff_delay(attempt: u32) -> Duration {
    let secs = match attempt {
        0 | 1 => 1,
        2 => 2,
        3 => 4,
        4 => 8,
        5 => 15,
        _ => 30,
    };
    Duration::from_secs(secs)
}

fn sse_reconnect_delay_in_with_sample(
    attempt: u32,
    was_live: bool,
    retry_after: Option<Duration>,
    live_min: Duration,
    live_max: Duration,
    sample: u64,
) -> Duration {
    if let Some(ra) = retry_after {
        return jitter_retry_after_with_sample(ra, sample);
    }
    if was_live {
        return jitter_range_with_sample(live_min, live_max, sample);
    }
    jitter_around_with_sample(backoff_delay(attempt), sample)
}

#[cfg(test)]
fn sse_reconnect_delay_with_sample(
    attempt: u32,
    was_live: bool,
    retry_after: Option<Duration>,
    sample: u64,
) -> Duration {
    sse_reconnect_delay_in_with_sample(
        attempt,
        was_live,
        retry_after,
        SSE_LIVE_RECONNECT_MIN_DELAY,
        SSE_LIVE_RECONNECT_MAX_DELAY,
        sample,
    )
}

fn sse_reconnect_delay_in(
    attempt: u32,
    was_live: bool,
    retry_after: Option<Duration>,
    live_min: Duration,
    live_max: Duration,
) -> Duration {
    sse_reconnect_delay_in_with_sample(
        attempt,
        was_live,
        retry_after,
        live_min,
        live_max,
        random_u64(),
    )
}

fn utc_hour_rollover_delay_with_sample(
    now_utc: chrono::DateTime<chrono::Utc>,
    min_margin: Duration,
    sample: u64,
) -> Duration {
    let secs_into_hour = now_utc.timestamp().rem_euclid(3_600);
    let base_secs = u64::try_from(3_600 - secs_into_hour).unwrap_or(60);
    let base = Duration::from_secs(base_secs).saturating_add(min_margin);
    base.saturating_add(jitter_range_with_sample(
        Duration::ZERO,
        UTC_HOUR_ROLLOVER_MAX_JITTER,
        sample,
    ))
}

/// Computes a jittered sleep duration until after the next UTC top-of-hour
/// (`min_margin` plus up to `UTC_HOUR_ROLLOVER_MAX_JITTER`).
pub(crate) fn utc_hour_rollover_delay(
    now_utc: chrono::DateTime<chrono::Utc>,
    min_margin: Duration,
) -> Duration {
    utc_hour_rollover_delay_with_sample(now_utc, min_margin, random_u64())
}

async fn wait_or_shutdown(shutdown: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    tokio::select! {
        res = shutdown.changed() => res.is_err() || *shutdown.borrow(),
        () = tokio::time::sleep(delay) => *shutdown.borrow(),
    }
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    while shutdown.changed().await.is_ok() {
        if *shutdown.borrow() {
            return;
        }
    }
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, ApiClientError> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(ApiClientError::Transport(format!(
            "response body exceeded {max_bytes} byte limit"
        )));
    }
    let initial = resp
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(max_bytes).min(64 * 1024));
    let mut out = Vec::with_capacity(initial);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| ApiClientError::Transport(e.to_string()))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ApiClientError::Transport(format!(
                "response body exceeded {max_bytes} byte limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn read_bounded_error_bytes(mut resp: reqwest::Response, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        out.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            break;
        }
    }
    out
}

async fn parse_response_json<T: DeserializeOwned>(
    resp: reqwest::Response,
) -> Result<T, ApiClientError> {
    if !resp.status().is_success() {
        return Err(classify_error_response(resp).await);
    }
    check_min_client_version_header(resp.headers())?;
    let bytes = read_bounded_bytes(resp, MAX_API_RESPONSE_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|e| ApiClientError::Decode(e.to_string()))
}

async fn classify_error_response(resp: reqwest::Response) -> ApiClientError {
    let status = resp.status();
    if status == StatusCode::UNAUTHORIZED {
        return ApiClientError::Unauthorized;
    }
    if status == StatusCode::FORBIDDEN {
        return ApiClientError::Forbidden;
    }
    let min_version = header_min_client_version(resp.headers());
    let body = read_bounded_error_bytes(resp, MAX_API_ERROR_BYTES).await;
    let msg = serde_json::from_slice::<ApiError>(&body)
        .map(|e| e.error)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_owned()
        });

    match status {
        StatusCode::UPGRADE_REQUIRED => ApiClientError::UpgradeRequired {
            min_version,
            message: msg,
        },
        StatusCode::BAD_REQUEST => ApiClientError::BadRequest(msg),
        StatusCode::NOT_FOUND => ApiClientError::NotFound(msg),
        _ => ApiClientError::HttpStatus {
            status: status.as_u16(),
            message: msg,
        },
    }
}

/// Raw Server-Sent Event frame emitted by [`SseFrameParser`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseMessage {
    /// Event name (`event:` line), defaulting to `"message"`.
    pub event: String,
    /// Concatenated `data:` payload lines separated by `\n`.
    pub data: String,
}

/// Incremental byte-buffered Server-Sent Events frame parser handling arbitrary
/// chunk splits (including multi-byte UTF-8 sequences split across chunks) with
/// bounded line and frame memory caps.
#[derive(Debug, Default)]
pub struct SseFrameParser {
    buf: Vec<u8>,
    pending_event: Option<String>,
    pending_data: Vec<String>,
    pending_data_bytes: usize,
    dropping_oversized_line: bool,
    dropping_oversized_frame: bool,
}

impl SseFrameParser {
    /// Appends raw chunk bytes and returns all complete [`SseMessage`] frames parsed so far.
    ///
    /// Lines exceeding [`MAX_SSE_LINE_BYTES`] or frames exceeding
    /// [`MAX_SSE_FRAME_BYTES`] are dropped cleanly and the parser resyncs at
    /// the next blank-line frame boundary.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<SseMessage> {
        let mut out = Vec::new();

        for seg in bytes.split_inclusive(|&b| b == b'\n') {
            let has_nl = seg.ends_with(b"\n");

            if self.dropping_oversized_line {
                if has_nl {
                    self.dropping_oversized_line = false;
                    self.drop_current_frame();
                }
                continue;
            }

            if self.buf.len().saturating_add(seg.len()) > MAX_SSE_LINE_BYTES {
                self.buf.clear();
                self.drop_current_frame();
                if !has_nl {
                    self.dropping_oversized_line = true;
                }
                continue;
            }

            self.buf.extend_from_slice(seg);
            if !has_nl {
                break;
            }

            let raw_line = std::mem::take(&mut self.buf);
            let mut end = raw_line.len().saturating_sub(1);
            if end > 0 && raw_line[end - 1] == b'\r' {
                end -= 1;
            }
            let line = String::from_utf8_lossy(&raw_line[..end]).into_owned();

            if line.is_empty() {
                if self.dropping_oversized_frame {
                    self.dropping_oversized_frame = false;
                    self.pending_event = None;
                    self.pending_data.clear();
                    self.pending_data_bytes = 0;
                } else if self.pending_data.is_empty() {
                    self.pending_event = None;
                } else {
                    let event = self
                        .pending_event
                        .take()
                        .unwrap_or_else(|| "message".to_owned());
                    let data = self.pending_data.join("\n");
                    self.pending_data.clear();
                    self.pending_data_bytes = 0;
                    out.push(SseMessage { event, data });
                }
                continue;
            }

            if self.dropping_oversized_frame || line.starts_with(':') {
                continue;
            }

            if let Some(rest) = line.strip_prefix("event:") {
                self.pending_event = Some(rest.trim_start_matches(' ').to_owned());
            } else if let Some(rest) = line.strip_prefix("data:") {
                let val = rest.trim_start_matches(' ');
                let added = val.len().saturating_add(1);
                if self.pending_data_bytes.saturating_add(added) > MAX_SSE_FRAME_BYTES {
                    self.drop_current_frame();
                } else {
                    self.pending_data_bytes += added;
                    self.pending_data.push(val.to_owned());
                }
            }
        }

        out
    }

    fn drop_current_frame(&mut self) {
        self.dropping_oversized_frame = true;
        self.pending_event = None;
        self.pending_data.clear();
        self.pending_data_bytes = 0;
    }
}

fn parse_server_event(msg: &SseMessage) -> Option<ServerEvent> {
    if msg.event == "resync" {
        return Some(ServerEvent::Resync);
    }
    serde_json::from_str::<BoardInvalidationEvent>(&msg.data)
        .ok()
        .map(ServerEvent::Board)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use avarum_core::Realm;
    use avarum_core::api::{BoardEventKind, LeagueInfo};
    use avarum_core::pricing::PricingCurrency;
    use axum::Json;
    use axum::Router;
    use axum::extract::{Path, Query};
    use axum::http::{HeaderMap, HeaderValue};
    use axum::response::IntoResponse;
    use axum::response::sse::{Event, Sse};
    use axum::routing::get;

    use super::*;

    #[test]
    fn sse_parser_handles_split_utf8_crlf_comments_and_resync() {
        let mut parser = SseFrameParser::default();
        // Split a 3-byte UTF-8 em-dash `—` (E2 80 94) across two chunks.
        let mut chunk1 =
            b":keep-alive\r\nevent: board\r\ndata: {\"kind\":\"best_crafts\",\"game\":\"poe1\",\"league\":\"Settlers "
                .to_vec();
        chunk1.extend_from_slice(&[0xE2, 0x80]);
        let mut chunk2 = vec![0x94];
        chunk2.extend_from_slice(b" Test\",\"revision\":7}\r\n\r\n");
        let chunk3 = b"event: resync\ndata: {}\n\n";

        assert_eq!(parser.push(&chunk1), Vec::new());
        let first = parser.push(&chunk2);
        assert_eq!(first.len(), 1);
        assert_eq!(
            parse_server_event(&first[0]),
            Some(ServerEvent::Board(BoardInvalidationEvent {
                kind: BoardEventKind::BestCrafts,
                game: Game::Poe1,
                league: Some("Settlers — Test".to_owned()),
                revision: 7,
            }))
        );

        let second = parser.push(chunk3);
        assert_eq!(second.len(), 1);
        assert_eq!(parse_server_event(&second[0]), Some(ServerEvent::Resync));
    }

    #[test]
    fn api_client_rejects_invalid_header_tokens_upfront() {
        let err = ApiClient::new("http://127.0.0.1:4000", "bad\ntoken")
            .err()
            .unwrap();
        assert!(matches!(err, ApiClientError::InvalidToken(_)));
    }

    #[derive(Default)]
    struct MockCounters {
        not_modified: AtomicUsize,
        last_best_crafts_query: Mutex<HashMap<String, String>>,
    }

    fn mock_leagues(counters: &MockCounters, headers: &HeaderMap) -> axum::response::Response {
        let auth = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok());
        if auth != Some("Bearer good-token") {
            return (
                StatusCode::UNAUTHORIZED,
                Json(ApiError::new("Invalid API token.")),
            )
                .into_response();
        }
        if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some("\"rev-3\"") {
            counters.not_modified.fetch_add(1, Ordering::SeqCst);
            return (
                StatusCode::NOT_MODIFIED,
                [(ETAG, HeaderValue::from_static("\"rev-3\""))],
            )
                .into_response();
        }
        let payload = LeaguesResponse {
            leagues: vec![LeagueInfo {
                id: 1,
                game: Game::Poe1,
                realm: Realm::Pc,
                name: "Settlers of Kalguur".to_owned(),
                started_at: Some(1_700_000_000),
                last_seen_at: Some(1_700_003_600),
                ended_at: None,
                rated_markets: 42,
            }],
        };
        (
            StatusCode::OK,
            [(ETAG, HeaderValue::from_static("\"rev-3\""))],
            Json(payload),
        )
            .into_response()
    }

    fn mock_best_crafts(
        counters: &MockCounters,
        league: &str,
        params: HashMap<String, String>,
    ) -> axum::response::Response {
        if league == "Missing League" {
            return (
                StatusCode::NOT_FOUND,
                Json(ApiError::new("There is no league named Missing League.")),
            )
                .into_response();
        }
        if params.get("max_depth").map(String::as_str) == Some("99") {
            return (
                StatusCode::BAD_REQUEST,
                Json(ApiError::new("max_depth must be between 1 and 5.")),
            )
                .into_response();
        }
        *counters.last_best_crafts_query.lock().unwrap() = params;
        Json(BestCraftsBoard {
            game: Game::Poe1,
            base_currency: PricingCurrency::Chaos,
            divine_worth: None,
            newest_hour: Some(1_700_000_000),
            rows: Vec::new(),
        })
        .into_response()
    }

    fn mock_server_router(counters: &Arc<MockCounters>) -> Router {
        let c1 = Arc::clone(counters);
        let c2 = Arc::clone(counters);

        Router::new()
            .route(
                "/health",
                get(|| async {
                    Json(HealthResponse {
                        status: "ok".to_owned(),
                        version: Some("0.39.0".to_owned()),
                        protocol_version: None,
                        min_client_version: None,
                    })
                }),
            )
            .route(
                "/api/v1/leagues",
                get(move |headers: HeaderMap| {
                    let c1 = Arc::clone(&c1);
                    async move { mock_leagues(&c1, &headers) }
                }),
            )
            .route(
                "/api/v1/{game}/leagues/{league}/best-crafts",
                get(
                    move |Path((_game, league)): Path<(String, String)>,
                          Query(params): Query<HashMap<String, String>>| {
                        let c2 = Arc::clone(&c2);
                        async move { mock_best_crafts(&c2, &league, params) }
                    },
                ),
            )
            .route(
                "/api/v1/events",
                get(|| async {
                    let ev = BoardInvalidationEvent {
                        kind: BoardEventKind::BestCrafts,
                        game: Game::Poe1,
                        league: Some("Settlers of Kalguur".to_owned()),
                        revision: 9,
                    };
                    let data = serde_json::to_string(&ev).unwrap();
                    Sse::new(futures_once(Event::default().event("board").data(data)))
                }),
            )
    }

    #[tokio::test]
    async fn client_handles_health_etag_304_best_crafts_errors_and_sse() {
        let counters = Arc::new(MockCounters::default());
        let app = mock_server_router(&counters);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let bad = ApiClient::new(&base, "wrong").unwrap();
        assert_eq!(bad.health().await.unwrap().status, "ok");
        assert_eq!(bad.leagues().await, Err(ApiClientError::Unauthorized));

        let good = ApiClient::new(&base, "good-token").unwrap();
        let first = good.leagues().await.unwrap();
        let second = good.leagues().await.unwrap();
        assert_eq!(first, second);
        assert_eq!(counters.not_modified.load(Ordering::SeqCst), 1);

        let filter = BestCraftsFilter {
            venues: vec![Venue::Hideout, Venue::ReforgingBench],
            providers: vec!["poe1-oils".to_owned(), "poe1-gems".to_owned()],
            budget: Some(250.0),
            max_depth: Some(3),
            include_thin: false,
            execution_venue: Some(CraftVenue::InstantCx),
        };
        let board = good
            .best_crafts(Game::Poe1, "Settlers of Kalguur", &filter)
            .await
            .unwrap();
        assert_eq!(board.base_currency, PricingCurrency::Chaos);
        let sent = counters.last_best_crafts_query.lock().unwrap().clone();
        assert_eq!(
            sent.get("venues").map(String::as_str),
            Some("hideout,reforging_bench")
        );
        assert_eq!(
            sent.get("providers").map(String::as_str),
            Some("poe1-oils,poe1-gems")
        );
        assert_eq!(sent.get("budget").map(String::as_str), Some("250"));
        assert_eq!(sent.get("max_depth").map(String::as_str), Some("3"));
        assert_eq!(sent.get("include_thin").map(String::as_str), Some("false"));
        assert_eq!(
            sent.get("execution_venue").map(String::as_str),
            Some("instant_cx")
        );

        let not_found = good
            .best_crafts(Game::Poe1, "Missing League", &BestCraftsFilter::default())
            .await;
        assert!(matches!(not_found, Err(ApiClientError::NotFound(_))));

        let bad_depth = good
            .best_crafts(
                Game::Poe1,
                "Settlers of Kalguur",
                &BestCraftsFilter {
                    max_depth: Some(99),
                    ..BestCraftsFilter::default()
                },
            )
            .await;
        assert!(matches!(bad_depth, Err(ApiClientError::BadRequest(_))));

        let (tx, rx) = watch::channel(false);
        let received = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = Arc::clone(&received);
        let tx_clone = tx.clone();

        good.run_event_stream(
            rx,
            |_| {},
            move |ev| {
                recv_clone.lock().unwrap().push(ev);
                let _ = tx_clone.send(true);
            },
        )
        .await;

        let events = received.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0],
            ServerEvent::Board(BoardInvalidationEvent {
                kind: BoardEventKind::BestCrafts,
                game: Game::Poe1,
                league: Some("Settlers of Kalguur".to_owned()),
                revision: 9,
            })
        );

        server_task.abort();
    }

    #[allow(clippy::too_many_lines)]
    fn mock_crafting_router(
        seen_conv_budget: &Arc<Mutex<Option<String>>>,
        seen_reforge_budget: &Arc<Mutex<Option<String>>>,
        seen_cards_budget: &Arc<Mutex<Option<String>>>,
    ) -> Router {
        let b1 = Arc::clone(seen_conv_budget);
        let b2 = Arc::clone(seen_reforge_budget);
        let b3 = Arc::clone(seen_cards_budget);
        Router::new()
            .route(
                "/api/v1/poe1/leagues/{league}/conversions",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let b1 = Arc::clone(&b1);
                    async move {
                        *b1.lock().unwrap() = params.get("budget").cloned();
                        Json(ConversionsBoard {
                            newest_hour: Some(1_700_000_000),
                            divine_worth: None,
                            upgrades: Vec::new(),
                            splinters: Vec::new(),
                            shards: Vec::new(),
                            vendor: Vec::new(),
                            swaps: Vec::new(),
                            harvest: Vec::new(),
                            influence_swaps: Vec::new(),
                        })
                    }
                }),
            )
            .route(
                "/api/v1/poe2/leagues/{league}/reforge",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let b2 = Arc::clone(&b2);
                    async move {
                        *b2.lock().unwrap() = params.get("budget").cloned();
                        Json(ReforgeBoard {
                            newest_hour: Some(1_700_000_000),
                            divine_worth: None,
                            upgrades: Vec::new(),
                            rune_upgrades: Vec::new(),
                            masterwork_runes: Vec::new(),
                            splinters: Vec::new(),
                            shards: Vec::new(),
                            verisium: Vec::new(),
                            rerolls: Vec::new(),
                            unique_reforge: Vec::new(),
                            instill_anoint: None,
                        })
                    }
                }),
            )
            .route(
                "/api/v1/poe1/leagues/{league}/gems",
                get(|| async {
                    Json(GemsBoards {
                        fetched_at: Some(1_700_000_000),
                        gem: Vec::new(),
                        vaal: Vec::new(),
                        doryani: Vec::new(),
                        quality: Vec::new(),
                        vendor_flip: Vec::new(),
                        level: Vec::new(),
                        colour: Vec::new(),
                        pick: Vec::new(),
                        brambleback: Vec::new(),
                    })
                }),
            )
            .route(
                "/api/v1/poe1/leagues/{league}/links",
                get(|| async {
                    Json(LinksBoard {
                        fetched_at: Some(1_700_000_000),
                        materials: None,
                        rows: Vec::new(),
                        corrupted: None,
                    })
                }),
            )
            .route(
                "/api/v1/poe1/leagues/{league}/beasts",
                get(|| async {
                    Json(BeastsBoard {
                        fetched_at: Some(1_700_000_000),
                        beasts: Vec::new(),
                    })
                }),
            )
            .route(
                "/api/v1/poe2/leagues/{league}/remnants",
                get(|| async {
                    Json(RemnantsBoard {
                        base_unit: "ex".to_owned(),
                        divine_rate: Some(200.0),
                        market_updated_at: Some(1_700_000_000),
                        catalog_updated_at: Some(1_700_000_000),
                        categories: Vec::new(),
                        runes: Vec::new(),
                        recipes: Vec::new(),
                    })
                }),
            )
            .route(
                "/api/v1/poe1/leagues/{league}/cards",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let b3 = Arc::clone(&b3);
                    async move {
                        *b3.lock().unwrap() = params.get("budget").cloned();
                        Json(CardsBoard {
                            newest_hour: Some(1_700_000_000),
                            divine_worth: None,
                            one: Vec::new(),
                            best: Vec::new(),
                            unique_ranges: std::collections::BTreeMap::new(),
                        })
                    }
                }),
            )
    }

    #[tokio::test]
    async fn client_calls_all_crafting_board_endpoints_and_budget_query() {
        let seen_conv_budget = Arc::new(Mutex::new(None::<String>));
        let seen_reforge_budget = Arc::new(Mutex::new(None::<String>));
        let seen_cards_budget = Arc::new(Mutex::new(None::<String>));
        let app = mock_crafting_router(&seen_conv_budget, &seen_reforge_budget, &seen_cards_budget);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "token").unwrap();
        let conv = client
            .conversions(Game::Poe1, "Settlers", Some(25.0))
            .await
            .unwrap();
        assert_eq!(conv.newest_hour, Some(1_700_000_000));
        assert_eq!(seen_conv_budget.lock().unwrap().as_deref(), Some("25"));

        let refg = client
            .reforge(Game::Poe2, "Dawn", Some(10.5))
            .await
            .unwrap();
        assert_eq!(refg.newest_hour, Some(1_700_000_000));
        assert_eq!(seen_reforge_budget.lock().unwrap().as_deref(), Some("10.5"));

        assert_eq!(
            client
                .gems(Game::Poe1, "Settlers")
                .await
                .unwrap()
                .fetched_at,
            Some(1_700_000_000)
        );
        assert_eq!(
            client
                .links(Game::Poe1, "Settlers")
                .await
                .unwrap()
                .fetched_at,
            Some(1_700_000_000)
        );
        assert_eq!(
            client
                .beasts(Game::Poe1, "Settlers")
                .await
                .unwrap()
                .fetched_at,
            Some(1_700_000_000)
        );
        assert_eq!(
            client
                .remnants(Game::Poe2, "Dawn")
                .await
                .unwrap()
                .market_updated_at,
            Some(1_700_000_000)
        );
        assert_eq!(
            client
                .cards(Game::Poe1, "Settlers", Some(12.5))
                .await
                .unwrap()
                .newest_hour,
            Some(1_700_000_000)
        );
        assert_eq!(seen_cards_budget.lock().unwrap().as_deref(), Some("12.5"));

        server_task.abort();
    }

    fn mock_live_cache_router(
        hits: &Arc<std::sync::atomic::AtomicUsize>,
        ev_rx: &Arc<tokio::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Event>>>>,
    ) -> Router {
        let hits_for_route = Arc::clone(hits);
        let ev_rx_for_route = Arc::clone(ev_rx);
        Router::new()
            .route(
                "/api/v1/poe1/leagues/Covens/exchange",
                get(move |headers: axum::http::HeaderMap| {
                    let hits = Arc::clone(&hits_for_route);
                    async move {
                        let count = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        let etag = if count <= 2 { "\"rev-1\"" } else { "\"rev-2\"" };
                        if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(etag) {
                            return (
                                StatusCode::NOT_MODIFIED,
                                [(ETAG, HeaderValue::from_str(etag).unwrap())],
                            )
                                .into_response();
                        }
                        let resp = ExchangeResponse {
                            ended: false,
                            board: avarum_core::exchange::ExchangeBoard {
                                newest_hour: Some(1_700_000_000 + i64::try_from(count).unwrap()),
                                groups: Vec::new(),
                            },
                            shocks: None,
                        };
                        (
                            StatusCode::OK,
                            [(ETAG, HeaderValue::from_str(etag).unwrap())],
                            Json(resp),
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                "/api/v1/events",
                get(move || {
                    let rx_slot = Arc::clone(&ev_rx_for_route);
                    async move {
                        let rx = rx_slot.lock().await.take().unwrap();
                        Sse::new(ChannelStream(rx))
                    }
                }),
            )
    }

    #[tokio::test]
    async fn sse_live_serves_cached_boards_without_http_until_invalidated_or_disconnected() {
        use std::sync::atomic::AtomicUsize;

        let hits = Arc::new(AtomicUsize::new(0));
        let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
        let ev_rx = Arc::new(tokio::sync::Mutex::new(Some(ev_rx)));
        let app = mock_live_cache_router(&hits, &ev_rx);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "token").unwrap();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (live_tx, mut live_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let (inv_tx, mut inv_rx) = tokio::sync::mpsc::unbounded_channel::<ServerEvent>();
        let sse_client = client.clone();

        let sse_task = tokio::spawn(async move {
            sse_client
                .run_event_stream(
                    shutdown_rx,
                    move |state| {
                        if state == ConnectionState::Live {
                            let _ = live_tx.send(());
                        }
                    },
                    move |ev| {
                        let _ = inv_tx.send(ev);
                    },
                )
                .await;
        });

        // Wait until SSE is Live.
        tokio::time::timeout(Duration::from_secs(5), live_rx.recv())
            .await
            .unwrap()
            .unwrap();

        // First fetch hits server; second fetch returns immediately from memory (0 extra HTTP).
        let r1 = client.exchange(Game::Poe1, "Covens").await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let r2 = client.exchange(Game::Poe1, "Covens").await.unwrap();
        assert_eq!(r1, r2);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // SSE Shocks event also invalidates Exchange, causing a conditional 304 revalidation.
        let shock_json = serde_json::to_string(&BoardInvalidationEvent {
            kind: BoardEventKind::Shocks,
            game: Game::Poe1,
            league: Some("Covens".to_owned()),
            revision: 2,
        })
        .unwrap();
        ev_tx
            .send(Event::default().event("board").data(shock_json))
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), inv_rx.recv())
            .await
            .unwrap()
            .unwrap();

        let r3 = client.exchange(Game::Poe1, "Covens").await.unwrap();
        assert_eq!(r3, r1);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        // After 304 while still live, subsequent call is cached again (0 HTTP).
        let _ = client.exchange(Game::Poe1, "Covens").await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Shutting down SSE drops SseLiveGuard -> next call revalidates and sees rev-2.
        let _ = shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), sse_task).await;
        let r4 = client.exchange(Game::Poe1, "Covens").await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_ne!(r4.board.newest_hour, r1.board.newest_hour);

        server_task.abort();
    }

    #[tokio::test]
    async fn price_index_caches_with_etags() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_idx = Arc::clone(&hits);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/Settlers/price-index",
            get(move |headers: axum::http::HeaderMap| {
                let hits = Arc::clone(&hits_idx);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok())
                        == Some("\"idx-v1\"")
                    {
                        return (
                            StatusCode::NOT_MODIFIED,
                            [(ETAG, HeaderValue::from_static("\"idx-v1\""))],
                            String::new(),
                        )
                            .into_response();
                    }
                    let body = PriceIndexResponse {
                        game: Game::Poe1,
                        league: "Settlers".to_owned(),
                        base_unit: "c".to_owned(),
                        divine_rate: Some(150.0),
                        exalted_rate: None,
                        exchange_updated_at: Some(1_700_000_000),
                        ninja_updated_at: Some(1_700_000_100),
                        entries: Vec::new(),
                    };
                    (
                        StatusCode::OK,
                        [(ETAG, HeaderValue::from_static("\"idx-v1\""))],
                        Json(body),
                    )
                        .into_response()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "secret").unwrap();
        let idx1 = client.price_index(Game::Poe1, "Settlers").await.unwrap();
        let idx2 = client.price_index(Game::Poe1, "Settlers").await.unwrap();
        assert!(Arc::ptr_eq(&idx1, &idx2));
        assert_eq!(idx1.divine_rate, Some(150.0));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        server_task.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn gem_outcomes_sends_query_params_caches_with_etags_and_handles_404() {
        use std::sync::atomic::AtomicUsize;

        use avarum_core::gems::{CorruptOutcome, CorruptState};

        let hits = Arc::new(AtomicUsize::new(0));
        let not_modified_hits = Arc::new(AtomicUsize::new(0));
        let seen_params = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let h = Arc::clone(&hits);
        let nm = Arc::clone(&not_modified_hits);
        let sp = Arc::clone(&seen_params);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/{league}/gems/outcomes",
            get(
                move |headers: axum::http::HeaderMap,
                      Query(params): Query<HashMap<String, String>>| {
                    let h = Arc::clone(&h);
                    let nm = Arc::clone(&nm);
                    let sp = Arc::clone(&sp);
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        *sp.lock().unwrap() = params.clone();
                        if params.get("gem").map(String::as_str) != Some("Spark") {
                            return (
                                axum::http::StatusCode::NOT_FOUND,
                                Json(ApiError::new(
                                    "That gem corruption row is not in this league.",
                                )),
                            )
                                .into_response();
                        }
                        let etag = "\"rev-7-abc\"";
                        if headers
                            .get(axum::http::header::IF_NONE_MATCH)
                            .and_then(|v| v.to_str().ok())
                            == Some(etag)
                        {
                            nm.fetch_add(1, Ordering::Relaxed);
                            return (
                                axum::http::StatusCode::NOT_MODIFIED,
                                [(axum::http::header::ETAG, etag)],
                            )
                                .into_response();
                        }
                        (
                            [(axum::http::header::ETAG, etag)],
                            Json(GemOutcomesResponse {
                                outcomes: vec![CorruptOutcome {
                                    state: CorruptState::Gem {
                                        vaal: false,
                                        level: 21,
                                        quality: 20,
                                    },
                                    chance: 0.125,
                                    chaos: Some(800.0),
                                    listings: Some(25),
                                }],
                            }),
                        )
                            .into_response()
                    }
                },
            ),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "tok").unwrap();
        client.set_sse_live(true);

        let first = client
            .gem_outcomes(Game::Poe1, "Covens", GemCorruptKind::Vaal, "Spark", "20/20")
            .await
            .unwrap();
        assert_eq!(first.outcomes.len(), 1);
        assert_eq!(first.outcomes[0].chaos, Some(800.0));
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        {
            let p = seen_params.lock().unwrap();
            assert_eq!(p.get("kind").map(String::as_str), Some("vaal"));
            assert_eq!(p.get("gem").map(String::as_str), Some("Spark"));
            assert_eq!(p.get("variant").map(String::as_str), Some("20/20"));
        }

        // Fresh cache fast path while SSE is live avoids a second HTTP request.
        let cached = client
            .gem_outcomes(Game::Poe1, "Covens", GemCorruptKind::Vaal, "Spark", "20/20")
            .await
            .unwrap();
        assert_eq!(cached, first);
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        // Invalidating an unrelated board kind leaves gem outcomes fresh in cache.
        client.invalidate_board(BoardEventKind::Links);
        let still_cached = client
            .gem_outcomes(Game::Poe1, "Covens", GemCorruptKind::Vaal, "Spark", "20/20")
            .await
            .unwrap();
        assert_eq!(still_cached, first);
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        // Revalidation after Gems invalidation sends If-None-Match and reuses cached response on 304.
        client.invalidate_board(BoardEventKind::Gems);
        let second = client
            .gem_outcomes(Game::Poe1, "Covens", GemCorruptKind::Vaal, "Spark", "20/20")
            .await
            .unwrap();
        assert_eq!(second, first);
        assert_eq!(hits.load(Ordering::Relaxed), 2);
        assert_eq!(not_modified_hits.load(Ordering::Relaxed), 1);

        // Missing gem returns NotFound cleanly.
        let err = client
            .gem_outcomes(
                Game::Poe1,
                "Covens",
                GemCorruptKind::QualityVaalDoryani,
                "Missing",
                "20/0",
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ApiClientError::NotFound(_)));

        server_task.abort();
    }

    #[tokio::test]
    async fn filter_economy_endpoint_caches_and_revalidates_on_invalidation() {
        let hits = Arc::new(AtomicUsize::new(0));
        let not_modified_hits = Arc::new(AtomicUsize::new(0));
        let hits_r = Arc::clone(&hits);
        let nm_r = Arc::clone(&not_modified_hits);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/Settlers/filter-economy",
            get(move |headers: HeaderMap| {
                let hits_c = Arc::clone(&hits_r);
                let nm_c = Arc::clone(&nm_r);
                async move {
                    hits_c.fetch_add(1, Ordering::Relaxed);
                    if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok())
                        == Some("\"fe-etag-1\"")
                    {
                        nm_c.fetch_add(1, Ordering::Relaxed);
                        return (StatusCode::NOT_MODIFIED, [(ETAG, "\"fe-etag-1\"")])
                            .into_response();
                    }
                    let board = FilterEconomyBoard {
                        game: Game::Poe1,
                        realm: avarum_core::Realm::Pc,
                        league: "Settlers".to_owned(),
                        base_unit: "c".to_owned(),
                        divine_rate: Some(150.0),
                        exalted_rate: Some(12.0),
                        chaos_rate: Some(1.0),
                        fetched_at: Some(1_700_000_000),
                        exchange_updated_at: Some(1_700_000_000),
                        ninja_updated_at: Some(1_700_000_000),
                        is_fresh: true,
                        stale_reason: None,
                        items: Vec::new(),
                        unique_bases: Vec::new(),
                        chancing_bases: Vec::new(),
                        crafting_bases: Vec::new(),
                        cluster_jewels: Vec::new(),
                        item_classes: std::collections::BTreeMap::new(),
                        base_catalog: Vec::new(),
                    };
                    (StatusCode::OK, [(ETAG, "\"fe-etag-1\"")], Json(board)).into_response()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "tok").unwrap();
        client.set_sse_live(true);

        let first = client.filter_economy(Game::Poe1, "Settlers").await.unwrap();
        assert_eq!(first.league, "Settlers");
        assert!(first.is_fresh);
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        // Fresh cache fast path while SSE is live.
        let cached = client.filter_economy(Game::Poe1, "Settlers").await.unwrap();
        assert!(Arc::ptr_eq(&cached, &first));
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        // Invalidation revalidates with If-None-Match and reuses cached Arc on 304.
        client.invalidate_board(BoardEventKind::FilterEconomy);
        let revalidated = client.filter_economy(Game::Poe1, "Settlers").await.unwrap();
        assert!(Arc::ptr_eq(&revalidated, &first));
        assert_eq!(hits.load(Ordering::Relaxed), 2);
        assert_eq!(not_modified_hits.load(Ordering::Relaxed), 1);

        server_task.abort();
    }

    #[test]
    fn connection_state_status_display_maps_all_variants() {
        assert_eq!(
            ConnectionState::Live.status_display(),
            ("Live", "text-profit")
        );
        assert_eq!(
            ConnectionState::Live.status_tooltip(),
            "Connection: Live — open Settings"
        );
        assert_eq!(
            ConnectionState::Connecting.status_display(),
            ("Connecting", "text-warn")
        );
        assert_eq!(
            ConnectionState::Connecting.status_tooltip(),
            "Connection: Connecting — open Settings"
        );
        let transient = ConnectionState::Reconnecting {
            attempt: 1,
            last_error: "timeout".to_owned(),
            auth_failure: None,
        };
        assert_eq!(transient.status_display(), ("Reconnecting", "text-warn"));
        assert_eq!(
            transient.status_tooltip(),
            "Connection: Reconnecting — open Settings"
        );
        let unauth = ConnectionState::Reconnecting {
            attempt: 1,
            last_error: ApiClientError::Unauthorized.to_string(),
            auth_failure: Some(SseAuthFailure::Unauthorized),
        };
        assert_eq!(unauth.status_display(), ("Auth error", "text-loss"));
        assert_eq!(
            unauth.status_tooltip(),
            "API token rejected — open Settings"
        );
        assert!(unauth.is_auth_paused());

        let forbidden = ConnectionState::Reconnecting {
            attempt: 1,
            last_error: ApiClientError::Forbidden.user_message(),
            auth_failure: Some(SseAuthFailure::Forbidden),
        };
        assert_eq!(forbidden.status_display(), ("Access denied", "text-loss"));
        assert_eq!(
            forbidden.status_tooltip(),
            "Access denied by server — open Settings"
        );
        assert!(forbidden.is_auth_paused());

        assert!(!transient.is_auth_paused());
        assert!(!ConnectionState::Live.is_auth_paused());
        assert!(!ConnectionState::Connecting.is_auth_paused());
        assert!(!ConnectionState::Disconnected.is_auth_paused());
        assert_eq!(
            ConnectionState::Disconnected.status_display(),
            ("Offline", "text-faint")
        );
        assert_eq!(
            ConnectionState::Disconnected.status_tooltip(),
            "Connection: Offline — open Settings"
        );
        assert_eq!(
            ConnectionState::Disconnected.status_display_for_config(false),
            ("Not connected", "text-faint")
        );
        assert_eq!(
            ConnectionState::Disconnected.status_tooltip_for_config(false),
            "Server not connected — open Settings"
        );
        assert_eq!(
            ConnectionState::Disconnected.status_display_for_config(true),
            ("Offline", "text-faint")
        );
        assert_eq!(
            ConnectionState::Live.status_display_for_config(false),
            ("Live", "text-profit")
        );
    }

    #[tokio::test]
    async fn event_stream_reports_unauthorized_on_401() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let app = Router::new().route(
            "/api/v1/events",
            get(move || {
                let hits_srv = Arc::clone(&hits_srv);
                async move {
                    hits_srv.fetch_add(1, Ordering::SeqCst);
                    StatusCode::UNAUTHORIZED
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "bad-token").unwrap();
        let (sd_tx, sd_rx) = watch::channel(false);
        let saw_unauthorized = Arc::new(AtomicBool::new(false));
        let saw_flag = Arc::clone(&saw_unauthorized);
        let unauth_notify = Arc::new(tokio::sync::Notify::new());
        let unauth_notify_cb = Arc::clone(&unauth_notify);

        let stream_task = tokio::spawn(async move {
            client
                .run_event_stream(
                    sd_rx,
                    move |state| {
                        if let ConnectionState::Reconnecting {
                            auth_failure: Some(SseAuthFailure::Unauthorized),
                            ..
                        } = state
                        {
                            saw_flag.store(true, Ordering::SeqCst);
                            unauth_notify_cb.notify_one();
                        }
                    },
                    |_| {},
                )
                .await;
        });

        tokio::time::timeout(Duration::from_secs(5), unauth_notify.notified())
            .await
            .expect("401 stream should report unauthorized state");
        assert!(saw_unauthorized.load(Ordering::SeqCst));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(
            !stream_task.is_finished(),
            "401 stream should stay parked awaiting shutdown rather than exiting"
        );

        let _ = sd_tx.send(true);
        tokio::time::timeout(Duration::from_secs(5), stream_task)
            .await
            .expect("401 stream should exit promptly on shutdown")
            .unwrap();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "401 should pause auto-retries until credentials change or manual reconnect"
        );
        server_task.abort();
    }

    #[tokio::test]
    async fn event_stream_reports_forbidden_and_pauses_retries_on_403() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let app = Router::new()
            .route("/api/v1/leagues", get(|| async { StatusCode::FORBIDDEN }))
            .route(
                "/api/v1/events",
                get(move || {
                    let hits_srv = Arc::clone(&hits_srv);
                    async move {
                        hits_srv.fetch_add(1, Ordering::SeqCst);
                        StatusCode::FORBIDDEN
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "valid-token").unwrap();
        assert_eq!(client.leagues().await, Err(ApiClientError::Forbidden));

        let (sd_tx, sd_rx) = watch::channel(false);
        let saw_forbidden = Arc::new(AtomicBool::new(false));
        let saw_flag = Arc::clone(&saw_forbidden);
        let last_err = Arc::new(Mutex::new(String::new()));
        let last_err_cb = Arc::clone(&last_err);
        let forbidden_notify = Arc::new(tokio::sync::Notify::new());
        let forbidden_notify_cb = Arc::clone(&forbidden_notify);

        let stream_task = tokio::spawn(async move {
            client
                .run_event_stream(
                    sd_rx,
                    move |state| {
                        if let ConnectionState::Reconnecting {
                            auth_failure: Some(SseAuthFailure::Forbidden),
                            last_error,
                            ..
                        } = state
                        {
                            *last_err_cb.lock().unwrap() = last_error;
                            saw_flag.store(true, Ordering::SeqCst);
                            forbidden_notify_cb.notify_one();
                        }
                    },
                    |_| {},
                )
                .await;
        });

        tokio::time::timeout(Duration::from_secs(5), forbidden_notify.notified())
            .await
            .expect("403 stream should report forbidden state");
        assert!(saw_forbidden.load(Ordering::SeqCst));
        let err_msg = last_err.lock().unwrap().clone();
        assert!(err_msg.to_ascii_lowercase().contains("access"));
        assert!(!err_msg.contains("403"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(
            !stream_task.is_finished(),
            "403 stream should stay parked awaiting shutdown rather than exiting"
        );

        // Wait past `backoff_delay(1)` (1s) to verify 403 does not fall into auto-retry.
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "403 must remain parked without retrying past initial backoff"
        );

        let _ = sd_tx.send(true);
        tokio::time::timeout(Duration::from_secs(5), stream_task)
            .await
            .expect("403 stream should exit promptly on shutdown")
            .unwrap();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "403 should pause auto-retries until credentials change or manual reconnect"
        );
        server_task.abort();
    }

    #[tokio::test]
    async fn wait_for_shutdown_parks_until_signaled() {
        let (tx, mut rx) = watch::channel(false);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), wait_for_shutdown(&mut rx))
                .await
                .is_err(),
            "wait_for_shutdown must remain parked while false"
        );
        let _ = tx.send(true);
        tokio::time::timeout(Duration::from_secs(1), wait_for_shutdown(&mut rx))
            .await
            .expect("wait_for_shutdown should resolve immediately once true");
    }

    struct ChannelStream(tokio::sync::mpsc::UnboundedReceiver<Event>);

    impl futures_core::Stream for ChannelStream {
        type Item = Result<Event, Infallible>;

        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            self.0.poll_recv(cx).map(|opt| opt.map(Ok))
        }
    }

    struct OnceStream<T>(Option<T>);

    fn futures_once(ev: Event) -> OnceStream<Result<Event, Infallible>> {
        OnceStream(Some(Ok(ev)))
    }

    impl<T: Unpin> futures_core::Stream for OnceStream<T> {
        type Item = T;

        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(self.0.take())
        }
    }

    #[test]
    fn api_client_error_user_message_hides_transport_and_decode_internals() {
        let transport = ApiClientError::Transport(
            "error sending request for url (http://127.0.0.1:4000): tcp connect error: os error 10061"
                .to_owned(),
        );
        let t_msg = transport.user_message();
        assert!(!t_msg.contains("os error"));
        assert!(!t_msg.contains("tcp connect"));

        let decode = ApiClientError::Decode("missing field `rows` at line 1 column 42".to_owned());
        let d_msg = decode.user_message();
        assert!(!d_msg.contains("line 1"));
        assert!(!d_msg.contains("missing field"));

        let status = ApiClientError::HttpStatus {
            status: 502,
            message: "<html>502 Bad Gateway</html>".to_owned(),
        };
        let s_msg = status.user_message();
        assert!(!s_msg.contains("<html>"));
        assert!(s_msg.contains("internal error"));

        assert!(
            ApiClientError::Unauthorized
                .user_message()
                .contains("Settings")
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn invest_endpoint_sends_query_params_caches_with_etag_and_expires_on_utc_hour_rollover()
    {
        let hits = Arc::new(AtomicUsize::new(0));
        let not_modified_hits = Arc::new(AtomicUsize::new(0));
        let seen_params = Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let hits_r = Arc::clone(&hits);
        let nm_r = Arc::clone(&not_modified_hits);
        let sp_r = Arc::clone(&seen_params);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/Mirage/invest",
            get(
                move |headers: HeaderMap, Query(params): Query<HashMap<String, String>>| {
                    let hits_c = Arc::clone(&hits_r);
                    let nm_c = Arc::clone(&nm_r);
                    let sp_c = Arc::clone(&sp_r);
                    async move {
                        hits_c.fetch_add(1, Ordering::Relaxed);
                        *sp_c.lock().unwrap() = params;
                        if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok())
                            == Some("\"inv-etag-1\"")
                        {
                            nm_c.fetch_add(1, Ordering::Relaxed);
                            return (StatusCode::NOT_MODIFIED, [(ETAG, "\"inv-etag-1\"")])
                                .into_response();
                        }
                        let board = InvestBoard {
                            game: Game::Poe1,
                            base_currency: avarum_core::pricing::PricingCurrency::Chaos,
                            divine_worth: None,
                            newest_hour: Some(1_700_000_000),
                            evaluated_at: 1_700_000_000,
                            faustus: Vec::new(),
                            slot_plan: None,
                            buy_now: Vec::new(),
                            instant: Vec::new(),
                        };
                        (StatusCode::OK, [(ETAG, "\"inv-etag-1\"")], Json(board)).into_response()
                    }
                },
            ),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiClient::new(&format!("http://{addr}"), "tok").unwrap();
        client.set_sse_live(true);

        let first = client
            .invest(
                Game::Poe1,
                "Mirage",
                Some(25.5),
                Some(150_000),
                Some(4),
                Some(0.25),
                &[12, 4, 12],
                true,
                &[
                    PricingCurrency::Divine,
                    PricingCurrency::Exalted,
                    PricingCurrency::Divine,
                ],
            )
            .await
            .unwrap();
        assert_eq!(first.game, Game::Poe1);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        {
            let p = seen_params.lock().unwrap();
            assert_eq!(p.get("budget").map(String::as_str), Some("25.5"));
            assert_eq!(p.get("gold").map(String::as_str), Some("150000"));
            assert_eq!(p.get("slots").map(String::as_str), Some("4"));
            assert_eq!(
                p.get("min_profit_per_10k_gold").map(String::as_str),
                Some("0.25")
            );
            assert_eq!(p.get("exclude_markets").map(String::as_str), Some("4,12"));
            assert_eq!(p.get("hide_traps").map(String::as_str), Some("true"));
            assert_eq!(p.get("currencies").map(String::as_str), Some("ex,div"));
        }

        // Fresh cache fast path while SSE is live within the same UTC hour.
        let cached = client
            .invest(
                Game::Poe1,
                "Mirage",
                Some(25.5),
                Some(150_000),
                Some(4),
                Some(0.25),
                &[4, 12],
                true,
                &[PricingCurrency::Exalted, PricingCurrency::Divine],
            )
            .await
            .unwrap();
        assert_eq!(cached, first);
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        // Invalidation revalidates with If-None-Match and handles 304 Not Modified.
        client.invalidate_board(BoardEventKind::Invest);
        let revalidated = client
            .invest(
                Game::Poe1,
                "Mirage",
                Some(25.5),
                Some(150_000),
                Some(4),
                Some(0.25),
                &[4, 12],
                true,
                &[PricingCurrency::Exalted, PricingCurrency::Divine],
            )
            .await
            .unwrap();
        assert_eq!(revalidated, first);
        assert_eq!(hits.load(Ordering::Relaxed), 2);
        assert_eq!(not_modified_hits.load(Ordering::Relaxed), 1);

        server_task.abort();

        // UTC hour rollover invalidates `Invest` entries in EtagCache while leaving other kinds fresh.
        let mut cache = EtagCache::default();
        cache.insert(
            "inv".to_owned(),
            "\"e1\"".to_owned(),
            Arc::new(42u32),
            BoardEventKind::Invest,
            true,
            100,
        );
        cache.insert(
            "sp".to_owned(),
            "\"e2\"".to_owned(),
            Arc::new(99u32),
            BoardEventKind::Spreads,
            true,
            100,
        );
        assert_eq!(
            cache.get_fresh_arc_at::<u32>("inv", 100).as_deref(),
            Some(&42)
        );
        assert!(cache.get_fresh_arc_at::<u32>("inv", 101).is_none());
        assert_eq!(
            cache.get_fresh_arc_at::<u32>("sp", 101).as_deref(),
            Some(&99)
        );
    }

    #[allow(clippy::too_many_lines)]
    #[tokio::test]
    async fn push_channel_api_methods_send_bearer_auth_and_parse_responses() {
        use avarum_core::push::{
            PushChannelDto, PushProviderKind, PushSeverity, TestPushRequest, TestPushResponse,
            UpsertPushChannelRequest,
        };
        use axum::http::{HeaderMap, StatusCode};
        use axum::routing::{delete, post, put};
        use axum::{Json, Router};
        use tokio::net::TcpListener;

        let app = Router::new()
            .route(
                "/api/v1/push/channels",
                put(
                    |headers: HeaderMap, Json(req): Json<UpsertPushChannelRequest>| async move {
                        if headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
                            != Some("Bearer desk-tok")
                        {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(serde_json::json!({ "error": "unauthorized" })),
                            );
                        }
                        let dto = PushChannelDto {
                            id: 7,
                            provider: req.provider,
                            enabled: req.enabled,
                            base_url: req.base_url,
                            topic: req.topic,
                            has_token: req.token.is_some(),
                            min_severity: req.min_severity,
                            notify_shocks: req.notify_shocks,
                            notify_new_leagues: req.notify_new_leagues,
                            games: req.games,
                            updated_at: 1_700_000_000,
                        };
                        (StatusCode::OK, Json(serde_json::to_value(dto).unwrap()))
                    },
                ),
            )
            .route(
                "/api/v1/push/channels/ntfy",
                delete(|headers: HeaderMap| async move {
                    if headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
                        != Some("Bearer desk-tok")
                    {
                        return StatusCode::UNAUTHORIZED;
                    }
                    StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/api/v1/push/test",
                post(
                    |headers: HeaderMap, Json(_req): Json<TestPushRequest>| async move {
                        if headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
                            != Some("Bearer desk-tok")
                        {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(serde_json::json!({ "error": "unauthorized" })),
                            );
                        }
                        (
                            StatusCode::OK,
                            Json(
                                serde_json::to_value(TestPushResponse {
                                    ok: true,
                                    message: "Server test notification sent via ntfy.".to_owned(),
                                })
                                .unwrap(),
                            ),
                        )
                    },
                ),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let api = ApiClient::new(&base_url, "desk-tok").unwrap();
        let saved = api
            .upsert_push_channel(&UpsertPushChannelRequest {
                provider: PushProviderKind::Ntfy,
                enabled: true,
                base_url: "https://ntfy.test.invalid".to_owned(),
                topic: "avarum-api-test".to_owned(),
                token: Some("tk_1".to_owned()),
                clear_token: false,
                min_severity: PushSeverity::Warning,
                notify_shocks: true,
                notify_new_leagues: true,
                games: vec![Game::Poe1],
            })
            .await
            .unwrap();
        assert_eq!(saved.id, 7);
        assert!(saved.has_token);

        let test_out = api
            .test_server_push(&TestPushRequest {
                provider: PushProviderKind::Ntfy,
                base_url: Some("https://ntfy.test.invalid".to_owned()),
                topic: Some("avarum-api-test".to_owned()),
                token: None,
            })
            .await
            .unwrap();
        assert!(test_out.ok);

        api.delete_push_channel(PushProviderKind::Ntfy)
            .await
            .unwrap();

        let bad_api = ApiClient::new(&base_url, "wrong-tok").unwrap();
        assert_eq!(
            bad_api
                .delete_push_channel(PushProviderKind::Ntfy)
                .await
                .unwrap_err(),
            ApiClientError::Unauthorized
        );

        server.abort();
    }

    #[test]
    fn sse_parser_bounds_oversized_lines_and_frames_and_resyncs() {
        let mut parser = SseFrameParser::default();

        // Single huge unterminated line must never grow `buf` past MAX_SSE_LINE_BYTES.
        let giant_line = vec![b'a'; MAX_SSE_LINE_BYTES + 1024];
        assert_eq!(parser.push(&giant_line), Vec::new());
        assert!(parser.buf.len() <= MAX_SSE_LINE_BYTES);
        assert_eq!(parser.push(b"still-too-long\n\n"), Vec::new());

        // Subsequent valid frame must parse cleanly after resync.
        let valid = parser.push(b"event: resync\ndata: {}\n\n");
        assert_eq!(valid.len(), 1);
        assert_eq!(parse_server_event(&valid[0]), Some(ServerEvent::Resync));

        // Multi-line frame exceeding MAX_SSE_FRAME_BYTES is dropped and resyncs.
        let chunk_line = format!("data: {}\n", "x".repeat(4096));
        for _ in 0..=(MAX_SSE_FRAME_BYTES / 4096) {
            assert_eq!(parser.push(chunk_line.as_bytes()), Vec::new());
        }
        assert!(parser.pending_data_bytes <= MAX_SSE_FRAME_BYTES);
        assert_eq!(parser.push(b"\n"), Vec::new());

        let after_frame_drop = parser.push(b"event: resync\ndata: {}\n\n");
        assert_eq!(after_frame_drop.len(), 1);
        assert_eq!(
            parse_server_event(&after_frame_drop[0]),
            Some(ServerEvent::Resync)
        );
    }

    #[tokio::test]
    async fn api_client_does_not_follow_redirects_and_caps_response_size() {
        let target_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&target_hits);

        let app = Router::new()
            .route(
                "/health",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(reqwest::header::LOCATION, "/redirect-target")],
                    )
                }),
            )
            .route(
                "/redirect-target",
                get(move || {
                    let hits = Arc::clone(&hits_clone);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(HealthResponse {
                            status: "ok".to_owned(),
                            version: Some("0.58.0".to_owned()),
                            protocol_version: None,
                            min_client_version: None,
                        })
                    }
                }),
            )
            .route("/oversized", get(|| async { "x".repeat(256) }))
            .route(
                "/oversized-stream",
                get(|| async {
                    struct FixedChunks(usize);
                    impl futures_core::Stream for FixedChunks {
                        type Item = Result<Vec<u8>, std::io::Error>;
                        fn poll_next(
                            mut self: std::pin::Pin<&mut Self>,
                            _cx: &mut std::task::Context<'_>,
                        ) -> std::task::Poll<Option<Self::Item>> {
                            if self.0 == 0 {
                                std::task::Poll::Ready(None)
                            } else {
                                self.0 -= 1;
                                std::task::Poll::Ready(Some(Ok(vec![b'x'; 32])))
                            }
                        }
                    }
                    axum::body::Body::from_stream(FixedChunks(4))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "secret-token").unwrap();
        let err = api.health().await.unwrap_err();
        assert!(matches!(
            err,
            ApiClientError::HttpStatus { status: 302, .. }
        ));
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);

        // Content-Length fast-reject path.
        let raw_resp = api
            .http
            .get(format!("{base_url}/oversized"))
            .send()
            .await
            .unwrap();
        let cap_err = read_bounded_bytes(raw_resp, 64).await.unwrap_err();
        assert!(matches!(cap_err, ApiClientError::Transport(_)));

        // Streaming chunk accumulation cap path (no Content-Length header).
        let stream_resp = api
            .http
            .get(format!("{base_url}/oversized-stream"))
            .send()
            .await
            .unwrap();
        assert_eq!(stream_resp.content_length(), None);
        let stream_err = read_bounded_bytes(stream_resp, 64).await.unwrap_err();
        assert!(matches!(stream_err, ApiClientError::Transport(_)));

        server.abort();
    }

    #[test]
    fn parse_retry_after_header_clamps_and_rejects_invalid() {
        let mut headers = reqwest::header::HeaderMap::new();
        assert_eq!(parse_retry_after_header(&headers), None);

        headers.insert(RETRY_AFTER, HeaderValue::from_static(" 0 "));
        assert_eq!(
            parse_retry_after_header(&headers),
            Some(Duration::from_secs(1))
        );

        headers.insert(RETRY_AFTER, HeaderValue::from_static("45"));
        assert_eq!(
            parse_retry_after_header(&headers),
            Some(Duration::from_secs(45))
        );

        headers.insert(RETRY_AFTER, HeaderValue::from_static("9999"));
        assert_eq!(
            parse_retry_after_header(&headers),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );

        headers.insert(RETRY_AFTER, HeaderValue::from_static("not-a-number"));
        assert_eq!(parse_retry_after_header(&headers), None);
    }

    #[tokio::test]
    async fn sse_429_honors_retry_after_and_emits_periodic_resync_fallback() {
        let hit_times: Arc<Mutex<Vec<Instant>>> = Arc::new(Mutex::new(Vec::new()));
        let hit_times_clone = Arc::clone(&hit_times);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shutdown_on_second_hit = shutdown_tx.clone();

        let app = Router::new().route(
            "/api/v1/events",
            get(move || {
                let hit_times = Arc::clone(&hit_times_clone);
                let shutdown = shutdown_on_second_hit.clone();
                async move {
                    let count = {
                        let mut guard = hit_times.lock().unwrap();
                        guard.push(Instant::now());
                        guard.len()
                    };
                    if count >= 2 {
                        let _ = shutdown.send(true);
                    }
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(RETRY_AFTER, HeaderValue::from_static("2"))],
                        Json(ApiError::new("Too many streams.")),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        let resyncs = Arc::new(AtomicUsize::new(0));
        let resyncs_clone = Arc::clone(&resyncs);

        let task = tokio::spawn(async move {
            api.run_event_stream_with_poll_interval(
                shutdown_rx,
                Duration::from_millis(150),
                |_| {},
                move |ev| {
                    if matches!(ev, ServerEvent::Resync) {
                        resyncs_clone.fetch_add(1, Ordering::SeqCst);
                    }
                },
            )
            .await;
        });

        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("SSE reconnect after Retry-After should complete")
            .unwrap();

        let times = hit_times.lock().unwrap();
        assert!(times.len() >= 2, "expected at least 2 SSE attempts");
        let elapsed = times[1].saturating_duration_since(times[0]);
        assert!(
            elapsed >= Duration::from_millis(1800),
            "expected Retry-After: 2s delay (distinct from 1s backoff), got {elapsed:?}"
        );
        // Periodic fallback Resync should fire multiple times during the 2s Retry-After window.
        assert!(
            resyncs.load(Ordering::SeqCst) >= 2,
            "expected periodic Resync fallbacks during Retry-After wait"
        );
        server.abort();
    }

    #[tokio::test]
    async fn client_sends_version_headers_and_handles_426_and_min_version_headers() {
        type SeenVersionHeaders = Arc<Mutex<Vec<(Option<String>, Option<String>)>>>;
        let seen_headers: SeenVersionHeaders = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen_headers);

        let app = Router::new()
            .route(
                "/health",
                get(move |headers: HeaderMap| {
                    let seen = Arc::clone(&seen_clone);
                    async move {
                        let client_ver = headers
                            .get(HEADER_CLIENT_VERSION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let proto_ver = headers
                            .get(HEADER_PROTOCOL_VERSION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        seen.lock().unwrap().push((client_ver, proto_ver));
                        Json(HealthResponse {
                            status: "ok".to_owned(),
                            version: Some("0.61.0".to_owned()),
                            protocol_version: Some(WIRE_PROTOCOL_VERSION),
                            min_client_version: Some("99.0.0".to_owned()),
                        })
                    }
                }),
            )
            .route(
                "/api/v1/leagues",
                get(|| async {
                    (
                        StatusCode::UPGRADE_REQUIRED,
                        [(
                            HeaderName::from_static(HEADER_MIN_CLIENT_VERSION),
                            HeaderValue::from_static("0.5.0"),
                        )],
                        Json(ApiError::new("Client version too old.")),
                    )
                }),
            )
            .route(
                "/api/v1/poe1/leagues/Covens/shocks",
                get(|| async {
                    (
                        StatusCode::OK,
                        [(
                            HeaderName::from_static(HEADER_MIN_CLIENT_VERSION),
                            HeaderValue::from_static("99.0.0"),
                        )],
                        Json(ShocksBoard {
                            enough: true,
                            opens: None,
                            newest_hour: None,
                            rows: Vec::new(),
                            dumps: Vec::new(),
                        }),
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();

        // /health enforces HealthResponse.min_client_version and receives client/protocol headers.
        let health_err = api.health().await.unwrap_err();
        assert!(matches!(
            health_err,
            ApiClientError::UpgradeRequired {
                min_version: Some(ref v),
                ..
            } if v == "99.0.0"
        ));
        assert!(health_err.user_message().contains("v99.0.0"));

        let recorded = seen_headers.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(
            recorded[0].1.as_deref(),
            Some(WIRE_PROTOCOL_VERSION.to_string().as_str())
        );

        // 426 Upgrade Required on board endpoints maps to ApiClientError::UpgradeRequired.
        let leagues_err = api.leagues().await.unwrap_err();
        assert!(matches!(
            leagues_err,
            ApiClientError::UpgradeRequired {
                min_version: Some(ref v),
                ..
            } if v == "0.5.0"
        ));
        assert!(leagues_err.user_message().contains("v0.5.0"));

        // 200 OK carrying X-Avarum-Min-Client-Version above current binary triggers UpgradeRequired.
        let shocks_err = api.shocks(Game::Poe1, "Covens").await.unwrap_err();
        assert!(matches!(
            shocks_err,
            ApiClientError::UpgradeRequired {
                min_version: Some(ref v),
                ..
            } if v == "99.0.0"
        ));

        server.abort();
    }

    #[tokio::test]
    async fn sse_426_pauses_stream_with_upgrade_required_state_without_retrying() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let app = Router::new().route(
            "/api/v1/events",
            get(move || {
                let hits = Arc::clone(&hits_clone);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::UPGRADE_REQUIRED,
                        [(
                            HeaderName::from_static(HEADER_MIN_CLIENT_VERSION),
                            HeaderValue::from_static("1.0.0"),
                        )],
                        Json(ApiError::new("Upgrade required.")),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        let states: Arc<Mutex<Vec<ConnectionState>>> = Arc::new(Mutex::new(Vec::new()));
        let states_clone = Arc::clone(&states);

        let task = tokio::spawn(async move {
            api.run_event_stream_with_poll_interval(
                shutdown_rx,
                Duration::from_millis(50),
                move |state| states_clone.lock().unwrap().push(state),
                |_| {},
            )
            .await;
        });

        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1, "426 must not spin-retry");
        let _ = shutdown_tx.send(true);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("SSE task should exit cleanly on shutdown")
            .unwrap();

        let recorded = states.lock().unwrap();
        assert!(
            recorded.iter().any(ConnectionState::is_upgrade_required),
            "expected UpgradeRequired state, got {recorded:?}"
        );
        server.abort();
    }

    #[test]
    fn jitter_helpers_bound_sse_retry_after_fallback_and_utc_rollover() {
        // Disconnect from a live stream spreads across [1s, 8s] instead of snapping to 1s.
        assert_eq!(
            sse_reconnect_delay_with_sample(1, true, None, 0),
            Duration::from_secs(1)
        );
        assert_eq!(
            sse_reconnect_delay_with_sample(1, true, None, 7_000),
            Duration::from_secs(8)
        );
        assert_eq!(
            sse_reconnect_delay_with_sample(1, true, None, 3_500),
            Duration::from_millis(4_500)
        );

        // Exponential backoff applies 50%..=150% jitter around [1, 2, 4, 8, 15, 30]s.
        assert_eq!(
            sse_reconnect_delay_with_sample(3, false, None, 0),
            Duration::from_secs(2)
        );
        assert_eq!(
            sse_reconnect_delay_with_sample(3, false, None, 4_000),
            Duration::from_secs(6)
        );
        assert_eq!(
            sse_reconnect_delay_with_sample(6, false, None, 0),
            Duration::from_secs(15)
        );
        assert_eq!(
            sse_reconnect_delay_with_sample(6, false, None, 30_000),
            Duration::from_secs(45)
        );

        // Retry-After is never shortened and adds up to min(25%, 5s) positive jitter.
        assert_eq!(
            sse_reconnect_delay_with_sample(1, true, Some(Duration::from_secs(2)), 0),
            Duration::from_secs(2)
        );
        assert_eq!(
            sse_reconnect_delay_with_sample(1, true, Some(Duration::from_secs(2)), 500),
            Duration::from_millis(2_500)
        );
        assert_eq!(
            sse_reconnect_delay_with_sample(1, false, Some(Duration::from_secs(60)), 5_000),
            Duration::from_secs(65)
        );

        // Fallback poll interval jitters within [75%, 125%] of base (45s..=75s for 60s).
        assert_eq!(
            jitter_fallback_interval_with_sample(DEFAULT_SSE_FALLBACK_POLL_INTERVAL, 0),
            Duration::from_secs(45)
        );
        assert_eq!(
            jitter_fallback_interval_with_sample(DEFAULT_SSE_FALLBACK_POLL_INTERVAL, 30_000),
            Duration::from_secs(75)
        );

        // UTC hour rollover adds [0, 30s] jitter after min_margin.
        let mid = chrono::DateTime::from_timestamp(1_700_001_000, 0).unwrap();
        let rem = u64::try_from(3_600 - mid.timestamp().rem_euclid(3_600)).unwrap();
        assert_eq!(
            utc_hour_rollover_delay_with_sample(mid, Duration::from_secs(1), 0),
            Duration::from_secs(rem + 1)
        );
        assert_eq!(
            utc_hour_rollover_delay_with_sample(mid, Duration::from_secs(1), 30_000),
            Duration::from_secs(rem + 31)
        );

        // Board invalidation jitter stays within [0, BOARD_INVALIDATION_MAX_JITTER].
        assert_eq!(board_invalidation_jitter_with_sample(0), Duration::ZERO);
        assert_eq!(
            board_invalidation_jitter_with_sample(2_500),
            Duration::from_millis(2_500)
        );
        assert_eq!(
            board_invalidation_jitter_with_sample(5_000),
            BOARD_INVALIDATION_MAX_JITTER
        );
        assert!(board_invalidation_jitter_with_sample(5_001) <= BOARD_INVALIDATION_MAX_JITTER);
        assert!(board_invalidation_jitter_with_sample(u64::MAX) <= BOARD_INVALIDATION_MAX_JITTER);
        for _ in 0..256 {
            assert!(board_invalidation_jitter() <= BOARD_INVALIDATION_MAX_JITTER);
        }
    }

    fn sample_price_index(divine_rate: f64) -> PriceIndexResponse {
        PriceIndexResponse {
            game: Game::Poe1,
            league: "Settlers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(divine_rate),
            exalted_rate: None,
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_100),
            entries: Vec::new(),
        }
    }

    #[tokio::test]
    async fn singleflight_coalesces_concurrent_requests_and_shares_arc() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let release = Arc::new(tokio::sync::Notify::new());
        let release_srv = Arc::clone(&release);
        let started = Arc::new(tokio::sync::Notify::new());
        let started_srv = Arc::clone(&started);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/Settlers/price-index",
            get(move || {
                let hits = Arc::clone(&hits_srv);
                let release = Arc::clone(&release_srv);
                let started = Arc::clone(&started_srv);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    release.notified().await;
                    (
                        StatusCode::OK,
                        [(ETAG, HeaderValue::from_static("\"sf-v1\""))],
                        Json(sample_price_index(180.0)),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        let mut tasks = Vec::new();
        for _ in 0..6 {
            let c = api.clone();
            tasks.push(tokio::spawn(async move {
                c.price_index(Game::Poe1, "Settlers").await
            }));
        }

        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("leader request should reach server");
        // Give follower tasks a brief window to join the in-flight entry.
        tokio::time::sleep(Duration::from_millis(50)).await;
        release.notify_waiters();

        let mut results = Vec::new();
        for task in tasks {
            results.push(task.await.unwrap().unwrap());
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "6 concurrent identical requests should coalesce into 1 HTTP call"
        );
        for res in &results[1..] {
            assert!(
                Arc::ptr_eq(&results[0], res),
                "coalesced callers should share the same Arc allocation"
            );
        }

        server.abort();
    }

    #[tokio::test]
    async fn singleflight_propagates_errors_and_allows_subsequent_retry() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let release = Arc::new(tokio::sync::Notify::new());
        let release_srv = Arc::clone(&release);
        let started = Arc::new(tokio::sync::Notify::new());
        let started_srv = Arc::clone(&started);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/Settlers/price-index",
            get(move || {
                let hits = Arc::clone(&hits_srv);
                let release = Arc::clone(&release_srv);
                let started = Arc::clone(&started_srv);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        started.notify_one();
                        release.notified().await;
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(serde_json::json!({ "error": "temporarily unavailable" })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(serde_json::to_value(sample_price_index(190.0)).unwrap()),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        let c1 = api.clone();
        let c2 = api.clone();
        let t1 = tokio::spawn(async move { c1.price_index(Game::Poe1, "Settlers").await });
        let t2 = tokio::spawn(async move { c2.price_index(Game::Poe1, "Settlers").await });

        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        release.notify_waiters();

        let r1 = t1.await.unwrap();
        let r2 = t2.await.unwrap();
        assert!(matches!(
            r1,
            Err(ApiClientError::HttpStatus { status: 503, .. })
        ));
        assert!(matches!(
            r2,
            Err(ApiClientError::HttpStatus { status: 503, .. })
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Next call after the failed flight completes retries cleanly.
        let r3 = api.price_index(Game::Poe1, "Settlers").await.unwrap();
        assert_eq!(r3.divine_rate, Some(190.0));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        server.abort();
    }

    #[tokio::test]
    async fn singleflight_recovers_when_leader_is_cancelled() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let first_started = Arc::new(tokio::sync::Notify::new());
        let first_started_srv = Arc::clone(&first_started);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/Settlers/price-index",
            get(move || {
                let hits = Arc::clone(&hits_srv);
                let first_started = Arc::clone(&first_started_srv);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        first_started.notify_one();
                        tokio::time::sleep(Duration::from_secs(10)).await;
                    }
                    (
                        StatusCode::OK,
                        [(ETAG, HeaderValue::from_static("\"cancel-v1\""))],
                        Json(sample_price_index(210.0)),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        let leader = {
            let c = api.clone();
            tokio::spawn(async move { c.price_index(Game::Poe1, "Settlers").await })
        };
        tokio::time::timeout(Duration::from_secs(2), first_started.notified())
            .await
            .unwrap();

        let follower = {
            let c = api.clone();
            tokio::spawn(async move { c.price_index(Game::Poe1, "Settlers").await })
        };
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Aborting the leader must drop its in-flight guard so the follower retries and succeeds.
        leader.abort();
        let follower_res = tokio::time::timeout(Duration::from_secs(2), follower)
            .await
            .expect("follower should not deadlock when leader is cancelled")
            .unwrap()
            .unwrap();
        assert_eq!(follower_res.divine_rate, Some(210.0));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        server.abort();
    }

    #[tokio::test]
    async fn singleflight_separates_requests_across_board_invalidation() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let first_started = Arc::new(tokio::sync::Notify::new());
        let first_started_srv = Arc::clone(&first_started);
        let release_first = Arc::new(tokio::sync::Notify::new());
        let release_first_srv = Arc::clone(&release_first);

        let app = Router::new().route(
            "/api/v1/poe1/leagues/Settlers/price-index",
            get(move || {
                let hits = Arc::clone(&hits_srv);
                let first_started = Arc::clone(&first_started_srv);
                let release_first = Arc::clone(&release_first_srv);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        first_started.notify_one();
                        release_first.notified().await;
                        return (
                            StatusCode::OK,
                            [(ETAG, HeaderValue::from_static("\"gen-0\""))],
                            Json(sample_price_index(150.0)),
                        );
                    }
                    (
                        StatusCode::OK,
                        [(ETAG, HeaderValue::from_static("\"gen-1\""))],
                        Json(sample_price_index(175.0)),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        let stale_task = {
            let c = api.clone();
            tokio::spawn(async move { c.price_index(Game::Poe1, "Settlers").await })
        };
        tokio::time::timeout(Duration::from_secs(2), first_started.notified())
            .await
            .unwrap();

        // Invalidate while the first request is in flight: a new caller must NOT coalesce onto it.
        api.invalidate_board(BoardEventKind::PriceIndex);
        let fresh_res = tokio::time::timeout(
            Duration::from_secs(2),
            api.price_index(Game::Poe1, "Settlers"),
        )
        .await
        .expect("post-invalidation caller should not block on pre-invalidation flight")
        .unwrap();
        assert_eq!(fresh_res.divine_rate, Some(175.0));

        release_first.notify_waiters();
        let stale_res = stale_task.await.unwrap().unwrap();
        assert_eq!(stale_res.divine_rate, Some(150.0));
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        server.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cold_start_sse_live_preserves_in_flight_cache_while_reconnect_invalidates() {
        let board_hits = Arc::new(AtomicUsize::new(0));
        let board_hits_srv = Arc::clone(&board_hits);
        let board_started = Arc::new(tokio::sync::Notify::new());
        let board_started_srv = Arc::clone(&board_started);
        let board_release = Arc::new(tokio::sync::Notify::new());
        let board_release_srv = Arc::clone(&board_release);
        let if_none_match_seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let inm_srv = Arc::clone(&if_none_match_seen);

        let sse_hits = Arc::new(AtomicUsize::new(0));
        let sse_hits_srv = Arc::clone(&sse_hits);
        let (first_sse_tx, first_sse_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
        let first_sse_slot = Arc::new(tokio::sync::Mutex::new(Some(first_sse_rx)));
        let (_second_sse_tx, second_sse_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
        let second_sse_slot = Arc::new(tokio::sync::Mutex::new(Some(second_sse_rx)));

        let app = Router::new()
            .route(
                "/api/v1/poe1/leagues/Settlers/price-index",
                get(move |headers: HeaderMap| {
                    let hits = Arc::clone(&board_hits_srv);
                    let started = Arc::clone(&board_started_srv);
                    let release = Arc::clone(&board_release_srv);
                    let inm = Arc::clone(&inm_srv);
                    async move {
                        let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        let seen_inm = headers
                            .get(IF_NONE_MATCH)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        inm.lock().unwrap().push(seen_inm.clone());
                        if n == 1 {
                            started.notify_one();
                            release.notified().await;
                        }
                        if seen_inm.as_deref() == Some("\"cold-v1\"") {
                            return StatusCode::NOT_MODIFIED.into_response();
                        }
                        (
                            StatusCode::OK,
                            [(ETAG, HeaderValue::from_static("\"cold-v1\""))],
                            Json(sample_price_index(160.0)),
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                "/api/v1/events",
                get(move || {
                    let sse_hits = Arc::clone(&sse_hits_srv);
                    let first_slot = Arc::clone(&first_sse_slot);
                    let second_slot = Arc::clone(&second_sse_slot);
                    async move {
                        let n = sse_hits.fetch_add(1, Ordering::SeqCst) + 1;
                        let rx = if n == 1 {
                            first_slot.lock().await.take().unwrap()
                        } else {
                            second_slot.lock().await.take().unwrap()
                        };
                        Sse::new(ChannelStream(rx))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        let initial_fetch = {
            let c = api.clone();
            tokio::spawn(async move { c.price_index(Game::Poe1, "Settlers").await })
        };
        tokio::time::timeout(Duration::from_secs(2), board_started.notified())
            .await
            .unwrap();

        // SSE connects on cold start while initial fetch is still in flight.
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (live_tx, mut live_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let sse_api = api.clone();
        let sse_task = tokio::spawn(async move {
            sse_api
                .run_event_stream_with_timing(
                    shutdown_rx,
                    DEFAULT_SSE_FALLBACK_POLL_INTERVAL,
                    (Duration::from_millis(10), Duration::from_millis(30)),
                    move |state| {
                        if state == ConnectionState::Live {
                            let _ = live_tx.send(());
                        }
                    },
                    |_| {},
                )
                .await;
        });

        tokio::time::timeout(Duration::from_secs(2), live_rx.recv())
            .await
            .unwrap()
            .unwrap();

        // Release the cold-start in-flight fetch; because cold-start Live skipped
        // invalidate_all(), its ETag must be saved instead of discarded.
        board_release.notify_waiters();
        let _ = initial_fetch.await.unwrap().unwrap();

        // Re-reading while live sends If-None-Match: "cold-v1" (proving ETag was preserved)
        // and then marks the entry fresh so a third read serves from memory.
        let _ = api.price_index(Game::Poe1, "Settlers").await.unwrap();
        let _ = api.price_index(Game::Poe1, "Settlers").await.unwrap();
        assert_eq!(board_hits.load(Ordering::SeqCst), 2);
        assert_eq!(
            *if_none_match_seen.lock().unwrap(),
            vec![None, Some("\"cold-v1\"".to_owned())]
        );

        // Drop the first SSE stream to simulate a server restart; reconnect must invalidate.
        drop(first_sse_tx);
        tokio::time::timeout(Duration::from_secs(2), live_rx.recv())
            .await
            .unwrap()
            .unwrap();

        let _ = api.price_index(Game::Poe1, "Settlers").await.unwrap();
        assert_eq!(
            board_hits.load(Ordering::SeqCst),
            3,
            "reconnecting to Live after a disconnect must invalidate cached entries"
        );

        let _ = shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), sse_task).await;
        server.abort();
    }

    #[test]
    fn etag_cache_does_not_regress_invest_utc_hour_across_concurrent_rollover() {
        let mut cache = EtagCache::default();
        let key = "https://api.avarum.io/api/v1/poe1/leagues/Settlers/invest".to_owned();
        let newer: SharedAny = Arc::new(2u32);
        let older: SharedAny = Arc::new(1u32);

        cache.insert(
            key.clone(),
            "\"h-new\"".to_owned(),
            newer,
            BoardEventKind::Invest,
            true,
            101,
        );
        // Slower hour-100 response finishing after hour-101 must not overwrite the newer entry.
        cache.insert(
            key.clone(),
            "\"h-old\"".to_owned(),
            older,
            BoardEventKind::Invest,
            true,
            100,
        );
        cache.touch_and_mark_fresh(&key, true, 100);

        let (etag, val) = cache.get_etag_and_arc::<u32>(&key).unwrap();
        assert_eq!(etag, "\"h-new\"");
        assert_eq!(*val, 2);
        assert_eq!(
            cache.get_fresh_arc_at::<u32>(&key, 101).as_deref(),
            Some(&2)
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn manual_sse_reconnect_after_auth_failure_invalidates_cache_on_live() {
        let sse_hits = Arc::new(AtomicUsize::new(0));
        let sse_hits_srv = Arc::clone(&sse_hits);
        let (_live_ev_tx, live_ev_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
        let live_ev_slot = Arc::new(tokio::sync::Mutex::new(Some(live_ev_rx)));
        let board_hits = Arc::new(AtomicUsize::new(0));
        let board_hits_srv = Arc::clone(&board_hits);

        let app = Router::new()
            .route(
                "/api/v1/poe1/leagues/Settlers/price-index",
                get(move || {
                    let hits = Arc::clone(&board_hits_srv);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [(ETAG, HeaderValue::from_static("\"auth-v1\""))],
                            Json(sample_price_index(165.0)),
                        )
                    }
                }),
            )
            .route(
                "/api/v1/events",
                get(move || {
                    let sse_hits = Arc::clone(&sse_hits_srv);
                    let slot = Arc::clone(&live_ev_slot);
                    async move {
                        let n = sse_hits.fetch_add(1, Ordering::SeqCst) + 1;
                        if n == 1 {
                            return (StatusCode::FORBIDDEN, Json(ApiError::new("Forbidden.")))
                                .into_response();
                        }
                        let rx = slot.lock().await.take().unwrap();
                        Sse::new(ChannelStream(rx)).into_response()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        // First stream hits 403 and parks until shut down.
        let (shutdown1_tx, shutdown1_rx) = watch::channel(false);
        let (paused_tx, mut paused_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let api_first = api.clone();
        let first_task = tokio::spawn(async move {
            api_first
                .run_event_stream(
                    shutdown1_rx,
                    move |state| {
                        if matches!(
                            state,
                            ConnectionState::Reconnecting {
                                auth_failure: Some(SseAuthFailure::Forbidden),
                                ..
                            }
                        ) {
                            let _ = paused_tx.send(());
                        }
                    },
                    |_| {},
                )
                .await;
        });
        tokio::time::timeout(Duration::from_secs(2), paused_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let _ = shutdown1_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), first_task).await;

        // Seed a cached entry and mark it fresh to prove manual reconnect invalidates it.
        api.set_sse_live_with_invalidation(true, false);
        let _ = api.price_index(Game::Poe1, "Settlers").await.unwrap();
        assert_eq!(board_hits.load(Ordering::SeqCst), 1);

        // Second `run_event_stream` on the same `ApiClient` (manual Reconnect) starts with
        // attempt == 0, yet must invalidate on Live because the client saw a prior disruption.
        let (shutdown2_tx, shutdown2_rx) = watch::channel(false);
        let (live_tx, mut live_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let api_second = api.clone();
        let second_task = tokio::spawn(async move {
            api_second
                .run_event_stream(
                    shutdown2_rx,
                    move |state| {
                        if state == ConnectionState::Live {
                            let _ = live_tx.send(());
                        }
                    },
                    |_| {},
                )
                .await;
        });
        tokio::time::timeout(Duration::from_secs(2), live_rx.recv())
            .await
            .unwrap()
            .unwrap();

        let _ = api.price_index(Game::Poe1, "Settlers").await.unwrap();
        assert_eq!(
            board_hits.load(Ordering::SeqCst),
            2,
            "manual SSE reconnect on an existing ApiClient must invalidate cached entries on Live"
        );

        let _ = shutdown2_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), second_task).await;
        server.abort();
    }

    #[test]
    fn api_client_is_authenticated_reflects_non_empty_token() {
        let empty = ApiClient::new("http://127.0.0.1:4000", "").unwrap();
        assert!(!empty.is_authenticated());

        let whitespace = ApiClient::new("http://127.0.0.1:4000", "   \t  ").unwrap();
        assert!(!whitespace.is_authenticated());

        let authed = ApiClient::new("http://127.0.0.1:4000", "secret-token").unwrap();
        assert!(authed.is_authenticated());
    }

    #[tokio::test]
    async fn unauthenticated_client_short_circuits_auth_only_endpoints_without_network() {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::routing::any;
        use std::sync::atomic::AtomicUsize;

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_route = Arc::clone(&hits);
        let app = Router::new().fallback(any(move || {
            let hits_for_route = Arc::clone(&hits_for_route);
            async move {
                hits_for_route.fetch_add(1, Ordering::SeqCst);
                StatusCode::UNAUTHORIZED
            }
        }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let api = ApiClient::new(&base_url, "").unwrap();
        assert!(!api.is_authenticated());

        assert_eq!(
            api.list_drop_submissions(Game::Poe1, "Keepers", Some("shaper"), Some(15))
                .await
                .unwrap_err(),
            ApiClientError::Unauthorized
        );
        assert_eq!(
            api.create_drop_submission(
                Game::Poe1,
                "Keepers",
                &CreateDropSubmissionRequest {
                    encounter_id: "shaper".to_owned(),
                    drops: Vec::new(),
                    instance_key: None,
                    area_level: None,
                    duration_secs: None,
                    entry_cost_override: None,
                    notes: None,
                },
            )
            .await
            .unwrap_err(),
            ApiClientError::Unauthorized
        );
        assert_eq!(
            api.retract_drop_submission(Game::Poe1, "Keepers", 42, Some("undo"))
                .await
                .unwrap_err(),
            ApiClientError::Unauthorized
        );
        assert_eq!(
            api.upsert_push_channel(&UpsertPushChannelRequest {
                provider: PushProviderKind::Ntfy,
                enabled: true,
                base_url: "https://ntfy.test.invalid".to_owned(),
                topic: "avarum-test".to_owned(),
                token: None,
                clear_token: false,
                min_severity: avarum_core::push::PushSeverity::Warning,
                notify_shocks: true,
                notify_new_leagues: true,
                games: vec![Game::Poe1],
            })
            .await
            .unwrap_err(),
            ApiClientError::Unauthorized
        );
        assert_eq!(
            api.delete_push_channel(PushProviderKind::Ntfy)
                .await
                .unwrap_err(),
            ApiClientError::Unauthorized
        );
        assert_eq!(
            api.test_server_push(&TestPushRequest {
                provider: PushProviderKind::Ntfy,
                base_url: Some("https://ntfy.test.invalid".to_owned()),
                topic: Some("avarum-test".to_owned()),
                token: None,
            })
            .await
            .unwrap_err(),
            ApiClientError::Unauthorized
        );

        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "unauthenticated client must reject auth-only routes locally without sending HTTP requests"
        );

        server.abort();
    }
}

//! Direct GGG Trade API v1 & v2 HTTP client executed solely from `avarum-desktop`.
//!
//! Honors GGG `X-Rate-Limit-*` / `Retry-After` headers with separate `search`
//! and `fetch` buckets, identifies itself with a dedicated `User-Agent`, and
//! optionally sends a local-only `POESESSID` cookie directly to
//! `www.pathofexile.com` (never to the Avarum API server).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use avarum_core::Game;
use avarum_core::item_parser::ModKind;
use avarum_core::merchant::{ImportedMerchantSale, parse_trade_history_json};
use avarum_core::price_check::{PriceIndexLookup, TradeCatalogKind, TradeCatalogResponse};
use avarum_core::trade_data::{
    parse_items_body, parse_static_body, parse_stats_body, trade_data_url,
};
use avarum_core::trade_query::{
    ListingEquipmentStats, ListingMod, ListingSummary, TradeListing, analyze_listings,
    build_currency_lookup_map, format_listing_age, normalize_q20_u32,
    normalize_trade_price_to_base_with_currencies, trade_site_url,
};
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use reqwest::header::{
    ACCEPT, CONTENT_TYPE, COOKIE, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH, RETRY_AFTER,
};
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use url::Url;

use crate::config::validate_poe_session_id;

/// Default GGG Trade API origin.
pub const DEFAULT_TRADE_ORIGIN: &str = "https://www.pathofexile.com";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CATALOG_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_FETCH_BATCH: usize = 10;
const MAX_TRADE_CATALOG_BYTES: usize = 16 * 1024 * 1024;
const MAX_TRADE_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TRADE_ERROR_BYTES: usize = 64 * 1024;

/// Errors returned by [`TradeClient`] when contacting the GGG Trade API.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TradeClientError {
    /// Trade origin URL is invalid.
    #[error("Trade site origin URL is invalid: {0}")]
    InvalidOrigin(String),
    /// Configured `POESESSID` cookie cannot be sent in an HTTP header.
    #[error("{0}")]
    InvalidSessionId(String),
    /// GGG rate limit bucket is currently cooling down or returned HTTP 429.
    #[error("Trade site rate limit reached. Try again in {wait_secs}s.")]
    RateLimited {
        /// Remaining cooldown seconds before retrying.
        wait_secs: u64,
    },
    /// Local `POESESSID` cookie is required for this endpoint but not configured in Settings.
    #[error("Add your POESESSID in Settings to use authenticated trade actions.")]
    MissingSession,
    /// GGG rejected the request with HTTP 401 or 403 (or redirected to login).
    #[error("The trade site rejected this request. Add or refresh your POESESSID in Settings.")]
    SessionRequired,
    /// GGG rejected a Trade `/search` query with HTTP 400 (invalid filter or query too complex).
    #[error("Trade site rejected search query: {message}")]
    SearchRejected {
        /// Concise error message from GGG.
        message: String,
        /// Whether the search request included a `POESESSID` session cookie.
        authenticated: bool,
    },
    /// GGG returned a 2xx response whose payload explicitly rejected the action.
    #[error("{0}")]
    Rejected(String),
    /// GGG returned another non-success HTTP status.
    #[error("Trade site returned HTTP {status}: {message}")]
    HttpStatus {
        /// HTTP status code.
        status: u16,
        /// Concise error message.
        message: String,
    },
    /// Network or TLS transport failure.
    #[error("Could not reach the trade site: {0}")]
    Transport(String),
    /// Response JSON decoding failure.
    #[error("Trade site returned an unexpected response: {0}")]
    Decode(String),
}

impl TradeClientError {
    /// Returns a plain, actionable human-readable sentence suitable for UI
    /// banners and notifications without exposing transport or decoder internals.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::InvalidOrigin(_) => {
                "Trade site address is invalid. Check your configuration.".to_owned()
            }
            Self::InvalidSessionId(_) => "POESESSID is invalid. Check Settings.".to_owned(),
            Self::RateLimited { wait_secs } => {
                format!("Trade site rate limit reached. Try again in {wait_secs}s.")
            }
            Self::MissingSession => {
                "Add your POESESSID in Settings to use authenticated trade actions.".to_owned()
            }
            Self::SessionRequired => {
                "The trade site rejected this request. Add or refresh your POESESSID in Settings."
                    .to_owned()
            }
            Self::SearchRejected {
                message,
                authenticated,
            } => Self::search_rejected_user_message(message, *authenticated),
            Self::Rejected(msg) => {
                let trimmed = msg.trim();
                if trimmed.is_empty() {
                    "The trade site rejected this request.".to_owned()
                } else {
                    trimmed.to_owned()
                }
            }
            Self::HttpStatus {
                status: 400,
                message,
            } => Self::bad_request_user_message(message),
            Self::HttpStatus { status: 404, .. } => {
                "This trade listing or search is no longer available.".to_owned()
            }
            Self::HttpStatus { status: 429, .. } => {
                "Trade site rate limit reached. Wait a moment and try again.".to_owned()
            }
            Self::HttpStatus {
                status: 500..=599, ..
            } => "The trade site is temporarily unavailable. Try again shortly.".to_owned(),
            Self::HttpStatus { .. } => {
                "The trade site returned an error. Try again shortly.".to_owned()
            }
            Self::Transport(_) => {
                "Could not reach the trade site. Check your internet connection and try again."
                    .to_owned()
            }
            Self::Decode(_) => {
                "The trade site returned an unexpected response. Try again shortly.".to_owned()
            }
        }
    }

    /// Maps GGG Trade `/search` HTTP 400 rejection messages to plain, actionable
    /// sentences without exposing raw status codes or backend internals.
    fn search_rejected_user_message(message: &str, authenticated: bool) -> String {
        let lower = message.to_ascii_lowercase();
        if lower.contains("too complex") || lower.contains("too many") {
            let mentions_login = lower.contains("log in") || lower.contains("logging in");
            if !authenticated {
                "This search exceeds the trade site's guest filter limit. Add your POESESSID in Settings or uncheck a filter."
                    .to_owned()
            } else if mentions_login {
                "This search exceeds the trade site's guest filter limit. Refresh your POESESSID in Settings or uncheck a filter."
                    .to_owned()
            } else {
                "This search has too many filters for the trade site. Uncheck a filter and try again."
                    .to_owned()
            }
        } else if lower.contains("unknown stat")
            || lower.contains("unsupported stat")
            || lower.contains("invalid stat")
        {
            "The trade site did not recognize one of these stat filters. Uncheck it and try again."
                .to_owned()
        } else if lower.contains("league") {
            "The selected league is not available on the trade site. Switch leagues and try again."
                .to_owned()
        } else {
            "The trade site rejected this search. Try adjusting or unchecking a filter.".to_owned()
        }
    }

    /// Maps non-search GGG Trade HTTP 400 rejection messages (hideout travel,
    /// fetch, history, catalog) to plain, actionable sentences without assuming
    /// a search-filter failure.
    fn bad_request_user_message(message: &str) -> String {
        let lower = message.to_ascii_lowercase();
        if lower.contains("no longer available") || lower.contains("resource not found") {
            "This trade listing or search is no longer available.".to_owned()
        } else if lower.contains("league") {
            "The selected league is not available on the trade site. Switch leagues and try again."
                .to_owned()
        } else {
            "The trade site rejected this request.".to_owned()
        }
    }
}

/// Live progress update emitted by [`TradeClient`] while waiting for a
/// sliding-window rate-limit slot or executing an HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeRequestStatus {
    /// Queued locally until the next GGG sliding-window slot opens.
    Queued {
        /// Remaining whole seconds until dispatch (`>= 1`).
        wait_secs: u64,
    },
    /// Actively sending the HTTP request to `pathofexile.com`.
    Running,
}

/// Snapshot of the tightest GGG rate-limit window observed on a trade bucket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RateLimitSnapshot {
    /// Remaining requests in the tightest active rule window.
    pub remaining: Option<u32>,
    /// Maximum requests allowed in that window.
    pub limit: Option<u32>,
    /// Active hard GGG server penalty seconds (`0` when only normal sliding-window pacing applies).
    pub penalty_secs: u64,
    /// Estimated wait seconds before the next request slot opens (`0` when ready now).
    pub cooldown_secs: u64,
}

impl RateLimitSnapshot {
    /// Returns `true` when GGG Trade search quota has confirmed immediate
    /// headroom (`remaining >= 4` with no active penalty or cooldown) for a
    /// single automatic `0`-result relaxation retry without queuing or risking
    /// a rate-limit penalty. Returns `false` during cold-start when quota is
    /// still unknown.
    pub fn has_auto_relax_headroom(self, blocking_secs: u64) -> bool {
        blocking_secs == 0
            && self.penalty_secs == 0
            && self.cooldown_secs == 0
            && self.remaining.is_some_and(|rem| rem >= 4)
    }
}

/// Options governing a live GGG Trade search + initial fetch request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradeSearchOptions {
    /// Maximum number of listings to fetch initially (clamped to `1..=10`).
    pub limit: usize,
    /// When `true`, bypasses both search and fetch caches and forces live GGG
    /// HTTP requests (used for explicit manual `Search` / `Ctrl+Enter`).
    pub force_refresh: bool,
    /// Optional tighter maximum cache age accepted by this caller (for example
    /// `FLOOR_VERIFY_CACHE_TTL`); `None` uses `TradeClient`'s default `300s` TTL.
    pub max_cache_age: Option<Duration>,
}

impl TradeSearchOptions {
    /// Creates default (cache-enabled) search options for up to `limit` listings.
    pub const fn new(limit: usize) -> Self {
        Self {
            limit,
            force_refresh: false,
            max_cache_age: None,
        }
    }

    /// Configures whether this request bypasses the short-TTL trade cache.
    #[must_use]
    pub const fn with_force_refresh(mut self, force_refresh: bool) -> Self {
        self.force_refresh = force_refresh;
        self
    }

    /// Caps the maximum age of cached search and listing entries accepted by
    /// this request without mutating entries retained for longer-TTL callers.
    #[must_use]
    pub const fn with_max_cache_age(mut self, max_age: Duration) -> Self {
        self.max_cache_age = Some(max_age);
        self
    }
}

/// Result of fetching static GGG trade metadata directly via [`TradeClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedTradeCatalog {
    /// Normalized static trade catalog payload.
    pub catalog: TradeCatalogResponse,
    /// Latest `ETag` header values keyed by endpoint kind for future conditional refreshes.
    pub etags: BTreeMap<TradeCatalogKind, String>,
    /// `true` when all three endpoints (`stats`, `items`, `static`) succeeded
    /// (`200 OK` or `304 Not Modified`); `false` when secondary endpoints failed
    /// and only a partial catalog was retrieved.
    pub complete: bool,
    /// `true` when every endpoint answered `304 Not Modified` (no payload changed).
    pub all_not_modified: bool,
}

/// Outcome of fetching a single static GGG trade catalog endpoint.
#[derive(Debug)]
enum CatalogEndpointResponse {
    /// Endpoint returned `200 OK` with fresh body bytes and optional `ETag`.
    Modified { body: Vec<u8>, etag: Option<String> },
    /// Endpoint returned `304 Not Modified` matching the sent `If-None-Match` `ETag`.
    NotModified { etag: String },
}

/// Complete live trade search + initial fetch result.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeSearchResult {
    /// GGG query identifier used for `/fetch` and `"Open on Trade"`.
    pub query_id: String,
    /// Total matching listings reported by GGG.
    pub total: u64,
    /// Ordered listing IDs returned by `/search` (used for pagination).
    pub all_ids: Vec<String>,
    /// Number of listing IDs already fetched.
    pub fetched_count: usize,
    /// Normalized listings with stale outlier flags populated.
    pub listings: Vec<TradeListing>,
    /// Summary statistics and histogram over `listings`.
    pub summary: ListingSummary,
    /// Browser URL opening the exact query on `pathofexile.com`.
    pub trade_url: String,
    /// Observed rate-limit headroom after the request.
    pub rate_limit: RateLimitSnapshot,
    /// Monotonic timestamp when the underlying `/search` response was fetched from GGG.
    pub fetched_at: Instant,
    /// Unix timestamp (seconds) when the underlying `/search` response was fetched from GGG.
    pub fetched_at_unix: i64,
}

/// A single tracked hit inside a sliding rate-limit window or recent dispatch log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrackedHit {
    /// Timestamp used for sliding-window expiration: dispatch time while in-flight,
    /// re-anchored to response receipt time once the HTTP response arrives.
    at: Instant,
    /// Monotonic dispatch identifier while in-flight (`None` once completed or backfilled).
    dispatch_id: Option<u64>,
}

/// Metadata retained for an in-flight request until [`BucketState::finish_dispatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InFlightDispatch {
    id: u64,
    /// Whether this request dispatched on a freshly opened local server-rule slot.
    on_fresh_local_slot: bool,
}

/// Per-rule sliding window tracked locally from GGG `X-Rate-Limit-*` headers.
#[derive(Debug, Clone)]
struct RuleWindow {
    rule: String,
    max_hits: u32,
    period: Duration,
    hits: VecDeque<TrackedHit>,
}

/// Independent server-penalty and sliding-window waits computed for a bucket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct BucketWait {
    penalty: Option<Duration>,
    window: Option<Duration>,
}

impl BucketWait {
    fn max_wait(self) -> Option<Duration> {
        match (self.penalty, self.window) {
            (Some(p), Some(w)) => Some(p.max(w)),
            (Some(p), None) => Some(p),
            (None, Some(w)) => Some(w),
            (None, None) => None,
        }
    }
}

/// Mutable sliding-window and server-penalty state for one GGG API bucket.
#[derive(Debug)]
struct BucketState {
    windows: Vec<RuleWindow>,
    /// `true` while `windows` contains only the conservative cold-start seed
    /// (`1 req / 5s`) and no GGG `X-Rate-Limit-*` header has been observed yet.
    seeded: bool,
    recent_dispatches: VecDeque<TrackedHit>,
    in_flight: Vec<InFlightDispatch>,
    next_dispatch_id: u64,
    /// Most recent deadline at which a saturated server-rule window freed a slot.
    last_slot_opened_at: Option<Instant>,
    penalty_until: Option<Instant>,
    safety_buffer: Duration,
}

impl Default for BucketState {
    fn default() -> Self {
        Self::with_safety_buffer(WINDOW_SAFETY_BUFFER)
    }
}

/// RAII permit representing a reserved dispatch slot until handed to `send_and_observe`.
struct DispatchPermit {
    state: Arc<Mutex<BucketState>>,
    state_changed: Arc<tokio::sync::Notify>,
    dispatch_id: u64,
    disarmed: bool,
}

impl DispatchPermit {
    fn new(
        state: Arc<Mutex<BucketState>>,
        state_changed: Arc<tokio::sync::Notify>,
        dispatch_id: u64,
    ) -> Self {
        Self {
            state,
            state_changed,
            dispatch_id,
            disarmed: false,
        }
    }

    fn into_dispatch_id(mut self) -> u64 {
        self.disarmed = true;
        self.dispatch_id
    }
}

impl Drop for DispatchPermit {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.abort_unsent_dispatch(self.dispatch_id);
        }
        self.state_changed.notify_waiters();
    }
}

/// Async queue gate and shared sliding-window state for a single GGG API bucket.
struct RateBucket {
    gate: tokio::sync::Mutex<()>,
    state: Arc<Mutex<BucketState>>,
    state_changed: Arc<tokio::sync::Notify>,
    max_penalty_auto_queue: Duration,
    max_window_auto_queue: Duration,
}

impl RateBucket {
    fn new_seeded(
        safety_buffer: Duration,
        max_penalty_auto_queue: Duration,
        max_window_auto_queue: Duration,
    ) -> Self {
        Self {
            gate: tokio::sync::Mutex::new(()),
            state: Arc::new(Mutex::new(BucketState::new_seeded(safety_buffer))),
            state_changed: Arc::new(tokio::sync::Notify::new()),
            max_penalty_auto_queue,
            max_window_auto_queue,
        }
    }

    fn new_unseeded(
        safety_buffer: Duration,
        max_penalty_auto_queue: Duration,
        max_window_auto_queue: Duration,
    ) -> Self {
        Self {
            gate: tokio::sync::Mutex::new(()),
            state: Arc::new(Mutex::new(BucketState::with_safety_buffer(safety_buffer))),
            state_changed: Arc::new(tokio::sync::Notify::new()),
            max_penalty_auto_queue,
            max_window_auto_queue,
        }
    }

    fn snapshot(&self) -> RateLimitSnapshot {
        self.state.lock().map_or_else(
            |_| RateLimitSnapshot::default(),
            |mut guard| guard.snapshot(Instant::now()),
        )
    }

    /// Returns remaining seconds when this bucket would fail fast instead of
    /// auto-queuing (`penalty > max_penalty_auto_queue` or `window > max_window_auto_queue`).
    fn blocking_wait_secs(&self) -> u64 {
        self.state.lock().map_or(0, |mut guard| {
            let now = Instant::now();
            self.fail_fast_wait(guard.next_wait(now))
                .map_or(0, duration_ceil_secs)
        })
    }

    fn fail_fast_wait(&self, wait: BucketWait) -> Option<Duration> {
        let long_penalty = wait
            .penalty
            .is_some_and(|p| p > self.max_penalty_auto_queue);
        let long_window = wait.window.is_some_and(|w| w > self.max_window_auto_queue);
        if long_penalty || long_window {
            wait.max_wait()
        } else {
            None
        }
    }

    fn ensure_not_blocking(&self) -> Result<(), TradeClientError> {
        let wait_secs = self.blocking_wait_secs();
        if wait_secs > 0 {
            return Err(TradeClientError::RateLimited { wait_secs });
        }
        Ok(())
    }

    /// Waits in FIFO order until a sliding-window slot opens, then atomically
    /// records a dispatch before returning. Fails fast on waits exceeding the
    /// configured penalty or window auto-queue caps.
    async fn acquire_slot<F>(&self, on_status: &mut F) -> Result<DispatchPermit, TradeClientError>
    where
        F: FnMut(TradeRequestStatus),
    {
        self.acquire_slot_with_preflight(on_status, || Ok(())).await
    }

    /// Like [`Self::acquire_slot`], but runs `preflight` before queueing and
    /// again right before committing a dispatch so a blocked paired bucket
    /// (such as `/fetch`) aborts without spending quota on this bucket.
    async fn acquire_slot_with_preflight<F, P>(
        &self,
        on_status: &mut F,
        mut preflight: P,
    ) -> Result<DispatchPermit, TradeClientError>
    where
        F: FnMut(TradeRequestStatus),
        P: FnMut() -> Result<(), TradeClientError>,
    {
        preflight()?;
        let mut last_reported_secs: Option<u64> = None;
        let _gate = if let Ok(guard) = self.gate.try_lock() {
            guard
        } else {
            self.ensure_not_blocking()?;
            let est_secs = self.snapshot().cooldown_secs.max(1);
            on_status(TradeRequestStatus::Queued {
                wait_secs: est_secs,
            });
            last_reported_secs = Some(est_secs);
            self.gate.lock().await
        };

        loop {
            preflight()?;
            let notified = self.state_changed.notified();
            tokio::pin!(notified);
            let (wait, permit) = {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let now = Instant::now();
                let w = guard.next_wait(now);
                if w.max_wait().is_none() {
                    let id = guard.record_dispatch(now);
                    (
                        w,
                        Some(DispatchPermit::new(
                            Arc::clone(&self.state),
                            Arc::clone(&self.state_changed),
                            id,
                        )),
                    )
                } else {
                    notified.as_mut().enable();
                    (w, None)
                }
            };

            if let Some(permit) = permit {
                on_status(TradeRequestStatus::Running);
                return Ok(permit);
            }

            if let Some(fail_dur) = self.fail_fast_wait(wait) {
                return Err(TradeClientError::RateLimited {
                    wait_secs: duration_ceil_secs(fail_dur),
                });
            }

            if let Some(dur) = wait.max_wait() {
                let wait_secs = duration_ceil_secs(dur);
                if last_reported_secs != Some(wait_secs) {
                    on_status(TradeRequestStatus::Queued { wait_secs });
                    last_reported_secs = Some(wait_secs);
                }
                tokio::select! {
                    () = tokio::time::sleep(next_countdown_step(dur)) => {}
                    () = &mut notified => {}
                }
            }
        }
    }

    /// Sends an HTTP request inside a detached Tokio task so cancelling the
    /// caller mid-flight still finishes reading GGG's `X-Rate-Limit-*` headers.
    async fn send_and_observe(
        &self,
        permit: DispatchPermit,
        req: reqwest::RequestBuilder,
    ) -> Result<(reqwest::Response, u64), TradeClientError> {
        let state = Arc::clone(&self.state);
        let state_changed = Arc::clone(&self.state_changed);
        let dispatch_id = permit.into_dispatch_id();
        let handle = tokio::spawn(async move {
            let sent_res = req.send().await;
            let result = match sent_res {
                Ok(resp) => {
                    let penalty_secs = {
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let now = Instant::now();
                        guard.finish_dispatch(
                            dispatch_id,
                            Some((resp.headers(), resp.status())),
                            now,
                        );
                        guard.snapshot(now).penalty_secs
                    };
                    Ok((resp, penalty_secs))
                }
                Err(err) => {
                    {
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let now = Instant::now();
                        guard.finish_dispatch(dispatch_id, None, now);
                    }
                    Err(TradeClientError::Transport(err.to_string()))
                }
            };
            state_changed.notify_waiters();
            result
        });
        handle
            .await
            .map_err(|e| TradeClientError::Transport(e.to_string()))?
    }
}

const MAX_COOLDOWN_SECS: u64 = 3_600;
const MAX_WINDOW_PERIOD_SECS: u32 = 86_400;
const FALLBACK_429_COOLDOWN_SECS: u64 = 10;
const WINDOW_SAFETY_BUFFER: Duration = Duration::from_millis(2_000);
const WINDOW_SAFETY_BUFFER_STEP: Duration = Duration::from_millis(500);
const MAX_WINDOW_SAFETY_BUFFER: Duration = Duration::from_millis(3_000);
const FRESH_SLOT_GRACE: Duration = Duration::from_secs(3);
const COLD_START_SEED_RULE: &str = "__cold_start_seed__";
const COLD_START_SEED_MAX_HITS: u32 = 1;
const COLD_START_SEED_PERIOD: Duration = Duration::from_secs(5);
const MAX_PENALTY_AUTO_QUEUE_WAIT: Duration = Duration::from_secs(15);
const MAX_WINDOW_AUTO_QUEUE_WAIT: Duration = Duration::from_secs(10);
const MAX_RECENT_DISPATCH_AGE: Duration = Duration::from_secs(600);
const MAX_RECENT_DISPATCHES: usize = 256;
const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(300);
const DEFAULT_SEARCH_CACHE_CAPACITY: usize = 128;
const DEFAULT_FETCH_CACHE_CAPACITY: usize = 1_024;

#[derive(Debug, Clone)]
struct CacheEntry<V> {
    value: V,
    inserted_at: Instant,
    inserted_at_unix: i64,
    expires_at: Instant,
    last_used: u64,
}

/// Bounded, TTL-expiring LRU cache used internally by [`TradeClient`].
#[derive(Debug)]
struct BoundedTtlCache<K, V> {
    entries: HashMap<K, CacheEntry<V>>,
    ttl: Duration,
    capacity: usize,
    clock_seq: u64,
}

impl<K, V> BoundedTtlCache<K, V>
where
    K: Eq + std::hash::Hash + Clone,
{
    fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            ttl,
            capacity,
            clock_seq: 0,
        }
    }

    fn peek_fresh(&self, key: &K, now: Instant) -> Option<&V> {
        self.entries
            .get(key)
            .filter(|entry| entry.expires_at > now)
            .map(|entry| &entry.value)
    }

    fn get_fresh_within(
        &mut self,
        key: &K,
        now: Instant,
        max_age: Option<Duration>,
    ) -> Option<(V, Instant, i64)>
    where
        V: Clone,
    {
        let expired = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.expires_at <= now);
        if expired {
            self.entries.remove(key);
            return None;
        }
        if let Some(cap) = max_age
            && self
                .entries
                .get(key)
                .is_some_and(|entry| now.saturating_duration_since(entry.inserted_at) >= cap)
        {
            return None;
        }
        self.clock_seq = self.clock_seq.wrapping_add(1);
        let seq = self.clock_seq;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = seq;
        Some((
            entry.value.clone(),
            entry.inserted_at,
            entry.inserted_at_unix,
        ))
    }

    #[cfg(test)]
    fn get_fresh(&mut self, key: &K, now: Instant) -> Option<V>
    where
        V: Clone,
    {
        self.get_fresh_within(key, now, None)
            .map(|(value, _, _)| value)
    }

    fn remove(&mut self, key: &K) {
        self.entries.remove(key);
    }

    fn insert(&mut self, key: K, value: V, now: Instant, now_unix: i64) {
        if self.capacity == 0 || self.ttl.is_zero() {
            return;
        }
        let Some(expires_at) = now.checked_add(self.ttl) else {
            return;
        };
        self.clock_seq = self.clock_seq.wrapping_add(1);
        let seq = self.clock_seq;
        self.entries.insert(
            key,
            CacheEntry {
                value,
                inserted_at: now,
                inserted_at_unix: now_unix,
                expires_at,
                last_used: seq,
            },
        );
        if self.entries.len() > self.capacity {
            self.entries.retain(|_, entry| entry.expires_at > now);
        }
        while self.entries.len() > self.capacity {
            let victim_key = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone());
            let Some(victim_key) = victim_key else {
                break;
            };
            self.entries.remove(&victim_key);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SearchCacheKey {
    game: Game,
    league: String,
    payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FetchCacheKey {
    game: Game,
    listing_id: String,
}

/// Shared short-TTL cache of GGG Trade `/search` and `/fetch` responses.
#[derive(Debug)]
struct TradeCache {
    searches: BoundedTtlCache<SearchCacheKey, ParsedSearchResponse>,
    listings: BoundedTtlCache<FetchCacheKey, Option<TradeListing>>,
}

impl TradeCache {
    fn new(ttl: Duration, search_capacity: usize, fetch_capacity: usize) -> Self {
        Self {
            searches: BoundedTtlCache::new(ttl, search_capacity),
            listings: BoundedTtlCache::new(ttl, fetch_capacity),
        }
    }

    fn has_fresh_search_and_listings(
        &self,
        key: &SearchCacheKey,
        limit: usize,
        now: Instant,
    ) -> bool {
        let Some(search) = self.searches.peek_fresh(key, now) else {
            return false;
        };
        let take = limit.clamp(1, MAX_FETCH_BATCH).min(search.result.len());
        search.result[..take].iter().all(|id| {
            self.listings
                .peek_fresh(
                    &FetchCacheKey {
                        game: key.game,
                        listing_id: id.clone(),
                    },
                    now,
                )
                .is_some()
        })
    }
}

/// Serializes a JSON value canonically with sorted object keys so semantically
/// identical trade payloads map to the same cache key.
fn canonical_payload_key(payload: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(payload, &mut out);
    out
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            for (idx, (k, v)) in entries.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if let Ok(encoded_key) = serde_json::to_string(k) {
                    out.push_str(&encoded_key);
                }
                out.push(':');
                write_canonical_json(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        other => {
            if let Ok(encoded) = serde_json::to_string(other) {
                out.push_str(&encoded);
            }
        }
    }
}

fn refresh_cached_listing(
    mut listing: TradeListing,
    game: Game,
    price_index: Option<&PriceIndexLookup>,
    catalog_currencies: Option<&HashMap<String, String>>,
    now_unix: i64,
) -> TradeListing {
    listing.age_label = format_listing_age(now_unix.saturating_sub(listing.indexed_at).max(0));
    listing.normalized_base = normalize_trade_price_to_base_with_currencies(
        listing.price_amount,
        &listing.price_currency,
        game,
        price_index,
        catalog_currencies,
    );
    listing
}

fn duration_ceil_secs(dur: Duration) -> u64 {
    if dur.is_zero() {
        return 0;
    }
    dur.as_secs()
        .saturating_add(u64::from(dur.subsec_nanos() > 0))
        .clamp(1, MAX_COOLDOWN_SECS)
}

fn next_countdown_step(remaining: Duration) -> Duration {
    if remaining <= Duration::from_secs(1) {
        remaining
    } else if remaining.subsec_nanos() > 0 {
        Duration::from_nanos(u64::from(remaining.subsec_nanos()))
    } else {
        Duration::from_secs(1)
    }
}

fn deadline_after(start: Instant, period: Duration, safety: Duration) -> Option<Instant> {
    start.checked_add(period.saturating_add(safety))
}

fn reanchor_hit(hits: &mut VecDeque<TrackedHit>, dispatch_id: u64, completed_at: Instant) {
    if let Some(pos) = hits.iter().position(|h| h.dispatch_id == Some(dispatch_id)) {
        hits.remove(pos);
    }
    let insert_idx = hits
        .iter()
        .rposition(|h| h.at <= completed_at)
        .map_or(0, |i| i + 1);
    hits.insert(
        insert_idx,
        TrackedHit {
            at: completed_at,
            dispatch_id: None,
        },
    );
}

fn clear_dispatch_id(hits: &mut VecDeque<TrackedHit>, dispatch_id: u64) {
    for hit in hits {
        if hit.dispatch_id == Some(dispatch_id) {
            hit.dispatch_id = None;
        }
    }
}

impl BucketState {
    fn new_seeded(safety_buffer: Duration) -> Self {
        Self {
            windows: vec![RuleWindow {
                rule: COLD_START_SEED_RULE.to_owned(),
                max_hits: COLD_START_SEED_MAX_HITS,
                period: COLD_START_SEED_PERIOD,
                hits: VecDeque::new(),
            }],
            seeded: true,
            recent_dispatches: VecDeque::new(),
            in_flight: Vec::new(),
            next_dispatch_id: 1,
            last_slot_opened_at: None,
            penalty_until: None,
            safety_buffer,
        }
    }

    fn with_safety_buffer(safety_buffer: Duration) -> Self {
        Self {
            windows: Vec::new(),
            seeded: false,
            recent_dispatches: VecDeque::new(),
            in_flight: Vec::new(),
            next_dispatch_id: 1,
            last_slot_opened_at: None,
            penalty_until: None,
            safety_buffer,
        }
    }

    const fn effective_safety_buffer(&self) -> Duration {
        if self.seeded {
            Duration::ZERO
        } else {
            self.safety_buffer
        }
    }

    fn active_penalty(&mut self, now: Instant) -> Option<Duration> {
        match self.penalty_until {
            Some(until) if until > now => Some(until.saturating_duration_since(now)),
            _ => {
                self.penalty_until = None;
                None
            }
        }
    }

    fn prune_windows(&mut self, now: Instant) {
        let safety = self.effective_safety_buffer();
        let track_slot_open = !self.seeded;
        for win in &mut self.windows {
            let cap = win.max_hits as usize;
            while let Some(&oldest) = win.hits.front() {
                if let Some(deadline) = deadline_after(oldest.at, win.period, safety)
                    && deadline <= now
                {
                    let was_saturated = cap > 0 && win.hits.len() >= cap;
                    win.hits.pop_front();
                    if track_slot_open && was_saturated {
                        self.last_slot_opened_at = Some(match self.last_slot_opened_at {
                            Some(prev) if prev > deadline => prev,
                            _ => deadline,
                        });
                    }
                } else {
                    break;
                }
            }
        }
        let max_age = self
            .windows
            .iter()
            .map(|w| w.period.saturating_add(self.safety_buffer))
            .max()
            .unwrap_or(MAX_RECENT_DISPATCH_AGE)
            .max(MAX_RECENT_DISPATCH_AGE);
        while let Some(&oldest) = self.recent_dispatches.front() {
            if oldest.at.checked_add(max_age).is_some_and(|d| d <= now)
                || self.recent_dispatches.len() > MAX_RECENT_DISPATCHES
            {
                self.recent_dispatches.pop_front();
            } else {
                break;
            }
        }
    }

    /// Prunes expired timestamps and returns separate active server-penalty and
    /// sliding-window waits relative to `now`.
    fn next_wait(&mut self, now: Instant) -> BucketWait {
        self.prune_windows(now);
        let penalty = self.active_penalty(now);
        let safety = self.effective_safety_buffer();

        let mut window: Option<Duration> = None;
        for win in &self.windows {
            if win.max_hits == 0 {
                continue;
            }
            let cap = win.max_hits as usize;
            if win.hits.len() >= cap {
                let oldest_blocking_idx = win.hits.len() - cap;
                if let Some(hit) = win.hits.get(oldest_blocking_idx)
                    && let Some(ready_at) = deadline_after(hit.at, win.period, safety)
                    && ready_at > now
                {
                    let wait = ready_at.saturating_duration_since(now);
                    window = Some(window.map_or(wait, |prev| prev.max(wait)));
                }
            }
        }

        BucketWait { penalty, window }
    }

    fn record_dispatch(&mut self, now: Instant) -> u64 {
        self.prune_windows(now);
        let on_fresh_local_slot = !self.seeded
            && self
                .last_slot_opened_at
                .is_some_and(|opened| now.saturating_duration_since(opened) <= FRESH_SLOT_GRACE);
        let dispatch_id = self.next_dispatch_id;
        self.next_dispatch_id = self.next_dispatch_id.saturating_add(1);
        self.in_flight.push(InFlightDispatch {
            id: dispatch_id,
            on_fresh_local_slot,
        });
        let hit = TrackedHit {
            at: now,
            dispatch_id: Some(dispatch_id),
        };
        self.recent_dispatches.push_back(hit);
        for win in &mut self.windows {
            win.hits.push_back(hit);
        }
        self.prune_windows(now);
        dispatch_id
    }

    fn abort_unsent_dispatch(&mut self, dispatch_id: u64) {
        if let Some(pos) = self.in_flight.iter().position(|d| d.id == dispatch_id) {
            self.in_flight.swap_remove(pos);
        }
        self.recent_dispatches
            .retain(|h| h.dispatch_id != Some(dispatch_id));
        for win in &mut self.windows {
            win.hits.retain(|h| h.dispatch_id != Some(dispatch_id));
        }
    }

    fn finish_dispatch(
        &mut self,
        dispatch_id: u64,
        response: Option<(&HeaderMap, StatusCode)>,
        now: Instant,
    ) {
        let on_fresh_local_slot = self
            .in_flight
            .iter()
            .position(|d| d.id == dispatch_id)
            .is_some_and(|pos| self.in_flight.swap_remove(pos).on_fresh_local_slot);
        if let Some((headers, status)) = response {
            if status == StatusCode::TOO_MANY_REQUESTS && on_fresh_local_slot {
                self.bump_safety_buffer();
            }
            reanchor_hit(&mut self.recent_dispatches, dispatch_id, now);
            for win in &mut self.windows {
                reanchor_hit(&mut win.hits, dispatch_id, now);
            }
            self.observe_headers(headers, status, now);
        } else {
            clear_dispatch_id(&mut self.recent_dispatches, dispatch_id);
            for win in &mut self.windows {
                clear_dispatch_id(&mut win.hits, dispatch_id);
            }
            self.prune_windows(now);
        }
    }

    fn bump_safety_buffer(&mut self) {
        let cap = MAX_WINDOW_SAFETY_BUFFER.max(self.safety_buffer);
        let bumped = self
            .safety_buffer
            .saturating_add(WINDOW_SAFETY_BUFFER_STEP)
            .min(cap);
        if bumped > self.safety_buffer {
            tracing::warn!(
                prev_ms = self.safety_buffer.as_millis(),
                next_ms = bumped.as_millis(),
                "GGG HTTP 429 on freshly opened local slot; increasing rate-limit safety buffer"
            );
            self.safety_buffer = bumped;
        }
    }

    fn snapshot(&mut self, now: Instant) -> RateLimitSnapshot {
        let wait = self.next_wait(now);
        let penalty_secs = wait.penalty.map_or(0, duration_ceil_secs);
        let cooldown_secs = wait.max_wait().map_or(0, duration_ceil_secs);

        let mut tightest_rem: Option<u32> = None;
        let mut tightest_lim: Option<u32> = None;
        if !self.seeded {
            for win in &self.windows {
                if win.max_hits == 0 {
                    continue;
                }
                let used = u32::try_from(win.hits.len()).unwrap_or(u32::MAX);
                let rem = win.max_hits.saturating_sub(used);
                let is_tighter = match (tightest_rem, tightest_lim) {
                    (None, _) => true,
                    (Some(prev_rem), Some(prev_lim)) => {
                        rem < prev_rem || (rem == prev_rem && win.max_hits < prev_lim)
                    }
                    (Some(prev_rem), None) => rem < prev_rem,
                };
                if is_tighter {
                    tightest_rem = Some(rem);
                    tightest_lim = Some(win.max_hits);
                }
            }
        }

        if penalty_secs > 0 {
            tightest_rem = Some(0);
        }

        RateLimitSnapshot {
            remaining: tightest_rem,
            limit: tightest_lim,
            penalty_secs,
            cooldown_secs,
        }
    }

    fn apply_penalty(&mut self, now: Instant, secs: u64) {
        let clamped = secs.clamp(1, MAX_COOLDOWN_SECS);
        let Some(until) = now.checked_add(Duration::from_secs(clamped)) else {
            return;
        };
        self.penalty_until = Some(match self.penalty_until {
            Some(prev) if prev > until => prev,
            _ => until,
        });
    }

    /// Reconciles local sliding-window hit timestamps and server penalty deadlines
    /// with GGG's `X-Rate-Limit-*`, `Retry-After`, and HTTP 429 response headers.
    fn observe_headers(&mut self, headers: &HeaderMap, status: StatusCode, now: Instant) {
        if let Some(secs) = parse_retry_after(headers) {
            self.apply_penalty(now, secs);
        }

        let (parsed_windows, max_penalty_secs) = parse_rate_limit_windows(headers);
        if !parsed_windows.is_empty() {
            let track_slot_open = !self.seeded;
            let mut next_windows = Vec::with_capacity(parsed_windows.len());
            for (rule, max_hits, period, cur_hits) in parsed_windows {
                let matched_existing = self
                    .windows
                    .iter()
                    .find(|w| w.rule == rule && w.period == period);
                let had_existing = matched_existing.is_some();
                let mut hits = matched_existing.map_or_else(
                    || {
                        self.recent_dispatches
                            .iter()
                            .copied()
                            .filter(|h| {
                                deadline_after(h.at, period, self.safety_buffer)
                                    .is_none_or(|d| d > now)
                            })
                            .collect::<VecDeque<_>>()
                    },
                    |w| w.hits.clone(),
                );

                let cap = max_hits as usize;
                while let Some(&oldest) = hits.front() {
                    if let Some(deadline) = deadline_after(oldest.at, period, self.safety_buffer)
                        && deadline <= now
                    {
                        let was_saturated = cap > 0 && hits.len() >= cap;
                        hits.pop_front();
                        if track_slot_open && had_existing && was_saturated {
                            self.last_slot_opened_at = Some(match self.last_slot_opened_at {
                                Some(prev) if prev > deadline => prev,
                                _ => deadline,
                            });
                        }
                    } else {
                        break;
                    }
                }

                let max_tracked = (max_hits as usize)
                    .saturating_add(1)
                    .min(MAX_RECENT_DISPATCHES);
                let observed = (cur_hits as usize).min(max_tracked);
                if hits.len() < observed {
                    // Backfill unknown hits (e.g. external browser traffic or pre-restart)
                    // conservatively at `now` so we never trip a server penalty.
                    for _ in 0..(observed - hits.len()) {
                        hits.push_back(TrackedHit {
                            at: now,
                            dispatch_id: None,
                        });
                    }
                } else if self.in_flight.is_empty()
                    && status != StatusCode::TOO_MANY_REQUESTS
                    && hits.len() > observed
                {
                    while hits.len() > observed {
                        hits.pop_front();
                    }
                }

                next_windows.push(RuleWindow {
                    rule,
                    max_hits,
                    period,
                    hits,
                });
            }
            self.windows = next_windows;
            self.seeded = false;
        }

        if max_penalty_secs > 0 {
            self.apply_penalty(now, max_penalty_secs);
        }
        if status == StatusCode::TOO_MANY_REQUESTS && self.penalty_until.is_none_or(|u| u <= now) {
            self.apply_penalty(now, FALLBACK_429_COOLDOWN_SECS);
        }
        self.prune_windows(now);
    }
}

/// Extracts `(rule_lower, max_hits, period, cur_hits)` entries and the maximum
/// active server penalty seconds from GGG `X-Rate-Limit-*` response headers.
fn parse_rate_limit_windows(headers: &HeaderMap) -> (Vec<(String, u32, Duration, u32)>, u64) {
    let mut parsed_windows: Vec<(String, u32, Duration, u32)> = Vec::new();
    let mut max_penalty_secs: u64 = 0;

    let Some(rules_raw) = headers
        .get("x-rate-limit-rules")
        .and_then(|v| v.to_str().ok())
    else {
        return (parsed_windows, max_penalty_secs);
    };

    for rule in rules_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let lower = rule.to_ascii_lowercase();
        let lim_hdr = format!("x-rate-limit-{lower}");
        let state_hdr = format!("x-rate-limit-{lower}-state");
        let Some(lim_str) = headers.get(&lim_hdr).and_then(|v| v.to_str().ok()) else {
            continue;
        };
        let Some(state_str) = headers.get(&state_hdr).and_then(|v| v.to_str().ok()) else {
            continue;
        };
        for (lim_part, state_part) in lim_str.split(',').zip(state_str.split(',')) {
            let Some((max_hits, period_secs, _penalty)) = parse_triple(lim_part) else {
                continue;
            };
            let Some((cur_hits, _cur_period, active_penalty)) = parse_triple(state_part) else {
                continue;
            };
            if active_penalty > 0 {
                max_penalty_secs = max_penalty_secs.max(u64::from(active_penalty));
            }
            if period_secs == 0 {
                continue;
            }
            let period = Duration::from_secs(u64::from(period_secs.min(MAX_WINDOW_PERIOD_SECS)));
            if let Some(existing) = parsed_windows
                .iter_mut()
                .find(|(r, _, p, _)| *r == lower && *p == period)
            {
                existing.1 = existing.1.min(max_hits);
                existing.3 = existing.3.max(cur_hits);
            } else {
                parsed_windows.push((lower.clone(), max_hits, period, cur_hits));
            }
        }
    }

    (parsed_windows, max_penalty_secs)
}

/// Direct desktop client for the official GGG Trade API v1 & v2.
#[derive(Clone)]
pub struct TradeClient {
    http: reqwest::Client,
    whisper_http: reqwest::Client,
    origin: Url,
    session_cookie: Option<HeaderValue>,
    search_bucket: Arc<RateBucket>,
    fetch_bucket: Arc<RateBucket>,
    data_bucket: Arc<RateBucket>,
    whisper_bucket: Arc<RateBucket>,
    session_bucket: Arc<RateBucket>,
    cache: Arc<Mutex<TradeCache>>,
    currency_keys: Arc<Mutex<[HashMap<String, String>; 2]>>,
}

impl PartialEq for TradeClient {
    fn eq(&self, other: &Self) -> bool {
        self.origin == other.origin && self.session_cookie == other.session_cookie
    }
}

impl TradeClient {
    /// Creates a [`TradeClient`] targeting `https://www.pathofexile.com`.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] if `poe_session_id` is not header-safe or
    /// the HTTP client fails to initialize.
    pub fn new(poe_session_id: &str) -> Result<Self, TradeClientError> {
        Self::with_origin_and_limits(
            DEFAULT_TRADE_ORIGIN,
            poe_session_id,
            WINDOW_SAFETY_BUFFER,
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
        )
    }

    /// Creates a [`TradeClient`] targeting a custom `origin` (used in tests).
    ///
    /// # Errors
    /// Returns [`TradeClientError`] if `origin` or `poe_session_id` is invalid.
    #[cfg(test)]
    pub fn with_origin(origin: &str, poe_session_id: &str) -> Result<Self, TradeClientError> {
        Self::with_origin_and_limits(
            origin,
            poe_session_id,
            WINDOW_SAFETY_BUFFER,
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
        )
    }

    fn with_origin_and_limits(
        origin: &str,
        poe_session_id: &str,
        safety_buffer: Duration,
        max_penalty_auto_queue: Duration,
        max_window_auto_queue: Duration,
    ) -> Result<Self, TradeClientError> {
        Self::with_origin_limits_and_cache(
            origin,
            poe_session_id,
            safety_buffer,
            max_penalty_auto_queue,
            max_window_auto_queue,
            DEFAULT_CACHE_TTL,
            DEFAULT_SEARCH_CACHE_CAPACITY,
            DEFAULT_FETCH_CACHE_CAPACITY,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_origin_limits_and_cache(
        origin: &str,
        poe_session_id: &str,
        safety_buffer: Duration,
        max_penalty_auto_queue: Duration,
        max_window_auto_queue: Duration,
        cache_ttl: Duration,
        search_cache_capacity: usize,
        fetch_cache_capacity: usize,
    ) -> Result<Self, TradeClientError> {
        let parsed_origin = Url::parse(origin.trim())
            .map_err(|e| TradeClientError::InvalidOrigin(e.to_string()))?;
        let session_cookie = build_session_cookie_header(poe_session_id)?;

        let user_agent = format!(
            "OAuth avarum/{} (contact: https://github.com/agoratopia/avarum)",
            env!("CARGO_PKG_VERSION")
        );
        let http = reqwest::Client::builder()
            .user_agent(&user_agent)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| TradeClientError::Transport(e.to_string()))?;
        let whisper_http = reqwest::Client::builder()
            .user_agent(user_agent)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| TradeClientError::Transport(e.to_string()))?;

        Ok(Self {
            http,
            whisper_http,
            origin: parsed_origin,
            session_cookie,
            search_bucket: Arc::new(RateBucket::new_seeded(
                safety_buffer,
                max_penalty_auto_queue,
                max_window_auto_queue,
            )),
            fetch_bucket: Arc::new(RateBucket::new_seeded(
                safety_buffer,
                max_penalty_auto_queue,
                max_window_auto_queue,
            )),
            data_bucket: Arc::new(RateBucket::new_seeded(
                safety_buffer,
                max_penalty_auto_queue,
                max_window_auto_queue,
            )),
            // Interactive hideout clicks fail fast instead of queueing for up to 10s
            // and later teleporting the player to an abandoned hideout.
            whisper_bucket: Arc::new(RateBucket::new_unseeded(
                safety_buffer,
                Duration::ZERO,
                Duration::ZERO,
            )),
            // Manual POESESSID session checks fail fast on rate limits instead of queueing.
            session_bucket: Arc::new(RateBucket::new_unseeded(
                safety_buffer,
                Duration::ZERO,
                Duration::ZERO,
            )),
            cache: Arc::new(Mutex::new(TradeCache::new(
                cache_ttl,
                search_cache_capacity,
                fetch_cache_capacity,
            ))),
            currency_keys: Arc::new(Mutex::new([HashMap::new(), HashMap::new()])),
        })
    }

    const fn game_slot(game: Game) -> usize {
        match game {
            Game::Poe1 => 0,
            Game::Poe2 => 1,
        }
    }

    /// Updates the cached `/api/trade[2]/data/static` currency slug -> lookup key
    /// mapping for `game` so fetched listings normalize newly added currencies.
    pub fn set_currency_catalog(
        &self,
        game: Game,
        currencies: &[avarum_core::price_check::TradeCurrencyEntry],
    ) {
        if currencies.is_empty() {
            return;
        }
        let map = build_currency_lookup_map(currencies);
        if map.is_empty() {
            return;
        }
        let mut guard = self
            .currency_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard[Self::game_slot(game)] = map;
    }

    /// Returns a snapshot of the `/data/static` currency slug -> `PriceIndex`
    /// lookup key map for `game`, or `None` if no currency catalog is loaded.
    pub(crate) fn currency_catalog_snapshot(&self, game: Game) -> Option<HashMap<String, String>> {
        let guard = self
            .currency_keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let map = &guard[Self::game_slot(game)];
        (!map.is_empty()).then(|| map.clone())
    }

    /// Returns `true` when `(game, league, payload)` has a fresh cached search
    /// response whose initial `limit` listings are also fresh in the fetch
    /// cache, meaning a non-forced search will complete with zero GGG HTTP calls.
    pub fn has_cached_search(
        &self,
        game: Game,
        league: &str,
        payload: &Value,
        limit: usize,
    ) -> bool {
        let key = SearchCacheKey {
            game,
            league: league.to_owned(),
            payload: canonical_payload_key(payload),
        };
        let guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.has_fresh_search_and_listings(&key, limit, Instant::now())
    }

    /// Returns `true` when a local `POESESSID` session cookie is configured.
    pub const fn has_session(&self) -> bool {
        self.session_cookie.is_some()
    }

    /// Returns the latest observed search-bucket rate-limit headroom.
    pub fn search_rate_limit(&self) -> RateLimitSnapshot {
        self.search_bucket.snapshot()
    }

    /// Returns the latest observed fetch-bucket rate-limit headroom.
    pub fn fetch_rate_limit(&self) -> RateLimitSnapshot {
        self.fetch_bucket.snapshot()
    }

    /// Returns remaining blocking seconds before `/search` will accept a new
    /// request without failing fast (`0` when ready or within auto-queue limits).
    pub fn search_blocking_secs(&self) -> u64 {
        self.search_bucket
            .blocking_wait_secs()
            .max(self.fetch_bucket.blocking_wait_secs())
    }

    /// Returns remaining blocking seconds before `/fetch` will accept a new
    /// request without failing fast (`0` when ready or within auto-queue limits).
    pub fn fetch_blocking_secs(&self) -> u64 {
        self.fetch_bucket.blocking_wait_secs()
    }

    /// Returns `true` when both search and fetch buckets have immediate headroom
    /// for a single automatic `0`-result relaxation retry without queuing or
    /// risking a rate-limit penalty.
    pub fn can_auto_relax(&self) -> bool {
        let fetch_rl = self.fetch_rate_limit();
        self.search_rate_limit()
            .has_auto_relax_headroom(self.search_blocking_secs())
            && self.fetch_blocking_secs() == 0
            && fetch_rl.penalty_secs == 0
            && fetch_rl.cooldown_secs == 0
            && fetch_rl.remaining.is_none_or(|rem| rem >= 1)
    }

    /// Fetches the static GGG trade catalog (`/api/trade[2]/data/{stats,items,static}`)
    /// directly from `www.pathofexile.com`, sending conditional `If-None-Match` headers
    /// whenever `previous` contains usable cached data and `previous_etags` has an `ETag`
    /// for that endpoint.
    ///
    /// `stats` is required; `items` and `static` are best-effort so mod filtering
    /// stays functional even if a secondary endpoint fails or hits a transient limit.
    /// When any secondary endpoint fails, [`FetchedTradeCatalog::complete`] is `false`,
    /// any previously cached secondary entries and their `ETag`s are preserved, and
    /// `updated_at` is omitted so refreshes are not locked out for the full TTL.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] if fetching or parsing `/data/stats` fails.
    pub async fn fetch_trade_catalog(
        &self,
        game: Game,
        previous: Option<&TradeCatalogResponse>,
        previous_etags: &BTreeMap<TradeCatalogKind, String>,
    ) -> Result<FetchedTradeCatalog, TradeClientError> {
        let prev = previous.filter(|p| p.game == game);
        let mut next_etags = BTreeMap::new();
        let mut all_not_modified = true;

        let stats_etag = prev
            .filter(|p| !p.stats.is_empty())
            .and_then(|_| previous_etags.get(&TradeCatalogKind::Stats))
            .map(String::as_str);
        let stats = match self
            .fetch_catalog_bytes(game, TradeCatalogKind::Stats, stats_etag)
            .await?
        {
            CatalogEndpointResponse::NotModified { etag } => {
                next_etags.insert(TradeCatalogKind::Stats, etag);
                prev.map_or_default(|p| p.stats.clone())
            }
            CatalogEndpointResponse::Modified { body, etag } => {
                all_not_modified = false;
                let parsed =
                    parse_stats_body(&body).map_err(|e| TradeClientError::Decode(e.to_string()))?;
                if let Some(tag) = etag {
                    next_etags.insert(TradeCatalogKind::Stats, tag);
                }
                parsed
            }
        };

        let (items, items_ok, items_not_mod) = self
            .fetch_secondary_catalog_section(
                game,
                TradeCatalogKind::Items,
                prev.map(|p| p.items.as_slice()),
                previous_etags,
                &mut next_etags,
                parse_items_body,
            )
            .await;

        let (currencies, static_ok, static_not_mod) = self
            .fetch_secondary_catalog_section(
                game,
                TradeCatalogKind::Static,
                prev.map(|p| p.currencies.as_slice()),
                previous_etags,
                &mut next_etags,
                parse_static_body,
            )
            .await;

        let complete = items_ok && static_ok;
        all_not_modified = all_not_modified && items_not_mod && static_not_mod;
        self.set_currency_catalog(game, &currencies);

        Ok(FetchedTradeCatalog {
            catalog: TradeCatalogResponse {
                game,
                updated_at: complete.then(|| Utc::now().timestamp()),
                stats,
                items,
                currencies,
            },
            etags: next_etags,
            complete,
            all_not_modified,
        })
    }

    async fn fetch_secondary_catalog_section<T, F, E>(
        &self,
        game: Game,
        kind: TradeCatalogKind,
        prev_entries: Option<&[T]>,
        previous_etags: &BTreeMap<TradeCatalogKind, String>,
        next_etags: &mut BTreeMap<TradeCatalogKind, String>,
        parse: F,
    ) -> (Vec<T>, bool, bool)
    where
        T: Clone,
        F: FnOnce(&[u8]) -> Result<Vec<T>, E>,
        E: std::fmt::Display,
    {
        let cached = prev_entries.filter(|entries| !entries.is_empty());
        let prev_etag = cached
            .and_then(|_| previous_etags.get(&kind))
            .map(String::as_str);

        match self.fetch_catalog_bytes(game, kind, prev_etag).await {
            Ok(CatalogEndpointResponse::NotModified { etag }) => {
                next_etags.insert(kind, etag);
                (cached.map_or_default(<[T]>::to_vec), true, true)
            }
            Ok(CatalogEndpointResponse::Modified { body, etag }) => match parse(&body) {
                Ok(parsed) => {
                    if let Some(tag) = etag {
                        next_etags.insert(kind, tag);
                    }
                    (parsed, true, false)
                }
                Err(err) => {
                    tracing::warn!(%game, %kind, error = %err, "direct trade catalog section parse failed");
                    if let Some(tag) = prev_etag {
                        next_etags.insert(kind, tag.to_owned());
                    }
                    (cached.map_or_default(<[T]>::to_vec), false, false)
                }
            },
            Err(err) => {
                tracing::warn!(%game, %kind, error = %err, "direct trade catalog section fetch failed");
                if let Some(tag) = prev_etag {
                    next_etags.insert(kind, tag.to_owned());
                }
                (cached.map_or_default(<[T]>::to_vec), false, false)
            }
        }
    }

    async fn fetch_catalog_bytes(
        &self,
        game: Game,
        kind: TradeCatalogKind,
        if_none_match: Option<&str>,
    ) -> Result<CatalogEndpointResponse, TradeClientError> {
        let raw_url = trade_data_url(self.origin.as_str(), game, kind);
        let url =
            Url::parse(&raw_url).map_err(|e| TradeClientError::InvalidOrigin(e.to_string()))?;
        let sent_etag = if_none_match
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .and_then(|e| HeaderValue::from_str(e).ok().map(|hv| (e, hv)));

        // Public `/api/trade[2]/data/*` endpoints must not send `POESESSID` by
        // default; only retry once with `POESESSID` when GGG explicitly returns
        // HTTP `401 Unauthorized`.
        let mut send_cookie = false;
        loop {
            let mut noop = |_| {};
            let permit = self.data_bucket.acquire_slot(&mut noop).await?;
            let mut req = self
                .http
                .get(url.clone())
                .timeout(CATALOG_REQUEST_TIMEOUT)
                .header(ACCEPT, "application/json");
            if send_cookie && let Some(cookie) = &self.session_cookie {
                req = req.header(COOKIE, cookie.clone());
            }
            if let Some((_, hv)) = sent_etag.as_ref() {
                req = req.header(IF_NONE_MATCH, hv.clone());
            }
            let (resp, penalty_secs) = self.data_bucket.send_and_observe(permit, req).await?;
            let status = resp.status();
            let resp_etag = resp
                .headers()
                .get(ETAG)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if status == StatusCode::NOT_MODIFIED {
                if let Some((sent, _)) = sent_etag {
                    return Ok(CatalogEndpointResponse::NotModified {
                        etag: resp_etag.unwrap_or_else(|| sent.to_owned()),
                    });
                }
                return Err(TradeClientError::HttpStatus {
                    status: status.as_u16(),
                    message: "Unexpected 304 Not Modified without If-None-Match".to_owned(),
                });
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                let wait_secs = parse_retry_after(resp.headers())
                    .unwrap_or(FALLBACK_429_COOLDOWN_SECS)
                    .max(penalty_secs)
                    .max(1);
                return Err(TradeClientError::RateLimited { wait_secs });
            }
            if status == StatusCode::UNAUTHORIZED {
                if !send_cookie && self.session_cookie.is_some() {
                    send_cookie = true;
                    continue;
                }
                return Err(TradeClientError::SessionRequired);
            }
            if send_cookie && (status == StatusCode::FORBIDDEN || status.is_redirection()) {
                return Err(TradeClientError::SessionRequired);
            }
            if !status.is_success() {
                let text = read_bounded_trade_error_text(resp, MAX_TRADE_ERROR_BYTES).await;
                let message = extract_trade_error_message(&text).unwrap_or_else(|| {
                    status
                        .canonical_reason()
                        .unwrap_or("request failed")
                        .to_owned()
                });
                return Err(TradeClientError::HttpStatus {
                    status: status.as_u16(),
                    message,
                });
            }
            let body = read_bounded_trade_bytes(resp, MAX_TRADE_CATALOG_BYTES).await?;
            return Ok(CatalogEndpointResponse::Modified {
                body,
                etag: resp_etag,
            });
        }
    }

    /// Executes a GGG Trade `/search` followed by `/fetch` for the first `limit`
    /// listings (capped at 10 per GGG batch), queuing transparently across
    /// normal sliding-window pauses.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] on long server rate-limit penalties, HTTP error, or JSON failure.
    #[cfg(test)]
    pub async fn search_and_fetch(
        &self,
        game: Game,
        league: &str,
        payload: &Value,
        price_index: Option<&PriceIndexLookup>,
        limit: usize,
    ) -> Result<TradeSearchResult, TradeClientError> {
        self.search_and_fetch_with_status(
            game,
            league,
            payload,
            price_index,
            TradeSearchOptions::new(limit),
            |_| {},
        )
        .await
    }

    /// Test helper that forces a cache-bypassing GGG Trade `/search` + `/fetch`.
    #[cfg(test)]
    pub async fn search_and_fetch_fresh(
        &self,
        game: Game,
        league: &str,
        payload: &Value,
        price_index: Option<&PriceIndexLookup>,
        limit: usize,
    ) -> Result<TradeSearchResult, TradeClientError> {
        self.search_and_fetch_with_status(
            game,
            league,
            payload,
            price_index,
            TradeSearchOptions::new(limit).with_force_refresh(true),
            |_| {},
        )
        .await
    }

    /// Executes a GGG Trade `/search` followed by `/fetch`, consulting the
    /// bounded short-TTL search and fetch caches unless `options.force_refresh`
    /// is set, and invoking `on_status` when waiting in a sliding-window queue
    /// or transitioning to active HTTP I/O.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] on long server rate-limit penalties, HTTP error, or JSON failure.
    pub async fn search_and_fetch_with_status<F>(
        &self,
        game: Game,
        league: &str,
        payload: &Value,
        price_index: Option<&PriceIndexLookup>,
        options: TradeSearchOptions,
        mut on_status: F,
    ) -> Result<TradeSearchResult, TradeClientError>
    where
        F: FnMut(TradeRequestStatus),
    {
        let cache_key = SearchCacheKey {
            game,
            league: league.to_owned(),
            payload: canonical_payload_key(payload),
        };
        let cached_search = if options.force_refresh {
            None
        } else {
            let mut guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .searches
                .get_fresh_within(&cache_key, Instant::now(), options.max_cache_age)
        };

        let from_search_cache = cached_search.is_some();
        let (search, fetched_at, fetched_at_unix) = if let Some(hit) = cached_search {
            hit
        } else {
            self.execute_search_uncached(game, league, payload, cache_key.clone(), &mut on_status)
                .await?
        };

        let trade_url = trade_site_url(game, league, &search.id);
        let take = options
            .limit
            .clamp(1, MAX_FETCH_BATCH)
            .min(search.result.len());
        let initial_ids = &search.result[..take];
        let remaining_ids = search.result[take..].to_vec();

        let listings = if initial_ids.is_empty() {
            Vec::new()
        } else {
            match self
                .fetch_batch(
                    game,
                    &search.id,
                    initial_ids,
                    price_index,
                    options.force_refresh,
                    options.max_cache_age,
                    &mut on_status,
                )
                .await
            {
                Ok(listings) => listings,
                Err(err) => {
                    if from_search_cache
                        && matches!(
                            err,
                            TradeClientError::HttpStatus {
                                status: 400 | 404 | 410,
                                ..
                            }
                        )
                    {
                        let mut guard = self
                            .cache
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.searches.remove(&cache_key);
                    }
                    return Err(err);
                }
            }
        };
        let now_unix = Utc::now().timestamp();
        let summary = analyze_listings(
            listings,
            search.total,
            search.id.clone(),
            trade_url.clone(),
            remaining_ids,
            now_unix,
        );

        Ok(TradeSearchResult {
            query_id: search.id,
            total: search.total,
            all_ids: search.result,
            fetched_count: take,
            listings: summary.listings.clone(),
            summary,
            trade_url,
            rate_limit: self.search_rate_limit(),
            fetched_at,
            fetched_at_unix,
        })
    }

    async fn execute_search_uncached<F>(
        &self,
        game: Game,
        league: &str,
        payload: &Value,
        cache_key: SearchCacheKey,
        on_status: &mut F,
    ) -> Result<(ParsedSearchResponse, Instant, i64), TradeClientError>
    where
        F: FnMut(TradeRequestStatus),
    {
        // Fail fast without spending a `/search` slot if either `/search` or `/fetch`
        // already faces a blocking penalty or sliding-window wait (> 10s).
        let blocking_secs = self.search_blocking_secs();
        if blocking_secs > 0 {
            return Err(TradeClientError::RateLimited {
                wait_secs: blocking_secs,
            });
        }

        let search_url = self.build_search_url(game, league)?;
        let body_bytes =
            serde_json::to_vec(payload).map_err(|e| TradeClientError::Decode(e.to_string()))?;

        let permit = self
            .search_bucket
            .acquire_slot_with_preflight(on_status, || self.fetch_bucket.ensure_not_blocking())
            .await?;

        let mut req = self
            .http
            .post(search_url)
            .header(CONTENT_TYPE, "application/json")
            .body(body_bytes);
        if let Some(cookie) = &self.session_cookie {
            req = req.header(COOKIE, cookie.clone());
        }
        let (resp, penalty_secs) = self.search_bucket.send_and_observe(permit, req).await?;
        let has_session = self.session_cookie.is_some();
        let raw_search: Value = parse_trade_response(resp, penalty_secs, has_session)
            .await
            .map_err(|err| match err {
                TradeClientError::HttpStatus {
                    status: 400,
                    message,
                } => TradeClientError::SearchRejected {
                    message,
                    authenticated: has_session,
                },
                other => other,
            })?;
        let parsed = parse_search_response(&raw_search)?;

        let now = Instant::now();
        let now_unix = Utc::now().timestamp();
        {
            let mut guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .searches
                .insert(cache_key, parsed.clone(), now, now_unix);
        }
        Ok((parsed, now, now_unix))
    }

    /// Fetches up to 10 additional listings for an existing `query_id`.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] on long server rate-limit penalties, HTTP error, or JSON failure.
    #[cfg(test)]
    pub async fn fetch_more(
        &self,
        game: Game,
        query_id: &str,
        ids: &[String],
        price_index: Option<&PriceIndexLookup>,
    ) -> Result<(Vec<TradeListing>, RateLimitSnapshot), TradeClientError> {
        self.fetch_more_with_status(game, query_id, ids, price_index, |_| {})
            .await
    }

    /// Fetches up to 10 additional listings for an existing `query_id`, invoking
    /// `on_status` on queue/running transitions against the `fetch` bucket only.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] on long server rate-limit penalties, HTTP error, or JSON failure.
    pub async fn fetch_more_with_status<F>(
        &self,
        game: Game,
        query_id: &str,
        ids: &[String],
        price_index: Option<&PriceIndexLookup>,
        mut on_status: F,
    ) -> Result<(Vec<TradeListing>, RateLimitSnapshot), TradeClientError>
    where
        F: FnMut(TradeRequestStatus),
    {
        let batch = &ids[..ids.len().min(MAX_FETCH_BATCH)];
        if batch.is_empty() {
            return Ok((Vec::new(), self.fetch_rate_limit()));
        }
        let listings = self
            .fetch_batch(
                game,
                query_id,
                batch,
                price_index,
                false,
                None,
                &mut on_status,
            )
            .await?;
        Ok((listings, self.fetch_rate_limit()))
    }

    fn partition_cached_listings(
        &self,
        game: Game,
        ids: &[String],
        force_refresh: bool,
        max_cache_age: Option<Duration>,
    ) -> (HashMap<String, Option<TradeListing>>, Vec<String>) {
        let mut resolved: HashMap<String, Option<TradeListing>> = HashMap::new();
        let mut missing_ids: Vec<String> = Vec::new();
        let mut seen_missing = std::collections::HashSet::new();

        if force_refresh {
            for id in ids {
                if seen_missing.insert(id.as_str()) {
                    missing_ids.push(id.clone());
                }
            }
            return (resolved, missing_ids);
        }

        let now = Instant::now();
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for id in ids {
            if resolved.contains_key(id) {
                continue;
            }
            let key = FetchCacheKey {
                game,
                listing_id: id.clone(),
            };
            if let Some((cached, _, _)) = guard.listings.get_fresh_within(&key, now, max_cache_age)
            {
                resolved.insert(id.clone(), cached);
            } else if seen_missing.insert(id.as_str()) {
                missing_ids.push(id.clone());
            }
        }
        (resolved, missing_ids)
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_batch<F>(
        &self,
        game: Game,
        query_id: &str,
        ids: &[String],
        price_index: Option<&PriceIndexLookup>,
        force_refresh: bool,
        max_cache_age: Option<Duration>,
        on_status: &mut F,
    ) -> Result<Vec<TradeListing>, TradeClientError>
    where
        F: FnMut(TradeRequestStatus),
    {
        let currency_map = self.currency_catalog_snapshot(game);
        let (mut resolved, missing_ids) =
            self.partition_cached_listings(game, ids, force_refresh, max_cache_age);

        let mut extra_listings: Vec<TradeListing> = Vec::new();
        if !missing_ids.is_empty() {
            let fetch_url = self.build_fetch_url(game, query_id, &missing_ids)?;
            let permit = self.fetch_bucket.acquire_slot(on_status).await?;

            let mut req = self.http.get(fetch_url);
            if let Some(cookie) = &self.session_cookie {
                req = req.header(COOKIE, cookie.clone());
            }
            let (resp, penalty_secs) = self.fetch_bucket.send_and_observe(permit, req).await?;
            let raw: Value =
                parse_trade_response(resp, penalty_secs, self.session_cookie.is_some()).await?;

            let now_unix = Utc::now().timestamp();
            let has_valid_result = raw.get("error").is_none()
                && raw
                    .get("result")
                    .is_some_and(|v| v.is_array() || v.is_object());
            let parsed =
                parse_fetch_response(&raw, game, price_index, currency_map.as_ref(), now_unix);
            let missing_set: std::collections::HashSet<&str> =
                missing_ids.iter().map(String::as_str).collect();
            let mut fetched_map: HashMap<String, TradeListing> = HashMap::new();
            for listing in parsed {
                if missing_set.contains(listing.id.as_str()) {
                    fetched_map.insert(listing.id.clone(), listing);
                } else {
                    extra_listings.push(listing);
                }
            }

            let cache_now = Instant::now();
            let cache_now_unix = Utc::now().timestamp();
            let can_negative_cache = has_valid_result && extra_listings.is_empty();
            let mut guard = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for id in &missing_ids {
                let entry = fetched_map.remove(id);
                if entry.is_some() || can_negative_cache {
                    guard.listings.insert(
                        FetchCacheKey {
                            game,
                            listing_id: id.clone(),
                        },
                        entry.clone(),
                        cache_now,
                        cache_now_unix,
                    );
                }
                resolved.insert(id.clone(), entry);
            }
            for listing in &extra_listings {
                guard.listings.insert(
                    FetchCacheKey {
                        game,
                        listing_id: listing.id.clone(),
                    },
                    Some(listing.clone()),
                    cache_now,
                    cache_now_unix,
                );
            }
        }

        let now_unix = Utc::now().timestamp();
        let mut out = Vec::with_capacity(ids.len() + extra_listings.len());
        let mut emitted: std::collections::HashSet<String> =
            std::collections::HashSet::with_capacity(ids.len() + extra_listings.len());
        for id in ids {
            if !emitted.insert(id.clone()) {
                continue;
            }
            if let Some(Some(listing)) = resolved.remove(id) {
                out.push(refresh_cached_listing(
                    listing,
                    game,
                    price_index,
                    currency_map.as_ref(),
                    now_unix,
                ));
            }
        }
        for listing in extra_listings {
            if emitted.insert(listing.id.clone()) {
                out.push(refresh_cached_listing(
                    listing,
                    game,
                    price_index,
                    currency_map.as_ref(),
                    now_unix,
                ));
            }
        }
        Ok(out)
    }

    /// Triggers GGG's instant-buyout `"Travel to Hideout"` endpoint
    /// (`POST /api/trade[2]/whisper`) for a fetched `hideout_token`.
    ///
    /// Requires a local `POESESSID` cookie configured in Settings; fails fast
    /// with [`TradeClientError::MissingSession`] when unauthenticated, and
    /// fails fast on any active whisper rate-limit cooldown rather than queueing.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] when unauthenticated, rate-limited, or
    /// rejected by GGG (for example when the token expired or the item sold).
    pub async fn travel_to_hideout(
        &self,
        game: Game,
        hideout_token: &str,
    ) -> Result<(), TradeClientError> {
        let token = hideout_token.trim();
        if token.is_empty() {
            return Err(TradeClientError::Decode(
                "Missing hideout token for this listing.".to_owned(),
            ));
        }
        let Some(cookie) = self.session_cookie.clone() else {
            return Err(TradeClientError::MissingSession);
        };

        let whisper_url = self.build_whisper_url(game)?;
        let body_bytes = serde_json::to_vec(&serde_json::json!({ "token": token }))
            .map_err(|e| TradeClientError::Decode(e.to_string()))?;

        let mut noop = |_| {};
        let permit = self.whisper_bucket.acquire_slot(&mut noop).await?;

        let req = self
            .whisper_http
            .post(whisper_url)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json")
            .header("X-Requested-With", "XMLHttpRequest")
            .header(COOKIE, cookie)
            .body(body_bytes);

        let (resp, penalty_secs) = self.whisper_bucket.send_and_observe(permit, req).await?;
        parse_whisper_response(resp, penalty_secs).await
    }

    /// Fetches the user's asynchronous Merchant Tab trade-history receipts
    /// (`GET /api/trade/history/{league}` for PoE 1 or
    /// `GET /api/trade2/history/poe2/{league}` for PoE 2) on explicit user action.
    ///
    /// Never auto-polled; requires a local `POESESSID` cookie configured in Settings
    /// and honors GGG `X-Rate-Limit-*` / `Retry-After` headers via the `fetch` bucket.
    /// Uses `whisper_http` (redirect-disabled) so an expired session never redirects
    /// with the cookie attached.
    ///
    /// # Errors
    /// Returns [`TradeClientError`] if unauthenticated, rate-limited, rejected, or
    /// if GGG returns an unrecognized payload format.
    pub async fn fetch_merchant_history(
        &self,
        game: Game,
        league: &str,
    ) -> Result<Vec<ImportedMerchantSale>, TradeClientError> {
        let Some(cookie) = self.session_cookie.clone() else {
            return Err(TradeClientError::MissingSession);
        };
        let clean_league = league.trim();
        if clean_league.is_empty() {
            return Err(TradeClientError::Rejected(
                "Select a league before syncing trade history.".to_owned(),
            ));
        }

        let history_url = self.build_history_url(game, clean_league)?;
        let mut noop = |_| {};
        let permit = self.fetch_bucket.acquire_slot(&mut noop).await?;

        let req = self
            .whisper_http
            .get(history_url)
            .header(ACCEPT, "application/json")
            .header("X-Requested-With", "XMLHttpRequest")
            .header(COOKIE, cookie);

        let (resp, penalty_secs) = self.fetch_bucket.send_and_observe(permit, req).await?;
        let status = resp.status();
        if status.is_redirection()
            || status == StatusCode::UNAUTHORIZED
            || status == StatusCode::FORBIDDEN
        {
            return Err(TradeClientError::SessionRequired);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(TradeClientError::RateLimited {
                wait_secs: penalty_secs.max(5),
            });
        }
        if !status.is_success() {
            let body = read_bounded_trade_error_text(resp, MAX_TRADE_ERROR_BYTES).await;
            let message = extract_trade_error_message(&body)
                .unwrap_or_else(|| status.canonical_reason().unwrap_or("Error").to_owned());
            return Err(TradeClientError::HttpStatus {
                status: status.as_u16(),
                message,
            });
        }
        let body = read_bounded_trade_text(resp, MAX_TRADE_RESPONSE_BYTES).await?;
        parse_trade_history_json(&body, Utc::now().timestamp()).map_err(TradeClientError::Decode)
    }

    /// Validates a `POESESSID` cookie directly against `pathofexile.com` using
    /// a lightweight read-only authenticated trade endpoint
    /// (`GET /api/trade/ignore`) with redirects disabled so the cookie can
    /// never leak across redirects, while reusing this client's persistent
    /// session rate-limit bucket across repeated checks and draft edits.
    ///
    /// Fails fast with [`TradeClientError::MissingSession`] when
    /// `poe_session_id` is empty or [`TradeClientError::InvalidSessionId`] when
    /// it contains invalid cookie characters, without making any network call.
    ///
    /// # Errors
    /// Returns [`TradeClientError::SessionRequired`] on HTTP 401/403 or login
    /// redirect, [`TradeClientError::RateLimited`] on HTTP 429 or active
    /// cooldown, or transport/HTTP/decode errors otherwise.
    pub async fn verify_session_id(&self, poe_session_id: &str) -> Result<(), TradeClientError> {
        let Some(cookie) = build_session_cookie_header(poe_session_id)? else {
            return Err(TradeClientError::MissingSession);
        };
        let check_url = self.build_session_check_url()?;
        let mut noop = |_| {};
        let permit = self.session_bucket.acquire_slot(&mut noop).await?;

        let req = self
            .whisper_http
            .get(check_url)
            .header(ACCEPT, "application/json")
            .header("X-Requested-With", "XMLHttpRequest")
            .header(COOKIE, cookie);

        let (resp, penalty_secs) = self.session_bucket.send_and_observe(permit, req).await?;
        let status = resp.status();
        let retry_after = parse_retry_after(resp.headers());
        match classify_session_check_status(status, retry_after, penalty_secs) {
            Ok(()) => {}
            Err(TradeClientError::HttpStatus { status: code, .. }) => {
                let body = read_bounded_trade_error_text(resp, MAX_TRADE_ERROR_BYTES).await;
                let message = extract_trade_error_message(&body).unwrap_or_else(|| {
                    status
                        .canonical_reason()
                        .unwrap_or("request failed")
                        .to_owned()
                });
                return Err(TradeClientError::HttpStatus {
                    status: code,
                    message,
                });
            }
            Err(err) => return Err(err),
        }

        let body = read_bounded_trade_text(resp, MAX_TRADE_RESPONSE_BYTES).await?;
        classify_session_check_body(&body)
    }

    fn build_session_check_url(&self) -> Result<Url, TradeClientError> {
        let mut url = self.origin.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|()| TradeClientError::InvalidOrigin(self.origin.to_string()))?;
            segs.pop_if_empty();
            segs.push("api");
            segs.push("trade");
            segs.push("ignore");
        }
        Ok(url)
    }

    fn build_history_url(&self, game: Game, league: &str) -> Result<Url, TradeClientError> {
        let mut url = self.origin.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|()| TradeClientError::InvalidOrigin(self.origin.to_string()))?;
            segs.pop_if_empty();
            segs.push("api");
            match game {
                Game::Poe1 => {
                    segs.push("trade");
                    segs.push("history");
                    segs.push(league);
                }
                Game::Poe2 => {
                    segs.push("trade2");
                    segs.push("history");
                    segs.push("poe2");
                    segs.push(league);
                }
            }
        }
        Ok(url)
    }

    fn build_whisper_url(&self, game: Game) -> Result<Url, TradeClientError> {
        let mut url = self.origin.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|()| TradeClientError::InvalidOrigin(self.origin.to_string()))?;
            segs.pop_if_empty();
            segs.push("api");
            match game {
                Game::Poe1 => {
                    segs.push("trade");
                }
                Game::Poe2 => {
                    segs.push("trade2");
                }
            }
            segs.push("whisper");
        }
        Ok(url)
    }

    fn build_search_url(&self, game: Game, league: &str) -> Result<Url, TradeClientError> {
        let mut url = self.origin.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|()| TradeClientError::InvalidOrigin(self.origin.to_string()))?;
            segs.pop_if_empty();
            segs.push("api");
            match game {
                Game::Poe1 => {
                    segs.push("trade");
                    segs.push("search");
                    segs.push(league);
                }
                Game::Poe2 => {
                    segs.push("trade2");
                    segs.push("search");
                    segs.push("poe2");
                    segs.push(league);
                }
            }
        }
        Ok(url)
    }

    fn build_fetch_url(
        &self,
        game: Game,
        query_id: &str,
        ids: &[String],
    ) -> Result<Url, TradeClientError> {
        let mut url = self.origin.clone();
        let joined = ids.join(",");
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|()| TradeClientError::InvalidOrigin(self.origin.to_string()))?;
            segs.pop_if_empty();
            segs.push("api");
            match game {
                Game::Poe1 => {
                    segs.push("trade");
                }
                Game::Poe2 => {
                    segs.push("trade2");
                }
            }
            segs.push("fetch");
            segs.push(&joined);
        }
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("query", query_id);
            if game == Game::Poe2 {
                qp.append_pair("realm", "poe2");
            }
        }
        Ok(url)
    }
}

/// Builds a sensitive `Cookie: POESESSID=<value>` header after validating
/// `poe_session_id`. Returns `Ok(None)` when `poe_session_id` is empty.
fn build_session_cookie_header(
    poe_session_id: &str,
) -> Result<Option<HeaderValue>, TradeClientError> {
    let cleaned_session = validate_poe_session_id(poe_session_id)
        .map_err(|e| TradeClientError::InvalidSessionId(e.to_string()))?;
    if cleaned_session.is_empty() {
        return Ok(None);
    }
    let mut header = HeaderValue::from_str(&format!("POESESSID={cleaned_session}"))
        .map_err(|e| TradeClientError::InvalidSessionId(e.to_string()))?;
    header.set_sensitive(true);
    Ok(Some(header))
}

/// Classifies the HTTP status returned by a `POESESSID` session validation check.
///
/// # Errors
/// Returns [`TradeClientError::RateLimited`] for HTTP 429,
/// [`TradeClientError::SessionRequired`] for HTTP 401, 403, or any 3xx redirect,
/// and [`TradeClientError::HttpStatus`] for any other non-2xx status.
pub fn classify_session_check_status(
    status: StatusCode,
    retry_after_secs: Option<u64>,
    bucket_penalty_secs: u64,
) -> Result<(), TradeClientError> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        let wait_secs = retry_after_secs
            .unwrap_or(FALLBACK_429_COOLDOWN_SECS)
            .max(bucket_penalty_secs)
            .max(1);
        return Err(TradeClientError::RateLimited { wait_secs });
    }
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) || status.is_redirection()
    {
        return Err(TradeClientError::SessionRequired);
    }
    if !status.is_success() {
        return Err(TradeClientError::HttpStatus {
            status: status.as_u16(),
            message: status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_owned(),
        });
    }
    Ok(())
}

/// Validates the response body of a 2xx `POESESSID` session check so HTML login
/// interstitials or JSON error envelopes are never misclassified as valid.
///
/// # Errors
/// Returns [`TradeClientError::SessionRequired`] when an HTML page or auth error
/// envelope is returned, [`TradeClientError::Rejected`] for other JSON error
/// envelopes, or [`TradeClientError::Decode`] for non-JSON payloads.
pub fn classify_session_check_body(body: &str) -> Result<(), TradeClientError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(TradeClientError::Decode(
            "empty session check response".to_owned(),
        ));
    }
    if trimmed.starts_with('<') {
        return Err(TradeClientError::SessionRequired);
    }
    let val: Value =
        serde_json::from_str(trimmed).map_err(|e| TradeClientError::Decode(e.to_string()))?;
    if let Some(err_obj) = val.get("error").filter(|v| !v.is_null()) {
        let code = err_obj.get("code").and_then(Value::as_i64);
        let message = err_obj
            .get("message")
            .and_then(Value::as_str)
            .map_or_default(str::trim);
        let lower = message.to_ascii_lowercase();
        if code == Some(8)
            || lower.contains("unauthorized")
            || lower.contains("forbidden")
            || lower.contains("log in")
            || lower.contains("session")
        {
            return Err(TradeClientError::SessionRequired);
        }
        return Err(TradeClientError::Rejected(if message.is_empty() {
            "The trade site rejected this session check.".to_owned()
        } else {
            message.to_owned()
        }));
    }
    if val.as_object().and_then(|o| o.get("result")).is_none() {
        return Err(TradeClientError::Decode(
            "missing result field in session check response".to_owned(),
        ));
    }
    Ok(())
}

async fn read_trade_response_text(
    resp: reqwest::Response,
    bucket_penalty_secs: u64,
    reject_redirects: bool,
) -> Result<(StatusCode, String), TradeClientError> {
    let status = resp.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let wait_secs = parse_retry_after(resp.headers())
            .unwrap_or(FALLBACK_429_COOLDOWN_SECS)
            .max(bucket_penalty_secs)
            .max(1);
        return Err(TradeClientError::RateLimited { wait_secs });
    }
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        || (reject_redirects && status.is_redirection())
    {
        return Err(TradeClientError::SessionRequired);
    }
    if !status.is_success() {
        let body = read_bounded_trade_error_text(resp, MAX_TRADE_ERROR_BYTES).await;
        let message = extract_trade_error_message(&body).unwrap_or_else(|| {
            status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_owned()
        });
        return Err(TradeClientError::HttpStatus {
            status: status.as_u16(),
            message,
        });
    }
    let body = read_bounded_trade_text(resp, MAX_TRADE_RESPONSE_BYTES).await?;
    Ok((status, body))
}

async fn read_bounded_trade_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, TradeClientError> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(TradeClientError::Transport(format!(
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
        .map_err(|e| TradeClientError::Transport(e.to_string()))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(TradeClientError::Transport(format!(
                "response body exceeded {max_bytes} byte limit"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn read_bounded_trade_text(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, TradeClientError> {
    let bytes = read_bounded_trade_bytes(resp, max_bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn read_bounded_trade_error_text(mut resp: reqwest::Response, max_bytes: usize) -> String {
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
    String::from_utf8_lossy(&out).into_owned()
}

async fn parse_trade_response<T: for<'de> Deserialize<'de>>(
    resp: reqwest::Response,
    bucket_penalty_secs: u64,
    reject_redirects: bool,
) -> Result<T, TradeClientError> {
    let (_, body) = read_trade_response_text(resp, bucket_penalty_secs, reject_redirects).await?;
    serde_json::from_str::<T>(&body).map_err(|e| TradeClientError::Decode(e.to_string()))
}

async fn parse_whisper_response(
    resp: reqwest::Response,
    bucket_penalty_secs: u64,
) -> Result<(), TradeClientError> {
    let (status, text) = read_trade_response_text(resp, bucket_penalty_secs, true).await?;
    if status == StatusCode::NO_CONTENT {
        return Ok(());
    }
    let val: Value =
        serde_json::from_str(&text).map_err(|e| TradeClientError::Decode(e.to_string()))?;
    if let Some(err_obj) = val.get("error") {
        let message = err_obj
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map_or_else(
                || {
                    err_obj.get("code").and_then(Value::as_i64).map_or_else(
                        || "Trade site rejected the hideout travel request.".to_owned(),
                        |code| {
                            format!("Trade site rejected the hideout travel request (code {code}).")
                        },
                    )
                },
                str::to_owned,
            );
        return Err(TradeClientError::Rejected(message));
    }
    if val.get("success").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(TradeClientError::Rejected(
        "Trade site rejected the hideout travel request.".to_owned(),
    ))
}

fn extract_trade_error_message(text: &str) -> Option<String> {
    serde_json::from_str::<RawTradeErrorEnvelope>(text)
        .ok()
        .and_then(|e| e.error.message)
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
}

fn parse_retry_after(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn parse_triple(raw: &str) -> Option<(u32, u32, u32)> {
    let mut parts = raw.trim().split(':');
    let a = parts.next()?.parse::<u32>().ok()?;
    let b = parts.next()?.parse::<u32>().ok()?;
    let c = parts.next()?.parse::<u32>().ok()?;
    Some((a, b, c))
}

#[derive(Debug, Clone)]
struct ParsedSearchResponse {
    id: String,
    total: u64,
    result: Vec<String>,
}

/// Extracts elements from a JSON array or PHP-style sparse associative object
/// (`{"0": ..., "10": ...}`), sorting numeric keys in ascending integer order
/// so `"10"` never precedes `"2"`.
fn ordered_json_values(val: Option<&Value>) -> Vec<&Value> {
    match val {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(Value::Object(map)) => {
            let mut entries: Vec<(&str, &Value)> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            entries.sort_by(
                |(a, _), (b, _)| match (a.parse::<usize>(), b.parse::<usize>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => a.cmp(b),
                },
            );
            entries.into_iter().map(|(_, v)| v).collect()
        }
        _ => Vec::new(),
    }
}

/// Parses a GGG `/api/trade/search` JSON payload resiliently, accepting both
/// array and PHP sparse-object `result` collections.
fn parse_search_response(val: &Value) -> Result<ParsedSearchResponse, TradeClientError> {
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| TradeClientError::Decode("missing query id in search response".to_owned()))?
        .to_owned();
    let total = val.get("total").and_then(Value::as_u64).unwrap_or(0);
    let result = ordered_json_values(val.get("result"))
        .into_iter()
        .filter_map(extract_result_id)
        .collect();
    Ok(ParsedSearchResponse { id, total, result })
}

fn extract_result_id(val: &Value) -> Option<String> {
    val.as_str()
        .or_else(|| val.get("id").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Parses a GGG `/api/trade/fetch` JSON payload resiliently, preserving listing
/// order across both JSON arrays and PHP sparse-object `result` maps.
fn parse_fetch_response(
    val: &Value,
    game: Game,
    price_index: Option<&PriceIndexLookup>,
    catalog_currencies: Option<&HashMap<String, String>>,
    now_unix: i64,
) -> Vec<TradeListing> {
    ordered_json_values(val.get("result"))
        .into_iter()
        .filter_map(|entry| {
            convert_listing_value(entry, game, price_index, catalog_currencies, now_unix)
        })
        .collect()
}

fn convert_listing_value(
    entry: &Value,
    game: Game,
    price_index: Option<&PriceIndexLookup>,
    catalog_currencies: Option<&HashMap<String, String>>,
    now_unix: i64,
) -> Option<TradeListing> {
    let id = entry.get("id").and_then(Value::as_str)?.to_owned();
    let listing = entry.get("listing")?;
    let price = listing.get("price")?;
    let amount = price.get("amount").and_then(Value::as_f64)?;
    let currency = price
        .get("currency")
        .and_then(|c| c.as_str().or_else(|| c.get("id").and_then(Value::as_str)))?
        .to_owned();

    if !amount.is_finite() || amount <= 0.0 || currency.is_empty() {
        return None;
    }

    let indexed_at = listing
        .get("indexed")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map_or(now_unix, |dt| dt.timestamp());
    let age_label = format_listing_age(now_unix.saturating_sub(indexed_at).max(0));

    let seller_account = listing
        .get("account")
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .map_or_else(|| "Unknown".to_owned(), str::to_owned);

    let whisper = listing
        .get("whisper")
        .and_then(|w| {
            w.as_str()
                .or_else(|| w.get("text").and_then(Value::as_str))
                .or_else(|| w.get("whisper").and_then(Value::as_str))
        })
        .filter(|w| !w.trim().is_empty())
        .map(str::to_owned);

    let hideout_token = listing
        .get("hideout_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);

    let item = entry.get("item");
    let item_level = item
        .and_then(|i| i.get("ilvl"))
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok());
    let corrupted = item
        .and_then(|i| i.get("corrupted"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let links = item
        .and_then(|i| i.get("sockets"))
        .map_or(0, |s| count_max_socket_links(s, game));

    let (key_mods, mod_details) = extract_listing_mods(item);
    let open_affix_hint = item.and_then(|i| extract_open_affix_hint(i, game));
    let equipment = item.map_or_else(ListingEquipmentStats::default, |i| {
        extract_listing_equipment_stats(i, corrupted)
    });

    let normalized_base = normalize_trade_price_to_base_with_currencies(
        amount,
        &currency,
        game,
        price_index,
        catalog_currencies,
    );

    Some(TradeListing {
        id,
        price_amount: amount,
        price_currency: currency,
        normalized_base,
        seller_account,
        seller_listing_count: 1,
        indexed_at,
        age_label,
        item_level,
        links,
        corrupted,
        whisper,
        hideout_token,
        key_mods,
        mod_details,
        open_affix_hint,
        equipment,
        suspect_outlier: false,
    })
}

fn extract_listing_mods(item: Option<&Value>) -> (Vec<String>, Vec<ListingMod>) {
    let mut mod_details = Vec::new();
    for (field, kind) in [
        ("implicitMods", ModKind::Implicit),
        ("enchantMods", ModKind::Enchant),
        ("fracturedMods", ModKind::Fractured),
        ("explicitMods", ModKind::Explicit),
        ("craftedMods", ModKind::Crafted),
        ("runeMods", ModKind::Rune),
        ("desecratedMods", ModKind::Desecrated),
    ] {
        for m in extract_string_list(item.and_then(|i| i.get(field))) {
            mod_details.push(ListingMod { kind, text: m });
        }
    }
    let mut key_mods = Vec::new();
    for field in [
        "implicitMods",
        "fracturedMods",
        "explicitMods",
        "craftedMods",
        "enchantMods",
    ] {
        for m in extract_string_list(item.and_then(|i| i.get(field))) {
            if key_mods.len() < 8 {
                key_mods.push(m);
            }
        }
    }
    (key_mods, mod_details)
}

fn json_positive_u32(val: Option<&Value>) -> Option<u32> {
    let raw = val.and_then(|v| {
        v.as_u64().and_then(|n| u32::try_from(n).ok()).or_else(|| {
            v.as_f64().filter(|f| f.is_finite() && *f > 0.0).map(|f| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    f.round().min(f64::from(u32::MAX)) as u32
                }
            })
        })
    })?;
    (raw > 0).then_some(raw)
}

fn json_positive_u8(val: Option<&Value>) -> Option<u8> {
    let raw = json_positive_u32(val)?;
    u8::try_from(raw).ok()
}

fn json_positive_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn parse_property_leading_u32(prop: &Value) -> Option<u32> {
    let first_pair = ordered_json_values(prop.get("values")).into_iter().next()?;
    let raw = ordered_json_values(Some(first_pair))
        .into_iter()
        .next()?
        .as_str()?;
    let trimmed = raw.trim().trim_start_matches('+');
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
    let val = digits.parse::<u32>().ok()?;
    (val > 0).then_some(val)
}

/// Extracts equipment defences (`ES`, `AR`, `EV`, `Ward`, `Block`, `Spirit`) and
/// weapon DPS (`dps`, `pdps`, `edps`) from a GGG Trade fetch `item` object.
///
/// Prefers `item.extended` (already Q20-normalized by GGG's indexer) and falls back
/// to `item.properties` when `extended` omits defence values, applying Q20
/// normalization only to identified, uncorrupted, non-mirrored items under 20% quality.
fn extract_listing_equipment_stats(item: &Value, corrupted: bool) -> ListingEquipmentStats {
    let mut stats = ListingEquipmentStats::default();
    if let Some(ext) = item.get("extended") {
        stats.armour = json_positive_u32(ext.get("ar"));
        stats.evasion = json_positive_u32(ext.get("ev"));
        stats.energy_shield = json_positive_u32(ext.get("es"));
        stats.ward = json_positive_u32(ext.get("ward"));
        stats.block_chance = json_positive_u8(ext.get("block"));
        stats.spirit = json_positive_u32(ext.get("spirit"));
        stats.dps = json_positive_f64(ext.get("dps"));
        stats.pdps = json_positive_f64(ext.get("pdps"));
        stats.edps = json_positive_f64(ext.get("edps"));
    }

    let identified = item
        .get("identified")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mirrored = item
        .get("mirrored")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut quality = 0u8;
    let props = ordered_json_values(item.get("properties"));
    if !props.is_empty() {
        for prop in &props {
            let Some(name) = prop.get("name").and_then(Value::as_str) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower == "quality"
                && let Some(q) = parse_property_leading_u32(prop).and_then(|n| u8::try_from(n).ok())
            {
                quality = q;
            }
        }
        let eligible_q20 = identified && !corrupted && !mirrored && quality < 20;
        for prop in props {
            let Some(name) = prop.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(val) = parse_property_leading_u32(prop) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if stats.energy_shield.is_none() && lower.contains("energy shield") {
                stats.energy_shield = Some(normalize_q20_u32(val, quality, eligible_q20).0);
            } else if stats.armour.is_none() && lower.contains("armour") {
                stats.armour = Some(normalize_q20_u32(val, quality, eligible_q20).0);
            } else if stats.evasion.is_none() && lower.contains("evasion") {
                stats.evasion = Some(normalize_q20_u32(val, quality, eligible_q20).0);
            } else if stats.ward.is_none() && lower.contains("ward") {
                stats.ward = Some(normalize_q20_u32(val, quality, eligible_q20).0);
            } else if stats.block_chance.is_none() && lower.contains("block") {
                stats.block_chance = u8::try_from(val).ok();
            } else if stats.spirit.is_none() && lower.contains("spirit") {
                stats.spirit = Some(val);
            }
        }
    }

    stats
}

/// Infers a concise open/full affix summary (e.g. `"1P·3S · Open Prefix"`,
/// `"Full (3P·3S)"`) from GGG Trade's `item.extended.mods` metadata on Rare
/// items (`frameType == 2`).
///
/// Fails closed (`None`) if any counted affix entry lacks a `P`- or `S`-prefixed
/// tier or if the base type uses non-standard affix caps (e.g. `Thief's Trinket`).
fn extract_open_affix_hint(item: &Value, game: Game) -> Option<String> {
    if item.get("frameType").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    let mods = item.get("extended")?.get("mods")?;
    let mut prefixes = 0usize;
    let mut suffixes = 0usize;
    for group in ["explicit", "fractured", "crafted", "desecrated"] {
        let Some(arr) = mods.get(group) else {
            continue;
        };
        for entry in ordered_json_values(Some(arr)) {
            let tier = entry.get("tier").and_then(Value::as_str)?.trim();
            if tier.starts_with('P') {
                prefixes += 1;
            } else if tier.starts_with('S') {
                suffixes += 1;
            } else {
                return None;
            }
        }
    }
    if prefixes == 0 && suffixes == 0 {
        return None;
    }
    let base_text = item
        .get("baseType")
        .or_else(|| item.get("typeLine"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let cap = rare_affix_cap_for_base(base_text, game)?;
    let open_p = prefixes < cap;
    let open_s = suffixes < cap;
    Some(match (open_p, open_s) {
        (true, true) => format!("{prefixes}P·{suffixes}S · Open P & S"),
        (true, false) => format!("{prefixes}P·{suffixes}S · Open Prefix"),
        (false, true) => format!("{prefixes}P·{suffixes}S · Open Suffix"),
        (false, false) => format!("Full ({prefixes}P·{suffixes}S)"),
    })
}

/// Returns the per-side (prefix / suffix) affix cap for a rare item base type,
/// or `None` for non-standard rare bases that do not follow 2P/2S or 3P/3S caps.
fn rare_affix_cap_for_base(base_text: &str, game: Game) -> Option<usize> {
    if base_text.eq_ignore_ascii_case("Thief's Trinket")
        || base_text.ends_with(" Map")
        || base_text.ends_with(" Waystone")
        || base_text.starts_with("Waystone ")
        || base_text.ends_with(" Precursor Tablet")
        || base_text.ends_with(" Tablet")
        || base_text.ends_with(" Relic")
        || base_text.ends_with(" Flask")
        || base_text.ends_with(" Tincture")
        || base_text.ends_with(" Charm")
        || base_text.starts_with("Contract:")
        || base_text.starts_with("Blueprint:")
        || base_text.ends_with(" Logbook")
    {
        return None;
    }
    if base_text == "Jewel" || base_text.ends_with(" Jewel") {
        return Some(2);
    }
    match game {
        Game::Poe1 => {
            if base_text.ends_with(" Brooch")
                || base_text.ends_with(" Cloak")
                || base_text.ends_with(" Gear")
                || base_text.ends_with(" Tool")
            {
                Some(2)
            } else {
                Some(3)
            }
        }
        Game::Poe2 => {
            if matches!(
                base_text,
                "Ruby"
                    | "Emerald"
                    | "Sapphire"
                    | "Diamond"
                    | "Time-Lost Ruby"
                    | "Time-Lost Emerald"
                    | "Time-Lost Sapphire"
                    | "Time-Lost Diamond"
            ) {
                Some(2)
            } else {
                Some(3)
            }
        }
    }
}

/// Extracts ordered string values from a JSON array or PHP sparse object map.
fn extract_string_list(val: Option<&Value>) -> Vec<String> {
    ordered_json_values(val)
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// Computes the largest PoE 1 socket link group size (`>= 2`, or `0` for
/// unlinked items and all PoE 2 items where sockets are rune slots, not links).
fn count_max_socket_links(sockets: &Value, game: Game) -> u8 {
    if game != Game::Poe1 {
        return 0;
    }
    let mut counts = std::collections::HashMap::<u64, u8>::new();
    let mut best = 0u8;
    for sock in ordered_json_values(Some(sockets)) {
        if sock
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("rune"))
        {
            continue;
        }
        if let Some(group) = sock.get("group").and_then(Value::as_u64) {
            let next = counts.entry(group).or_insert(0);
            *next = next.saturating_add(1);
            best = best.max(*next);
        }
    }
    if best >= 2 { best } else { 0 }
}

#[derive(Debug, Deserialize)]
struct RawTradeErrorEnvelope {
    error: RawTradeErrorBody,
}

#[derive(Debug, Deserialize)]
struct RawTradeErrorBody {
    message: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::extract::{Path, Query};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;

    fn sample_index(game: Game) -> PriceIndexLookup {
        PriceIndexLookup::from_response(avarum_core::price_check::PriceIndexResponse {
            game,
            league: "Settlers".to_owned(),
            base_unit: if game == Game::Poe1 { "c" } else { "ex" }.to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: Vec::new(),
        })
    }

    fn mock_trade_router(now_iso: String, old_iso: String) -> Router {
        let now_clone = now_iso.clone();
        Router::new()
            .route(
                "/api/trade/search/{league}",
                post(|Path(_league): Path<String>| async move {
                    (
                        StatusCode::OK,
                        [
                            ("x-rate-limit-rules", "Ip"),
                            ("x-rate-limit-ip", "5:10:60,15:60:300"),
                            ("x-rate-limit-ip-state", "2:10:0,4:60:0"),
                        ],
                        Json(json!({
                            "id": "q_poe1",
                            "total": 42,
                            "result": ["id1", "id2", "id3", "id4"]
                        })),
                    )
                }),
            )
            .route(
                "/api/trade/fetch/{ids}",
                get(
                    move |Path(ids): Path<String>,
                          Query(_q): Query<std::collections::HashMap<String, String>>| {
                        let now_iso = now_clone.clone();
                        let old_iso = old_iso.clone();
                        async move {
                            let items: Vec<Value> = ids
                                .split(',')
                                .map(|id| match id {
                                    "id1" => json!({
                                        "id": "id1",
                                        "listing": {
                                            "indexed": old_iso,
                                            "whisper": "@fixer Hi",
                                            "account": { "name": "Fixer" },
                                            "price": { "amount": 50.0, "currency": "chaos" }
                                        },
                                        "item": { "ilvl": 85, "corrupted": false, "explicitMods": ["+90 to maximum Life"] }
                                    }),
                                    "expired" => Value::Null,
                                    _ => json!({
                                        "id": id,
                                        "listing": {
                                            "indexed": now_iso,
                                            "whisper": "@seller Hi",
                                            "account": { "name": format!("Seller_{id}") },
                                            "price": { "amount": 1.0, "currency": "divine" }
                                        },
                                        "item": { "ilvl": 86, "corrupted": false, "explicitMods": ["+98 to maximum Life"] }
                                    }),
                                })
                                .collect();
                            (
                                StatusCode::OK,
                                [
                                    ("x-rate-limit-rules", "Ip"),
                                    ("x-rate-limit-ip", "20:10:60"),
                                    ("x-rate-limit-ip-state", "1:10:0"),
                                ],
                                Json(json!({ "result": items })),
                            )
                        }
                    },
                ),
            )
            .route(
                "/api/trade2/search/poe2/{league}",
                post(|Path(_league): Path<String>| async move {
                    Json(json!({ "id": "q_poe2", "total": 3, "result": ["p2_1"] }))
                }),
            )
            .route(
                "/api/trade2/fetch/{ids}",
                get(move |Query(q): Query<std::collections::HashMap<String, String>>| {
                    let now_iso = now_iso.clone();
                    async move {
                        assert_eq!(q.get("realm").map(String::as_str), Some("poe2"));
                        Json(json!({
                            "result": [{
                                "id": "p2_1",
                                "listing": {
                                    "indexed": now_iso,
                                    "whisper": "@poe2seller Hi",
                                    "account": { "name": "Exile2" },
                                    "price": { "amount": 2.0, "currency": "divine" }
                                },
                                "item": { "ilvl": 82, "corrupted": false, "explicitMods": ["+40 to Spirit"] }
                            }]
                        }))
                    }
                }),
            )
    }

    #[tokio::test]
    async fn search_and_fetch_parses_poe1_poe2_and_tracks_rate_limits() {
        let now_iso = Utc::now().to_rfc3339();
        let old_iso = (Utc::now() - chrono::Duration::hours(72)).to_rfc3339();
        let app = mock_trade_router(now_iso, old_iso);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin(&format!("http://{addr}"), "sess123").unwrap();
        let idx1 = sample_index(Game::Poe1);
        let res = client
            .search_and_fetch(
                Game::Poe1,
                "Settlers",
                &json!({"query": {}}),
                Some(&idx1),
                3,
            )
            .await
            .unwrap();

        assert_eq!(res.query_id, "q_poe1");
        assert_eq!(res.total, 42);
        assert_eq!(res.fetched_count, 3);
        assert_eq!(res.listings.len(), 3);
        assert!(res.listings[0].suspect_outlier);
        assert_eq!(res.listings.iter().filter(|l| l.suspect_outlier).count(), 1);
        assert_eq!(res.summary.median_base, Some(150.0));
        assert_eq!(res.rate_limit.remaining, Some(3));
        assert_eq!(res.rate_limit.limit, Some(5));

        let (more, _) = client
            .fetch_more(
                Game::Poe1,
                "q_poe1",
                &["expired".to_owned(), res.all_ids[3].clone()],
                Some(&idx1),
            )
            .await
            .unwrap();
        assert_eq!(more.len(), 1);
        assert_eq!(more[0].id, "id4");

        let idx2 = sample_index(Game::Poe2);
        let res2 = client
            .search_and_fetch(Game::Poe2, "Dawn", &json!({"query": {}}), Some(&idx2), 5)
            .await
            .unwrap();
        assert_eq!(res2.query_id, "q_poe2");
        assert_eq!(res2.listings.len(), 1);
        assert_eq!(res2.listings[0].normalized_base, Some(300.0));

        server.abort();
    }

    #[test]
    fn sliding_window_waits_for_oldest_hit_expiry_not_full_period() {
        let safety = Duration::from_millis(500);
        let mut bucket = BucketState::with_safety_buffer(safety);
        let t0 = Instant::now();

        let make_headers = |state_10: u32, state_60: u32, pen: u32| {
            let mut h = HeaderMap::new();
            h.insert("x-rate-limit-rules", HeaderValue::from_static("Ip"));
            h.insert(
                "x-rate-limit-ip",
                HeaderValue::from_static("5:10:60,15:60:120"),
            );
            h.insert(
                "x-rate-limit-ip-state",
                HeaderValue::from_str(&format!("{state_10}:10:{pen},{state_60}:60:{pen}")).unwrap(),
            );
            h
        };

        // 5 hits spread across 0, 2, 4, 6, 8s fill the 5:10 window.
        // Each hit completes 100ms after dispatch and is re-anchored to response receipt time.
        for i in 0..5u32 {
            let sent = t0 + Duration::from_secs(u64::from(i) * 2);
            let id = bucket.record_dispatch(sent);
            let h = make_headers(i + 1, i + 1, 0);
            bucket.finish_dispatch(
                id,
                Some((&h, StatusCode::OK)),
                sent + Duration::from_millis(100),
            );
        }

        // At t = 8.5s, hit #1 (completed at 0.1s) expires at 10.6s -> wait is 2.1s, NOT 10s!
        let check_at = t0 + Duration::from_millis(8_500);
        assert_eq!(
            bucket.next_wait(check_at),
            BucketWait {
                penalty: None,
                window: Some(Duration::from_millis(2_100)),
            }
        );
        let snap = bucket.snapshot(check_at);
        assert_eq!(snap.remaining, Some(0));
        assert_eq!(snap.limit, Some(5));
        assert_eq!(snap.penalty_secs, 0);
        assert_eq!(snap.cooldown_secs, 3);

        // Once t = 10.6s passes, hit #1 aged out and headroom recovers dynamically without a new HTTP call.
        let after_expiry = t0 + Duration::from_millis(10_600);
        assert_eq!(bucket.next_wait(after_expiry), BucketWait::default());
        let snap_after = bucket.snapshot(after_expiry);
        assert_eq!(snap_after.remaining, Some(1));
        assert_eq!(snap_after.cooldown_secs, 0);

        // Fill the 15:60 window across 54s: at t = 55s, oldest hit (completed at 0.05s) frees in 5.55s, NOT 60s.
        let mut long_bucket = BucketState::with_safety_buffer(safety);
        for i in 0..15u32 {
            let sent = t0 + Duration::from_millis(u64::from(i) * 3_800);
            let id = long_bucket.record_dispatch(sent);
            let h = make_headers(1, i + 1, 0);
            long_bucket.finish_dispatch(
                id,
                Some((&h, StatusCode::OK)),
                sent + Duration::from_millis(50),
            );
        }
        let long_check = t0 + Duration::from_secs(55);
        assert_eq!(
            long_bucket.next_wait(long_check),
            BucketWait {
                penalty: None,
                window: Some(Duration::from_millis(5_550)),
            }
        );

        // External hits (e.g. browser trade tab) reported by GGG are conservatively backfilled.
        let mut ext_bucket = BucketState::with_safety_buffer(safety);
        let ext_id = ext_bucket.record_dispatch(t0);
        let h_ext = make_headers(5, 5, 0);
        ext_bucket.finish_dispatch(
            ext_id,
            Some((&h_ext, StatusCode::OK)),
            t0 + Duration::from_millis(200),
        );
        assert!(matches!(
            ext_bucket.next_wait(t0 + Duration::from_millis(300)),
            BucketWait {
                penalty: None,
                window: Some(d),
            } if d >= Duration::from_secs(10)
        ));

        // Active server penalty is tracked independently of any coexisting sliding-window wait.
        let h_pen = make_headers(6, 6, 45);
        ext_bucket.observe_headers(
            &h_pen,
            StatusCode::TOO_MANY_REQUESTS,
            t0 + Duration::from_secs(1),
        );
        let pen_wait = ext_bucket.next_wait(t0 + Duration::from_secs(1));
        assert_eq!(pen_wait.penalty, Some(Duration::from_secs(45)));
        assert_eq!(
            ext_bucket
                .snapshot(t0 + Duration::from_secs(1))
                .penalty_secs,
            45
        );
    }

    #[test]
    fn rate_bucket_caps_penalties_windows_subms_and_malformed_headers() {
        let safety = Duration::from_millis(500);
        let t0 = Instant::now();

        // Sub-millisecond nonzero waits round up to 1s (never "Queued 0s").
        assert_eq!(duration_ceil_secs(Duration::ZERO), 0);
        assert_eq!(duration_ceil_secs(Duration::from_nanos(1)), 1);
        assert_eq!(duration_ceil_secs(Duration::from_millis(999)), 1);
        assert_eq!(duration_ceil_secs(Duration::from_millis(1_001)), 2);

        // Penalty > max_penalty_auto_queue fails fast even when window_wait > penalty_wait.
        let rate_bucket = RateBucket::new_unseeded(
            safety,
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
        );
        assert_eq!(MAX_WINDOW_AUTO_QUEUE_WAIT, Duration::from_secs(10));
        assert_eq!(
            rate_bucket.fail_fast_wait(BucketWait {
                penalty: Some(Duration::from_secs(20)),
                window: Some(Duration::from_secs(35)),
            }),
            Some(Duration::from_secs(35))
        );
        // Window wait > 10s fails fast; <= 10s auto-queues.
        assert_eq!(
            rate_bucket.fail_fast_wait(BucketWait {
                penalty: None,
                window: Some(Duration::from_secs(11)),
            }),
            Some(Duration::from_secs(11))
        );
        // Short penalty + short window (<= 10s) auto-queue (do not fail fast).
        assert_eq!(
            rate_bucket.fail_fast_wait(BucketWait {
                penalty: Some(Duration::from_secs(5)),
                window: Some(Duration::from_secs(10)),
            }),
            None
        );

        // Malformed extreme headers are bounded safely without panicking or unbounded allocation.
        let mut extreme_bucket = BucketState::with_safety_buffer(safety);
        let mut h_bad = HeaderMap::new();
        h_bad.insert("x-rate-limit-rules", HeaderValue::from_static("Ip"));
        h_bad.insert(
            "x-rate-limit-ip",
            HeaderValue::from_static("5:4294967295:60"),
        );
        h_bad.insert(
            "x-rate-limit-ip-state",
            HeaderValue::from_static("4294967295:4294967295:0"),
        );
        extreme_bucket.observe_headers(&h_bad, StatusCode::OK, t0);
        assert!(extreme_bucket.windows[0].hits.len() <= MAX_RECENT_DISPATCHES);
        assert_eq!(
            extreme_bucket.windows[0].period,
            Duration::from_secs(u64::from(MAX_WINDOW_PERIOD_SECS))
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn enforces_long_429_penalty_queues_short_window_and_maps_401() {
        let long_hits = Arc::new(AtomicUsize::new(0));
        let long_hits_route = Arc::clone(&long_hits);
        let short_pen_hits = Arc::new(AtomicUsize::new(0));
        let short_pen_hits_route = Arc::clone(&short_pen_hits);
        let win_hits = Arc::new(AtomicUsize::new(0));
        let win_hits_route = Arc::clone(&win_hits);

        let app = Router::new()
            .route(
                "/api/trade/search/LongPenalty",
                post(move || {
                    let hits = Arc::clone(&long_hits_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "30")], "").into_response()
                    }
                }),
            )
            .route(
                "/api/trade/search/ShortPenalty",
                post(move || {
                    let hits = Arc::clone(&short_pen_hits_route);
                    async move {
                        let n = hits.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                [
                                    ("retry-after", "1"),
                                    ("x-rate-limit-rules", "Ip"),
                                    ("x-rate-limit-ip", "5:10:60"),
                                    ("x-rate-limit-ip-state", "1:10:1"),
                                ],
                                "",
                            )
                                .into_response()
                        } else {
                            Json(json!({ "id": "q_recovered", "total": 0, "result": [] }))
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/api/trade/search/ShortWindow",
                post(move || {
                    let hits = Arc::clone(&win_hits_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "1:1:60"),
                                ("x-rate-limit-ip-state", "1:1:0"),
                            ],
                            Json(json!({ "id": "q_win", "total": 0, "result": [] })),
                        )
                    }
                }),
            )
            .route(
                "/api/trade/search/AuthFail",
                post(|| async move { StatusCode::UNAUTHORIZED }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let auth_client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        let err = auth_client
            .search_and_fetch(Game::Poe1, "AuthFail", &json!({}), None, 5)
            .await
            .unwrap_err();
        assert_eq!(err, TradeClientError::SessionRequired);

        // Long GGG 429 penalty (> 15s) fails fast locally without sending another request.
        let client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        let err1 = client
            .search_and_fetch(Game::Poe1, "LongPenalty", &json!({}), None, 5)
            .await
            .unwrap_err();
        assert!(matches!(
            err1,
            TradeClientError::RateLimited { wait_secs } if wait_secs >= 29
        ));
        assert!(client.search_blocking_secs() >= 29);
        let err2 = client
            .search_and_fetch(Game::Poe1, "LongPenalty", &json!({}), None, 5)
            .await
            .unwrap_err();
        assert!(matches!(err2, TradeClientError::RateLimited { .. }));
        assert_eq!(long_hits.load(Ordering::SeqCst), 1);

        // Short 429 penalty (Retry-After: 1 <= 15s) fails the 429 call, then subsequent call auto-queues and succeeds.
        let short_client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        let err_short = short_client
            .search_and_fetch(Game::Poe1, "ShortPenalty", &json!({}), None, 5)
            .await
            .unwrap_err();
        assert!(matches!(
            err_short,
            TradeClientError::RateLimited { wait_secs: 1 }
        ));
        assert_eq!(short_client.search_blocking_secs(), 0);
        let mut short_statuses = Vec::new();
        let recovered = short_client
            .search_and_fetch_with_status(
                Game::Poe1,
                "ShortPenalty",
                &json!({}),
                None,
                TradeSearchOptions::new(5),
                |st| {
                    short_statuses.push(st);
                },
            )
            .await
            .unwrap();
        assert_eq!(recovered.query_id, "q_recovered");
        assert_eq!(short_pen_hits.load(Ordering::SeqCst), 2);
        assert!(
            short_statuses
                .iter()
                .any(|s| matches!(s, TradeRequestStatus::Queued { wait_secs: 1 }))
        );

        // Normal saturated window auto-queues instead of failing with RateLimited.
        let client2 = TradeClient::with_origin_and_limits(
            &format!("http://{addr}"),
            "",
            Duration::from_millis(50),
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
        )
        .unwrap();
        let first = client2
            .search_and_fetch(Game::Poe1, "ShortWindow", &json!({"q": 1}), None, 5)
            .await
            .unwrap();
        assert_eq!(first.query_id, "q_win");
        assert_eq!(client2.search_blocking_secs(), 0);

        let mut statuses = Vec::new();
        let second = client2
            .search_and_fetch_with_status(
                Game::Poe1,
                "ShortWindow",
                &json!({"q": 2}),
                None,
                TradeSearchOptions::new(5),
                |st| {
                    statuses.push(st);
                },
            )
            .await
            .unwrap();
        assert_eq!(second.query_id, "q_win");
        assert_eq!(win_hits.load(Ordering::SeqCst), 2);
        assert!(
            statuses
                .iter()
                .any(|s| matches!(s, TradeRequestStatus::Queued { wait_secs } if *wait_secs >= 1)),
            "expected queued status notification, got {statuses:?}"
        );
        assert_eq!(statuses.last(), Some(&TradeRequestStatus::Running));

        server.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cancelling_queued_search_spends_zero_hits_and_inflight_cancel_observes_headers() {
        let search_hits = Arc::new(AtomicUsize::new(0));
        let search_hits_route = Arc::clone(&search_hits);
        let fetch_hits = Arc::new(AtomicUsize::new(0));
        let fetch_hits_route = Arc::clone(&fetch_hits);
        let req_received = Arc::new(tokio::sync::Notify::new());
        let req_received_route = Arc::clone(&req_received);
        let release_resp = Arc::new(tokio::sync::Notify::new());
        let release_resp_route = Arc::clone(&release_resp);

        let app = Router::new()
            .route(
                "/api/trade/search/SlowFull",
                post(move || {
                    let hits = Arc::clone(&search_hits_route);
                    let req_received = Arc::clone(&req_received_route);
                    let release_resp = Arc::clone(&release_resp_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        req_received.notify_one();
                        release_resp.notified().await;
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "1:5:60"),
                                ("x-rate-limit-ip-state", "1:5:0"),
                            ],
                            Json(json!({ "id": "q_slow", "total": 1, "result": ["id1"] })),
                        )
                    }
                }),
            )
            .route(
                "/api/trade/fetch/{ids}",
                get(move || {
                    let hits = Arc::clone(&fetch_hits_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "result": [] }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();

        // Part 1: Cancel an in-flight `/search` after server receipt, before response release.
        let c1 = client.clone();
        let inflight = tokio::spawn(async move {
            let _ = c1
                .search_and_fetch(Game::Poe1, "SlowFull", &json!({}), None, 5)
                .await;
        });
        req_received.notified().await;
        inflight.abort();
        let _ = inflight.await;
        release_resp.notify_one();

        // Wait deterministically for the detached observer task to record the headers.
        tokio::time::timeout(Duration::from_secs(2), async {
            while client.search_rate_limit().limit != Some(1) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("detached observer should record rate-limit headers");

        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            fetch_hits.load(Ordering::SeqCst),
            0,
            "cancelled outer task must skip follow-up /fetch"
        );
        let snap = client.search_rate_limit();
        assert_eq!(snap.remaining, Some(0));
        assert_eq!(snap.limit, Some(1));

        // Part 2: Queue a second search against the full 5s burst window (7s <= 10s), then cancel once Queued fires.
        let c2 = client.clone();
        let queued_notify = Arc::new(tokio::sync::Notify::new());
        let queued_notify_cb = Arc::clone(&queued_notify);
        let queued_task = tokio::spawn(async move {
            let _ = c2
                .search_and_fetch_with_status(
                    Game::Poe1,
                    "SlowFull",
                    &json!({"q": 2}),
                    None,
                    TradeSearchOptions::new(5),
                    move |st| {
                        if matches!(st, TradeRequestStatus::Queued { .. }) {
                            queued_notify_cb.notify_one();
                        }
                    },
                )
                .await;
        });
        tokio::time::timeout(Duration::from_secs(2), queued_notify.notified())
            .await
            .expect("second search should emit Queued status");
        queued_task.abort();
        let _ = queued_task.await;

        assert_eq!(
            search_hits.load(Ordering::SeqCst),
            1,
            "cancelling while queued must send zero HTTP requests"
        );

        server.abort();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn parses_structured_trade_fields_php_object_maps_and_socket_links() {
        let now = Utc::now();

        // Search response: sparse numeric PHP object map ("0", "2", "10") preserves numeric
        //    order ("2" before "10"), supports `{ "id": ... }` entries, and rejects missing id.
        let search_val = json!({
            "id": "q_sparse",
            "total": 3,
            "result": {
                "10": { "id": "id_ten" },
                "2": "id_two",
                "0": "id_zero"
            }
        });
        let parsed_search = parse_search_response(&search_val).unwrap();
        assert_eq!(parsed_search.id, "q_sparse");
        assert_eq!(parsed_search.total, 3);
        assert_eq!(parsed_search.result, vec!["id_zero", "id_two", "id_ten"]);

        assert!(matches!(
            parse_search_response(&json!({ "id": "", "result": [] })),
            Err(TradeClientError::Decode(_))
        ));

        // Fetch response: numeric-key ordering ("0", "2", "10"), object-typed whisper variants,
        //    PHP object-map sockets/mods, single-socket -> 0 links, and PoE 2 rune sockets -> 0.
        let fetch_val = json!({
            "result": {
                "10": {
                    "id": "listing_10",
                    "listing": {
                        "indexed": now.to_rfc3339(),
                        "whisper": { "whisper": "@ten hi" },
                        "account": { "name": "Ten#0001" },
                        "price": { "amount": 5.0, "currency": "chaos" }
                    },
                    "item": {
                        "ilvl": 80,
                        "sockets": [{ "group": 0, "attr": "S" }]
                    }
                },
                "2": {
                    "id": "listing_2",
                    "listing": {
                        "indexed": now.to_rfc3339(),
                        "whisper": { "text": "@two hi" },
                        "account": { "name": "Two#0002" },
                        "price": { "amount": 3.0, "currency": "chaos" }
                    },
                    "item": { "ilvl": 75 }
                },
                "0": {
                    "id": "listing_0",
                    "listing": {
                        "indexed": now.to_rfc3339(),
                        "whisper": { "template": "@seller hi" },
                        "account": { "name": "Exile#1234" },
                        "price": { "amount": 2.0, "currency": { "id": "divine" } }
                    },
                    "item": {
                        "ilvl": 70,
                        "corrupted": false,
                        "sockets": {
                            "0": { "group": 0, "attr": "S" },
                            "1": { "group": 0, "attr": "I" },
                            "2": { "group": 0, "attr": "S" },
                            "3": { "group": 0, "attr": "I" },
                            "4": { "group": 0, "attr": "S" },
                            "5": { "group": 0, "attr": "I" }
                        },
                        "explicitMods": {
                            "10": "+10% to Fire Resistance",
                            "2": "+20 to all Attributes",
                            "0": "Your Maximum Resistances are 80%"
                        }
                    }
                },
                "1": null
            }
        });

        let idx = sample_index(Game::Poe1);
        let listings =
            parse_fetch_response(&fetch_val, Game::Poe1, Some(&idx), None, now.timestamp());
        assert_eq!(listings.len(), 3);
        assert_eq!(
            listings.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
            vec!["listing_0", "listing_2", "listing_10"]
        );
        let l0 = &listings[0];
        assert_eq!(l0.price_currency, "divine");
        assert_eq!(l0.normalized_base, Some(300.0));
        assert_eq!(l0.links, 6);
        assert_eq!(l0.item_level, Some(70));
        assert!(l0.whisper.is_none());
        assert_eq!(
            l0.key_mods,
            vec![
                "Your Maximum Resistances are 80%",
                "+20 to all Attributes",
                "+10% to Fire Resistance",
            ]
        );
        assert_eq!(listings[1].whisper.as_deref(), Some("@two hi"));
        assert_eq!(listings[2].whisper.as_deref(), Some("@ten hi"));
        assert_eq!(listings[2].links, 0);

        // PoE 2 rune sockets sharing group 0 must still report 0 links.
        let poe2_listings =
            parse_fetch_response(&fetch_val, Game::Poe2, None, None, now.timestamp());
        assert_eq!(poe2_listings[0].links, 0);
    }

    #[test]
    fn extracts_implicit_fractured_explicit_crafted_and_enchant_mods_up_to_eight() {
        let now = Utc::now();
        let rich_mods_fetch = json!({
            "result": [{
                "id": "rich1",
                "listing": {
                    "indexed": now.to_rfc3339(),
                    "account": { "name": "Crafter" },
                    "price": { "amount": 5.0, "currency": "divine" }
                },
                "item": {
                    "ilvl": 86,
                    "implicitMods": ["+20% to Fire Resistance"],
                    "fracturedMods": ["+100 to maximum Life"],
                    "explicitMods": ["Mod 1", "Mod 2", "Mod 3", "Mod 4"],
                    "craftedMods": ["Craft 1"],
                    "enchantMods": ["Enchant 1", "Enchant 2"]
                }
            }]
        });
        let rich_listings =
            parse_fetch_response(&rich_mods_fetch, Game::Poe1, None, None, now.timestamp());
        assert_eq!(rich_listings[0].key_mods.len(), 8);
        assert_eq!(rich_listings[0].key_mods[0], "+20% to Fire Resistance");
        assert_eq!(rich_listings[0].key_mods[1], "+100 to maximum Life");
        assert_eq!(rich_listings[0].key_mods[6], "Craft 1");
        assert_eq!(rich_listings[0].key_mods[7], "Enchant 1");
        assert_eq!(rich_listings[0].mod_details.len(), 9);
        assert_eq!(rich_listings[0].mod_details[0].kind, ModKind::Implicit);
        assert_eq!(rich_listings[0].mod_details[1].kind, ModKind::Enchant);
        assert_eq!(rich_listings[0].mod_details[3].kind, ModKind::Fractured);
        assert_eq!(rich_listings[0].mod_details[8].kind, ModKind::Crafted);
        assert!(rich_listings[0].open_affix_hint.is_none());

        let extended_rare = json!({
            "result": [{
                "id": "ext1",
                "listing": {
                    "indexed": now.to_rfc3339(),
                    "account": { "name": "Crafter" },
                    "price": { "amount": 2.0, "currency": "divine" }
                },
                "item": {
                    "frameType": 2,
                    "baseType": "Amethyst Ring",
                    "ilvl": 85,
                    "explicitMods": ["+90 to maximum Life", "+40% to Fire Resistance", "+35% to Cold Resistance"],
                    "craftedMods": ["+15% to Chaos Resistance"],
                    "extended": {
                        "mods": {
                            "explicit": [
                                { "tier": "P1" },
                                { "tier": "S1" },
                                { "tier": "S2" }
                            ],
                            "crafted": [
                                { "tier": "S0" }
                            ]
                        }
                    }
                }
            }]
        });
        let ext_listings =
            parse_fetch_response(&extended_rare, Game::Poe1, None, None, now.timestamp());
        assert_eq!(
            ext_listings[0].open_affix_hint.as_deref(),
            Some("1P·3S · Open Prefix")
        );
    }

    #[test]
    fn extracts_open_affix_hint_caps_and_fails_closed_on_incomplete_tiers() {
        // "Jewelled Foil" is a 3P/3S weapon, NOT a 2P/2S jewel.
        let jewelled_foil = json!({
            "frameType": 2,
            "baseType": "Jewelled Foil",
            "extended": { "mods": { "explicit": [
                { "tier": "P1" }, { "tier": "P2" }, { "tier": "S1" }, { "tier": "S2" }
            ]}}
        });
        assert_eq!(
            extract_open_affix_hint(&jewelled_foil, Game::Poe1).as_deref(),
            Some("2P·2S · Open P & S")
        );

        // PoE 1 Jewel, PoE 1 Heist Brooch, and PoE 2 Ruby / Time-Lost Diamond use 2P/2S cap.
        let poe1_jewel = json!({
            "frameType": 2,
            "baseType": "Crimson Jewel",
            "extended": { "mods": { "explicit": [
                { "tier": "P1" }, { "tier": "P2" }, { "tier": "S1" }, { "tier": "S2" }
            ]}}
        });
        assert_eq!(
            extract_open_affix_hint(&poe1_jewel, Game::Poe1).as_deref(),
            Some("Full (2P·2S)")
        );
        let heist_brooch = json!({
            "frameType": 2,
            "baseType": "Foliate Brooch",
            "extended": { "mods": { "explicit": [
                { "tier": "P1" }, { "tier": "P2" }, { "tier": "S1" }
            ]}}
        });
        assert_eq!(
            extract_open_affix_hint(&heist_brooch, Game::Poe1).as_deref(),
            Some("2P·1S · Open Suffix")
        );
        let poe2_jewel = json!({
            "frameType": 2,
            "baseType": "Time-Lost Diamond",
            "extended": { "mods": {
                "explicit": [{ "tier": "P1" }, { "tier": "P2" }, { "tier": "S1" }],
                "desecrated": [{ "tier": "S2" }]
            }}
        });
        assert_eq!(
            extract_open_affix_hint(&poe2_jewel, Game::Poe2).as_deref(),
            Some("Full (2P·2S)")
        );

        // Full 3P/3S rare, non-rare frameType, Thief's Trinket, and missing/unknown tiers fail closed.
        let full_rare = json!({
            "frameType": 2,
            "baseType": "Hubris Circlet",
            "extended": { "mods": {
                "fractured": [{ "tier": "P1" }],
                "explicit": [{ "tier": "P2" }, { "tier": "P3" }, { "tier": "S1" }, { "tier": "S2" }],
                "crafted": [{ "tier": "S0" }]
            }}
        });
        assert_eq!(
            extract_open_affix_hint(&full_rare, Game::Poe1).as_deref(),
            Some("Full (3P·3S)")
        );
        let unique_item = json!({
            "frameType": 3,
            "baseType": "Leather Belt",
            "extended": { "mods": { "explicit": [{ "tier": "P1" }] } }
        });
        assert!(extract_open_affix_hint(&unique_item, Game::Poe1).is_none());
        let missing_tier = json!({
            "frameType": 2,
            "baseType": "Amethyst Ring",
            "extended": { "mods": { "explicit": [{ "tier": "P1" }, { "name": "Unknown" }] } }
        });
        assert!(extract_open_affix_hint(&missing_tier, Game::Poe1).is_none());
        let bad_tier = json!({
            "frameType": 2,
            "baseType": "Amethyst Ring",
            "extended": { "mods": { "explicit": [{ "tier": "P1" }, { "tier": "V1" }] } }
        });
        assert!(extract_open_affix_hint(&bad_tier, Game::Poe1).is_none());
        let trinket = json!({
            "frameType": 2,
            "baseType": "Thief's Trinket",
            "extended": { "mods": { "explicit": [{ "tier": "P1" }] } }
        });
        assert!(extract_open_affix_hint(&trinket, Game::Poe1).is_none());
    }

    #[test]
    fn open_affix_hint_excludes_non_gear_bases() {
        for non_gear_base in [
            "Crimson Temple Map",
            "Waystone (Tier 15)",
            "Breach Precursor Tablet",
            "Urn Relic",
            "Quicksilver Flask",
            "Ironbark Tincture",
            "Thawing Charm",
            "Contract: Bunker",
            "Blueprint: Bunker",
            "Expedition Logbook",
        ] {
            let item_json = json!({
                "frameType": 2,
                "baseType": non_gear_base,
                "extended": { "mods": { "explicit": [{ "tier": "P1" }] } }
            });
            assert!(
                extract_open_affix_hint(&item_json, Game::Poe1).is_none(),
                "expected no open-affix hint for non-gear base {non_gear_base}"
            );
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn search_and_fetch_fails_fast_on_long_fetch_penalty_but_queues_normal_fetch_window() {
        let search_hits = Arc::new(AtomicUsize::new(0));
        let search_hits_route = Arc::clone(&search_hits);
        let now_iso = Utc::now().to_rfc3339();
        let now_iso_win = now_iso.clone();

        let app = Router::new()
            .route(
                "/api/trade/search/{league}",
                post(move || {
                    let hits = Arc::clone(&search_hits_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "id": "q1", "total": 1, "result": ["id1"] }))
                    }
                }),
            )
            .route(
                "/api/trade/fetch/{ids}",
                get(move |Path(ids): Path<String>| {
                    let now_iso = now_iso_win.clone();
                    async move {
                        if ids == "pen" {
                            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "30")], "")
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "1:1:60"),
                                ("x-rate-limit-ip-state", "1:1:0"),
                            ],
                            Json(json!({
                                "result": [{
                                    "id": ids,
                                    "listing": {
                                        "indexed": now_iso,
                                        "account": { "name": "Seller" },
                                        "price": { "amount": 5.0, "currency": "chaos" }
                                    },
                                    "item": { "ilvl": 80 }
                                }]
                            })),
                        )
                            .into_response()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Long fetch 429 penalty (> 15s) fails fast BEFORE spending a `/search` hit.
        let pen_client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        let fetch_err = pen_client
            .fetch_more(Game::Poe1, "q0", &["pen".to_owned()], None)
            .await
            .unwrap_err();
        assert!(matches!(
            fetch_err,
            TradeClientError::RateLimited { wait_secs } if wait_secs >= 29
        ));
        for lim in [0, 5] {
            let err = pen_client
                .search_and_fetch(Game::Poe1, "Settlers", &json!({}), None, lim)
                .await
                .unwrap_err();
            assert!(matches!(err, TradeClientError::RateLimited { .. }));
        }
        assert_eq!(search_hits.load(Ordering::SeqCst), 0);

        // Normal saturated fetch window (1:1:0) does NOT fail `/search`; it queues `/fetch` and succeeds.
        let win_client = TradeClient::with_origin_and_limits(
            &format!("http://{addr}"),
            "",
            Duration::from_millis(50),
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
        )
        .unwrap();
        let (more, fetch_rl) = win_client
            .fetch_more(Game::Poe1, "q0", &["id0".to_owned()], None)
            .await
            .unwrap();
        assert_eq!(more.len(), 1);
        assert_eq!(fetch_rl.remaining, Some(0));
        assert_eq!(fetch_rl.limit, Some(1));
        assert_eq!(fetch_rl.penalty_secs, 0);

        let mut statuses = Vec::new();
        let res = win_client
            .search_and_fetch_with_status(
                Game::Poe1,
                "Settlers",
                &json!({}),
                None,
                TradeSearchOptions::new(5),
                |st| {
                    statuses.push(st);
                },
            )
            .await
            .unwrap();
        assert_eq!(res.listings.len(), 1);
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert!(
            statuses
                .iter()
                .any(|s| matches!(s, TradeRequestStatus::Queued { .. }))
        );

        server.abort();
    }

    #[tokio::test]
    async fn fetch_trade_catalog_parses_poe2_and_tolerates_secondary_endpoint_failures() {
        let app = Router::new()
            .route(
                "/api/trade2/data/stats",
                get(|| async {
                    (
                        StatusCode::OK,
                        [
                            ("x-rate-limit-rules", "Ip"),
                            ("x-rate-limit-ip", "30:10:60"),
                            ("x-rate-limit-ip-state", "1:10:0"),
                        ],
                        Json(json!({
                            "result": [{
                                "id": "explicit",
                                "label": "Explicit",
                                "entries": [{
                                    "id": "explicit.stat_3299347043",
                                    "text": "+# to maximum Life",
                                    "type": "explicit"
                                }]
                            }]
                        })),
                    )
                }),
            )
            .route(
                "/api/trade2/data/items",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/api/trade2/data/static",
                get(|| async {
                    Json(json!({
                        "result": [{
                            "entries": [{ "id": "exalted", "text": "Exalted Orb" }]
                        }]
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        let fetched = client
            .fetch_trade_catalog(Game::Poe2, None, &BTreeMap::new())
            .await
            .unwrap();
        assert!(!fetched.complete);
        assert!(!fetched.all_not_modified);
        assert_eq!(fetched.catalog.game, Game::Poe2);
        assert!(fetched.catalog.updated_at.is_none());
        assert_eq!(fetched.catalog.stats.len(), 1);
        assert_eq!(
            fetched.catalog.stats[0].entries[0].id,
            "explicit.stat_3299347043"
        );
        assert_eq!(fetched.catalog.items.len(), 0);
        assert_eq!(fetched.catalog.currencies.len(), 1);
        assert_eq!(fetched.catalog.currencies[0].id, "exalted");

        server.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn fetch_trade_catalog_sends_if_none_match_and_handles_304_and_partial_updates() {
        let stats_version = Arc::new(AtomicUsize::new(1));
        let stats_version_route = Arc::clone(&stats_version);

        let app = Router::new()
            .route(
                "/api/trade/data/stats",
                get(move |headers: HeaderMap| {
                    let ver = Arc::clone(&stats_version_route);
                    async move {
                        let v = ver.load(Ordering::SeqCst);
                        let expected = format!("\"stats-v{v}\"");
                        if headers
                            .get(IF_NONE_MATCH)
                            .and_then(|h| h.to_str().ok())
                            .is_some_and(|h| h == expected)
                        {
                            return (StatusCode::NOT_MODIFIED, [(ETAG, expected)], "")
                                .into_response();
                        }
                        let stat_id = format!("explicit.stat_v{v}");
                        (
                            StatusCode::OK,
                            [
                                (ETAG.as_str(), expected.as_str()),
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "30:10:60"),
                                ("x-rate-limit-ip-state", "1:10:0"),
                            ],
                            Json(json!({
                                "result": [{
                                    "id": "explicit",
                                    "label": "Explicit",
                                    "entries": [{
                                        "id": stat_id,
                                        "text": "+# to maximum Life",
                                        "type": "explicit"
                                    }]
                                }]
                            })),
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                "/api/trade/data/items",
                get(|headers: HeaderMap| async move {
                    if headers
                        .get(IF_NONE_MATCH)
                        .and_then(|h| h.to_str().ok())
                        .is_some_and(|h| h == "\"items-v1\"")
                    {
                        return (StatusCode::NOT_MODIFIED, [(ETAG, "\"items-v1\"")], "")
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        [(ETAG, "\"items-v1\"")],
                        Json(json!({
                            "result": [{
                                "label": "Accessories",
                                "entries": [{ "type": "Heavy Belt" }]
                            }]
                        })),
                    )
                        .into_response()
                }),
            )
            .route(
                "/api/trade/data/static",
                get(|headers: HeaderMap| async move {
                    if headers
                        .get(IF_NONE_MATCH)
                        .and_then(|h| h.to_str().ok())
                        .is_some_and(|h| h == "\"static-v1\"")
                    {
                        return (StatusCode::NOT_MODIFIED, [(ETAG, "\"static-v1\"")], "")
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        [(ETAG, "\"static-v1\"")],
                        Json(json!({
                            "result": [{
                                "entries": [{ "id": "divine", "text": "Divine Orb" }]
                            }]
                        })),
                    )
                        .into_response()
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();

        // Cold fetch downloads all three and captures ETags.
        let first = client
            .fetch_trade_catalog(Game::Poe1, None, &BTreeMap::new())
            .await
            .unwrap();
        assert!(first.complete);
        assert!(!first.all_not_modified);
        assert_eq!(first.catalog.stats[0].entries[0].id, "explicit.stat_v1");
        assert_eq!(first.etags.len(), 3);

        // Conditional refresh with unchanged ETags gets 304 for all three and reuses payload.
        let second = client
            .fetch_trade_catalog(Game::Poe1, Some(&first.catalog), &first.etags)
            .await
            .unwrap();
        assert!(second.complete);
        assert!(second.all_not_modified);
        assert_eq!(second.catalog.stats, first.catalog.stats);
        assert_eq!(second.catalog.items, first.catalog.items);
        assert_eq!(second.catalog.currencies, first.catalog.currencies);
        assert_eq!(second.etags, first.etags);

        // When only `stats` rotates ETag, stats updates while items/static stay 304.
        stats_version.store(2, Ordering::SeqCst);
        let third = client
            .fetch_trade_catalog(Game::Poe1, Some(&second.catalog), &second.etags)
            .await
            .unwrap();
        assert!(third.complete);
        assert!(!third.all_not_modified);
        assert_eq!(third.catalog.stats[0].entries[0].id, "explicit.stat_v2");
        assert_eq!(third.catalog.items, first.catalog.items);
        assert_eq!(third.catalog.currencies, first.catalog.currencies);
        assert_eq!(
            third
                .etags
                .get(&TradeCatalogKind::Stats)
                .map(String::as_str),
            Some("\"stats-v2\"")
        );

        server.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn fetch_trade_catalog_handles_etag_edge_cases_and_cross_game_filtering() {
        let mode = Arc::new(AtomicUsize::new(0));
        let mode_stats = Arc::clone(&mode);
        let mode_items = Arc::clone(&mode);

        let app = Router::new()
            .route(
                "/api/trade/data/stats",
                get(move |headers: HeaderMap| {
                    let m = Arc::clone(&mode_stats);
                    async move {
                        match m.load(Ordering::SeqCst) {
                            // Mode 0: 304 without ETag header -> must retain sent ETag.
                            0 => {
                                assert_eq!(
                                    headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()),
                                    Some("\"stats-v1\"")
                                );
                                (
                                    StatusCode::NOT_MODIFIED,
                                    [
                                        ("x-rate-limit-rules", "Ip"),
                                        ("x-rate-limit-ip", "30:10:60"),
                                        ("x-rate-limit-ip-state", "1:10:0"),
                                    ],
                                )
                                    .into_response()
                            }
                            // Mode 1: unexpected 304 when no If-None-Match was sent -> error.
                            1 => {
                                assert!(headers.get(IF_NONE_MATCH).is_none());
                                StatusCode::NOT_MODIFIED.into_response()
                            }
                            // Mode 2: 200 without ETag header -> must clear old ETag.
                            // Mode 3: cross-game previous must NOT send If-None-Match.
                            _ => {
                                if m.load(Ordering::SeqCst) == 3 {
                                    assert!(headers.get(IF_NONE_MATCH).is_none());
                                }
                                (
                                    StatusCode::OK,
                                    Json(json!({
                                        "result": [{
                                            "id": "explicit",
                                            "label": "Explicit",
                                            "entries": [{
                                                "id": "explicit.stat_fresh",
                                                "text": "+# to maximum Life",
                                                "type": "explicit"
                                            }]
                                        }]
                                    })),
                                )
                                    .into_response()
                            }
                        }
                    }
                }),
            )
            .route(
                "/api/trade/data/items",
                get(move || {
                    let m = Arc::clone(&mode_items);
                    async move {
                        if m.load(Ordering::SeqCst) == 0 {
                            // Unparseable JSON body -> must preserve previous items and items ETag.
                            return (StatusCode::OK, "not-valid-json").into_response();
                        }
                        (
                            StatusCode::OK,
                            Json(json!({
                                "result": [{
                                    "label": "Accessories",
                                    "entries": [{ "type": "Heavy Belt" }]
                                }]
                            })),
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                "/api/trade/data/static",
                get(|| async { StatusCode::NOT_MODIFIED.into_response() }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();

        let prev_poe1 = TradeCatalogResponse {
            game: Game::Poe1,
            updated_at: Some(1_700_000_000),
            stats: vec![avarum_core::price_check::TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![avarum_core::price_check::TradeStatEntry {
                    id: "explicit.stat_cached".to_owned(),
                    text: "+# to maximum Life".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                }],
            }],
            items: vec![avarum_core::price_check::TradeItemEntry {
                base_type: "Leather Belt".to_owned(),
                name: None,
                category: "Accessories".to_owned(),
                unique: false,
                disc: None,
            }],
            currencies: vec![avarum_core::price_check::TradeCurrencyEntry {
                id: "chaos".to_owned(),
                text: "Chaos Orb".to_owned(),
            }],
        };
        let mut prev_etags = BTreeMap::new();
        prev_etags.insert(TradeCatalogKind::Stats, "\"stats-v1\"".to_owned());
        prev_etags.insert(TradeCatalogKind::Items, "\"items-v1\"".to_owned());
        prev_etags.insert(TradeCatalogKind::Static, "\"static-v1\"".to_owned());

        // Mode 0: headerless 304 retains sent ETag; secondary parse failure retains prior items + ETag.
        let r0 = client
            .fetch_trade_catalog(Game::Poe1, Some(&prev_poe1), &prev_etags)
            .await
            .unwrap();
        assert!(!r0.complete);
        assert_eq!(r0.catalog.stats[0].entries[0].id, "explicit.stat_cached");
        assert_eq!(r0.catalog.items[0].base_type, "Leather Belt");
        assert_eq!(r0.catalog.currencies[0].id, "chaos");
        assert_eq!(
            r0.etags.get(&TradeCatalogKind::Stats).map(String::as_str),
            Some("\"stats-v1\"")
        );
        assert_eq!(
            r0.etags.get(&TradeCatalogKind::Items).map(String::as_str),
            Some("\"items-v1\"")
        );
        assert_eq!(
            r0.etags.get(&TradeCatalogKind::Static).map(String::as_str),
            Some("\"static-v1\"")
        );

        // Mode 1: unexpected 304 without If-None-Match surfaces HttpStatus { status: 304 }.
        mode.store(1, Ordering::SeqCst);
        let err_304 = client
            .fetch_trade_catalog(Game::Poe1, None, &BTreeMap::new())
            .await
            .unwrap_err();
        assert!(matches!(
            err_304,
            TradeClientError::HttpStatus { status: 304, .. }
        ));

        // Mode 2: 200 without ETag header clears the stale cached ETag for stats.
        mode.store(2, Ordering::SeqCst);
        let r2 = client
            .fetch_trade_catalog(Game::Poe1, Some(&prev_poe1), &prev_etags)
            .await
            .unwrap();
        assert!(r2.complete);
        assert_eq!(r2.catalog.stats[0].entries[0].id, "explicit.stat_fresh");
        assert!(!r2.etags.contains_key(&TradeCatalogKind::Stats));
        assert_eq!(
            r2.etags.get(&TradeCatalogKind::Static).map(String::as_str),
            Some("\"static-v1\"")
        );

        // Mode 3: cross-game previous catalog (`Poe2` passed for `Poe1` fetch) is ignored.
        mode.store(3, Ordering::SeqCst);
        let mut prev_poe2 = prev_poe1;
        prev_poe2.game = Game::Poe2;
        let r3 = client
            .fetch_trade_catalog(Game::Poe1, Some(&prev_poe2), &prev_etags)
            .await
            .unwrap();
        assert_eq!(r3.catalog.stats[0].entries[0].id, "explicit.stat_fresh");
        // Static returned unexpected 304 since cross-game previous was ignored -> partial, no leaked currencies.
        assert!(!r3.complete);
        assert_eq!(r3.catalog.currencies.len(), 0);

        server.abort();
    }

    #[tokio::test]
    async fn fetch_trade_catalog_omits_cookie_maps_403_to_http_status_and_honors_data_bucket_429() {
        let stats_hits = Arc::new(AtomicUsize::new(0));
        let stats_hits_429 = Arc::clone(&stats_hits);

        let app_403 = Router::new().route(
            "/api/trade2/data/stats",
            get(|headers: HeaderMap| async move {
                assert!(
                    headers.get(COOKIE).is_none(),
                    "public trade data requests must not send POESESSID cookie"
                );
                StatusCode::FORBIDDEN
            }),
        );
        let l403 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_403 = l403.local_addr().unwrap();
        let s403 = tokio::spawn(async move {
            let _ = axum::serve(l403, app_403).await;
        });

        let client_403 =
            TradeClient::with_origin(&format!("http://{addr_403}"), "sess123").unwrap();
        let err = client_403
            .fetch_trade_catalog(Game::Poe2, None, &BTreeMap::new())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            TradeClientError::HttpStatus { status: 403, .. }
        ));
        s403.abort();

        let app_429 = Router::new().route(
            "/api/trade/data/stats",
            get(move || {
                let hits = Arc::clone(&stats_hits_429);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "30")], "")
                }
            }),
        );
        let l429 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_429 = l429.local_addr().unwrap();
        let s429 = tokio::spawn(async move {
            let _ = axum::serve(l429, app_429).await;
        });

        let client_429 = TradeClient::with_origin(&format!("http://{addr_429}"), "").unwrap();
        let err1 = client_429
            .fetch_trade_catalog(Game::Poe1, None, &BTreeMap::new())
            .await
            .unwrap_err();
        assert!(matches!(
            err1,
            TradeClientError::RateLimited { wait_secs: 30 }
        ));
        let err2 = client_429
            .fetch_trade_catalog(Game::Poe1, None, &BTreeMap::new())
            .await
            .unwrap_err();
        assert!(matches!(err2, TradeClientError::RateLimited { .. }));
        assert_eq!(stats_hits.load(Ordering::SeqCst), 1);

        s429.abort();
    }

    #[test]
    fn auto_relax_headroom_requires_known_unblocked_quota_with_at_least_four_remaining() {
        let plenty = RateLimitSnapshot {
            remaining: Some(4),
            limit: Some(8),
            penalty_secs: 0,
            cooldown_secs: 0,
        };
        assert!(plenty.has_auto_relax_headroom(0));
        assert!(!plenty.has_auto_relax_headroom(5));

        // Unknown / cold-start quota must never allow automatic 0-result retries.
        let unknown = RateLimitSnapshot::default();
        assert!(!unknown.has_auto_relax_headroom(0));

        let tight = RateLimitSnapshot {
            remaining: Some(3),
            limit: Some(8),
            penalty_secs: 0,
            cooldown_secs: 0,
        };
        assert!(!tight.has_auto_relax_headroom(0));

        let cooling = RateLimitSnapshot {
            remaining: Some(4),
            limit: Some(8),
            penalty_secs: 0,
            cooldown_secs: 2,
        };
        assert!(!cooling.has_auto_relax_headroom(0));

        let penalized = RateLimitSnapshot {
            remaining: Some(4),
            limit: Some(8),
            penalty_secs: 10,
            cooldown_secs: 10,
        };
        assert!(!penalized.has_auto_relax_headroom(0));

        // Cold-start `TradeClient` has unknown search quota and must not auto-relax.
        let tc = TradeClient::with_origin("http://127.0.0.1:1", "").unwrap();
        assert!(!tc.can_auto_relax());

        // Once search_bucket observes healthy headers (>= 4 remaining), `can_auto_relax`
        // succeeds even if `fetch_bucket` has not been called yet (0-result search).
        let now = Instant::now();
        let mut healthy_search_headers = HeaderMap::new();
        healthy_search_headers.insert("x-rate-limit-rules", HeaderValue::from_static("Account"));
        healthy_search_headers.insert("x-rate-limit-account", HeaderValue::from_static("8:10:60"));
        healthy_search_headers.insert(
            "x-rate-limit-account-state",
            HeaderValue::from_static("1:10:0"),
        );
        tc.search_bucket.state.lock().unwrap().observe_headers(
            &healthy_search_headers,
            StatusCode::OK,
            now,
        );
        assert!(tc.can_auto_relax());

        // Verify `TradeClient::can_auto_relax` also checks `fetch_bucket` cooldowns & short penalties.
        let mut fetch_headers = HeaderMap::new();
        fetch_headers.insert("x-rate-limit-rules", HeaderValue::from_static("Account"));
        fetch_headers.insert("x-rate-limit-account", HeaderValue::from_static("2:5:60"));
        fetch_headers.insert(
            "x-rate-limit-account-state",
            HeaderValue::from_static("2:5:0"),
        );
        tc.fetch_bucket
            .state
            .lock()
            .unwrap()
            .observe_headers(&fetch_headers, StatusCode::OK, now);
        assert_eq!(tc.fetch_blocking_secs(), 0);
        assert!(!tc.can_auto_relax());

        // Long saturated fetch window (> 10s) blocks BOTH fetch and search upfront.
        let tc_long_fetch = TradeClient::with_origin("http://127.0.0.1:1", "").unwrap();
        tc_long_fetch
            .search_bucket
            .state
            .lock()
            .unwrap()
            .observe_headers(&healthy_search_headers, StatusCode::OK, now);
        let mut long_fetch_headers = HeaderMap::new();
        long_fetch_headers.insert("x-rate-limit-rules", HeaderValue::from_static("Account"));
        long_fetch_headers.insert("x-rate-limit-account", HeaderValue::from_static("2:30:60"));
        long_fetch_headers.insert(
            "x-rate-limit-account-state",
            HeaderValue::from_static("2:30:0"),
        );
        tc_long_fetch
            .fetch_bucket
            .state
            .lock()
            .unwrap()
            .observe_headers(&long_fetch_headers, StatusCode::OK, now);
        assert!(tc_long_fetch.fetch_blocking_secs() >= 30);
        assert!(tc_long_fetch.search_blocking_secs() >= 30);
        assert!(!tc_long_fetch.can_auto_relax());

        let tc_pen = TradeClient::with_origin("http://127.0.0.1:1", "").unwrap();
        tc_pen.search_bucket.state.lock().unwrap().observe_headers(
            &healthy_search_headers,
            StatusCode::OK,
            now,
        );
        let mut pen_headers = HeaderMap::new();
        pen_headers.insert("retry-after", HeaderValue::from_static("5"));
        tc_pen.fetch_bucket.state.lock().unwrap().observe_headers(
            &pen_headers,
            StatusCode::TOO_MANY_REQUESTS,
            now,
        );
        assert_eq!(tc_pen.fetch_blocking_secs(), 0);
        assert!(!tc_pen.can_auto_relax());
    }

    #[test]
    fn extracts_listing_equipment_stats_from_extended_and_properties_fallback() {
        let now = Utc::now();
        let indexed = now.to_rfc3339();
        let mk_entry = |id: &str, item: Value| {
            json!({
                "id": id,
                "listing": {
                    "indexed": indexed,
                    "account": { "name": id },
                    "price": { "amount": 1.0, "currency": "divine" }
                },
                "item": item
            })
        };
        let payload = json!({
            "result": [
                mk_entry("es_helm", json!({
                    "ilvl": 86,
                    "extended": { "es": 342, "ar": 120, "ev": 0 }
                })),
                mk_entry("q0_prop_helm", json!({
                    "ilvl": 84,
                    "properties": [
                        { "name": "Energy Shield", "values": [["250", 1]] },
                        { "name": "Spirit", "values": [["60", 1]] }
                    ]
                })),
                mk_entry("corr_prop_helm", json!({
                    "ilvl": 84,
                    "corrupted": true,
                    "properties": [{ "name": "Energy Shield", "values": [["250", 1]] }]
                })),
                mk_entry("weapon", json!({
                    "ilvl": 83,
                    "extended": { "dps": 742.5, "pdps": 510.2, "edps": 232.3 }
                })),
                mk_entry("mirrored_prop_helm", json!({
                    "ilvl": 86,
                    "mirrored": true,
                    "properties": [{ "name": "Energy Shield", "values": [["250", 1]] }]
                })),
                mk_entry("unid_prop_helm", json!({
                    "ilvl": 86,
                    "identified": false,
                    "properties": [{ "name": "Energy Shield", "values": [["250", 1]] }]
                })),
                mk_entry("q10_prop_helm", json!({
                    "ilvl": 86,
                    "properties": [
                        { "name": "Quality", "values": [["+10%", 1]] },
                        { "name": "Energy Shield", "values": [["275", 1]] }
                    ]
                })),
                mk_entry("q25_prop_helm", json!({
                    "ilvl": 86,
                    "properties": [
                        { "name": "Quality", "values": [["+25%", 1]] },
                        { "name": "Energy Shield", "values": [["340", 1]] }
                    ]
                })),
                mk_entry("partial_ext_and_sparse_props", json!({
                    "ilvl": 85,
                    "extended": { "ar": 500 },
                    "properties": {
                        "0": { "name": "Evasion Rating", "values": [["400", 1]] },
                        "1": { "name": "Ward", "values": [["150", 1]] },
                        "2": { "name": "Chance to Block", "values": [["32%", 1]] }
                    }
                }))
            ]
        });

        let listings = parse_fetch_response(&payload, Game::Poe1, None, None, now.timestamp());
        assert_eq!(listings.len(), 9);
        assert_eq!(listings[0].equipment.energy_shield, Some(342));
        assert_eq!(listings[0].equipment.armour, Some(120));
        assert_eq!(listings[0].equipment.evasion, None);

        // Uncorrupted Q0 property fallback normalizes 250 -> 300 ES at Q20, while Spirit stays 60.
        assert_eq!(listings[1].equipment.energy_shield, Some(300));
        assert_eq!(listings[1].equipment.spirit, Some(60));

        // Corrupted, mirrored, and unidentified property fallbacks keep raw 250 ES.
        assert_eq!(listings[2].equipment.energy_shield, Some(250));
        assert_eq!(listings[4].equipment.energy_shield, Some(250));
        assert_eq!(listings[5].equipment.energy_shield, Some(250));

        assert_eq!(listings[3].equipment.dps, Some(742.5));
        assert_eq!(listings[3].equipment.pdps, Some(510.2));
        assert_eq!(listings[3].equipment.edps, Some(232.3));

        // Partial quality (+10%) scales cleanly (275 * 1.20 / 1.10 = 300); over-quality (+25%) stays raw.
        assert_eq!(listings[6].equipment.energy_shield, Some(300));
        assert_eq!(listings[7].equipment.energy_shield, Some(340));

        // Partial `extended` + sparse PHP object `properties`: keeps extended AR (500),
        // normalizes Q0 EV (400 -> 480) and Ward (150 -> 180), keeps Block unscaled (32%).
        assert_eq!(listings[8].equipment.armour, Some(500));
        assert_eq!(listings[8].equipment.evasion, Some(480));
        assert_eq!(listings[8].equipment.ward, Some(180));
        assert_eq!(listings[8].equipment.block_chance, Some(32));
    }

    #[test]
    fn parse_fetch_response_extracts_hideout_token_and_trims_blank() {
        let now = Utc::now();
        let indexed = now.to_rfc3339();
        let payload = json!({
            "result": [
                {
                    "id": "instant-1",
                    "listing": {
                        "indexed": indexed,
                        "account": { "name": "MerchantA" },
                        "price": { "amount": 5.0, "currency": "divine" },
                        "hideout_token": "  eyJ.signed.jwt  "
                    },
                    "item": { "ilvl": 86 }
                },
                {
                    "id": "legacy-1",
                    "listing": {
                        "indexed": indexed,
                        "account": { "name": "ManualB" },
                        "price": { "amount": 20.0, "currency": "chaos" },
                        "whisper": "@ManualB Hi, I would like to buy...",
                        "hideout_token": "   "
                    },
                    "item": { "ilvl": 84 }
                }
            ]
        });

        let listings = parse_fetch_response(&payload, Game::Poe2, None, None, now.timestamp());
        assert_eq!(listings.len(), 2);
        assert_eq!(listings[0].hideout_token.as_deref(), Some("eyJ.signed.jwt"));
        assert!(listings[0].whisper.is_none());
        assert!(listings[1].hideout_token.is_none());
        assert_eq!(
            listings[1].whisper.as_deref(),
            Some("@ManualB Hi, I would like to buy...")
        );
    }

    async fn spawn_mock_whisper_server(
        hits: Arc<AtomicUsize>,
        seen_tokens: Arc<Mutex<Vec<(String, String)>>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let mk_handler = |game_tag: &'static str,
                          hits: Arc<AtomicUsize>,
                          seen: Arc<Mutex<Vec<(String, String)>>>| {
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let hits = Arc::clone(&hits);
                let seen = Arc::clone(&seen);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(
                        headers.get(COOKIE).and_then(|v| v.to_str().ok()),
                        Some("POESESSID=session-abc")
                    );
                    assert_eq!(
                        headers
                            .get("x-requested-with")
                            .and_then(|v| v.to_str().ok()),
                        Some("XMLHttpRequest")
                    );
                    let tok = body["token"].as_str().unwrap_or_default().to_owned();
                    seen.lock()
                        .unwrap()
                        .push((game_tag.to_owned(), tok.clone()));
                    match tok.as_str() {
                        "tok-sold" => (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "error": {
                                    "code": 6,
                                    "message": "Resource not found; Item no longer available"
                                }
                            })),
                        )
                            .into_response(),
                        "tok-unauth" => StatusCode::FORBIDDEN.into_response(),
                        "tok-401" => StatusCode::UNAUTHORIZED.into_response(),
                        "tok-redirect" => {
                            let mut h = HeaderMap::new();
                            h.insert("location", HeaderValue::from_static("/login"));
                            (StatusCode::FOUND, h).into_response()
                        }
                        "tok-html" => (
                            StatusCode::OK,
                            "<html><body>Cloudflare challenge</body></html>",
                        )
                            .into_response(),
                        "tok-err-no-msg" => {
                            (StatusCode::OK, Json(json!({ "error": { "code": 6 } })))
                                .into_response()
                        }
                        "tok-rate" => {
                            let mut h = HeaderMap::new();
                            h.insert(RETRY_AFTER, HeaderValue::from_static("12"));
                            (StatusCode::TOO_MANY_REQUESTS, h).into_response()
                        }
                        "tok-window-full" => {
                            let mut h = HeaderMap::new();
                            h.insert("x-rate-limit-rules", HeaderValue::from_static("Account"));
                            h.insert("x-rate-limit-account", HeaderValue::from_static("1:10:60"));
                            h.insert(
                                "x-rate-limit-account-state",
                                HeaderValue::from_static("1:10:0"),
                            );
                            (StatusCode::OK, h, Json(json!({ "success": true }))).into_response()
                        }
                        "tok-204" => StatusCode::NO_CONTENT.into_response(),
                        "tok-false" => {
                            (StatusCode::OK, Json(json!({ "success": false }))).into_response()
                        }
                        _ => (StatusCode::OK, Json(json!({ "success": true }))).into_response(),
                    }
                }
            })
        };

        let app = Router::new()
            .route(
                "/api/trade/whisper",
                mk_handler("poe1", Arc::clone(&hits), Arc::clone(&seen_tokens)),
            )
            .route("/api/trade2/whisper", mk_handler("poe2", hits, seen_tokens))
            .route(
                "/login",
                get(|| async { (StatusCode::OK, "<html>login</html>") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), server)
    }

    #[tokio::test]
    async fn travel_to_hideout_requires_session_and_posts_token_to_game_endpoint() {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen_tokens = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let (origin, server) =
            spawn_mock_whisper_server(Arc::clone(&hits), Arc::clone(&seen_tokens)).await;

        // Without POESESSID, travel_to_hideout fails fast with MissingSession without hitting the server.
        let unauth = TradeClient::with_origin(&origin, "").unwrap();
        assert!(!unauth.has_session());
        assert_eq!(
            unauth.travel_to_hideout(Game::Poe1, "tok-1").await,
            Err(TradeClientError::MissingSession)
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let client = TradeClient::with_origin(&origin, "session-abc").unwrap();
        assert!(client.has_session());
        assert!(
            client
                .travel_to_hideout(Game::Poe1, "  tok-1  ")
                .await
                .is_ok()
        );
        assert!(client.travel_to_hideout(Game::Poe2, "tok-2").await.is_ok());
        assert!(
            client
                .travel_to_hideout(Game::Poe1, "tok-204")
                .await
                .is_ok()
        );
        assert_eq!(
            client.travel_to_hideout(Game::Poe1, "tok-sold").await,
            Err(TradeClientError::HttpStatus {
                status: 400,
                message: "Resource not found; Item no longer available".to_owned(),
            })
        );
        assert_eq!(
            client.travel_to_hideout(Game::Poe1, "tok-unauth").await,
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            client.travel_to_hideout(Game::Poe1, "tok-401").await,
            Err(TradeClientError::SessionRequired)
        );
        // 302 redirect to /login must not be followed into a false-positive 200.
        assert_eq!(
            client.travel_to_hideout(Game::Poe1, "tok-redirect").await,
            Err(TradeClientError::SessionRequired)
        );
        assert!(matches!(
            client.travel_to_hideout(Game::Poe1, "tok-html").await,
            Err(TradeClientError::Decode(_))
        ));
        assert_eq!(
            client.travel_to_hideout(Game::Poe1, "tok-err-no-msg").await,
            Err(TradeClientError::Rejected(
                "Trade site rejected the hideout travel request (code 6).".to_owned(),
            ))
        );
        assert_eq!(
            client.travel_to_hideout(Game::Poe1, "tok-false").await,
            Err(TradeClientError::Rejected(
                "Trade site rejected the hideout travel request.".to_owned(),
            ))
        );
        assert_eq!(
            client.travel_to_hideout(Game::Poe1, "tok-rate").await,
            Err(TradeClientError::RateLimited { wait_secs: 12 })
        );
        // Follow-up click during active 429 penalty fails fast with zero extra server hits.
        let hits_after_429 = hits.load(Ordering::SeqCst);
        assert!(matches!(
            client.travel_to_hideout(Game::Poe1, "tok-1").await,
            Err(TradeClientError::RateLimited { wait_secs }) if wait_secs >= 1
        ));
        assert_eq!(hits.load(Ordering::SeqCst), hits_after_429);
        // Blank token guard must never contact the server.
        assert!(matches!(
            client.travel_to_hideout(Game::Poe1, "   ").await,
            Err(TradeClientError::Decode(_))
        ));
        assert_eq!(hits.load(Ordering::SeqCst), hits_after_429);

        // Saturated whisper_bucket fails fast immediately without queueing.
        let throttled = TradeClient::with_origin(&origin, "session-abc").unwrap();
        assert!(
            throttled
                .travel_to_hideout(Game::Poe1, "tok-window-full")
                .await
                .is_ok()
        );
        let hits_before_throttle = hits.load(Ordering::SeqCst);
        assert!(matches!(
            throttled.travel_to_hideout(Game::Poe1, "tok-1").await,
            Err(TradeClientError::RateLimited { wait_secs }) if wait_secs >= 1
        ));
        assert_eq!(hits.load(Ordering::SeqCst), hits_before_throttle);

        let recorded = seen_tokens.lock().unwrap().clone();
        assert_eq!(recorded[0], ("poe1".to_owned(), "tok-1".to_owned()));
        assert_eq!(recorded[1], ("poe2".to_owned(), "tok-2".to_owned()));
        assert_eq!(recorded.len(), 12);

        server.abort();
    }

    #[test]
    fn response_anchored_hits_and_out_of_order_completion() {
        let t0 = Instant::now();
        let make_headers = |max_hits: u32, cur_hits: u32| {
            let mut h = HeaderMap::new();
            h.insert("x-rate-limit-rules", HeaderValue::from_static("Ip"));
            h.insert(
                "x-rate-limit-ip",
                HeaderValue::from_str(&format!("{max_hits}:10:60")).unwrap(),
            );
            h.insert(
                "x-rate-limit-ip-state",
                HeaderValue::from_str(&format!("{cur_hits}:10:0")).unwrap(),
            );
            h
        };

        // Cold-start seed -> first server response re-anchors hit to response receipt time
        //    and applies the default 2,000ms safety buffer.
        let mut seeded = BucketState::new_seeded(WINDOW_SAFETY_BUFFER);
        assert_eq!(WINDOW_SAFETY_BUFFER, Duration::from_millis(2_000));
        let d1 = seeded.record_dispatch(t0);
        let h_full = make_headers(1, 1);
        seeded.finish_dispatch(
            d1,
            Some((&h_full, StatusCode::OK)),
            t0 + Duration::from_millis(800),
        );
        assert!(!seeded.seeded);
        // Deadline is 0.8s (response) + 10.0s (period) + 2.0s (safety) = 12.8s.
        assert_eq!(
            seeded.next_wait(t0 + Duration::from_millis(12_500)),
            BucketWait {
                penalty: None,
                window: Some(Duration::from_millis(300)),
            }
        );
        assert_eq!(
            seeded.next_wait(t0 + Duration::from_millis(12_800)),
            BucketWait::default()
        );

        // Out-of-order concurrent responses re-anchor each dispatch ID independently
        //    and keep `hits` ordered by response completion time.
        let mut bucket = BucketState::with_safety_buffer(WINDOW_SAFETY_BUFFER);
        let h_init = make_headers(2, 0);
        bucket.observe_headers(&h_init, StatusCode::OK, t0);

        let req_a = bucket.record_dispatch(t0);
        let req_b = bucket.record_dispatch(t0 + Duration::from_millis(100));
        let h_two = make_headers(2, 2);
        // Request B completes first at 300ms; Request A completes second at 900ms.
        bucket.finish_dispatch(
            req_b,
            Some((&h_two, StatusCode::OK)),
            t0 + Duration::from_millis(300),
        );
        bucket.finish_dispatch(
            req_a,
            Some((&h_two, StatusCode::OK)),
            t0 + Duration::from_millis(900),
        );
        let stamps: Vec<Instant> = bucket.windows[0].hits.iter().map(|h| h.at).collect();
        assert_eq!(
            stamps,
            vec![
                t0 + Duration::from_millis(300),
                t0 + Duration::from_millis(900),
            ]
        );
        // Oldest completed hit (300ms) opens at 12.3s; 2nd hit (900ms) still active.
        assert_eq!(
            bucket.next_wait(t0 + Duration::from_secs(12)),
            BucketWait {
                penalty: None,
                window: Some(Duration::from_millis(300)),
            }
        );
        assert_eq!(
            bucket.next_wait(t0 + Duration::from_millis(12_300)),
            BucketWait::default()
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn safety_buffer_defaults_to_2s_and_self_tunes_on_fresh_slot_429_capped_at_3s() {
        let t0 = Instant::now();
        let make_headers = |max_hits: u32, cur_hits: u32, pen: u32| {
            let mut h = HeaderMap::new();
            h.insert("x-rate-limit-rules", HeaderValue::from_static("Ip"));
            h.insert(
                "x-rate-limit-ip",
                HeaderValue::from_str(&format!("{max_hits}:10:60")).unwrap(),
            );
            h.insert(
                "x-rate-limit-ip-state",
                HeaderValue::from_str(&format!("{cur_hits}:10:{pen}")).unwrap(),
            );
            h
        };

        // Cold-start 429 must NOT bump safety_buffer (no server window opened locally).
        let mut cold = BucketState::new_seeded(WINDOW_SAFETY_BUFFER);
        let d_cold = cold.record_dispatch(t0);
        let h_429 = make_headers(5, 6, 60);
        cold.finish_dispatch(
            d_cold,
            Some((&h_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(100),
        );
        assert_eq!(cold.safety_buffer, Duration::from_millis(2_000));

        // Non-saturated window (external 429 with headroom) must NOT bump safety_buffer.
        let mut external = BucketState::with_safety_buffer(WINDOW_SAFETY_BUFFER);
        let d_ext_1 = external.record_dispatch(t0);
        let h_ok_1 = make_headers(5, 1, 0);
        external.finish_dispatch(
            d_ext_1,
            Some((&h_ok_1, StatusCode::OK)),
            t0 + Duration::from_millis(100),
        );
        let d_ext_2 = external.record_dispatch(t0 + Duration::from_secs(1));
        external.finish_dispatch(
            d_ext_2,
            Some((&h_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(1_100),
        );
        assert_eq!(external.safety_buffer, Duration::from_millis(2_000));

        // Saturated window opens a local slot; immediate 429 bumps 2000 -> 2500 -> 3000 (capped).
        let mut bucket = BucketState::with_safety_buffer(WINDOW_SAFETY_BUFFER);
        let d1 = bucket.record_dispatch(t0);
        let h_sat = make_headers(1, 1, 0);
        bucket.finish_dispatch(d1, Some((&h_sat, StatusCode::OK)), t0);
        // Slot opens at t0 + 12.0s; dispatch at 12.1s -> 429 bumps to 2,500ms.
        let d2 = bucket.record_dispatch(t0 + Duration::from_millis(12_100));
        let h_sat_429 = make_headers(1, 2, 1);
        bucket.finish_dispatch(
            d2,
            Some((&h_sat_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(12_200),
        );
        assert_eq!(bucket.safety_buffer, Duration::from_millis(2_500));

        // Next saturated hit at t = 30s; opens at 30 + 10 + 2.5 = 42.5s; 429 at 42.6s -> 3,000ms.
        let d3 = bucket.record_dispatch(t0 + Duration::from_secs(30));
        bucket.finish_dispatch(
            d3,
            Some((&h_sat, StatusCode::OK)),
            t0 + Duration::from_secs(30),
        );
        let d4 = bucket.record_dispatch(t0 + Duration::from_millis(42_600));
        bucket.finish_dispatch(
            d4,
            Some((&h_sat_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(42_700),
        );
        assert_eq!(bucket.safety_buffer, Duration::from_millis(3_000));

        // Third fresh-slot 429 stays capped at 3,000ms.
        let d5 = bucket.record_dispatch(t0 + Duration::from_secs(60));
        bucket.finish_dispatch(
            d5,
            Some((&h_sat, StatusCode::OK)),
            t0 + Duration::from_secs(60),
        );
        let d6 = bucket.record_dispatch(t0 + Duration::from_millis(73_100));
        bucket.finish_dispatch(
            d6,
            Some((&h_sat_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(73_200),
        );
        assert_eq!(bucket.safety_buffer, Duration::from_millis(3_000));

        // Stale expiry (> FRESH_SLOT_GRACE ago) does NOT bump safety_buffer.
        let mut stale = BucketState::with_safety_buffer(WINDOW_SAFETY_BUFFER);
        let ds1 = stale.record_dispatch(t0);
        stale.finish_dispatch(ds1, Some((&h_sat, StatusCode::OK)), t0);
        // Slot opened at 12.0s; dispatch at 25.0s (13s later) -> external 429 must not bump.
        let ds2 = stale.record_dispatch(t0 + Duration::from_secs(25));
        stale.finish_dispatch(
            ds2,
            Some((&h_sat_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(25_100),
        );
        assert_eq!(stale.safety_buffer, Duration::from_millis(2_000));

        // 4b. Penalty outlasting window (penalty 18s vs window 12s) and early `cur_hits`
        //     headroom recovery (before local expiry) must NOT bump safety_buffer on 429.
        let mut pen_outlast = BucketState::with_safety_buffer(WINDOW_SAFETY_BUFFER);
        let dp1 = pen_outlast.record_dispatch(t0);
        let h_pen_18 = make_headers(1, 1, 18);
        pen_outlast.finish_dispatch(dp1, Some((&h_pen_18, StatusCode::OK)), t0);
        // At t = 18s, penalty expires 6s after window opened (12s) -> > FRESH_SLOT_GRACE.
        assert_eq!(
            pen_outlast.next_wait(t0 + Duration::from_secs(18)),
            BucketWait::default()
        );
        let dp2 = pen_outlast.record_dispatch(t0 + Duration::from_secs(18));
        pen_outlast.finish_dispatch(
            dp2,
            Some((&h_sat_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(18_100),
        );
        assert_eq!(pen_outlast.safety_buffer, Duration::from_millis(2_000));

        let mut early_recover = BucketState::with_safety_buffer(WINDOW_SAFETY_BUFFER);
        let dr1 = early_recover.record_dispatch(t0);
        early_recover.finish_dispatch(dr1, Some((&h_sat, StatusCode::OK)), t0);
        // Server reports 0 hits used at t = 2s (10s before local deadline 12s).
        let h_zero = make_headers(1, 0, 0);
        early_recover.observe_headers(&h_zero, StatusCode::OK, t0 + Duration::from_secs(2));
        assert_eq!(
            early_recover.next_wait(t0 + Duration::from_secs(2)),
            BucketWait::default()
        );
        let dr2 = early_recover.record_dispatch(t0 + Duration::from_secs(2));
        early_recover.finish_dispatch(
            dr2,
            Some((&h_sat_429, StatusCode::TOO_MANY_REQUESTS)),
            t0 + Duration::from_millis(2_100),
        );
        assert_eq!(early_recover.safety_buffer, Duration::from_millis(2_000));

        // End-to-end: request that queued for a local sliding-window slot and then hits 429
        //    auto-bumps the bucket's session safety buffer by +500ms.
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_route = Arc::clone(&hits);
        let app = Router::new().route(
            "/api/trade/search/Tune",
            post(move || {
                let hits = Arc::clone(&hits_route);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "1:1:60"),
                                ("x-rate-limit-ip-state", "1:1:0"),
                            ],
                            Json(json!({ "id": "q_tune", "total": 0, "result": [] })),
                        )
                            .into_response()
                    } else {
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            [
                                ("retry-after", "10"),
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "1:1:60"),
                                ("x-rate-limit-ip-state", "2:1:10"),
                            ],
                            "",
                        )
                            .into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin_and_limits(
            &format!("http://{addr}"),
            "",
            Duration::from_millis(50),
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
        )
        .unwrap();
        client
            .search_and_fetch(Game::Poe1, "Tune", &json!({"q": 1}), None, 5)
            .await
            .unwrap();
        let err = client
            .search_and_fetch(Game::Poe1, "Tune", &json!({"q": 2}), None, 5)
            .await
            .unwrap_err();
        assert!(matches!(err, TradeClientError::RateLimited { .. }));
        assert_eq!(
            client.search_bucket.state.lock().unwrap().safety_buffer,
            Duration::from_millis(550)
        );
        server.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cold_start_seed_throttles_search_fetch_and_data_until_first_headers() {
        let req_started = Arc::new(tokio::sync::Notify::new());
        let req_started_route = Arc::clone(&req_started);
        let release_first = Arc::new(tokio::sync::Notify::new());
        let release_first_route = Arc::clone(&release_first);
        let search_hits = Arc::new(AtomicUsize::new(0));
        let search_hits_route = Arc::clone(&search_hits);

        let app = Router::new().route(
            "/api/trade/search/Cold",
            post(move || {
                let hits = Arc::clone(&search_hits_route);
                let started = Arc::clone(&req_started_route);
                let release = Arc::clone(&release_first_route);
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        started.notify_one();
                        release.notified().await;
                    }
                    (
                        StatusCode::OK,
                        [
                            ("x-rate-limit-rules", "Ip"),
                            ("x-rate-limit-ip", "5:10:60"),
                            ("x-rate-limit-ip-state", "1:10:0"),
                        ],
                        Json(json!({ "id": format!("q_{n}"), "total": 0, "result": [] })),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();

        // search, fetch, and data buckets start seeded at 1 req / 5s; whisper stays unseeded.
        assert!(client.search_bucket.state.lock().unwrap().seeded);
        assert!(client.fetch_bucket.state.lock().unwrap().seeded);
        assert!(client.data_bucket.state.lock().unwrap().seeded);
        assert!(!client.whisper_bucket.state.lock().unwrap().seeded);

        // Cold-start snapshots omit fake "1/1 left" quota labels until GGG headers arrive.
        let init_snap = client.search_rate_limit();
        assert_eq!(init_snap.remaining, None);
        assert_eq!(init_snap.limit, None);
        assert_eq!(init_snap.cooldown_secs, 0);

        // While request #1 is in-flight on cold start, request #2 MUST queue instead of
        //    sending an unthrottled concurrent burst, then wake up immediately once #1's
        //    response replaces the seed with real 5:10 headers.
        let c1 = client.clone();
        let t1 = tokio::spawn(async move {
            c1.search_and_fetch(Game::Poe1, "Cold", &json!({"q": 1}), None, 5)
                .await
                .unwrap()
        });
        req_started.notified().await;
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);

        let queued_notify = Arc::new(tokio::sync::Notify::new());
        let queued_cb = Arc::clone(&queued_notify);
        let c2 = client.clone();
        let t2 = tokio::spawn(async move {
            c2.search_and_fetch_with_status(
                Game::Poe1,
                "Cold",
                &json!({"q": 2}),
                None,
                TradeSearchOptions::new(5),
                move |st| {
                    if matches!(st, TradeRequestStatus::Queued { .. }) {
                        queued_cb.notify_one();
                    }
                },
            )
            .await
            .unwrap()
        });

        tokio::time::timeout(Duration::from_secs(2), queued_notify.notified())
            .await
            .expect("concurrent cold-start request must queue behind 1 req / 5s seed");
        assert_eq!(
            search_hits.load(Ordering::SeqCst),
            1,
            "second cold-start request must not hit server before first headers return"
        );

        release_first.notify_one();
        let (r1, r2) = tokio::time::timeout(Duration::from_secs(2), async {
            (t1.await.unwrap(), t2.await.unwrap())
        })
        .await
        .expect("second request should wake promptly once real 5:10 headers replace seed");

        assert_eq!(r1.query_id, "q_0");
        assert_eq!(r2.query_id, "q_1");
        assert_eq!(search_hits.load(Ordering::SeqCst), 2);
        assert!(!client.search_bucket.state.lock().unwrap().seeded);
        assert_eq!(client.search_rate_limit().limit, Some(5));

        // Direct BucketState verification of 1 req / 5s seed pacing on fetch & data buckets,
        //    plus RAII `DispatchPermit::drop` cleanup and waiter wakeup on unsent dispatches.
        let t0 = Instant::now();
        for bucket in [&client.fetch_bucket, &client.data_bucket] {
            let permit = {
                let mut guard = bucket.state.lock().unwrap();
                assert_eq!(guard.next_wait(t0), BucketWait::default());
                let id = guard.record_dispatch(t0);
                assert_eq!(
                    guard.next_wait(t0 + Duration::from_secs(1)),
                    BucketWait {
                        penalty: None,
                        window: Some(Duration::from_secs(4)),
                    }
                );
                DispatchPermit::new(
                    Arc::clone(&bucket.state),
                    Arc::clone(&bucket.state_changed),
                    id,
                )
            };
            let woken = bucket.state_changed.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            drop(permit);
            tokio::time::timeout(Duration::from_secs(1), woken)
                .await
                .expect("dropping an undisarmed DispatchPermit must notify waiters");

            let mut guard = bucket.state.lock().unwrap();
            assert_eq!(guard.in_flight.len(), 0);
            assert_eq!(guard.recent_dispatches.len(), 0);
            assert!(guard.windows.iter().all(|w| w.hits.is_empty()));
            assert_eq!(guard.next_wait(t0), BucketWait::default());
        }

        server.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn search_and_fetch_fails_fast_on_long_window_and_fetch_window_without_spending_search() {
        let search_hits = Arc::new(AtomicUsize::new(0));
        let search_hits_route = Arc::clone(&search_hits);
        let now_iso = Utc::now().to_rfc3339();

        let app = Router::new()
            .route(
                "/api/trade/search/LongSearchWin",
                post(move || {
                    let hits = Arc::clone(&search_hits_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "1:30:60"),
                                ("x-rate-limit-ip-state", "1:30:0"),
                            ],
                            Json(json!({ "id": "q_long", "total": 0, "result": [] })),
                        )
                    }
                }),
            )
            .route(
                "/api/trade/search/ShortSearchWin",
                post(|| async {
                    (
                        StatusCode::OK,
                        [
                            ("x-rate-limit-rules", "Ip"),
                            ("x-rate-limit-ip", "1:1:60"),
                            ("x-rate-limit-ip-state", "1:1:0"),
                        ],
                        Json(json!({ "id": "q_short", "total": 0, "result": [] })),
                    )
                }),
            )
            .route(
                "/api/trade/fetch/{ids}",
                get(move || {
                    let now_iso = now_iso.clone();
                    async move {
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "1:30:60"),
                                ("x-rate-limit-ip-state", "1:30:0"),
                            ],
                            Json(json!({
                                "result": [{
                                    "id": "id1",
                                    "listing": {
                                        "indexed": now_iso,
                                        "account": { "name": "Seller" },
                                        "price": { "amount": 5.0, "currency": "chaos" }
                                    },
                                    "item": { "ilvl": 80 }
                                }]
                            })),
                        )
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Saturated search sliding window > 10s (1:30:0) fails fast instead of queueing.
        let search_client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        search_client
            .search_and_fetch(Game::Poe1, "LongSearchWin", &json!({"q": 1}), None, 5)
            .await
            .unwrap();
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert!(search_client.search_blocking_secs() >= 30);
        let err_search = search_client
            .search_and_fetch(Game::Poe1, "LongSearchWin", &json!({"q": 2}), None, 5)
            .await
            .unwrap_err();
        assert!(matches!(
            err_search,
            TradeClientError::RateLimited { wait_secs } if wait_secs >= 30
        ));
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);

        // Saturated fetch sliding window > 10s (1:30:0, NO 429 penalty!) fails fast
        //    BEFORE spending a `/search` slot.
        let fetch_client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        let (more, fetch_rl) = fetch_client
            .fetch_more(Game::Poe1, "q0", &["id1".to_owned()], None)
            .await
            .unwrap();
        assert_eq!(more.len(), 1);
        assert_eq!(fetch_rl.penalty_secs, 0);
        assert!(fetch_client.fetch_blocking_secs() >= 30);
        assert!(fetch_client.search_blocking_secs() >= 30);

        let hits_before = search_hits.load(Ordering::SeqCst);
        let err_fetch_win = fetch_client
            .search_and_fetch(Game::Poe1, "LongSearchWin", &json!({}), None, 5)
            .await
            .unwrap_err();
        assert!(matches!(
            err_fetch_win,
            TradeClientError::RateLimited { wait_secs } if wait_secs >= 30
        ));
        assert_eq!(
            search_hits.load(Ordering::SeqCst),
            hits_before,
            "blocked fetch sliding window must fail fast without spending a /search slot"
        );

        // Preflight guard: if fetch_bucket saturates > 10s while a search is already queued
        //    on search_bucket, the queued search fails fast without spending a /search slot.
        let race_client = TradeClient::with_origin_and_limits(
            &format!("http://{addr}"),
            "",
            Duration::from_millis(50),
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
        )
        .unwrap();
        race_client
            .search_and_fetch(Game::Poe1, "ShortSearchWin", &json!({}), None, 5)
            .await
            .unwrap();
        let queued_notify = Arc::new(tokio::sync::Notify::new());
        let queued_cb = Arc::clone(&queued_notify);
        let rc = race_client.clone();
        let queued_search = tokio::spawn(async move {
            rc.search_and_fetch_with_status(
                Game::Poe1,
                "LongSearchWin",
                &json!({}),
                None,
                TradeSearchOptions::new(5),
                move |st| {
                    if matches!(st, TradeRequestStatus::Queued { .. }) {
                        queued_cb.notify_one();
                    }
                },
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(2), queued_notify.notified())
            .await
            .expect("search should enter short queue");
        // Now saturate fetch_bucket (> 10s window) while search is queued.
        race_client
            .fetch_more(Game::Poe1, "q0", &["id1".to_owned()], None)
            .await
            .unwrap();
        let race_res = queued_search.await.unwrap();
        assert!(matches!(
            race_res,
            Err(TradeClientError::RateLimited { wait_secs }) if wait_secs >= 30
        ));
        assert_eq!(
            search_hits.load(Ordering::SeqCst),
            hits_before,
            "queued search must abort before dispatching once fetch_bucket blocks"
        );

        server.abort();
    }

    #[test]
    fn bounded_ttl_cache_expires_at_300s_and_evicts_lru_entries() {
        let start = Instant::now();
        let mut cache: BoundedTtlCache<&str, u32> = BoundedTtlCache::new(DEFAULT_CACHE_TTL, 2);
        cache.insert("a", 1, start, 1_000);
        cache.insert("b", 2, start + Duration::from_secs(1), 1_001);

        // Touching "a" makes "b" the least recently used entry.
        assert_eq!(
            cache.get_fresh(&"a", start + Duration::from_secs(2)),
            Some(1)
        );
        cache.insert("c", 3, start + Duration::from_secs(3), 1_003);
        assert_eq!(cache.get_fresh(&"b", start + Duration::from_secs(4)), None);
        assert_eq!(
            cache.get_fresh(&"a", start + Duration::from_secs(4)),
            Some(1)
        );
        assert_eq!(
            cache.get_fresh(&"c", start + Duration::from_secs(4)),
            Some(3)
        );

        // Tighter caller `max_age` rejects older entries without evicting them for 300s callers.
        assert_eq!(
            cache.get_fresh_within(
                &"a",
                start + Duration::from_secs(200),
                Some(Duration::from_secs(180)),
            ),
            None
        );
        assert_eq!(
            cache.get_fresh_within(&"a", start + Duration::from_secs(200), None),
            Some((1, start, 1_000))
        );

        // Entries remain fresh just before 300s and expire at 300s.
        assert_eq!(
            cache.get_fresh(&"a", start + Duration::from_secs(299)),
            Some(1)
        );
        assert_eq!(
            cache.get_fresh(&"a", start + Duration::from_secs(300)),
            None
        );
        assert_eq!(
            cache.get_fresh(&"c", start + Duration::from_secs(302)),
            Some(3)
        );
        assert_eq!(
            cache.get_fresh(&"c", start + Duration::from_secs(303)),
            None
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn trade_client_cache_reuses_searches_overlaps_fetches_evicts_and_bypasses_on_force() {
        let search_hits = Arc::new(AtomicUsize::new(0));
        let search_hits_route = Arc::clone(&search_hits);
        let fetched_batches: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let fetched_batches_route = Arc::clone(&fetched_batches);
        let now_iso = Utc::now().to_rfc3339();
        let now_iso_route = now_iso.clone();

        let app = Router::new()
            .route(
                "/api/trade/search/{league}",
                post(move |Json(body): Json<Value>| {
                    let hits = Arc::clone(&search_hits_route);
                    async move {
                        let n = hits.fetch_add(1, Ordering::SeqCst);
                        let ids = match body.get("tag").and_then(Value::as_str) {
                            Some("overlap") => json!(["L2", "L3"]),
                            Some("cap_a") => json!(["LA"]),
                            Some("cap_b") => json!(["LB"]),
                            Some("cap_c") => json!(["LC"]),
                            _ => json!(["L1", "L2"]),
                        };
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "20:10:60"),
                                ("x-rate-limit-ip-state", "1:10:0"),
                            ],
                            Json(json!({
                                "id": format!("q_{n}"),
                                "total": 2,
                                "result": ids,
                            })),
                        )
                    }
                }),
            )
            .route(
                "/api/trade/fetch/{ids}",
                get(move |Path(ids): Path<String>| {
                    let batches = Arc::clone(&fetched_batches_route);
                    let now_iso = now_iso_route.clone();
                    async move {
                        batches.lock().unwrap().push(ids.clone());
                        let items: Vec<Value> = ids
                            .split(',')
                            .enumerate()
                            .map(|(idx, id)| {
                                json!({
                                    "id": id,
                                    "listing": {
                                        "indexed": now_iso,
                                        "account": { "name": format!("Seller_{id}") },
                                        "price": { "amount": 10.0 + f64::from(u32::try_from(idx).unwrap_or(0)), "currency": "divine" }
                                    },
                                    "item": { "ilvl": 84 }
                                })
                            })
                            .collect();
                        (
                            StatusCode::OK,
                            [
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "20:10:60"),
                                ("x-rate-limit-ip-state", "1:10:0"),
                            ],
                            Json(json!({ "result": items })),
                        )
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin_limits_and_cache(
            &format!("http://{addr}"),
            "",
            Duration::from_millis(20),
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
            Duration::from_secs(300),
            2,
            8,
        )
        .unwrap();

        let p1 = json!({ "b": 2, "a": 1 });
        let p1_reordered = json!({ "a": 1, "b": 2 });
        let first = client
            .search_and_fetch(Game::Poe1, "Settlers", &p1, None, 10)
            .await
            .unwrap();
        assert_eq!(first.query_id, "q_0");
        assert_eq!(first.listings.len(), 2);
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert_eq!(fetched_batches.lock().unwrap().as_slice(), &["L1,L2"]);
        assert!(client.has_cached_search(Game::Poe1, "Settlers", &p1_reordered, 10));

        // Cloned client (e.g. Workbench / FloorVerify sharing app-scoped TradeClient)
        // hits the cache with 0 HTTP calls, even with a blocking search penalty active.
        let cloned = client.clone();
        cloned
            .search_bucket
            .state
            .lock()
            .unwrap()
            .apply_penalty(Instant::now(), 60);
        assert!(cloned.search_blocking_secs() > 0);
        let cached = cloned
            .search_and_fetch(Game::Poe1, "Settlers", &p1_reordered, None, 10)
            .await
            .unwrap();
        assert_eq!(cached.query_id, "q_0");
        assert_eq!(cached.listings.len(), 2);
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert_eq!(fetched_batches.lock().unwrap().len(), 1);
        // Clear artificial penalty before testing fresh requests.
        cloned.search_bucket.state.lock().unwrap().penalty_until = None;

        // Overlapping listing batch across a second search fetches ONLY the uncached ID ("L3").
        let overlap = client
            .search_and_fetch(
                Game::Poe1,
                "Settlers",
                &json!({ "tag": "overlap" }),
                None,
                10,
            )
            .await
            .unwrap();
        assert_eq!(overlap.query_id, "q_1");
        let overlap_ids: Vec<&str> = overlap.listings.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(overlap_ids, vec!["L2", "L3"]);
        assert_eq!(search_hits.load(Ordering::SeqCst), 2);
        assert_eq!(fetched_batches.lock().unwrap().as_slice(), &["L1,L2", "L3"]);

        // Forced refresh (`force_refresh: true`) bypasses both search and fetch caches.
        let forced = client
            .search_and_fetch_fresh(Game::Poe1, "Settlers", &p1, None, 10)
            .await
            .unwrap();
        assert_eq!(forced.query_id, "q_2");
        assert_eq!(search_hits.load(Ordering::SeqCst), 3);
        assert_eq!(
            fetched_batches.lock().unwrap().as_slice(),
            &["L1,L2", "L3", "L1,L2"]
        );

        // Bounded search cache capacity (2): inserting cap_a and cap_b evicts p1 + overlap.
        let _ = client
            .search_and_fetch(Game::Poe1, "Settlers", &json!({ "tag": "cap_a" }), None, 10)
            .await
            .unwrap();
        let _ = client
            .search_and_fetch(Game::Poe1, "Settlers", &json!({ "tag": "cap_b" }), None, 10)
            .await
            .unwrap();
        assert!(!client.has_cached_search(Game::Poe1, "Settlers", &p1, 10));
        assert!(client.has_cached_search(Game::Poe1, "Settlers", &json!({ "tag": "cap_a" }), 10));
        assert!(client.has_cached_search(Game::Poe1, "Settlers", &json!({ "tag": "cap_b" }), 10));
        let _ = client
            .search_and_fetch(Game::Poe1, "Settlers", &json!({ "tag": "cap_c" }), None, 10)
            .await
            .unwrap();
        assert!(!client.has_cached_search(Game::Poe1, "Settlers", &json!({ "tag": "cap_a" }), 10));

        // Short-TTL client expires search and fetch entries automatically.
        let short_ttl_client = TradeClient::with_origin_limits_and_cache(
            &format!("http://{addr}"),
            "",
            Duration::from_millis(20),
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
            Duration::from_millis(40),
            8,
            8,
        )
        .unwrap();
        let before = search_hits.load(Ordering::SeqCst);
        let _ = short_ttl_client
            .search_and_fetch(Game::Poe1, "Settlers", &p1, None, 10)
            .await
            .unwrap();
        assert_eq!(search_hits.load(Ordering::SeqCst), before + 1);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = short_ttl_client
            .search_and_fetch(Game::Poe1, "Settlers", &p1, None, 10)
            .await
            .unwrap();
        assert_eq!(search_hits.load(Ordering::SeqCst), before + 2);

        server.abort();
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn trade_client_cache_handles_edge_cases_isolation_renormalization_and_max_age() {
        let search_hits = Arc::new(AtomicUsize::new(0));
        let search_hits_route = Arc::clone(&search_hits);
        let fetch_hits = Arc::new(AtomicUsize::new(0));
        let fetch_hits_route = Arc::clone(&fetch_hits);
        let now_iso = Utc::now().to_rfc3339();
        let now_iso_route = now_iso.clone();

        let mk_listing = move |id: &str, amount: f64, currency: &str| {
            json!({
                "id": id,
                "listing": {
                    "indexed": now_iso_route,
                    "account": { "name": format!("Seller_{id}") },
                    "price": { "amount": amount, "currency": currency }
                },
                "item": { "ilvl": 84 }
            })
        };

        let app = Router::new()
            .route(
                "/api/trade/search/{league}",
                post({
                    let hits = Arc::clone(&search_hits_route);
                    move |Path(league): Path<String>, Json(body): Json<Value>| {
                        let hits = Arc::clone(&hits);
                        async move {
                            let n = hits.fetch_add(1, Ordering::SeqCst);
                            let ids = match body.get("kind").and_then(Value::as_str) {
                                Some("alias") => json!(["req_alias"]),
                                Some("missing") => json!(["sold_id"]),
                                Some("bad_envelope") => json!(["bad_env_id"]),
                                Some("paged") => json!(["P1", "P2"]),
                                _ => json!([format!("{league}_L1")]),
                            };
                            (
                                StatusCode::OK,
                                [
                                    ("x-rate-limit-rules", "Ip"),
                                    ("x-rate-limit-ip", "30:10:60"),
                                    ("x-rate-limit-ip-state", "1:10:0"),
                                ],
                                Json(json!({ "id": format!("q_{n}"), "total": 2, "result": ids })),
                            )
                        }
                    }
                }),
            )
            .route(
                "/api/trade2/search/poe2/{league}",
                post({
                    let hits = Arc::clone(&search_hits_route);
                    move |Path(league): Path<String>| {
                        let hits = Arc::clone(&hits);
                        async move {
                            let n = hits.fetch_add(1, Ordering::SeqCst);
                            (
                                StatusCode::OK,
                                [
                                    ("x-rate-limit-rules", "Ip"),
                                    ("x-rate-limit-ip", "30:10:60"),
                                    ("x-rate-limit-ip-state", "1:10:0"),
                                ],
                                Json(json!({
                                    "id": format!("q2_{n}"),
                                    "total": 1,
                                    "result": [format!("{league}_P2")]
                                })),
                            )
                        }
                    }
                }),
            )
            .route(
                "/api/trade/fetch/{ids}",
                get({
                    let fetch_hits = Arc::clone(&fetch_hits_route);
                    let mk = mk_listing.clone();
                    move |Path(ids): Path<String>| {
                        let fetch_hits = Arc::clone(&fetch_hits);
                        let mk = mk.clone();
                        async move {
                            fetch_hits.fetch_add(1, Ordering::SeqCst);
                            let body = match ids.as_str() {
                                "bad_env_id" => {
                                    json!({ "error": { "code": 1, "message": "temporary" } })
                                }
                                "req_alias" => {
                                    json!({ "result": [mk("canonical_alias_id", 3.0, "divine")] })
                                }
                                "sold_id" => json!({ "result": [Value::Null] }),
                                _ => {
                                    let items: Vec<Value> =
                                        ids.split(',').map(|id| mk(id, 2.0, "divine")).collect();
                                    json!({ "result": items })
                                }
                            };
                            (
                                StatusCode::OK,
                                [
                                    ("x-rate-limit-rules", "Ip"),
                                    ("x-rate-limit-ip", "30:10:60"),
                                    ("x-rate-limit-ip-state", "1:10:0"),
                                ],
                                Json(body),
                            )
                        }
                    }
                }),
            )
            .route(
                "/api/trade2/fetch/{ids}",
                get({
                    let fetch_hits = Arc::clone(&fetch_hits_route);
                    let mk = mk_listing;
                    move |Path(ids): Path<String>| {
                        let fetch_hits = Arc::clone(&fetch_hits);
                        let mk = mk.clone();
                        async move {
                            fetch_hits.fetch_add(1, Ordering::SeqCst);
                            let items: Vec<Value> =
                                ids.split(',').map(|id| mk(id, 1.0, "divine")).collect();
                            (
                                StatusCode::OK,
                                [
                                    ("x-rate-limit-rules", "Ip"),
                                    ("x-rate-limit-ip", "30:10:60"),
                                    ("x-rate-limit-ip-state", "1:10:0"),
                                ],
                                Json(json!({ "result": items })),
                            )
                        }
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TradeClient::with_origin_limits_and_cache(
            &format!("http://{addr}"),
            "",
            Duration::from_millis(20),
            MAX_PENALTY_AUTO_QUEUE_WAIT,
            MAX_WINDOW_AUTO_QUEUE_WAIT,
            Duration::from_secs(300),
            16,
            32,
        )
        .unwrap();

        // Mismatched response ID is emitted (not dropped) and does not negatively cache `req_alias`.
        let alias_payload = json!({ "kind": "alias" });
        let alias_res = client
            .search_and_fetch(Game::Poe1, "Settlers", &alias_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(alias_res.listings.len(), 1);
        assert_eq!(alias_res.listings[0].id, "canonical_alias_id");
        let alias_res2 = client
            .search_and_fetch(Game::Poe1, "Settlers", &alias_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(alias_res2.listings.len(), 1);
        assert_eq!(alias_res2.listings[0].id, "canonical_alias_id");

        // Genuinely missing/null listing IDs are negatively cached (0 extra HTTP calls on repeat).
        let missing_payload = json!({ "kind": "missing" });
        let f_before_missing = fetch_hits.load(Ordering::SeqCst);
        let miss1 = client
            .search_and_fetch(Game::Poe1, "Settlers", &missing_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(miss1.listings.len(), 0);
        assert_eq!(fetch_hits.load(Ordering::SeqCst), f_before_missing + 1);
        let miss2 = client
            .search_and_fetch(Game::Poe1, "Settlers", &missing_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(miss2.listings.len(), 0);
        assert_eq!(fetch_hits.load(Ordering::SeqCst), f_before_missing + 1);

        // 2b. A 200 OK `/fetch` error/malformed envelope must NOT negatively cache IDs.
        let bad_env_payload = json!({ "kind": "bad_envelope" });
        let f_before_bad = fetch_hits.load(Ordering::SeqCst);
        let bad1 = client
            .search_and_fetch(Game::Poe1, "Settlers", &bad_env_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(bad1.listings.len(), 0);
        assert_eq!(fetch_hits.load(Ordering::SeqCst), f_before_bad + 1);
        assert!(!client.has_cached_search(Game::Poe1, "Settlers", &bad_env_payload, 10));
        let bad2 = client
            .search_and_fetch(Game::Poe1, "Settlers", &bad_env_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(bad2.listings.len(), 0);
        assert_eq!(fetch_hits.load(Ordering::SeqCst), f_before_bad + 2);

        // `(game, league)` isolation & `price_index` re-normalization on cache hit.
        let iso_payload = json!({ "kind": "iso" });
        let s_before_iso = search_hits.load(Ordering::SeqCst);
        let poe1_a = client
            .search_and_fetch(Game::Poe1, "LeagueA", &iso_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(poe1_a.listings[0].normalized_base, None);
        let poe1_b = client
            .search_and_fetch(Game::Poe1, "LeagueB", &iso_payload, None, 10)
            .await
            .unwrap();
        let poe2_a = client
            .search_and_fetch(Game::Poe2, "LeagueA", &iso_payload, None, 10)
            .await
            .unwrap();
        assert_eq!(search_hits.load(Ordering::SeqCst), s_before_iso + 3);
        assert_eq!(poe1_a.listings[0].id, "LeagueA_L1");
        assert_eq!(poe1_b.listings[0].id, "LeagueB_L1");
        assert_eq!(poe2_a.listings[0].id, "LeagueA_P2");

        // Re-reading LeagueA with a PriceIndexLookup re-normalizes cached listings with 0 HTTP calls.
        let idx = PriceIndexLookup::new(Arc::new(avarum_core::price_check::PriceIndexResponse {
            game: Game::Poe1,
            league: "LeagueA".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: Some(Utc::now().timestamp()),
            ninja_updated_at: Some(Utc::now().timestamp()),
            entries: Vec::new(),
        }));
        let s_before_renorm = search_hits.load(Ordering::SeqCst);
        let f_before_renorm = fetch_hits.load(Ordering::SeqCst);
        let renorm = client
            .search_and_fetch(Game::Poe1, "LeagueA", &iso_payload, Some(&idx), 10)
            .await
            .unwrap();
        assert_eq!(search_hits.load(Ordering::SeqCst), s_before_renorm);
        assert_eq!(fetch_hits.load(Ordering::SeqCst), f_before_renorm);
        assert_eq!(renorm.listings[0].normalized_base, Some(300.0));
        assert_eq!(renorm.fetched_at, poe1_a.fetched_at);

        // `has_cached_search` respects `limit < result.len()`, partial hits fetch only missing IDs,
        //    and `fetch_more_with_status` reuses cached listings.
        let paged_payload = json!({ "kind": "paged" });
        let s_before_paged = search_hits.load(Ordering::SeqCst);
        let f_before_paged = fetch_hits.load(Ordering::SeqCst);
        let page1 = client
            .search_and_fetch(Game::Poe1, "Settlers", &paged_payload, None, 1)
            .await
            .unwrap();
        assert_eq!(page1.listings.len(), 1);
        assert_eq!(page1.listings[0].id, "P1");
        assert!(client.has_cached_search(Game::Poe1, "Settlers", &paged_payload, 1));
        assert!(!client.has_cached_search(Game::Poe1, "Settlers", &paged_payload, 2));

        // Asking for limit=2 reuses cached `/search` and fetches only `"P2"`.
        let page2 = client
            .search_and_fetch(Game::Poe1, "Settlers", &paged_payload, None, 2)
            .await
            .unwrap();
        assert_eq!(search_hits.load(Ordering::SeqCst), s_before_paged + 1);
        assert_eq!(fetch_hits.load(Ordering::SeqCst), f_before_paged + 2);
        assert_eq!(page2.listings.len(), 2);
        assert!(client.has_cached_search(Game::Poe1, "Settlers", &paged_payload, 2));

        // `fetch_more` for `"P2"` hits the fetch cache with 0 HTTP calls.
        let (more_cached, _) = client
            .fetch_more(Game::Poe1, &page2.query_id, &["P2".to_owned()], None)
            .await
            .unwrap();
        assert_eq!(more_cached.len(), 1);
        assert_eq!(fetch_hits.load(Ordering::SeqCst), f_before_paged + 2);

        // `max_cache_age` triggers refresh once older than caller's cap without expiring default cache.
        tokio::time::sleep(Duration::from_millis(35)).await;
        let s_before_age = search_hits.load(Ordering::SeqCst);
        let fresh_for_tight_cap = client
            .search_and_fetch_with_status(
                Game::Poe1,
                "Settlers",
                &paged_payload,
                None,
                TradeSearchOptions::new(2).with_max_cache_age(Duration::from_millis(20)),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(search_hits.load(Ordering::SeqCst), s_before_age + 1);
        assert!(fresh_for_tight_cap.fetched_at > page1.fetched_at);

        server.abort();
    }

    #[test]
    fn trade_client_error_user_message_hides_transport_and_decode_internals() {
        let transport = TradeClientError::Transport("hyper::Error(Connect, dns error)".to_owned());
        let t_msg = transport.user_message();
        assert!(!t_msg.contains("hyper::Error"));
        assert!(!t_msg.contains("dns error"));

        let decode = TradeClientError::Decode("expected value at line 1 column 1".to_owned());
        let d_msg = decode.user_message();
        assert!(!d_msg.contains("line 1"));

        let rate = TradeClientError::RateLimited { wait_secs: 12 };
        assert_eq!(
            rate.user_message(),
            "Trade site rate limit reached. Try again in 12s."
        );
        assert!(
            TradeClientError::SessionRequired
                .user_message()
                .contains("POESESSID")
        );

        let too_complex = TradeClientError::SearchRejected {
            message: "Query is too complex. Please reduce the amount of filters used.".to_owned(),
            authenticated: true,
        }
        .user_message();
        assert_eq!(
            too_complex,
            "This search has too many filters for the trade site. Uncheck a filter and try again."
        );
        assert!(!too_complex.contains("400"));

        let guest_too_complex = TradeClientError::SearchRejected {
            message: "Query is too complex. Please reduce the amount of filters used.".to_owned(),
            authenticated: false,
        }
        .user_message();
        assert_eq!(
            guest_too_complex,
            "This search exceeds the trade site's guest filter limit. Add your POESESSID in Settings or uncheck a filter."
        );

        let expired_session_too_complex = TradeClientError::SearchRejected {
            message: "Query is too complex. Please reduce the amount of filters used. Logging in will increase this limit.".to_owned(),
            authenticated: true,
        }
        .user_message();
        assert_eq!(
            expired_session_too_complex,
            "This search exceeds the trade site's guest filter limit. Refresh your POESESSID in Settings or uncheck a filter."
        );

        let bad_stat = TradeClientError::SearchRejected {
            message: "Unknown stat: explicit.stat_999999".to_owned(),
            authenticated: false,
        }
        .user_message();
        assert_eq!(
            bad_stat,
            "The trade site did not recognize one of these stat filters. Uncheck it and try again."
        );
        assert!(!bad_stat.contains("stat_999999"));

        let bad_league = TradeClientError::SearchRejected {
            message: "The specified league does not exist".to_owned(),
            authenticated: false,
        }
        .user_message();
        assert_eq!(
            bad_league,
            "The selected league is not available on the trade site. Switch leagues and try again."
        );

        let generic_search_400 = TradeClientError::SearchRejected {
            message: "Invalid query".to_owned(),
            authenticated: false,
        }
        .user_message();
        assert_eq!(
            generic_search_400,
            "The trade site rejected this search. Try adjusting or unchecking a filter."
        );
        assert!(!generic_search_400.contains("Try again shortly"));

        // Non-search HTTP 400 responses (e.g. hideout travel on a sold item or history sync)
        // must not blame search filters.
        let sold_hideout_400 = TradeClientError::HttpStatus {
            status: 400,
            message: "Resource not found; Item no longer available".to_owned(),
        }
        .user_message();
        assert_eq!(
            sold_hideout_400,
            "This trade listing or search is no longer available."
        );

        let generic_non_search_400 = TradeClientError::HttpStatus {
            status: 400,
            message: "Bad Request".to_owned(),
        }
        .user_message();
        assert_eq!(
            generic_non_search_400,
            "The trade site rejected this request."
        );
        assert!(!generic_non_search_400.contains("filter"));
    }

    #[tokio::test]
    async fn search_http_400_maps_to_search_rejected_error() {
        let app = Router::new().route(
            "/api/trade2/search/poe2/{league}",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": {
                            "code": 2,
                            "message": "Query is too complex. Please reduce the amount of filters used."
                        }
                    })),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let guest_client = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();
        let guest_err = guest_client
            .search_and_fetch(
                Game::Poe2,
                "Conquerors of Wraeclast",
                &serde_json::json!({"query": {}, "sort": {"price": "asc"}}),
                None,
                10,
            )
            .await
            .expect_err("HTTP 400 guest search should error");
        assert_eq!(
            guest_err,
            TradeClientError::SearchRejected {
                message: "Query is too complex. Please reduce the amount of filters used."
                    .to_owned(),
                authenticated: false,
            }
        );
        assert_eq!(
            guest_err.user_message(),
            "This search exceeds the trade site's guest filter limit. Add your POESESSID in Settings or uncheck a filter."
        );

        let auth_client =
            TradeClient::with_origin(&format!("http://{addr}"), "test_session_cookie").unwrap();
        let auth_err = auth_client
            .search_and_fetch(
                Game::Poe2,
                "Conquerors of Wraeclast",
                &serde_json::json!({"query": {}, "sort": {"price": "asc"}}),
                None,
                10,
            )
            .await
            .expect_err("HTTP 400 authenticated search should error");
        assert_eq!(
            auth_err,
            TradeClientError::SearchRejected {
                message: "Query is too complex. Please reduce the amount of filters used."
                    .to_owned(),
                authenticated: true,
            }
        );
        assert_eq!(
            auth_err.user_message(),
            "This search has too many filters for the trade site. Uncheck a filter and try again."
        );

        server.abort();
    }

    #[tokio::test]
    async fn fetch_merchant_history_builds_game_urls_enforces_auth_headers_redirects_and_limits() {
        let client_no_session = TradeClient::with_origin("https://trade.invalid", "").unwrap();
        assert_eq!(
            client_no_session
                .build_history_url(Game::Poe1, "Covens")
                .unwrap()
                .as_str(),
            "https://trade.invalid/api/trade/history/Covens"
        );
        assert_eq!(
            client_no_session
                .build_history_url(Game::Poe2, "Dawn of the Hunt")
                .unwrap()
                .as_str(),
            "https://trade.invalid/api/trade2/history/poe2/Dawn%20of%20the%20Hunt"
        );
        let err = client_no_session
            .fetch_merchant_history(Game::Poe1, "Covens")
            .await
            .unwrap_err();
        assert_eq!(err, TradeClientError::MissingSession);

        let app = Router::new()
            .route(
                "/api/trade/history/Covens",
                get(|headers: HeaderMap| async move {
                    let cookie = headers.get(COOKIE).and_then(|v| v.to_str().ok());
                    let xhr = headers.get("x-requested-with").and_then(|v| v.to_str().ok());
                    if cookie != Some("POESESSID=sess-ok") || xhr != Some("XMLHttpRequest") {
                        return (StatusCode::UNAUTHORIZED, HeaderMap::new(), "{}".to_owned());
                    }
                    let mut resp_headers = HeaderMap::new();
                    resp_headers.insert("x-rate-limit-rules", HeaderValue::from_static("Account"));
                    resp_headers.insert("x-rate-limit-account", HeaderValue::from_static("5:10:60"));
                    resp_headers
                        .insert("x-rate-limit-account-state", HeaderValue::from_static("1:10:0"));
                    (
                        StatusCode::OK,
                        resp_headers,
                        r#"{"result":[{"id":"h1","time":1700000000,"price":{"amount":12,"currency":"divine"},"item":{"typeLine":"Mageblood","frameType":3}}]}"#.to_owned(),
                    )
                }),
            )
            .route(
                "/api/trade/history/RedirectLeague",
                get(|| async {
                    let mut h = HeaderMap::new();
                    h.insert("location", HeaderValue::from_static("/login"));
                    (StatusCode::FOUND, h, String::new())
                }),
            )
            .route(
                "/api/trade/history/RateLimitedLeague",
                get(|| async {
                    let mut h = HeaderMap::new();
                    h.insert(RETRY_AFTER, HeaderValue::from_static("12"));
                    (StatusCode::TOO_MANY_REQUESTS, h, String::new())
                }),
            )
            .route(
                "/login",
                get(|| async { (StatusCode::OK, "<html>login</html>") }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let origin = format!("http://{addr}");

        let ok_client = TradeClient::with_origin(&origin, "sess-ok").unwrap();
        let sales = ok_client
            .fetch_merchant_history(Game::Poe1, "Covens")
            .await
            .unwrap();
        assert_eq!(sales.len(), 1);
        assert_eq!(sales[0].external_id, "h1");
        assert_eq!(sales[0].item_name, "Mageblood");
        assert_eq!(ok_client.fetch_rate_limit().limit, Some(5));

        let bad_cookie = TradeClient::with_origin(&origin, "sess-expired").unwrap();
        assert_eq!(
            bad_cookie
                .fetch_merchant_history(Game::Poe1, "Covens")
                .await
                .unwrap_err(),
            TradeClientError::SessionRequired
        );

        // 302 redirect to /login must NOT be followed with POESESSID attached.
        assert_eq!(
            ok_client
                .fetch_merchant_history(Game::Poe1, "RedirectLeague")
                .await
                .unwrap_err(),
            TradeClientError::SessionRequired
        );

        // 429 must map to RateLimited.
        assert!(matches!(
            ok_client
                .fetch_merchant_history(Game::Poe1, "RateLimitedLeague")
                .await
                .unwrap_err(),
            TradeClientError::RateLimited { wait_secs } if wait_secs >= 12
        ));

        server.abort();
    }

    #[tokio::test]
    async fn fetch_catalog_bytes_retries_401_with_cookie_and_maps_rejected_401_to_session_required()
    {
        let saw_cookie = Arc::new(AtomicUsize::new(0));
        let saw_unauth = Arc::new(AtomicUsize::new(0));
        let saw_cookie_route = Arc::clone(&saw_cookie);
        let saw_unauth_route = Arc::clone(&saw_unauth);
        let app = Router::new().route(
            "/api/trade/data/stats",
            get(move |headers: axum::http::HeaderMap| {
                let seen_cookie = Arc::clone(&saw_cookie_route);
                let seen_unauth = Arc::clone(&saw_unauth_route);
                async move {
                    if headers.get(COOKIE).is_none() {
                        seen_unauth.fetch_add(1, Ordering::SeqCst);
                    }
                    if headers
                        .get(COOKIE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.contains("POESESSID=good"))
                    {
                        seen_cookie.fetch_add(1, Ordering::SeqCst);
                        return (StatusCode::OK, Json(json!({ "result": [] }))).into_response();
                    }
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": { "message": "Unauthorized" } })),
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let no_cookie_client = TradeClient::with_origin(&origin, "").unwrap();
        assert_eq!(
            no_cookie_client
                .fetch_catalog_bytes(Game::Poe1, TradeCatalogKind::Stats, None)
                .await
                .unwrap_err(),
            TradeClientError::SessionRequired
        );

        let bad_client = TradeClient::with_origin(&origin, "expired").unwrap();
        assert_eq!(
            bad_client
                .fetch_catalog_bytes(Game::Poe1, TradeCatalogKind::Stats, None)
                .await
                .unwrap_err(),
            TradeClientError::SessionRequired
        );

        let unauth_before_ok = saw_unauth.load(Ordering::SeqCst);
        let ok_client = TradeClient::with_origin(&origin, "good").unwrap();
        assert!(
            ok_client
                .fetch_catalog_bytes(Game::Poe1, TradeCatalogKind::Stats, None)
                .await
                .is_ok()
        );
        assert_eq!(saw_unauth.load(Ordering::SeqCst), unauth_before_ok + 1);
        assert_eq!(saw_cookie.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn trade_client_does_not_follow_redirects_and_caps_response_size() {
        let redirect_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&redirect_hits);

        let app = Router::new()
            .route(
                "/api/trade/data/stats",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(reqwest::header::LOCATION, "/evil-redirect")],
                    )
                }),
            )
            .route(
                "/evil-redirect",
                get(move || {
                    let hits = Arc::clone(&hits_clone);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        r#"{"result":[]}"#
                    }
                }),
            )
            .route("/oversized", get(|| async { "y".repeat(256) }))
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
                                std::task::Poll::Ready(Some(Ok(vec![b'z'; 32])))
                            }
                        }
                    }
                    axum::body::Body::from_stream(FixedChunks(4))
                }),
            )
            .route(
                "/huge-error",
                get(|| async {
                    (
                        StatusCode::BAD_GATEWAY,
                        "E".repeat(MAX_TRADE_ERROR_BYTES + 1024),
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = TradeClient::with_origin(&origin, "secret-cookie").unwrap();
        let err = client
            .fetch_catalog_bytes(Game::Poe1, TradeCatalogKind::Stats, None)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            TradeClientError::HttpStatus { status: 302, .. }
        ));
        assert_eq!(redirect_hits.load(Ordering::SeqCst), 0);

        // Content-Length fast-reject path.
        let raw_resp = client
            .http
            .get(format!("{origin}/oversized"))
            .send()
            .await
            .unwrap();
        let cap_err = read_bounded_trade_bytes(raw_resp, 64).await.unwrap_err();
        assert!(matches!(cap_err, TradeClientError::Transport(_)));

        // Streaming chunk accumulation cap path (no Content-Length header).
        let stream_resp = client
            .http
            .get(format!("{origin}/oversized-stream"))
            .send()
            .await
            .unwrap();
        assert_eq!(stream_resp.content_length(), None);
        let stream_err = read_bounded_trade_bytes(stream_resp, 64).await.unwrap_err();
        assert!(matches!(stream_err, TradeClientError::Transport(_)));

        // Oversized non-2xx error body truncates instead of losing the HTTP status code.
        let err_resp = client
            .http
            .get(format!("{origin}/huge-error"))
            .send()
            .await
            .unwrap();
        let status_err = read_trade_response_text(err_resp, 0, true)
            .await
            .unwrap_err();
        assert!(matches!(
            status_err,
            TradeClientError::HttpStatus { status: 502, .. }
        ));

        server.abort();
    }

    #[test]
    fn classify_session_check_status_and_body_handle_all_outcomes() {
        assert_eq!(
            classify_session_check_status(StatusCode::OK, None, 0),
            Ok(())
        );
        assert_eq!(
            classify_session_check_status(StatusCode::UNAUTHORIZED, None, 0),
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            classify_session_check_status(StatusCode::FORBIDDEN, None, 0),
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            classify_session_check_status(StatusCode::FOUND, None, 0),
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            classify_session_check_status(StatusCode::TOO_MANY_REQUESTS, Some(45), 10),
            Err(TradeClientError::RateLimited { wait_secs: 45 })
        );
        assert_eq!(
            classify_session_check_status(StatusCode::TOO_MANY_REQUESTS, None, 0),
            Err(TradeClientError::RateLimited {
                wait_secs: FALLBACK_429_COOLDOWN_SECS,
            })
        );
        assert!(matches!(
            classify_session_check_status(StatusCode::SERVICE_UNAVAILABLE, None, 0),
            Err(TradeClientError::HttpStatus { status: 503, .. })
        ));

        assert_eq!(classify_session_check_body(r#"{"result":[]}"#), Ok(()));
        assert_eq!(
            classify_session_check_body(r#"{"error":null,"result":[]}"#),
            Ok(())
        );
        assert!(matches!(
            classify_session_check_body("{}"),
            Err(TradeClientError::Decode(_))
        ));
        assert!(matches!(
            classify_session_check_body("[]"),
            Err(TradeClientError::Decode(_))
        ));
        assert!(matches!(
            classify_session_check_body("null"),
            Err(TradeClientError::Decode(_))
        ));
        assert_eq!(
            classify_session_check_body("<!DOCTYPE html><html>Login</html>"),
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            classify_session_check_body(r#"{"error":{"code":8,"message":"Unauthorized"}}"#),
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            classify_session_check_body(r#"{"error":{"code":1,"message":"Maintenance"}}"#),
            Err(TradeClientError::Rejected("Maintenance".to_owned()))
        );
        assert!(matches!(
            classify_session_check_body("   "),
            Err(TradeClientError::Decode(_))
        ));
        assert!(matches!(
            classify_session_check_body("not-json"),
            Err(TradeClientError::Decode(_))
        ));

        let sensitive_cookie = build_session_cookie_header("secret-token")
            .unwrap()
            .unwrap();
        assert!(sensitive_cookie.is_sensitive());
    }

    #[tokio::test]
    async fn verify_session_id_checks_status_codes_and_never_follows_redirects() {
        let client_no_session = TradeClient::with_origin("https://trade.invalid", "").unwrap();
        assert_eq!(
            client_no_session.verify_session_id("   ").await,
            Err(TradeClientError::MissingSession)
        );
        assert!(matches!(
            client_no_session.verify_session_id("bad cookie").await,
            Err(TradeClientError::InvalidSessionId(_))
        ));

        let redirect_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&redirect_hits);
        let app = Router::new()
            .route(
                "/api/trade/ignore",
                get(|headers: axum::http::HeaderMap| async move {
                    let cookie = headers.get(COOKIE).and_then(|v| v.to_str().ok());
                    let xhr = headers
                        .get("x-requested-with")
                        .and_then(|v| v.to_str().ok());
                    if xhr != Some("XMLHttpRequest") {
                        return (
                            StatusCode::BAD_REQUEST,
                            HeaderMap::new(),
                            r#"{"error":{"message":"missing xhr"}}"#,
                        );
                    }
                    match cookie {
                        Some("POESESSID=valid-cookie") => {
                            (StatusCode::OK, HeaderMap::new(), r#"{"result":[]}"#)
                        }
                        Some("POESESSID=expired-401") => (
                            StatusCode::UNAUTHORIZED,
                            HeaderMap::new(),
                            r#"{"error":{"code":8,"message":"Unauthorized"}}"#,
                        ),
                        Some("POESESSID=forbidden-403") => (
                            StatusCode::FORBIDDEN,
                            HeaderMap::new(),
                            r#"{"error":{"code":6,"message":"Forbidden"}}"#,
                        ),
                        Some("POESESSID=redirect-302") => {
                            let mut h = HeaderMap::new();
                            h.insert(
                                reqwest::header::LOCATION,
                                HeaderValue::from_static("/login"),
                            );
                            (StatusCode::FOUND, h, "")
                        }
                        _ => (StatusCode::UNAUTHORIZED, HeaderMap::new(), ""),
                    }
                }),
            )
            .route(
                "/login",
                get(move || {
                    let hits = Arc::clone(&hits_clone);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        "<html>Login</html>"
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = TradeClient::with_origin(&origin, "").unwrap();
        assert_eq!(client.verify_session_id("valid-cookie").await, Ok(()));
        assert_eq!(
            client.verify_session_id("expired-401").await,
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            client.verify_session_id("forbidden-403").await,
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(
            client.verify_session_id("redirect-302").await,
            Err(TradeClientError::SessionRequired)
        );
        assert_eq!(redirect_hits.load(Ordering::SeqCst), 0);

        server.abort();
    }

    #[tokio::test]
    async fn verify_session_id_persists_429_cooldown_across_calls() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let app = Router::new().route(
            "/api/trade/ignore",
            get(move || {
                let hits = Arc::clone(&hits_clone);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let mut h = HeaderMap::new();
                    h.insert("x-rate-limit-rules", HeaderValue::from_static("Account"));
                    h.insert("x-rate-limit-account", HeaderValue::from_static("5:10:60"));
                    h.insert(
                        "x-rate-limit-account-state",
                        HeaderValue::from_static("6:10:22"),
                    );
                    h.insert(RETRY_AFTER, HeaderValue::from_static("22"));
                    (StatusCode::TOO_MANY_REQUESTS, h, "")
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let persistent_client = TradeClient::with_origin(&origin, "").unwrap();
        assert_eq!(
            persistent_client.verify_session_id("rate-429").await,
            Err(TradeClientError::RateLimited { wait_secs: 22 })
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Second check fails fast from persisted session_bucket without hitting server.
        assert!(matches!(
            persistent_client.verify_session_id("other-cookie").await,
            Err(TradeClientError::RateLimited { wait_secs }) if wait_secs >= 1
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        server.abort();
    }
}

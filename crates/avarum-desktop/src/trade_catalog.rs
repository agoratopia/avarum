//! Client-side static GGG trade catalog loader with local disk caching,
//! per-game in-flight coalescing, and conditional `If-None-Match` (`304`)
//! refreshes directly against `www.pathofexile.com`.
//!
//! Resolution order per game:
//! 1. Local disk cache (`%APPDATA%\Avarum\trade_catalog_<game>.json`) for
//!    instant startup before any network call completes.
//! 2. If the cache is missing, incomplete (outside the short partial-outage
//!    backoff), older than [`CATALOG_REFRESH_TTL_SECS`], or `force_refresh` is
//!    requested, fetch `/api/trade[2]/data/{stats,items,static}` directly via
//!    [`TradeClient`] using any cached `ETag`s (`If-None-Match` -> `304`).
//! 3. During normal loads (`force_refresh = false`), if GGG is unreachable or rate-limited,
//!    retain any usable stale local disk cache so mod filtering stays operational offline
//!    while surfacing the underlying error in [`ResolvedTradeCatalog::refresh_error`].

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use avarum_core::Game;
use avarum_core::price_check::{TradeCatalogKind, TradeCatalogResponse};
use avarum_core::trade_query::StatIndex;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::config::default_config_path;
use crate::trade_client::{TradeClient, TradeClientError};

/// Maximum age (seconds) of a locally cached trade catalog before
/// `avarum-desktop` refreshes it conditionally from `www.pathofexile.com`.
pub const CATALOG_REFRESH_TTL_SECS: i64 = 6 * 3_600;

/// Minimum wait (seconds) before re-attempting a full catalog refresh after a
/// secondary endpoint (`items` or `static`) failed while `stats` succeeded.
pub const PARTIAL_REFRESH_COOLDOWN_SECS: u64 = 600;

/// Minimum sleep duration (seconds) between scheduled background catalog refreshes.
const MIN_BACKGROUND_REFRESH_SECS: i64 = 60;

static TMP_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);
static GAME_FETCH_LOCKS: OnceLock<[Arc<AsyncMutex<()>>; 2]> = OnceLock::new();
static PARTIAL_RETRY_DEADLINES: OnceLock<Mutex<HashMap<PathBuf, Instant>>> = OnceLock::new();

fn game_fetch_lock(game: Game) -> Arc<AsyncMutex<()>> {
    let locks = GAME_FETCH_LOCKS
        .get_or_init(|| [Arc::new(AsyncMutex::new(())), Arc::new(AsyncMutex::new(()))]);
    let idx = match game {
        Game::Poe1 => 0,
        Game::Poe2 => 1,
    };
    Arc::clone(&locks[idx])
}

fn partial_retry_active(path: &Path, now: Instant) -> bool {
    let map = PARTIAL_RETRY_DEADLINES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match guard.get(path).copied() {
        Some(until) if now < until => true,
        Some(_) => {
            guard.remove(path);
            false
        }
        None => false,
    }
}

fn set_partial_retry_cooldown(path: &Path, active: bool) {
    let map = PARTIAL_RETRY_DEADLINES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if active {
        if let Some(until) =
            Instant::now().checked_add(Duration::from_secs(PARTIAL_REFRESH_COOLDOWN_SECS))
        {
            guard.insert(path.to_path_buf(), until);
        }
    } else {
        guard.remove(path);
    }
}

/// On-disk cache envelope storing the normalized [`TradeCatalogResponse`]
/// flattened at top level alongside optional per-endpoint `ETag`s for
/// backwards-compatible conditional refreshes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedTradeCatalogFile {
    #[serde(flatten)]
    catalog: TradeCatalogResponse,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    etags: BTreeMap<TradeCatalogKind, String>,
}

/// Result of resolving a game's static trade catalog.
#[derive(Debug, Clone)]
pub struct ResolvedTradeCatalog {
    /// Non-empty normalized trade catalog payload.
    pub catalog: Arc<TradeCatalogResponse>,
    /// Precompiled [`StatIndex`] ready for mod matching.
    pub stat_index: Arc<StatIndex>,
    /// `true` when new catalog content was fetched from GGG (at least one
    /// endpoint returned `200 OK`); `false` for fresh disk cache hits,
    /// `304 Not Modified` refreshes, or stale-cache fallbacks.
    pub content_changed: bool,
    /// Present when GGG refresh failed and a stale local disk cache was
    /// returned as a fallback, so background loops can back off properly.
    pub refresh_error: Option<TradeCatalogLoadError>,
}

/// Failure when neither direct GGG trade data nor local disk cache can provide
/// a non-empty stat catalog.
#[derive(Debug, Clone)]
pub struct TradeCatalogLoadError {
    /// Human-readable diagnostic summary.
    pub message: String,
    /// Whether retrying immediately on a short backoff makes sense.
    pub retryable: bool,
    /// Minimum wait advised by GGG (e.g. from HTTP `429 Retry-After`), if any.
    pub retry_after: Option<Duration>,
    /// `true` when GGG rejected or required `POESESSID` (`401`/`403`).
    pub session_required: bool,
}

impl TradeCatalogLoadError {
    /// Returns a plain, actionable user-facing sentence suitable for UI notifications.
    #[must_use]
    pub fn user_message(&self) -> String {
        self.message.clone()
    }
}

impl std::fmt::Display for TradeCatalogLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Resolves the platform-standard local cache file for `game`'s trade catalog
/// alongside `config.json`.
pub fn default_trade_catalog_cache_path(game: Game) -> PathBuf {
    let filename = format!("trade_catalog_{}.json", game.as_str());
    let cfg_path = default_config_path();
    match cfg_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join(filename),
        None => PathBuf::from(filename),
    }
}

fn load_cached_file(path: &Path, expected_game: Game) -> Option<CachedTradeCatalogFile> {
    let bytes = fs::read(path).ok()?;
    let cached: CachedTradeCatalogFile = serde_json::from_slice(&bytes).ok()?;
    if cached.catalog.game != expected_game || cached.catalog.stats.is_empty() {
        return None;
    }
    Some(cached)
}

/// Atomically persists `cached` to `path` via a unique CSPRNG temporary file
/// created with `OpenOptions::create_new(true)`, `sync_all`, and rename,
/// removing the temporary file if any step fails.
fn save_cached_file(path: &Path, cached: &CachedTradeCatalogFile) -> Result<(), io::Error> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(cached)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let tmp = crate::local_path::create_and_write_unique_temp(
        path,
        "trade-catalog.json",
        &TMP_WRITE_SEQ,
        &bytes,
        false,
    )?;
    if let Err(err) = crate::local_path::rename_replacing_with_retry(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Reads a cached [`TradeCatalogResponse`] from `path` without compiling its
/// [`StatIndex`], validating `expected_game` and non-empty `stats`.
pub fn load_cached_trade_catalog(path: &Path, expected_game: Game) -> Option<TradeCatalogResponse> {
    load_cached_file(path, expected_game).map(|c| c.catalog)
}

/// Loads and compiles a cached [`ResolvedTradeCatalog`] from `path` in a single
/// pass if it exists, matches `expected_game`, and contains at least one
/// indexable stat entry.
pub fn load_cached_resolved_trade_catalog(
    path: &Path,
    expected_game: Game,
) -> Option<ResolvedTradeCatalog> {
    let catalog = load_cached_trade_catalog(path, expected_game)?;
    let stat_index = StatIndex::from_catalog(&catalog);
    if stat_index.is_empty() {
        return None;
    }
    Some(ResolvedTradeCatalog {
        catalog: Arc::new(catalog),
        stat_index: Arc::new(stat_index),
        content_changed: false,
        refresh_error: None,
    })
}

/// Persists `catalog` atomically to `path`, creating parent directories as needed
/// and cleaning up any temporary file if writing or renaming fails.
///
/// # Errors
/// Returns [`io::Error`] if directory creation, serialization, or atomic rename fails.
#[cfg(test)]
pub fn save_cached_trade_catalog(
    path: &Path,
    catalog: &TradeCatalogResponse,
) -> Result<(), io::Error> {
    save_cached_file(
        path,
        &CachedTradeCatalogFile {
            catalog: catalog.clone(),
            etags: BTreeMap::new(),
        },
    )
}

/// Returns `true` when `catalog` has a timestamp younger than [`CATALOG_REFRESH_TTL_SECS`].
pub fn is_catalog_fresh(catalog: &TradeCatalogResponse, now_unix: i64) -> bool {
    catalog.updated_at.is_some_and(|ts| {
        let age = now_unix.saturating_sub(ts);
        (0..CATALOG_REFRESH_TTL_SECS).contains(&age)
    })
}

/// Computes how long a long-running background task should sleep before the
/// next conditional refresh of `catalog` (remaining 6-hour TTL clamped to
/// `[60s, CATALOG_REFRESH_TTL_SECS]` for complete catalogs, or
/// [`PARTIAL_REFRESH_COOLDOWN_SECS`] for partial catalogs).
pub fn next_catalog_refresh_delay(catalog: &TradeCatalogResponse, now_unix: i64) -> Duration {
    let Some(ts) = catalog.updated_at else {
        return Duration::from_secs(PARTIAL_REFRESH_COOLDOWN_SECS);
    };
    let remaining = ts
        .saturating_add(CATALOG_REFRESH_TTL_SECS)
        .saturating_sub(now_unix)
        .clamp(MIN_BACKGROUND_REFRESH_SECS, CATALOG_REFRESH_TTL_SECS);
    Duration::from_secs(u64::try_from(remaining).unwrap_or(60))
}

/// Warms a [`StatIndex`] from the local disk cache on a blocking worker thread
/// so startup and game switches never stall the UI thread.
pub async fn load_cached_stat_index_async(game: Game) -> Option<Arc<StatIndex>> {
    let path = default_trade_catalog_cache_path(game);
    tokio::task::spawn_blocking(move || {
        load_cached_resolved_trade_catalog(&path, game).map(|r| r.stat_index)
    })
    .await
    .ok()
    .flatten()
}

async fn load_cached_file_async(path: PathBuf, game: Game) -> Option<CachedTradeCatalogFile> {
    tokio::task::spawn_blocking(move || load_cached_file(&path, game))
        .await
        .ok()
        .flatten()
}

async fn compile_stat_index_async(catalog: Arc<TradeCatalogResponse>) -> Arc<StatIndex> {
    tokio::task::spawn_blocking(move || Arc::new(StatIndex::from_catalog(&catalog)))
        .await
        .unwrap_or_else(|_| Arc::new(StatIndex::default()))
}

/// Persists `cached` on a blocking thread while holding the per-game fetch lock
/// guard so cancelling the caller future mid-write can never race with a newer
/// writer overwriting the cache file out of order.
async fn save_cached_file_async(
    path: PathBuf,
    cached: CachedTradeCatalogFile,
    game: Game,
    guard: OwnedMutexGuard<()>,
) {
    let res = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        save_cached_file(&path, &cached)
    })
    .await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::warn!(%game, error = %err, "failed to persist trade catalog cache");
        }
        Err(err) => {
            tracing::warn!(%game, error = %err, "trade catalog cache write task aborted");
        }
    }
}

async fn resolve_compiled_catalog(
    catalog: Arc<TradeCatalogResponse>,
    content_changed: bool,
    refresh_error: Option<TradeCatalogLoadError>,
) -> Option<ResolvedTradeCatalog> {
    let idx = compile_stat_index_async(Arc::clone(&catalog)).await;
    if idx.is_empty() {
        return None;
    }
    Some(ResolvedTradeCatalog {
        catalog,
        stat_index: idx,
        content_changed,
        refresh_error,
    })
}

fn build_load_error(
    trade_configured: bool,
    direct_err: Option<&TradeClientError>,
) -> TradeCatalogLoadError {
    let retry_after = match direct_err {
        Some(TradeClientError::RateLimited { wait_secs }) => {
            Some(Duration::from_secs((*wait_secs).max(1)))
        }
        _ => None,
    };
    let retryable = trade_configured
        && !matches!(
            direct_err,
            Some(TradeClientError::InvalidOrigin(_) | TradeClientError::InvalidSessionId(_))
        );
    let message = match direct_err {
        Some(de) => de.user_message(),
        None if !trade_configured => "Trade client is not configured.".to_owned(),
        None => "Trade stat catalog returned no entries.".to_owned(),
    };
    let session_required = matches!(direct_err, Some(TradeClientError::SessionRequired));
    TradeCatalogLoadError {
        message,
        retryable,
        retry_after,
        session_required,
    }
}

/// Fetches directly from GGG, retrying once without the `Stats` `ETag` if a
/// conditional `304` echoed back unindexable cached stats, and returns the
/// compiled catalog together with updated `ETag`s and completeness flag.
async fn fetch_and_compile_direct(
    tc: &TradeClient,
    game: Game,
    prev_catalog: Option<&TradeCatalogResponse>,
    prev_etags: &BTreeMap<TradeCatalogKind, String>,
) -> Result<
    Option<(
        ResolvedTradeCatalog,
        BTreeMap<TradeCatalogKind, String>,
        bool,
    )>,
    TradeClientError,
> {
    let had_stats_etag = prev_etags.contains_key(&TradeCatalogKind::Stats);
    let fetched = tc
        .fetch_trade_catalog(game, prev_catalog, prev_etags)
        .await?;
    let cat = Arc::new(fetched.catalog);
    if let Some(resolved) =
        resolve_compiled_catalog(Arc::clone(&cat), !fetched.all_not_modified, None).await
    {
        return Ok(Some((resolved, fetched.etags, fetched.complete)));
    }
    if had_stats_etag
        && (fetched.all_not_modified || prev_catalog.is_some_and(|prev| prev.stats == cat.stats))
    {
        let mut retry_etags = fetched.etags;
        retry_etags.remove(&TradeCatalogKind::Stats);
        let retry = tc
            .fetch_trade_catalog(game, Some(cat.as_ref()), &retry_etags)
            .await?;
        let retry_cat = Arc::new(retry.catalog);
        if let Some(resolved) = resolve_compiled_catalog(Arc::clone(&retry_cat), true, None).await {
            return Ok(Some((resolved, retry.etags, retry.complete)));
        }
    }
    Ok(None)
}

/// Resolves a non-empty trade catalog for `game`, coalescing concurrent loads
/// per game and compiling [`StatIndex`] at most once on a blocking worker.
///
/// Checks the local disk cache first (returning immediately when fresh or inside
/// a short partial-outage cooldown while `force_refresh` is `false`), then
/// performs a conditional `If-None-Match` refresh directly against GGG
/// `/api/trade[2]/data/*` via `trade`, and finally falls back to any stale local
/// disk cache during normal loads (recording the fetch error in
/// [`ResolvedTradeCatalog::refresh_error`]).
///
/// # Errors
/// Returns [`TradeCatalogLoadError`] when no source yields a non-empty catalog
/// (or when a `force_refresh` request against GGG fails).
pub async fn load_or_fetch_trade_catalog(
    trade: Option<&TradeClient>,
    game: Game,
    cache_path: &Path,
    force_refresh: bool,
) -> Result<ResolvedTradeCatalog, TradeCatalogLoadError> {
    let guard = game_fetch_lock(game).lock_owned().await;

    let now_unix = Utc::now().timestamp();
    let disk_cached = load_cached_file_async(cache_path.to_path_buf(), game).await;
    let mut cached_stats_unindexable = false;

    if !force_refresh
        && let Some(cached) = disk_cached.as_ref()
        && (is_catalog_fresh(&cached.catalog, now_unix)
            || (cached.catalog.updated_at.is_none()
                && partial_retry_active(cache_path, Instant::now())))
    {
        if let Some(resolved) =
            resolve_compiled_catalog(Arc::new(cached.catalog.clone()), false, None).await
        {
            if let Some(tc) = trade {
                tc.set_currency_catalog(game, &resolved.catalog.currencies);
            }
            return Ok(resolved);
        }
        cached_stats_unindexable = true;
    }

    let mut direct_err: Option<TradeClientError> = None;
    if let Some(tc) = trade {
        let prev_catalog = disk_cached.as_ref().map(|c| &c.catalog);
        let mut prev_etags = disk_cached.as_ref().map_or_default(|c| c.etags.clone());
        if cached_stats_unindexable {
            prev_etags.remove(&TradeCatalogKind::Stats);
        }
        match fetch_and_compile_direct(tc, game, prev_catalog, &prev_etags).await {
            Ok(Some((resolved, etags, complete))) => {
                set_partial_retry_cooldown(cache_path, !complete);
                let file = CachedTradeCatalogFile {
                    catalog: (*resolved.catalog).clone(),
                    etags,
                };
                save_cached_file_async(cache_path.to_path_buf(), file, game, guard).await;
                tc.set_currency_catalog(game, &resolved.catalog.currencies);
                return Ok(resolved);
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%game, error = %err, "direct GGG trade catalog fetch failed");
                direct_err = Some(err);
            }
        }
    }

    let load_err = build_load_error(trade.is_some(), direct_err.as_ref());

    // Fall back to a stale disk cache during normal loads rather than disabling mod filtering,
    // attaching `refresh_error` so background refresh loops honor backoff / `retry_after`.
    if !force_refresh
        && !cached_stats_unindexable
        && let Some(cached) = disk_cached
        && let Some(resolved) =
            resolve_compiled_catalog(Arc::new(cached.catalog), false, Some(load_err.clone())).await
    {
        if let Some(tc) = trade {
            tc.set_currency_catalog(game, &resolved.catalog.currencies);
        }
        return Ok(resolved);
    }

    Err(load_err)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use avarum_core::price_check::{
        TradeCurrencyEntry, TradeItemEntry, TradeStatEntry, TradeStatGroup,
    };
    use axum::http::header::{ETAG, IF_NONE_MATCH};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;

    fn sample_catalog(game: Game, updated_at: Option<i64>, id: &str) -> TradeCatalogResponse {
        TradeCatalogResponse {
            game,
            updated_at,
            stats: vec![TradeStatGroup {
                label: "Explicit".to_owned(),
                entries: vec![TradeStatEntry {
                    id: id.to_owned(),
                    text: "+# to maximum Life".to_owned(),
                    stat_type: "explicit".to_owned(),
                    options: Vec::new(),
                }],
            }],
            items: vec![TradeItemEntry {
                base_type: "Iron Cuirass".to_owned(),
                name: None,
                category: "Armour".to_owned(),
                unique: false,
                disc: None,
            }],
            currencies: vec![TradeCurrencyEntry {
                id: "exalted".to_owned(),
                text: "Exalted Orb".to_owned(),
            }],
        }
    }

    fn temp_cache_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("avarum-cat-test-{name}-{nanos}-{seq}"))
            .join("trade_catalog_poe2.json")
    }

    #[test]
    fn disk_cache_round_trips_legacy_and_etag_files_and_computes_refresh_delay() {
        let path = temp_cache_path("roundtrip");
        let now = Utc::now().timestamp();
        let cat = sample_catalog(Game::Poe2, Some(now - 60), "explicit.stat_life");

        // Legacy file written directly as raw `TradeCatalogResponse` (no `etags` key) still loads.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&cat).unwrap()).unwrap();

        let loaded = load_cached_resolved_trade_catalog(&path, Game::Poe2).unwrap();
        assert_eq!(*loaded.catalog, cat);
        assert!(!loaded.stat_index.is_empty());
        assert!(!loaded.content_changed);
        assert!(loaded.refresh_error.is_none());
        assert!(is_catalog_fresh(&loaded.catalog, now));
        assert!(!is_catalog_fresh(
            &loaded.catalog,
            now + CATALOG_REFRESH_TTL_SECS + 10
        ));
        assert!(load_cached_resolved_trade_catalog(&path, Game::Poe1).is_none());

        assert_eq!(
            next_catalog_refresh_delay(&cat, now),
            Duration::from_secs(u64::try_from(CATALOG_REFRESH_TTL_SECS - 60).unwrap())
        );
        assert_eq!(
            next_catalog_refresh_delay(&cat, now + CATALOG_REFRESH_TTL_SECS + 500),
            Duration::from_secs(60)
        );
        // Future `updated_at` (e.g. clock step backward) clamps to `CATALOG_REFRESH_TTL_SECS`.
        let future_cat = sample_catalog(Game::Poe2, Some(now + 86_400), "explicit.stat_life");
        assert_eq!(
            next_catalog_refresh_delay(&future_cat, now),
            Duration::from_secs(u64::try_from(CATALOG_REFRESH_TTL_SECS).unwrap())
        );
        let partial = sample_catalog(Game::Poe2, None, "explicit.stat_life");
        assert_eq!(
            next_catalog_refresh_delay(&partial, now),
            Duration::from_secs(PARTIAL_REFRESH_COOLDOWN_SECS)
        );

        // Writing with ETags round-trips both catalog and ETag map cleanly.
        let mut etags = BTreeMap::new();
        etags.insert(TradeCatalogKind::Stats, "\"s1\"".to_owned());
        save_cached_file(
            &path,
            &CachedTradeCatalogFile {
                catalog: cat.clone(),
                etags: etags.clone(),
            },
        )
        .unwrap();
        let with_etags = load_cached_file(&path, Game::Poe2).unwrap();
        assert_eq!(with_etags.catalog, cat);
        assert_eq!(with_etags.etags, etags);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn fresh_disk_cache_skips_ggg_and_stale_refresh_uses_etag_304() {
        let stats_200 = Arc::new(AtomicUsize::new(0));
        let stats_304 = Arc::new(AtomicUsize::new(0));
        let stats_200_route = Arc::clone(&stats_200);
        let stats_304_route = Arc::clone(&stats_304);

        let ggg_app = Router::new()
            .route(
                "/api/trade2/data/stats",
                get(move |headers: HeaderMap| {
                    let c200 = Arc::clone(&stats_200_route);
                    let c304 = Arc::clone(&stats_304_route);
                    async move {
                        if headers
                            .get(IF_NONE_MATCH)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|v| v == "\"stats-v1\"")
                        {
                            c304.fetch_add(1, Ordering::SeqCst);
                            return (StatusCode::NOT_MODIFIED, [(ETAG, "\"stats-v1\"")], "")
                                .into_response();
                        }
                        c200.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        (
                            StatusCode::OK,
                            [
                                (ETAG.as_str(), "\"stats-v1\""),
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "30:10:60"),
                                ("x-rate-limit-ip-state", "1:10:0"),
                            ],
                            Json(json!({
                                "result": [{
                                    "id": "explicit",
                                    "label": "Explicit",
                                    "entries": [{
                                        "id": "explicit.stat_life",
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
                "/api/trade2/data/items",
                get(|headers: HeaderMap| async move {
                    if headers
                        .get(IF_NONE_MATCH)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v == "\"items-v1\"")
                    {
                        return (StatusCode::NOT_MODIFIED, [(ETAG, "\"items-v1\"")], "")
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        [(ETAG, "\"items-v1\"")],
                        Json(json!({
                            "result": [{
                                "label": "Armour",
                                "entries": [{ "type": "Iron Cuirass" }]
                            }]
                        })),
                    )
                        .into_response()
                }),
            )
            .route(
                "/api/trade2/data/static",
                get(|headers: HeaderMap| async move {
                    if headers
                        .get(IF_NONE_MATCH)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v == "\"static-v1\"")
                    {
                        return (StatusCode::NOT_MODIFIED, [(ETAG, "\"static-v1\"")], "")
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        [(ETAG, "\"static-v1\"")],
                        Json(json!({
                            "result": [{
                                "entries": [{ "id": "exalted", "text": "Exalted Orb" }]
                            }]
                        })),
                    )
                        .into_response()
                }),
            );

        let ggg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ggg_addr = ggg_listener.local_addr().unwrap();
        let ggg_server = tokio::spawn(async move {
            let _ = axum::serve(ggg_listener, ggg_app).await;
        });

        let trade_client = TradeClient::with_origin(&format!("http://{ggg_addr}"), "").unwrap();
        let cache_path = temp_cache_path("coalesce-etag-304");

        // Two concurrent cold loads coalesce so GGG is only hit once.
        let (r1, r2) = tokio::join!(
            load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, false),
            load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, false),
        );
        let r1 = r1.unwrap();
        let r2 = r2.unwrap();
        assert!(!r1.stat_index.is_empty());
        assert!(!r2.stat_index.is_empty());
        assert!(r1.content_changed || r2.content_changed);
        assert_eq!(stats_200.load(Ordering::SeqCst), 1);
        assert_eq!(stats_304.load(Ordering::SeqCst), 0);

        // Subsequent normal load within TTL reuses disk cache without hitting GGG.
        let r3 = load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, false)
            .await
            .unwrap();
        assert!(!r3.stat_index.is_empty());
        assert!(!r3.content_changed);
        assert!(r3.refresh_error.is_none());
        assert_eq!(stats_200.load(Ordering::SeqCst), 1);
        assert_eq!(stats_304.load(Ordering::SeqCst), 0);

        // Backdate cached timestamp past TTL -> next load sends If-None-Match, gets 304
        //    (content_changed == false), and bumps `updated_at` so a follow-up load is fresh.
        let mut stale = load_cached_file(&cache_path, Game::Poe2).unwrap();
        stale.catalog.updated_at = Some(Utc::now().timestamp() - (CATALOG_REFRESH_TTL_SECS * 2));
        save_cached_file(&cache_path, &stale).unwrap();

        let r4 = load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, false)
            .await
            .unwrap();
        assert!(!r4.content_changed);
        assert!(r4.refresh_error.is_none());
        assert_eq!(r4.catalog.stats[0].entries[0].id, "explicit.stat_life");
        assert_eq!(stats_200.load(Ordering::SeqCst), 1);
        assert_eq!(stats_304.load(Ordering::SeqCst), 1);
        assert!(is_catalog_fresh(&r4.catalog, Utc::now().timestamp()));

        // Manual force_refresh bypasses the fresh TTL and uses conditional 304.
        let r5 = load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, true)
            .await
            .unwrap();
        assert!(!r5.content_changed);
        assert!(r5.refresh_error.is_none());
        assert_eq!(r5.catalog.stats[0].entries[0].id, "explicit.stat_life");
        assert_eq!(stats_200.load(Ordering::SeqCst), 1);
        assert_eq!(stats_304.load(Ordering::SeqCst), 2);

        ggg_server.abort();
        let _ = fs::remove_dir_all(cache_path.parent().unwrap());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn partial_direct_fetch_preserves_cached_items_etags_and_backs_off() {
        let stats_hits = Arc::new(AtomicUsize::new(0));
        let stats_hits_route = Arc::clone(&stats_hits);

        let cache_path = temp_cache_path("partial-merge");
        let old = Utc::now().timestamp() - (CATALOG_REFRESH_TTL_SECS * 2);
        let prev = sample_catalog(Game::Poe2, Some(old), "explicit.stat_old");
        let mut prev_etags = BTreeMap::new();
        prev_etags.insert(TradeCatalogKind::Stats, "\"stats-old\"".to_owned());
        prev_etags.insert(TradeCatalogKind::Items, "\"items-old\"".to_owned());
        prev_etags.insert(TradeCatalogKind::Static, "\"static-old\"".to_owned());
        save_cached_file(
            &cache_path,
            &CachedTradeCatalogFile {
                catalog: prev,
                etags: prev_etags,
            },
        )
        .unwrap();

        let ggg_app = Router::new()
            .route(
                "/api/trade2/data/stats",
                get(move || {
                    let hits = Arc::clone(&stats_hits_route);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [
                                (ETAG.as_str(), "\"stats-new\""),
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "30:10:60"),
                                ("x-rate-limit-ip-state", "1:10:0"),
                            ],
                            Json(json!({
                                "result": [{
                                    "id": "explicit",
                                    "label": "Explicit",
                                    "entries": [{
                                        "id": "explicit.stat_new",
                                        "text": "+# to maximum Life",
                                        "type": "explicit"
                                    }]
                                }]
                            })),
                        )
                    }
                }),
            )
            .route(
                "/api/trade2/data/items",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/api/trade2/data/static",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );
        let ggg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ggg_addr = ggg_listener.local_addr().unwrap();
        let ggg_server = tokio::spawn(async move {
            let _ = axum::serve(ggg_listener, ggg_app).await;
        });

        let trade_client = TradeClient::with_origin(&format!("http://{ggg_addr}"), "").unwrap();
        let resolved =
            load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, false)
                .await
                .unwrap();

        assert!(resolved.content_changed);
        assert!(resolved.refresh_error.is_none());
        assert_eq!(resolved.catalog.stats[0].entries[0].id, "explicit.stat_new");
        assert_eq!(resolved.catalog.items.len(), 1);
        assert_eq!(resolved.catalog.items[0].base_type, "Iron Cuirass");
        assert_eq!(resolved.catalog.currencies.len(), 1);
        assert!(resolved.catalog.updated_at.is_none());
        assert!(!is_catalog_fresh(&resolved.catalog, Utc::now().timestamp()));

        // Secondary ETags survive the 500 failure and are persisted on disk.
        let persisted = load_cached_file(&cache_path, Game::Poe2).unwrap();
        assert_eq!(
            persisted
                .etags
                .get(&TradeCatalogKind::Stats)
                .map(String::as_str),
            Some("\"stats-new\"")
        );
        assert_eq!(
            persisted
                .etags
                .get(&TradeCatalogKind::Items)
                .map(String::as_str),
            Some("\"items-old\"")
        );
        assert_eq!(
            persisted
                .etags
                .get(&TradeCatalogKind::Static)
                .map(String::as_str),
            Some("\"static-old\"")
        );

        // Immediate follow-up normal load respects the partial-outage cooldown instead of hammering GGG.
        let cooled =
            load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, false)
                .await
                .unwrap();
        assert!(!cooled.content_changed);
        assert_eq!(stats_hits.load(Ordering::SeqCst), 1);

        // Manual force_refresh bypasses the partial-outage cooldown.
        let forced =
            load_or_fetch_trade_catalog(Some(&trade_client), Game::Poe2, &cache_path, true)
                .await
                .unwrap();
        assert!(forced.content_changed);
        assert_eq!(stats_hits.load(Ordering::SeqCst), 2);

        set_partial_retry_cooldown(&cache_path, false);
        ggg_server.abort();
        let _ = fs::remove_dir_all(cache_path.parent().unwrap());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn unindexable_cached_stats_recovers_from_both_fresh_and_stale_304_paths() {
        let stats_304_hits = Arc::new(AtomicUsize::new(0));
        let stats_200_hits = Arc::new(AtomicUsize::new(0));
        let c304 = Arc::clone(&stats_304_hits);
        let c200 = Arc::clone(&stats_200_hits);

        let ggg_app = Router::new()
            .route(
                "/api/trade/data/stats",
                get(move |headers: HeaderMap| {
                    let c304 = Arc::clone(&c304);
                    let c200 = Arc::clone(&c200);
                    async move {
                        if headers.get(IF_NONE_MATCH).is_some() {
                            c304.fetch_add(1, Ordering::SeqCst);
                            return (
                                StatusCode::NOT_MODIFIED,
                                [
                                    ("x-rate-limit-rules", "Ip"),
                                    ("x-rate-limit-ip", "30:10:60"),
                                    ("x-rate-limit-ip-state", "1:10:0"),
                                ],
                            )
                                .into_response();
                        }
                        c200.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [
                                (ETAG.as_str(), "\"fixed-v2\""),
                                ("x-rate-limit-rules", "Ip"),
                                ("x-rate-limit-ip", "30:10:60"),
                                ("x-rate-limit-ip-state", "1:10:0"),
                            ],
                            Json(json!({
                                "result": [{
                                    "id": "explicit",
                                    "label": "Explicit",
                                    "entries": [{
                                        "id": "explicit.stat_recovered",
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
                get(|| async {
                    (
                        StatusCode::OK,
                        [(ETAG, "\"items-v2\"")],
                        Json(json!({
                            "result": [{ "label": "Armour", "entries": [{ "type": "Vaal Regalia" }] }]
                        })),
                    )
                }),
            )
            .route(
                "/api/trade/data/static",
                get(|| async {
                    (
                        StatusCode::OK,
                        [(ETAG, "\"static-v2\"")],
                        Json(json!({
                            "result": [{ "entries": [{ "id": "chaos", "text": "Chaos Orb" }] }]
                        })),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, ggg_app).await;
        });
        let tc = TradeClient::with_origin(&format!("http://{addr}"), "").unwrap();

        let now = Utc::now().timestamp();
        let mut etags = BTreeMap::new();
        etags.insert(TradeCatalogKind::Stats, "\"broken-v1\"".to_owned());

        // Case 1: Stale unindexable cache -> first hits conditional 304, then retries unconditionally -> 200.
        let stale_path = temp_cache_path("unindexable-stale-304");
        let broken_stale = TradeCatalogResponse {
            game: Game::Poe1,
            updated_at: Some(now - CATALOG_REFRESH_TTL_SECS * 2),
            stats: vec![TradeStatGroup {
                label: "Broken".to_owned(),
                entries: Vec::new(),
            }],
            items: Vec::new(),
            currencies: Vec::new(),
        };
        save_cached_file(
            &stale_path,
            &CachedTradeCatalogFile {
                catalog: broken_stale,
                etags: etags.clone(),
            },
        )
        .unwrap();

        let rec_stale = load_or_fetch_trade_catalog(Some(&tc), Game::Poe1, &stale_path, false)
            .await
            .unwrap();
        assert_eq!(
            rec_stale.catalog.stats[0].entries[0].id,
            "explicit.stat_recovered"
        );
        assert!(rec_stale.content_changed);
        assert_eq!(stats_304_hits.load(Ordering::SeqCst), 1);
        assert_eq!(stats_200_hits.load(Ordering::SeqCst), 1);

        // Case 2: Fresh unindexable cache -> strips Stats ETag upfront and fetches 200 directly.
        let fresh_path = temp_cache_path("unindexable-fresh");
        let broken_fresh = TradeCatalogResponse {
            game: Game::Poe1,
            updated_at: Some(now - 60),
            stats: vec![TradeStatGroup {
                label: "Broken".to_owned(),
                entries: Vec::new(),
            }],
            items: Vec::new(),
            currencies: Vec::new(),
        };
        save_cached_file(
            &fresh_path,
            &CachedTradeCatalogFile {
                catalog: broken_fresh,
                etags,
            },
        )
        .unwrap();

        let rec_fresh = load_or_fetch_trade_catalog(Some(&tc), Game::Poe1, &fresh_path, false)
            .await
            .unwrap();
        assert_eq!(
            rec_fresh.catalog.stats[0].entries[0].id,
            "explicit.stat_recovered"
        );
        assert_eq!(stats_304_hits.load(Ordering::SeqCst), 1);
        assert_eq!(stats_200_hits.load(Ordering::SeqCst), 2);

        server.abort();
        let _ = fs::remove_dir_all(stale_path.parent().unwrap());
        let _ = fs::remove_dir_all(fresh_path.parent().unwrap());
    }

    #[tokio::test]
    async fn handles_network_errors_retry_after_stale_fallback_and_force_refresh_failure() {
        let cache_path = temp_cache_path("errors-stale");

        // No trade client and no disk cache is non-retryable.
        let err_none = load_or_fetch_trade_catalog(None, Game::Poe1, &cache_path, false)
            .await
            .unwrap_err();
        assert!(!err_none.retryable);
        assert!(err_none.retry_after.is_none());

        // 429 from GGG propagates retry_after duration.
        let ggg_429 = Router::new().route(
            "/api/trade/data/stats",
            get(|| async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "75")], "") }),
        );
        let l429 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_429 = l429.local_addr().unwrap();
        let s429 = tokio::spawn(async move {
            let _ = axum::serve(l429, ggg_429).await;
        });
        let tc_429 = TradeClient::with_origin(&format!("http://{addr_429}"), "").unwrap();
        let err_429 = load_or_fetch_trade_catalog(Some(&tc_429), Game::Poe1, &cache_path, false)
            .await
            .unwrap_err();
        assert!(err_429.retryable);
        assert_eq!(err_429.retry_after, Some(Duration::from_secs(75)));

        // Stale cache fallback still carries `refresh_error` (including `retry_after`) for backoff.
        let old = Utc::now().timestamp() - (CATALOG_REFRESH_TTL_SECS * 4);
        let stale = sample_catalog(Game::Poe1, Some(old), "explicit.stat_old");
        save_cached_trade_catalog(&cache_path, &stale).unwrap();
        let fallback_429 =
            load_or_fetch_trade_catalog(Some(&tc_429), Game::Poe1, &cache_path, false)
                .await
                .unwrap();
        assert!(!fallback_429.content_changed);
        assert!(fallback_429.refresh_error.as_ref().is_some_and(|e| {
            e.retryable && e.retry_after.is_some_and(|d| d >= Duration::from_secs(1))
        }));
        s429.abort();

        // 500 from GGG falls back to stale cache on normal load, recording `refresh_error`.
        let ggg_500 = Router::new().route(
            "/api/trade/data/stats",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    [
                        ("x-rate-limit-rules", "Ip"),
                        ("x-rate-limit-ip", "30:10:60"),
                        ("x-rate-limit-ip-state", "1:10:0"),
                    ],
                )
            }),
        );
        let l500 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_500 = l500.local_addr().unwrap();
        let s500 = tokio::spawn(async move {
            let _ = axum::serve(l500, ggg_500).await;
        });
        let tc_500 = TradeClient::with_origin(&format!("http://{addr_500}"), "").unwrap();
        let recovered = load_or_fetch_trade_catalog(Some(&tc_500), Game::Poe1, &cache_path, false)
            .await
            .unwrap();
        assert!(!recovered.content_changed);
        assert!(
            recovered
                .refresh_error
                .as_ref()
                .is_some_and(|e| e.retryable)
        );
        assert_eq!(
            recovered.catalog.stats[0].entries[0].id,
            "explicit.stat_old"
        );

        // Manual force_refresh surfaces the GGG error instead of silently returning stale cache.
        let err_forced = load_or_fetch_trade_catalog(Some(&tc_500), Game::Poe1, &cache_path, true)
            .await
            .unwrap_err();
        assert!(err_forced.retryable);
        assert!(!err_forced.session_required);

        s500.abort();
        let _ = fs::remove_dir_all(cache_path.parent().unwrap());
    }

    #[test]
    fn build_load_error_sets_session_required_only_for_session_errors() {
        let sess = build_load_error(true, Some(&TradeClientError::SessionRequired));
        assert!(sess.session_required);
        assert!(sess.retryable);

        let rl = build_load_error(true, Some(&TradeClientError::RateLimited { wait_secs: 15 }));
        assert!(!rl.session_required);
        assert_eq!(rl.retry_after, Some(Duration::from_secs(15)));

        let none = build_load_error(false, None);
        assert!(!none.session_required);
        assert!(!none.retryable);
        assert!(none.user_message().ends_with('.'));

        let http = build_load_error(
            true,
            Some(&TradeClientError::HttpStatus {
                status: 418,
                message: "teapot".to_owned(),
            }),
        );
        let msg = http.user_message();
        assert!(msg.ends_with('.'));
        assert!(!msg.contains("HTTP"));
        assert!(!msg.contains("418"));
    }

    #[test]
    fn save_cached_file_atomically_replaces_existing_catalog_without_temp_leftovers() {
        let path = temp_cache_path("atomic-replace");
        let dir = path.parent().unwrap();
        let now = Utc::now().timestamp();
        let first = sample_catalog(Game::Poe2, Some(now - 60), "explicit.stat_first");
        let second = sample_catalog(Game::Poe2, Some(now), "explicit.stat_second");

        save_cached_trade_catalog(&path, &first).unwrap();
        save_cached_trade_catalog(&path, &second).unwrap();

        let loaded = load_cached_trade_catalog(&path, Game::Poe2).unwrap();
        assert_eq!(loaded, second);

        let leftover_temps: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
            })
            .collect();
        assert!(leftover_temps.is_empty());

        let _ = fs::remove_dir_all(dir);
    }
}

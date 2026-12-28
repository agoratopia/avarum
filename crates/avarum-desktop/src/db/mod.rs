//! Unified local SQLite WAL persistence layer (`%APPDATA%\Avarum\desktop.db`).
//!
//! Consolidates the seven legacy per-store JSON files (`sessions.json`, `merchant.json`,
//! `flips.json`, `price_history.json`, `orders.json`, `positions.json`, `watchlist.json`)
//! into one WAL-mode SQLite database keyed and indexed by `(game, realm, league)`, with
//! a single serialized FIFO write queue, lossless one-time legacy JSON import, and
//! synchronous shutdown flushing.

pub mod legacy;
pub mod repos;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::str::FromStr;
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::Duration;

use avarum_core::flips::{FlipEntry, ScopeTimeLedger};
use avarum_core::merchant::MerchantEntry;
use avarum_core::orders::{ActiveOrder, OrderHistoryEntry};
use avarum_core::positions::HeldPosition;
use avarum_core::sessions::{
    FarmingPreset, FarmingSession, MapModSnapshot, SessionLootItem, SessionRun,
};
use avarum_core::watchlist::WatchlistRule;
use avarum_core::{Game, Realm};
use sqlx::migrate::{Migration, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{AssertSqlSafe, Pool, SqlSafeStr as _, Sqlite};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};

use crate::price_history::PriceHistoryEntry;

/// Durable pending boss drop prompt persisted in `desktop.db` (`pending_boss_prompts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBossPromptRecord {
    /// Stable prompt deduplication key (`PRIMARY KEY`).
    pub prompt_dedupe_key: String,
    /// Game the completed boss belongs to.
    pub game: Game,
    /// Realm scope (defaults to PC on desktop).
    pub realm: Realm,
    /// Active league name when the boss finished, if known.
    pub league: Option<String>,
    /// Primary inferred encounter identifier slug.
    pub primary_encounter_id: String,
    /// Alternate encounter slugs sharing the same arena.
    pub alternate_encounter_ids: Vec<String>,
    /// Optional zone monster level reported by `Client.txt` / `LatestClient.txt`.
    pub area_level: Option<u8>,
    /// Optional `Client-Safe Instance ID`.
    pub instance_id: Option<String>,
    /// Optional `<area_id>:<seed>` identity.
    pub instance_seed: Option<String>,
    /// Best available instance deduplication key for server idempotency.
    pub instance_key: Option<String>,
    /// Original entry UTC Unix timestamp (seconds).
    pub entered_at: i64,
    /// Elapsed encounter duration in seconds when leaving.
    pub duration_secs: u32,
    /// UTC Unix timestamp (seconds) when this pending prompt was created/updated.
    pub created_at: i64,
}

/// Identifiers for the seven logical stores persisted inside `desktop.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StoreKind {
    /// Farming presets, sessions, runs, and loot (`sessions.json`).
    Sessions,
    /// Merchant Tab sales ledger (`merchant.json`).
    Merchant,
    /// Realized flip & session P&L ledger (`flips.json`).
    Flips,
    /// Price Check item history (`price_history.json`).
    PriceHistory,
    /// Active Faustus resting orders & order history (`orders.json`).
    Orders,
    /// Held directional / swing investment positions (`positions.json`).
    Positions,
    /// Watchlist alert rules (`watchlist.json`).
    Watchlist,
}

impl StoreKind {
    /// All seven logical desktop stores in startup migration order.
    pub const ALL: [Self; 7] = [
        Self::Sessions,
        Self::Merchant,
        Self::Orders,
        Self::Positions,
        Self::Flips,
        Self::PriceHistory,
        Self::Watchlist,
    ];

    /// Stable slug stored in `desktop_meta` (`legacy_migrated:<slug>`).
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Merchant => "merchant",
            Self::Flips => "flips",
            Self::PriceHistory => "price_history",
            Self::Orders => "orders",
            Self::Positions => "positions",
            Self::Watchlist => "watchlist",
        }
    }

    /// Legacy JSON filename imported on first startup.
    #[must_use]
    pub const fn legacy_filename(self) -> &'static str {
        match self {
            Self::Sessions => "sessions.json",
            Self::Merchant => "merchant.json",
            Self::Flips => "flips.json",
            Self::PriceHistory => "price_history.json",
            Self::Orders => "orders.json",
            Self::Positions => "positions.json",
            Self::Watchlist => "watchlist.json",
        }
    }

    /// Human-readable store label used in plain-sentence UI error notices.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Merchant => "merchant ledger",
            Self::Flips => "flip ledger",
            Self::PriceHistory => "price history",
            Self::Orders => "orders",
            Self::Positions => "positions",
            Self::Watchlist => "watchlist",
        }
    }
}

/// Errors produced while opening, migrating, reading, or writing `desktop.db`.
#[derive(Debug, Error)]
pub enum DbError {
    /// Underlying `sqlx` SQLite error.
    #[error("SQLite database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// Embedded `SQLx` schema migration error.
    #[error("SQLite migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// Filesystem I/O error (directory creation, legacy JSON read/rename).
    #[error("Filesystem error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON encoding/decoding error for embedded snapshots or legacy files.
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    /// Invalid domain enum or invariant encountered in stored rows.
    #[error("Invalid stored data: {0}")]
    InvalidData(String),
    /// Background DB worker runtime shut down unexpectedly.
    #[error("Desktop database worker is unavailable")]
    WorkerClosed,
}

impl DbError {
    /// Returns a plain, human-readable sentence suitable for desktop UI banners and toasts.
    #[must_use]
    pub fn user_message(&self, store: Option<StoreKind>) -> String {
        match (self, store) {
            (Self::Io(err), Some(kind)) => match err.kind() {
                std::io::ErrorKind::PermissionDenied => format!(
                    "Permission denied while accessing the {} data.",
                    kind.display_name()
                ),
                _ => format!(
                    "Could not read or save the {} data. Check folder permissions and disk space.",
                    kind.display_name()
                ),
            },
            (Self::Io(err), None) => match err.kind() {
                std::io::ErrorKind::PermissionDenied => {
                    "Permission denied while accessing the local database.".to_owned()
                }
                _ => {
                    "Could not access the local database. Check folder permissions and disk space."
                        .to_owned()
                }
            },
            (Self::Json(_), Some(kind)) => format!(
                "The {} file could not be read because it contains invalid data.",
                kind.display_name()
            ),
            (Self::Json(_), None) => {
                "The local database contains invalid data and could not be read.".to_owned()
            }
            (Self::Migrate(_), None) => {
                "Could not update the local database schema. Check the diagnostic log for details."
                    .to_owned()
            }
            (Self::Migrate(_), Some(kind)) => format!(
                "Could not update the local database schema for {}. Check the diagnostic log for details.",
                kind.display_name()
            ),
            (Self::Sqlx(_) | Self::InvalidData(_), Some(kind)) => format!(
                "Could not read or save the {} in the local database. Check folder permissions and disk space.",
                kind.display_name()
            ),
            (Self::Sqlx(_) | Self::InvalidData(_), None) => {
                "Could not open the local database. Check folder permissions and disk space."
                    .to_owned()
            }
            (Self::WorkerClosed, _) => {
                "The local database is closing and could not complete that save.".to_owned()
            }
        }
    }
}

/// Resolves the platform-standard directory containing `config.json` and `desktop.db`.
#[must_use]
pub fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(appdata).join("avarum");
    }

    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("avarum");
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
    {
        return PathBuf::from(home).join(".config").join("avarum");
    }
    PathBuf::from(".")
}

/// Resolves the platform-standard path for `desktop.db` alongside `config.json`.
#[must_use]
pub fn default_db_path() -> PathBuf {
    default_data_dir().join("desktop.db")
}

/// Outcome of the one-time legacy `*.json` import run on startup.
#[derive(Debug, Clone, Default)]
pub struct LegacyImportReport {
    /// Stores successfully imported from legacy JSON files during this run.
    pub imported: Vec<StoreKind>,
    /// Per-store plain-sentence load errors for corrupt or unreadable legacy JSON files.
    pub errors: HashMap<StoreKind, String>,
}

impl LegacyImportReport {
    /// Returns the startup load error for `kind`, if its legacy JSON file failed to import.
    #[must_use]
    pub fn error_for(&self, kind: StoreKind) -> Option<String> {
        self.errors.get(&kind).cloned()
    }
}

/// Incremental write operation executed sequentially on `desktop.db`'s single writer connection.
#[derive(Debug)]
pub enum DbWriteOp {
    /// Insert or replace a farming strategy preset.
    UpsertPreset(FarmingPreset),
    /// Delete a farming strategy preset by ID.
    DeletePreset(u64),
    /// Transactionally upsert a farming session along with all its runs and loot lines.
    UpsertSession(FarmingSession),
    /// Lightweight timer/run checkpoint update for an active session (15s tick or map transition).
    UpsertSessionTimers {
        /// Target session ID.
        session_id: u64,
        /// Updated non-AFK active map seconds.
        active_map_secs: u64,
        /// Updated non-AFK hideout seconds.
        hideout_secs: u64,
        /// Updated AFK seconds.
        afk_secs: u64,
        /// Updated manual map count.
        manual_map_count: u32,
        /// Updated next run ID counter.
        next_run_id: u64,
        /// Updated overflow instance ID (retained for compatibility).
        last_overflow_instance_id: Option<String>,
        /// Updated overflow instance seed (retained for compatibility).
        last_overflow_instance_seed: Option<String>,
        /// Updated pending map snapshot.
        pending_map_snapshot: Option<MapModSnapshot>,
        /// Recently opened/updated runs to upsert without touching older runs or loot.
        touched_runs: Vec<SessionRun>,
    },
    /// Delete a farming session (cascades to its runs and loot).
    DeleteSession(u64),
    /// Upsert one loot line in `session_id` and update `sessions.next_loot_id`.
    UpsertSessionLoot {
        /// Owning session ID.
        session_id: u64,
        /// Updated `next_loot_id` counter.
        next_loot_id: u64,
        /// Loot line to insert or replace.
        item: SessionLootItem,
    },
    /// Batch-upsert loot lines in `session_id` and update `sessions.next_loot_id`.
    UpsertSessionLootBatch {
        /// Owning session ID.
        session_id: u64,
        /// Updated `next_loot_id` counter.
        next_loot_id: u64,
        /// Loot lines to insert or replace.
        items: Vec<SessionLootItem>,
    },
    /// Delete one loot line from `session_id`.
    DeleteSessionLoot {
        /// Owning session ID.
        session_id: u64,
        /// Loot line ID.
        loot_id: u64,
    },
    /// Insert or replace one Merchant Tab entry.
    UpsertMerchantEntry(MerchantEntry),
    /// Transactionally insert or replace multiple Merchant Tab entries (trade history import).
    UpsertMerchantEntries(Vec<MerchantEntry>),
    /// Delete a Merchant Tab entry by ID.
    DeleteMerchantEntry(u64),
    /// Persist Merchant Tab repricer settings.
    SetMerchantSettings {
        /// Stale listing threshold in hours.
        stale_threshold_hours: u64,
        /// Over-floor drift percentage threshold.
        floor_drift_pct: f64,
    },
    /// Insert or replace one flip ledger entry.
    UpsertFlip {
        /// Flip entry row.
        entry: FlipEntry,
        /// Optional provenance FK to `merchant_entries.id`.
        source_merchant_id: Option<u64>,
        /// Optional provenance FK to `orders.id`.
        source_order_id: Option<u64>,
        /// Optional provenance FK to `positions.id`.
        source_position_id: Option<u64>,
    },
    /// Delete one flip ledger entry by ID.
    DeleteFlip(u64),
    /// Insert or update hideout/map time for `(game, realm, league)`.
    UpsertFlipScopeTime {
        /// Game scope.
        game: Game,
        /// Realm scope.
        realm: Realm,
        /// League name.
        league: String,
        /// Cumulative active hideout and map seconds.
        time: ScopeTimeLedger,
    },
    /// Delete accumulated hideout/map time for `(game, realm, league)`.
    DeleteFlipScopeTime {
        /// Game scope.
        game: Game,
        /// Realm scope.
        realm: Realm,
        /// League name.
        league: String,
    },
    /// Insert or replace one Price Check history entry.
    UpsertPriceHistory(PriceHistoryEntry),
    /// Transactionally insert or replace multiple Price Check history entries.
    UpsertPriceHistoryBatch(Vec<PriceHistoryEntry>),
    /// Update `live_median_base` on an existing Price Check entry.
    UpdatePriceHistoryLiveMedian {
        /// Entry ID.
        id: u64,
        /// Updated live median in base currency.
        live_median_base: Option<f64>,
    },
    /// Update `starred` on an existing Price Check entry.
    UpdatePriceHistoryStarred {
        /// Entry ID.
        id: u64,
        /// New starred state.
        starred: bool,
    },
    /// Delete one Price Check entry by ID.
    DeletePriceHistory(u64),
    /// Transactionally delete multiple Price Check entries by ID.
    DeletePriceHistoryBatch(Vec<u64>),
    /// Insert or replace one active Faustus order.
    UpsertOrder(ActiveOrder),
    /// Transactionally insert or replace multiple active Faustus orders.
    UpsertOrders(Vec<ActiveOrder>),
    /// Delete one active Faustus order by ID.
    DeleteOrder(u64),
    /// Transactionally remove an active order and archive its history row.
    RemoveOrderWithHistory {
        /// Removed active order ID.
        order_id: u64,
        /// Archived order history snapshot.
        history: OrderHistoryEntry,
    },
    /// Transactionally flip an active order in place and archive the previous leg's history row.
    FlipOrderWithHistory {
        /// Updated active order in the same slot.
        updated_order: ActiveOrder,
        /// Archived snapshot of the flipped leg.
        history: OrderHistoryEntry,
    },
    /// Delete one archived order history row by ID.
    DeleteOrderHistory(u64),
    /// Delete all archived order history rows for `(game, realm, league)`.
    ClearOrderHistoryScope {
        /// Game scope.
        game: Game,
        /// Realm scope.
        realm: Realm,
        /// League name.
        league: String,
    },
    /// Insert or replace one held investment position.
    UpsertPosition(HeldPosition),
    /// Transactionally insert or replace multiple held investment positions.
    UpsertPositions(Vec<HeldPosition>),
    /// Delete one held investment position by ID.
    DeletePosition(u64),
    /// Transactionally delete multiple held investment positions by ID.
    DeletePositions(Vec<u64>),
    /// Insert or replace one watchlist alert rule.
    UpsertWatchlistRule(WatchlistRule),
    /// Transactionally insert or replace multiple watchlist alert rules.
    UpsertWatchlistRules(Vec<WatchlistRule>),
    /// Delete one watchlist alert rule by ID.
    DeleteWatchlistRule(u64),
    /// Insert or replace one pending unlogged boss drop prompt.
    UpsertPendingBossPrompt(PendingBossPromptRecord),
    /// Delete one pending unlogged boss drop prompt by its `prompt_dedupe_key`.
    DeletePendingBossPrompt(String),
    /// Barrier flushing every previously queued write before acknowledging.
    Flush(std_mpsc::SyncSender<()>),
}

impl DbWriteOp {
    const fn store_kind(&self) -> Option<StoreKind> {
        match self {
            Self::UpsertPreset(_)
            | Self::DeletePreset(_)
            | Self::UpsertSession(_)
            | Self::UpsertSessionTimers { .. }
            | Self::DeleteSession(_)
            | Self::UpsertSessionLoot { .. }
            | Self::UpsertSessionLootBatch { .. }
            | Self::DeleteSessionLoot { .. } => Some(StoreKind::Sessions),
            Self::UpsertMerchantEntry(_)
            | Self::UpsertMerchantEntries(_)
            | Self::DeleteMerchantEntry(_)
            | Self::SetMerchantSettings { .. } => Some(StoreKind::Merchant),
            Self::UpsertFlip { .. }
            | Self::DeleteFlip(_)
            | Self::UpsertFlipScopeTime { .. }
            | Self::DeleteFlipScopeTime { .. } => Some(StoreKind::Flips),
            Self::UpsertPriceHistory(_)
            | Self::UpsertPriceHistoryBatch(_)
            | Self::UpdatePriceHistoryLiveMedian { .. }
            | Self::UpdatePriceHistoryStarred { .. }
            | Self::DeletePriceHistory(_)
            | Self::DeletePriceHistoryBatch(_) => Some(StoreKind::PriceHistory),
            Self::UpsertOrder(_)
            | Self::UpsertOrders(_)
            | Self::DeleteOrder(_)
            | Self::RemoveOrderWithHistory { .. }
            | Self::FlipOrderWithHistory { .. }
            | Self::DeleteOrderHistory(_)
            | Self::ClearOrderHistoryScope { .. } => Some(StoreKind::Orders),
            Self::UpsertPosition(_)
            | Self::UpsertPositions(_)
            | Self::DeletePosition(_)
            | Self::DeletePositions(_) => Some(StoreKind::Positions),
            Self::UpsertWatchlistRule(_)
            | Self::UpsertWatchlistRules(_)
            | Self::DeleteWatchlistRule(_) => Some(StoreKind::Watchlist),
            Self::UpsertPendingBossPrompt(_)
            | Self::DeletePendingBossPrompt(_)
            | Self::Flush(_) => None,
        }
    }
}

/// Dedicated background Tokio runtime thread that safely serves synchronous callers
/// (`main()`, `retry_load()`, and Wry shutdown `flush_sync()`) without ever nesting
/// `Runtime::block_on` on an outer Tokio worker thread.
struct DbRuntime {
    handle: tokio::runtime::Handle,
    shutdown_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl DbRuntime {
    fn start() -> Result<Arc<Self>, DbError> {
        let (ready_tx, ready_rx) = std_mpsc::sync_channel::<
            Result<(tokio::runtime::Handle, tokio::sync::oneshot::Sender<()>), String>,
        >(1);

        std::thread::Builder::new()
            .name("avarum-desktop-db".to_owned())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.to_string()));
                        return;
                    }
                };
                let (shut_tx, shut_rx) = tokio::sync::oneshot::channel::<()>();
                let handle = rt.handle().clone();
                if ready_tx.send(Ok((handle, shut_tx))).is_err() {
                    return;
                }
                rt.block_on(async move {
                    let _ = shut_rx.await;
                });
            })?;

        match ready_rx.recv() {
            Ok(Ok((handle, shut_tx))) => Ok(Arc::new(Self {
                handle,
                shutdown_tx: Mutex::new(Some(shut_tx)),
            })),
            Ok(Err(msg)) => Err(DbError::Io(std::io::Error::other(msg))),
            Err(_) => Err(DbError::WorkerClosed),
        }
    }

    fn block_on<F, T>(&self, fut: F) -> Result<T, DbError>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = std_mpsc::sync_channel(1);
        self.handle.spawn(async move {
            let out = fut.await;
            let _ = tx.send(out);
        });
        rx.recv().map_err(|_| DbError::WorkerClosed)
    }
}

impl Drop for DbRuntime {
    fn drop(&mut self) {
        if let Some(tx) = self
            .shutdown_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = tx.send(());
        }
    }
}

/// Unified desktop SQLite WAL database handle shared across all seven local stores.
#[derive(Clone)]
pub struct DesktopDb {
    writer: Pool<Sqlite>,
    readers: Pool<Sqlite>,
    legacy_dir: Arc<PathBuf>,
    write_tx: Option<mpsc::UnboundedSender<DbWriteOp>>,
    error_tx: broadcast::Sender<(StoreKind, String)>,
    rt: Option<Arc<DbRuntime>>,
}

impl PartialEq for DesktopDb {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.legacy_dir, &other.legacy_dir)
    }
}

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

fn normalize_sql_lf(sql: &str) -> String {
    sql.replace("\r\n", "\n")
}

fn normalize_sql_crlf(sql: &str) -> String {
    normalize_sql_lf(sql).replace('\n', "\r\n")
}

fn migration_checksum_for_sql(migration: &Migration, sql: String) -> Vec<u8> {
    Migration::new(
        migration.version,
        migration.description.clone(),
        migration.migration_type,
        AssertSqlSafe(sql).into_sql_str(),
        migration.no_tx,
    )
    .checksum
    .into_owned()
}

/// Reconciles applied `_sqlx_migrations` checksums that differ only by LF vs CRLF line endings.
///
/// Builds from different platforms or Git `core.autocrlf` settings can embed the same SQL
/// migration with `\n` vs `\r\n`, producing different SHA-384 checksums. Updating only rows
/// whose stored checksum matches the alternate line-ending form keeps upgrades compatible
/// while still rejecting genuinely modified migrations.
async fn reconcile_migration_eol_checksums(
    writer: &Pool<Sqlite>,
    migrator: &Migrator,
) -> Result<(), DbError> {
    let has_table: Option<(i64,)> = sqlx::query_as(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
    )
    .fetch_optional(writer)
    .await?;
    if has_table.is_none() {
        return Ok(());
    }

    let applied: Vec<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT version, checksum FROM _sqlx_migrations WHERE success = 1")
            .fetch_all(writer)
            .await?;

    let mut updates: Vec<(i64, Vec<u8>, &[u8])> = Vec::new();
    for (version, stored_checksum) in applied {
        let Some(migration) = migrator
            .iter()
            .find(|m| m.version == version && !m.migration_type.is_down_migration())
        else {
            continue;
        };
        if stored_checksum.as_slice() == migration.checksum.as_ref() {
            continue;
        }
        let lf_checksum =
            migration_checksum_for_sql(migration, normalize_sql_lf(migration.sql.as_str()));
        let crlf_checksum =
            migration_checksum_for_sql(migration, normalize_sql_crlf(migration.sql.as_str()));
        if stored_checksum == lf_checksum || stored_checksum == crlf_checksum {
            updates.push((version, stored_checksum, migration.checksum.as_ref()));
        }
    }

    if updates.is_empty() {
        return Ok(());
    }

    let mut tx = writer.begin().await?;
    for (version, stored_checksum, expected_checksum) in updates {
        let res = sqlx::query(
            "UPDATE _sqlx_migrations
             SET checksum = ?
             WHERE version = ? AND checksum = ? AND success = 1",
        )
        .bind(expected_checksum)
        .bind(version)
        .bind(stored_checksum)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() > 0 {
            tracing::info!(
                version,
                "reconciled desktop.db migration checksum across LF/CRLF line endings"
            );
        }
    }
    tx.commit().await?;
    Ok(())
}

impl DesktopDb {
    /// Opens a file-backed `desktop.db` in WAL mode, runs embedded migrations, and
    /// spawns its serialized FIFO write worker on an internal runtime thread.
    ///
    /// Safe to call from both synchronous `main()` / Wry handlers and async Dioxus hooks.
    ///
    /// # Errors
    /// Returns [`DbError`] if the directory cannot be created or SQLite initialization/migration fails.
    pub fn open_sync(path: &Path) -> Result<(Self, LegacyImportReport), DbError> {
        let rt = DbRuntime::start()?;
        let db_path = path.to_path_buf();
        let legacy_dir = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);

        let rt_for_open = Arc::clone(&rt);
        let mut db = rt.block_on(async move {
            Self::connect_file_inner(&db_path, legacy_dir, Some(rt_for_open)).await
        })??;
        let db_for_migrate = db.clone();
        rt.block_on(async move { db_for_migrate.migrate().await })??;
        let db_for_import = db.clone();
        let report =
            rt.block_on(async move { legacy::import_all_legacy_json(&db_for_import).await })?;

        db.start_write_worker();
        Ok((db, report))
    }

    async fn connect_file_inner(
        path: &Path,
        legacy_dir: PathBuf,
        rt: Option<Arc<DbRuntime>>,
    ) -> Result<Self, DbError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }

        let writer_opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            .pragma("cache_size", "-8192")
            .pragma("temp_store", "MEMORY");

        let writer = SqlitePoolOptions::new()
            .min_connections(1)
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(writer_opts)
            .await?;

        let reader_opts = SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            .pragma("query_only", "ON")
            .pragma("cache_size", "-4096")
            .pragma("temp_store", "MEMORY");

        let readers = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(reader_opts)
            .await?;

        let (error_tx, _) = broadcast::channel(64);
        Ok(Self {
            writer,
            readers,
            legacy_dir: Arc::new(legacy_dir),
            write_tx: None,
            error_tx,
            rt,
        })
    }

    /// Opens an isolated in-memory SQLite database for hermetic integration tests.
    ///
    /// # Errors
    /// Returns [`DbError`] if the in-memory pool cannot be opened.
    #[cfg(test)]
    pub async fn connect_in_memory() -> Result<Self, DbError> {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;

        let (error_tx, _) = broadcast::channel(64);
        Ok(Self {
            writer: pool.clone(),
            readers: pool,
            legacy_dir: Arc::new(PathBuf::from(".")),
            write_tx: None,
            error_tx,
            rt: None,
        })
    }

    /// Runs pending embedded `SQLx` schema migrations and verifies `PRAGMA foreign_key_check`.
    ///
    /// # Errors
    /// Returns [`DbError`] if any migration or post-migration foreign-key check fails.
    pub async fn migrate(&self) -> Result<(), DbError> {
        reconcile_migration_eol_checksums(&self.writer, &MIGRATOR).await?;

        sqlx::query("PRAGMA foreign_keys = OFF")
            .execute(&self.writer)
            .await?;
        let migrate_res = MIGRATOR.run(&self.writer).await;
        let reenable_res = sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&self.writer)
            .await;
        migrate_res?;
        reenable_res?;

        let fk_violations = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&self.writer)
            .await?;
        if !fk_violations.is_empty() {
            return Err(DbError::InvalidData(format!(
                "foreign key check failed after migrations ({} violations)",
                fk_violations.len()
            )));
        }
        Ok(())
    }

    /// Returns the serialized write pool.
    #[must_use]
    pub fn writer(&self) -> &Pool<Sqlite> {
        &self.writer
    }

    /// Returns the concurrent read pool.
    #[must_use]
    pub fn readers(&self) -> &Pool<Sqlite> {
        &self.readers
    }

    /// Returns the directory where legacy `*.json` files live alongside `desktop.db`.
    #[must_use]
    pub fn legacy_dir(&self) -> &Path {
        &self.legacy_dir
    }

    /// Subscribes to asynchronous background write error notices `(StoreKind, plain_sentence)`.
    #[must_use]
    pub fn subscribe_errors(&self) -> broadcast::Receiver<(StoreKind, String)> {
        self.error_tx.subscribe()
    }

    /// Starts the serialized FIFO background write worker on `self.rt` (called once by `open_sync`).
    fn start_write_worker(&mut self) {
        let Some(rt) = &self.rt else {
            return;
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<DbWriteOp>();
        let db = self.clone();
        rt.handle.spawn(async move {
            while let Some(op) = rx.recv().await {
                if let DbWriteOp::Flush(ack) = op {
                    let _ = ack.send(());
                    continue;
                }
                let kind = op.store_kind();
                if let Err(err) = db.execute_write_op(op).await {
                    tracing::warn!(error = %err, store = ?kind, "desktop.db write failed");
                    if let Some(k) = kind {
                        let _ = db.error_tx.send((k, err.user_message(Some(k))));
                    }
                }
            }
        });
        self.write_tx = Some(tx);
    }

    /// Enqueues an incremental write operation onto the serialized FIFO worker (non-blocking).
    ///
    /// When no background worker is attached (e.g. direct unit tests), logs a warning and drops.
    pub fn enqueue_write(&self, op: DbWriteOp) {
        if let Some(tx) = &self.write_tx {
            if tx.send(op).is_err() {
                tracing::warn!("desktop.db write worker channel closed");
            }
        } else {
            tracing::warn!("enqueue_write called on DesktopDb without an active write worker");
        }
    }

    /// Blocks until every previously enqueued write operation has committed to SQLite WAL.
    ///
    /// Safe to call from Wry/Muda close handlers, tray quit handlers, and league-switch reloads.
    pub fn flush_sync(&self) {
        let Some(tx) = &self.write_tx else {
            return;
        };
        let (ack_tx, ack_rx) = std_mpsc::sync_channel(1);
        if tx.send(DbWriteOp::Flush(ack_tx)).is_err() {
            return;
        }
        if let Err(err) = ack_rx.recv_timeout(Duration::from_secs(5)) {
            tracing::warn!(error = %err, "desktop.db flush_sync timed out or closed");
        }
    }

    /// Runs an async database operation synchronously on the dedicated DB runtime thread.
    ///
    /// Callers requiring read-your-writes visibility against [`Self::readers`] must call
    /// [`Self::flush_sync`] before invoking this method.
    ///
    /// # Errors
    /// Returns [`DbError::WorkerClosed`] if this handle was not created with `open_sync`.
    pub fn block_on<F, T>(&self, fut: F) -> Result<T, DbError>
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
    {
        let Some(rt) = &self.rt else {
            return Err(DbError::WorkerClosed);
        };
        rt.block_on(fut)
    }

    /// Retries legacy JSON import for `kind` synchronously (used by UI `Retry` buttons).
    ///
    /// # Errors
    /// Returns a plain-sentence UI error message if the legacy JSON file is still unreadable or corrupt.
    pub fn retry_legacy_import_sync(&self, kind: StoreKind) -> Result<(), String> {
        let db = self.clone();
        self.block_on(async move { legacy::import_single_legacy_json(&db, kind).await })
            .map_err(|err| err.user_message(Some(kind)))?
            .map(|_| ())
            .map_err(|err| err.user_message(Some(kind)))
    }

    /// Marks a corrupt legacy JSON file abandoned (renaming it to `*.corrupt.bak` without
    /// deleting user data and recording the migration marker) so the store starts clean.
    ///
    /// # Errors
    /// Returns a plain-sentence UI error message if marking migration in SQLite fails.
    pub fn reset_corrupt_legacy_sync(&self, kind: StoreKind) -> Result<(), String> {
        let db = self.clone();
        self.block_on(async move { legacy::abandon_corrupt_legacy_json(&db, kind).await })
            .map_err(|err| err.user_message(Some(kind)))?
            .map_err(|err| err.user_message(Some(kind)))
    }

    /// Executes a single [`DbWriteOp`] directly against the writer pool.
    ///
    /// # Errors
    /// Returns [`DbError`] if the SQLite transaction fails.
    #[allow(clippy::too_many_lines)]
    pub async fn execute_write_op(&self, op: DbWriteOp) -> Result<(), DbError> {
        match op {
            DbWriteOp::UpsertPreset(preset) => self.upsert_preset(&preset).await,
            DbWriteOp::DeletePreset(id) => self.delete_preset(id).await,
            DbWriteOp::UpsertSession(session) => self.upsert_session(&session).await,
            DbWriteOp::UpsertSessionTimers {
                session_id,
                active_map_secs,
                hideout_secs,
                afk_secs,
                manual_map_count,
                next_run_id,
                last_overflow_instance_id,
                last_overflow_instance_seed,
                pending_map_snapshot,
                touched_runs,
            } => {
                self.upsert_session_timers(
                    session_id,
                    active_map_secs,
                    hideout_secs,
                    afk_secs,
                    manual_map_count,
                    next_run_id,
                    last_overflow_instance_id.as_deref(),
                    last_overflow_instance_seed.as_deref(),
                    pending_map_snapshot.as_ref(),
                    &touched_runs,
                )
                .await
            }
            DbWriteOp::DeleteSession(id) => self.delete_session(id).await,
            DbWriteOp::UpsertSessionLoot {
                session_id,
                next_loot_id,
                item,
            } => {
                self.upsert_session_loot(session_id, next_loot_id, &item)
                    .await
            }
            DbWriteOp::UpsertSessionLootBatch {
                session_id,
                next_loot_id,
                items,
            } => {
                self.upsert_session_loot_batch(session_id, next_loot_id, &items)
                    .await
            }
            DbWriteOp::DeleteSessionLoot {
                session_id,
                loot_id,
            } => self.delete_session_loot(session_id, loot_id).await,
            DbWriteOp::UpsertMerchantEntry(entry) => self.upsert_merchant_entry(&entry).await,
            DbWriteOp::UpsertMerchantEntries(entries) => {
                self.upsert_merchant_entries(&entries).await
            }
            DbWriteOp::DeleteMerchantEntry(id) => self.delete_merchant_entry(id).await,
            DbWriteOp::SetMerchantSettings {
                stale_threshold_hours,
                floor_drift_pct,
            } => {
                self.set_merchant_settings(stale_threshold_hours, floor_drift_pct)
                    .await
            }
            DbWriteOp::UpsertFlip {
                entry,
                source_merchant_id,
                source_order_id,
                source_position_id,
            } => {
                self.upsert_flip(
                    &entry,
                    source_merchant_id,
                    source_order_id,
                    source_position_id,
                )
                .await
            }
            DbWriteOp::DeleteFlip(id) => self.delete_flip(id).await,
            DbWriteOp::UpsertFlipScopeTime {
                game,
                realm,
                league,
                time,
            } => {
                self.upsert_flip_scope_time(game, realm, &league, time)
                    .await
            }
            DbWriteOp::DeleteFlipScopeTime {
                game,
                realm,
                league,
            } => self.delete_flip_scope_time(game, realm, &league).await,
            DbWriteOp::UpsertPriceHistory(entry) => self.upsert_price_history_entry(&entry).await,
            DbWriteOp::UpsertPriceHistoryBatch(entries) => {
                self.upsert_price_history_entries(&entries).await
            }
            DbWriteOp::UpdatePriceHistoryLiveMedian {
                id,
                live_median_base,
            } => {
                self.update_price_history_live_median(id, live_median_base)
                    .await
            }
            DbWriteOp::UpdatePriceHistoryStarred { id, starred } => {
                self.update_price_history_starred(id, starred).await
            }
            DbWriteOp::DeletePriceHistory(id) => self.delete_price_history_entry(id).await,
            DbWriteOp::DeletePriceHistoryBatch(ids) => {
                self.delete_price_history_entries(&ids).await
            }
            DbWriteOp::UpsertOrder(order) => self.upsert_order(&order).await,
            DbWriteOp::UpsertOrders(orders) => self.upsert_orders(&orders).await,
            DbWriteOp::DeleteOrder(id) => self.delete_order(id).await,
            DbWriteOp::RemoveOrderWithHistory { order_id, history } => {
                self.remove_order_with_history(order_id, &history).await
            }
            DbWriteOp::FlipOrderWithHistory {
                updated_order,
                history,
            } => self.flip_order_with_history(&updated_order, &history).await,
            DbWriteOp::DeleteOrderHistory(id) => self.delete_order_history(id).await,
            DbWriteOp::ClearOrderHistoryScope {
                game,
                realm,
                league,
            } => self.clear_order_history_scope(game, realm, &league).await,
            DbWriteOp::UpsertPosition(pos) => self.upsert_position(&pos).await,
            DbWriteOp::UpsertPositions(positions) => self.upsert_positions(&positions).await,
            DbWriteOp::DeletePosition(id) => self.delete_position(id).await,
            DbWriteOp::DeletePositions(ids) => self.delete_positions(&ids).await,
            DbWriteOp::UpsertWatchlistRule(rule) => self.upsert_watchlist_rule(&rule).await,
            DbWriteOp::UpsertWatchlistRules(rules) => self.upsert_watchlist_rules(&rules).await,
            DbWriteOp::DeleteWatchlistRule(id) => self.delete_watchlist_rule(id).await,
            DbWriteOp::UpsertPendingBossPrompt(record) => {
                self.upsert_pending_boss_prompt(&record).await
            }
            DbWriteOp::DeletePendingBossPrompt(dedupe_key) => {
                self.delete_pending_boss_prompt(&dedupe_key).await
            }
            DbWriteOp::Flush(ack) => {
                let _ = ack.send(());
                Ok(())
            }
        }
    }

    /// Reads a key from `desktop_meta`.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlx`] on query failure.
    pub async fn get_meta(&self, key: &str) -> Result<Option<String>, DbError> {
        let row: Option<(String,)> = sqlx::query_as("SELECT value FROM desktop_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.readers)
            .await?;
        Ok(row.map(|(v,)| v))
    }

    /// Sets a key in `desktop_meta`.
    ///
    /// # Errors
    /// Returns [`DbError::Sqlx`] on query failure.
    #[cfg(test)]
    pub async fn set_meta(&self, key: &str, value: &str) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO desktop_meta (key, value) VALUES (?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    /// Closes both reader and writer SQLite pools cleanly.
    #[cfg(test)]
    pub async fn close(&self) {
        self.readers.close().await;
        self.writer.close().await;
    }
}

/// Optional desktop database context provided at app startup.
///
/// Allows graceful degraded startup if `desktop.db` itself failed to open (surfacing
/// a plain-sentence banner instead of crashing the UI).
#[derive(Clone)]
pub struct DesktopDbContext {
    /// Opened SQLite WAL database handle, when available.
    pub db: Option<DesktopDb>,
    /// Fatal database initialization error message, when `db` is `None`.
    pub init_error: Option<String>,
    /// Per-store legacy JSON migration errors captured at startup.
    pub legacy_report: LegacyImportReport,
}

impl PartialEq for DesktopDbContext {
    fn eq(&self, other: &Self) -> bool {
        self.db == other.db && self.init_error == other.init_error
    }
}

impl DesktopDbContext {
    /// Opens the default `desktop.db` and runs one-time legacy JSON migrations.
    #[must_use]
    pub fn open_default() -> Self {
        Self::open_at(&default_db_path())
    }

    /// Opens `desktop.db` at `path` and runs one-time legacy JSON migrations.
    #[must_use]
    pub fn open_at(path: &Path) -> Self {
        match DesktopDb::open_sync(path) {
            Ok((db, legacy_report)) => Self {
                db: Some(db),
                init_error: None,
                legacy_report,
            },
            Err(err) => {
                tracing::error!(error = %err, path = %path.display(), "failed to open desktop.db");
                Self {
                    db: None,
                    init_error: Some(err.user_message(None)),
                    legacy_report: LegacyImportReport::default(),
                }
            }
        }
    }

    /// Returns the startup load error affecting `kind` (either fatal DB init error or corrupt legacy JSON).
    #[must_use]
    pub fn startup_error_for(&self, kind: StoreKind) -> Option<String> {
        self.init_error
            .clone()
            .or_else(|| self.legacy_report.error_for(kind))
    }

    /// Synchronously flushes every queued write across all seven stores before process exit.
    pub fn flush_sync(&self) {
        if let Some(db) = &self.db {
            db.flush_sync();
        }
    }
}

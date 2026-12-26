//! Lossless one-time legacy JSON-to-SQLite migration.
//!
//! On first startup with `desktop.db`, imports any existing legacy `*.json` ledger
//! files inside atomic SQLite transactions and renames each imported source file to
//! `<name>.json.bak` (never deleting user data). Corrupt JSON files are left
//! untouched on disk and surfaced via per-store load errors so existing UI recovery
//! banners (`Retry` / `Reset`) continue to protect user data.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use avarum_core::flips::FlipsStore;
use avarum_core::merchant::MerchantStore;
use avarum_core::orders::OrdersStore;
use avarum_core::positions::PositionsStore;
use avarum_core::sessions::SessionsStore;
use avarum_core::watchlist::WatchlistStore;
use avarum_core::{Game, Realm};
use chrono::Utc;
use sqlx::{Sqlite, Transaction};

use crate::db::repos::{
    upsert_flip_scope_time_tx, upsert_flip_tx, upsert_merchant_entry_tx, upsert_order_history_tx,
    upsert_order_tx, upsert_position_tx, upsert_preset_tx, upsert_price_history_tx,
    upsert_session_tx, upsert_watchlist_rule_tx,
};
use crate::db::{DbError, DesktopDb, LegacyImportReport, StoreKind};
use crate::price_history::PriceHistoryStore;

fn migration_meta_key(kind: StoreKind) -> String {
    format!("legacy_migrated:{}", kind.slug())
}

fn legacy_json_path(db: &DesktopDb, kind: StoreKind) -> PathBuf {
    db.legacy_dir().join(kind.legacy_filename())
}

async fn mark_migrated_tx(
    tx: &mut Transaction<'_, Sqlite>,
    kind: StoreKind,
    marker: &str,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO desktop_meta (key, value) VALUES (?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(migration_meta_key(kind))
    .bind(marker)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn backup_legacy_file(path: &Path, suffix: &str) -> io::Result<PathBuf> {
    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("legacy.json");
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let primary = parent.join(format!("{base_name}.{suffix}"));
    let dest = if primary.exists() {
        let ts = Utc::now().timestamp();
        parent.join(format!("{base_name}.{ts}.{suffix}"))
    } else {
        primary
    };
    fs::rename(path, &dest)?;
    Ok(dest)
}

fn parse_scope_key(key: &str) -> Option<(Game, Realm, String)> {
    let mut parts = key.splitn(3, ':');
    let g = Game::from_str(parts.next()?).ok()?;
    let r = Realm::from_str(parts.next()?).ok()?;
    let league = parts.next()?.trim();
    if league.is_empty() {
        return None;
    }
    Some((g, r, league.to_owned()))
}

/// Scans `db.legacy_dir()` for any unmigrated legacy `*.json` store files, importing
/// each valid file inside a transaction and renaming it to `<name>.json.bak`.
///
/// Corrupt or unreadable legacy files are left untouched and recorded in
/// [`LegacyImportReport::errors`] so the UI surfaces its recovery banner.
pub async fn import_all_legacy_json(db: &DesktopDb) -> LegacyImportReport {
    let mut report = LegacyImportReport::default();
    for kind in StoreKind::ALL {
        match import_single_legacy_json(db, kind).await {
            Ok(true) => report.imported.push(kind),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    store = kind.slug(),
                    "failed to migrate legacy JSON store; leaving source file untouched"
                );
                report.errors.insert(kind, err.user_message(Some(kind)));
            }
        }
    }
    report
}

/// Imports a single legacy `*.json` store into `db` if it has not yet been migrated
/// and the file exists on disk.
///
/// Returns `Ok(true)` if a legacy file was imported, `Ok(false)` if already migrated
/// or no legacy file exists.
///
/// # Errors
/// Returns [`DbError`] if reading, parsing, or writing to SQLite fails (leaving the
/// source file untouched on disk).
#[allow(clippy::too_many_lines)]
pub async fn import_single_legacy_json(db: &DesktopDb, kind: StoreKind) -> Result<bool, DbError> {
    if db.get_meta(&migration_meta_key(kind)).await?.is_some() {
        return Ok(false);
    }

    let path = legacy_json_path(db, kind);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(DbError::Io(err)),
    };

    let marker = format!("imported:{}", Utc::now().timestamp());
    let mut tx = db.writer().begin().await?;

    match kind {
        StoreKind::Sessions => {
            let mut store: SessionsStore = serde_json::from_str(&raw)?;
            store.normalize_counters();
            for preset in &store.presets {
                upsert_preset_tx(&mut tx, preset).await?;
            }
            for session in &store.sessions {
                upsert_session_tx(&mut tx, session).await?;
            }
            set_seq_floor_tx(&mut tx, "seq:presets", store.next_preset_id).await?;
            set_seq_floor_tx(&mut tx, "seq:sessions", store.next_session_id).await?;
        }
        StoreKind::Merchant => {
            let mut store: MerchantStore = serde_json::from_str(&raw)?;
            store.normalize_counters();
            for entry in &store.entries {
                upsert_merchant_entry_tx(&mut tx, entry).await?;
            }
            sqlx::query(
                "INSERT INTO desktop_meta (key, value) VALUES ('merchant.stale_threshold_hours', ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(store.stale_threshold_hours.to_string())
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO desktop_meta (key, value) VALUES ('merchant.floor_drift_pct', ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(store.floor_drift_pct.to_string())
            .execute(&mut *tx)
            .await?;
            set_seq_floor_tx(&mut tx, "seq:merchant", store.next_id).await?;
        }
        StoreKind::Flips => {
            let mut store: FlipsStore = serde_json::from_str(&raw)?;
            store.normalize_counters();
            for entry in &store.entries {
                upsert_flip_tx(&mut tx, entry, None, None, None).await?;
            }
            for (key, time) in &store.time_by_scope {
                if let Some((game, realm, league)) = parse_scope_key(key) {
                    upsert_flip_scope_time_tx(&mut tx, game, realm, &league, *time).await?;
                }
            }
            set_seq_floor_tx(&mut tx, "seq:flips", store.next_id).await?;
        }
        StoreKind::PriceHistory => {
            let mut store: PriceHistoryStore = serde_json::from_str(&raw)?;
            for entry in &mut store.entries {
                avarum_core::item_parser::strip_magic_affixes(&mut entry.item);
            }
            let max_id = store.entries.iter().map(|e| e.id).max().unwrap_or(0);
            if store.next_id <= max_id {
                store.next_id = max_id.saturating_add(1);
            }
            for entry in &store.entries {
                upsert_price_history_tx(&mut tx, entry).await?;
            }
            set_seq_floor_tx(&mut tx, "seq:price_history", store.next_id).await?;
        }
        StoreKind::Orders => {
            let mut store: OrdersStore = serde_json::from_str(&raw)?;
            let max_id = store
                .orders
                .iter()
                .map(|o| o.id)
                .chain(store.history.iter().map(|h| h.id))
                .max()
                .unwrap_or(0);
            if store.next_id <= max_id {
                store.next_id = max_id.saturating_add(1);
            }
            for order in &store.orders {
                upsert_order_tx(&mut tx, order).await?;
            }
            for hist in &store.history {
                upsert_order_history_tx(&mut tx, hist).await?;
            }
            set_seq_floor_tx(&mut tx, "seq:orders", store.next_id).await?;
        }
        StoreKind::Positions => {
            let mut store: PositionsStore = serde_json::from_str(&raw)?;
            let max_id = store.positions.iter().map(|p| p.id).max().unwrap_or(0);
            if store.next_id <= max_id {
                store.next_id = max_id.saturating_add(1);
            }
            for pos in &store.positions {
                upsert_position_tx(&mut tx, pos).await?;
            }
            set_seq_floor_tx(&mut tx, "seq:positions", store.next_id).await?;
        }
        StoreKind::Watchlist => {
            let mut store: WatchlistStore = serde_json::from_str(&raw)?;
            let max_id = store.rules.iter().map(|r| r.id).max().unwrap_or(0);
            if store.next_id <= max_id {
                store.next_id = max_id.saturating_add(1);
            }
            for rule in &store.rules {
                upsert_watchlist_rule_tx(&mut tx, rule).await?;
            }
            set_seq_floor_tx(&mut tx, "seq:watchlist", store.next_id).await?;
        }
    }

    mark_migrated_tx(&mut tx, kind, &marker).await?;
    tx.commit().await?;

    if let Err(err) = backup_legacy_file(&path, "bak") {
        tracing::warn!(
            error = %err,
            path = %path.display(),
            "imported legacy JSON into desktop.db but could not rename source to .bak"
        );
    }

    Ok(true)
}

/// Preserves an unreadable/corrupt legacy JSON file by moving it to `*.corrupt.bak`
/// and marks `kind` migrated so the store can start clean in `desktop.db`.
///
/// # Errors
/// Returns [`DbError`] if recording the migration marker in SQLite fails.
pub async fn abandon_corrupt_legacy_json(db: &DesktopDb, kind: StoreKind) -> Result<(), DbError> {
    let path = legacy_json_path(db, kind);
    let marker = format!("abandoned:{}", Utc::now().timestamp());
    let mut tx = db.writer().begin().await?;
    mark_migrated_tx(&mut tx, kind, &marker).await?;
    tx.commit().await?;
    if path.exists()
        && let Err(err) = backup_legacy_file(&path, "corrupt.bak")
    {
        tracing::warn!(
            error = %err,
            path = %path.display(),
            "could not move corrupt legacy JSON file to .corrupt.bak"
        );
    }
    Ok(())
}

async fn set_seq_floor_tx(
    tx: &mut Transaction<'_, Sqlite>,
    key: &str,
    floor: u64,
) -> Result<(), DbError> {
    let existing: Option<(String,)> =
        sqlx::query_as("SELECT value FROM desktop_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&mut **tx)
            .await?;
    let current = existing.and_then(|(v,)| v.parse::<u64>().ok()).unwrap_or(1);
    let next = current.max(floor).max(1);
    sqlx::query(
        "INSERT INTO desktop_meta (key, value) VALUES (?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(key)
    .bind(next.to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

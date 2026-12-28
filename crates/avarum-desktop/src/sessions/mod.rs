//! Persistent local farming sessions store (`desktop.db`), shared
//! Dioxus context handle, live `Client.txt` map-run timer controller, and clipboard /
//! Price Check loot capture helpers.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use avarum_core::item_parser::parse_item_text;
use avarum_core::price_check::{PriceIndexLookup, PriceIndexResponse};
use avarum_core::sessions::{
    FarmingPreset, FarmingSession, LoadoutItem, LootSource, MapModSnapshot, PriceSource,
    SessionLootItem, SessionsStore, extract_map_mod_snapshot, resolve_clipboard_loot,
};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;
use tokio::sync::watch;

use crate::api::ApiClient;
use crate::client_log::{ClientLogState, ZoneKind};
use crate::config::NotificationCategory;
use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};
use crate::notifications::system::ephemeral_info;
use crate::notifications::{NotificationRequest, NotificationSender, NotificationSeverity};
use crate::price_history::PriceHistoryEntry;

/// Persist interval (seconds) for periodic timer checkpoints while a session is active.
const ACTIVE_PERSIST_INTERVAL_SECS: u64 = 15;

/// Wrapper around `Arc<PriceIndexLookup>` using pointer equality so Dioxus memos
/// avoid deep-comparing thousands of index entries on each render.
#[derive(Clone)]
pub struct CachedPriceIndex(pub Arc<PriceIndexLookup>);

impl PartialEq for CachedPriceIndex {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl CachedPriceIndex {
    /// Returns the underlying [`PriceIndexLookup`].
    #[must_use]
    pub fn lookup(&self) -> &PriceIndexLookup {
        &self.0
    }

    /// Returns the underlying [`PriceIndexResponse`].
    #[must_use]
    pub fn response(&self) -> &PriceIndexResponse {
        self.0.response()
    }
}

/// Summary of one 1-second tick applied against active sessions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickOutcome {
    /// Whether any active session state mutated.
    pub changed: bool,
    /// Whether a map run started or ended (triggers immediate disk persistence).
    pub run_transition: bool,
}

/// Applies one elapsed timer tick (`delta_secs`) and the latest [`ClientLogState`]
/// snapshot to every active session in `store`.
///
/// Pure function so map-entry deduplication, hideout timing, AFK exclusion, and
/// manual-stopwatch fallback are exhaustively unit-testable.
pub fn apply_session_tick(
    store: &mut SessionsStore,
    log: &ClientLogState,
    now: i64,
    delta_secs: u64,
) -> TickOutcome {
    let mut outcome = TickOutcome::default();
    if delta_secs == 0 {
        return outcome;
    }

    for session in &mut store.sessions {
        if !session.is_active() {
            continue;
        }
        if log.enabled {
            let st = log.for_game(session.game);
            if st.afk {
                session.tick_afk_secs(delta_secs);
                outcome.changed = true;
            } else if let Some(zone) = &st.zone {
                match zone.kind {
                    ZoneKind::Map => {
                        let new_run = session.enter_map_run(
                            &zone.area_name,
                            zone.area_level,
                            zone.instance_id.as_deref(),
                            zone.instance_seed.as_deref(),
                            now,
                        );
                        session.tick_map_secs(delta_secs);
                        outcome.changed = true;
                        if new_run {
                            outcome.run_transition = true;
                        }
                    }
                    ZoneKind::Hideout | ZoneKind::Town | ZoneKind::Campaign => {
                        let had_open_run =
                            session.runs.last().is_some_and(|r| r.ended_at.is_none());
                        session.leave_map_run(now);
                        session.tick_hideout_secs(delta_secs);
                        outcome.changed = true;
                        if had_open_run {
                            outcome.run_transition = true;
                        }
                    }
                    ZoneKind::Unknown => {
                        let had_open_run =
                            session.runs.last().is_some_and(|r| r.ended_at.is_none());
                        session.leave_map_run(now);
                        if had_open_run {
                            outcome.changed = true;
                            outcome.run_transition = true;
                        }
                    }
                }
            }
        } else {
            // Manual stopwatch mode when opt-in Client.txt watcher is off.
            session.tick_map_secs(delta_secs);
            outcome.changed = true;
        }
    }

    outcome
}

/// Reads plain text from the OS clipboard.
///
/// # Errors
/// Returns a plain-sentence UI error when the clipboard is empty or unavailable.
pub fn read_clipboard_text() -> Result<String, &'static str> {
    #[cfg(windows)]
    {
        let mut cb = arboard::Clipboard::new()
            .map_err(|_| "Could not open the Windows clipboard. Try copying the item again.")?;
        let text = cb
            .get_text()
            .map_err(|_| "Clipboard does not contain Path of Exile item text.")?;
        if text.trim().is_empty() {
            return Err("Clipboard is empty. Copy an item in Path of Exile with Ctrl+C first.");
        }
        Ok(text)
    }

    #[cfg(not(windows))]
    {
        Err("Direct clipboard capture is only available on Windows.")
    }
}

/// Outcome returned when attaching a pasted rolled Map / Waystone / Tablet to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachMapOutcome {
    /// Extracted map/waystone/tablet snapshot.
    pub snapshot: MapModSnapshot,
    /// `true` when queued on `pending_map_snapshot` awaiting the next `Client.txt` map entry.
    pub queued_for_next_map: bool,
}

/// Outcome returned when pasting an item from the clipboard into a session's loot ledger.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipboardLootOutcome {
    /// Assigned or merged loot line ID.
    pub loot_id: u64,
    /// Display name recorded.
    pub name: String,
    /// Quantity parsed from stack size (or 1).
    pub quantity: f64,
    /// Unit price assigned (0.0 when unpriced in the live index).
    pub unit_price_base: f64,
    /// `true` when matched in `PriceIndex`; `false` when added with `0` awaiting manual price.
    pub priced: bool,
}

/// Outcome returned when importing items from the Price Check ledger into a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PriceCheckImportOutcome {
    /// Number of new loot lines imported.
    pub imported: usize,
    /// Number of matching entries skipped because they were already imported.
    pub skipped_duplicates: usize,
    /// Number of matching entries skipped because they had no valuation.
    pub skipped_unpriced: usize,
    /// Number of matching entries skipped because their currency unit differed from the session's `base_unit`.
    pub skipped_unit_mismatch: usize,
    /// Number of matching entries skipped because a loot import limit was reached (always 0 under `desktop.db`).
    pub skipped_cap: usize,
}

/// Pure helper parsing `raw_text` as a Map/Waystone/Tablet and attaching or queuing it on `session`.
///
/// # Errors
/// Returns a plain-sentence parsing error.
pub fn attach_map_text_to_session(
    session: &mut FarmingSession,
    raw_text: &str,
    now: i64,
    client_log_enabled: bool,
) -> Result<AttachMapOutcome, &'static str> {
    let parsed = parse_item_text(raw_text).map_err(|_| {
        "Clipboard text is not a Path of Exile item. Copy a Map, Waystone, or Tablet with Ctrl+C."
    })?;
    let snapshot = extract_map_mod_snapshot(&parsed)
        .ok_or("Copied item is not a Map, Waystone, Tablet, Contract, or Logbook.")?;
    let queued_for_next_map =
        session.attach_map_snapshot(snapshot.clone(), now, client_log_enabled);
    Ok(AttachMapOutcome {
        snapshot,
        queued_for_next_map,
    })
}

/// Pure helper parsing `raw_text` as a loot drop, pricing it against `lookup` (only when
/// `lookup` matches `session`'s `(game, league, base_unit)`), and adding/merging it into `session`.
///
/// # Errors
/// Returns a plain-sentence parsing or capacity error.
pub fn add_clipboard_loot_to_session(
    session: &mut FarmingSession,
    raw_text: &str,
    lookup: Option<&PriceIndexLookup>,
    now: i64,
) -> Result<ClipboardLootOutcome, &'static str> {
    let parsed = parse_item_text(raw_text).map_err(
        |_| "Clipboard text is not a Path of Exile item. Copy an item with Ctrl+C first.",
    )?;
    let scoped_lookup = lookup.filter(|idx| {
        let resp = idx.response();
        resp.game == session.game
            && resp.league == session.league
            && resp.base_unit.eq_ignore_ascii_case(&session.base_unit)
    });
    let resolved = resolve_clipboard_loot(&parsed, scoped_lookup);
    let priced = resolved.unit_price_base.is_some();
    let unit_price_base = resolved.unit_price_base.unwrap_or(0.0);
    let item = SessionLootItem {
        id: 0,
        name: resolved.name.clone(),
        lookup_key: resolved.lookup_key,
        base_type: resolved.base_type,
        variant: resolved.variant,
        icon: resolved.icon,
        quantity: resolved.quantity,
        unit_price_base,
        price_source: if priced {
            PriceSource::LiveIndex
        } else {
            PriceSource::Manual
        },
        source: LootSource::Clipboard,
        thin: resolved.thin,
        added_at: now,
        price_history_id: None,
    };
    let loot_id = session.add_loot_item(item, true)?;
    Ok(ClipboardLootOutcome {
        loot_id,
        name: resolved.name,
        quantity: resolved.quantity,
        unit_price_base,
        priced,
    })
}

/// Pure helper importing matching Price Check ledger entries into `session`.
///
/// Guards `(game, league, base_unit)` equality, deduplicates via `price_history_id`,
/// and reports duplicate, unpriced, unit-mismatch, and loot-cap skips explicitly.
pub fn import_price_history_into_session(
    session: &mut FarmingSession,
    entries: &[PriceHistoryEntry],
    starred_only: bool,
    now: i64,
) -> PriceCheckImportOutcome {
    let mut out = PriceCheckImportOutcome::default();
    for entry in entries {
        if entry.game != session.game || entry.league != session.league {
            continue;
        }
        if starred_only {
            if !entry.starred {
                continue;
            }
        } else if entry.checked_at < session.started_at {
            continue;
        }
        if session
            .loot
            .iter()
            .any(|l| l.price_history_id == Some(entry.id))
        {
            out.skipped_duplicates += 1;
            continue;
        }
        if !entry.instant_unit.eq_ignore_ascii_case(&session.base_unit) {
            out.skipped_unit_mismatch += 1;
            continue;
        }
        let Some(val) = entry
            .best_base_value()
            .filter(|v| v.is_finite() && *v >= 0.0)
        else {
            out.skipped_unpriced += 1;
            continue;
        };
        let qty = entry
            .item
            .stack_size
            .map_or(1.0, |st| f64::from(st.current.max(1)));
        let name = if entry.item.name.trim().is_empty() {
            entry.item.base_type.trim().to_owned()
        } else {
            entry.item.name.trim().to_owned()
        };
        let loot_item = SessionLootItem {
            id: 0,
            name,
            lookup_key: None,
            base_type: None,
            variant: None,
            icon: entry.icon_file.clone(),
            quantity: qty,
            unit_price_base: val,
            price_source: PriceSource::Manual,
            source: LootSource::PriceCheckImport,
            thin: false,
            added_at: now,
            price_history_id: Some(entry.id),
        };
        match session.add_loot_item(loot_item, false) {
            Ok(_) => out.imported += 1,
            Err(_) => out.skipped_cap += 1,
        }
    }
    out
}

/// Shared reactive handle provided via Dioxus context so `SessionsView` and
/// background controllers share one persistent `desktop.db` store and live `PriceIndex`.
#[derive(Clone)]
pub struct SessionsHandle {
    /// Persisted presets and sessions store signal for the active `(game, realm, league)`.
    pub store: Signal<SessionsStore>,
    /// Live ETag-cached `PriceIndexLookup` for the active `(game, league)`.
    pub price_index: Signal<Option<CachedPriceIndex>>,
    /// Error sentence if the latest `PriceIndex` fetch failed.
    pub price_index_error: Signal<Option<String>>,
    /// Startup load error when legacy `sessions.json` or `desktop.db` could not be loaded.
    pub load_error: Signal<Option<String>>,
    /// Blocks background writes after a startup load failure to protect damaged legacy files.
    auto_persist_blocked: Signal<bool>,
    active_scope: Signal<(Game, Option<String>)>,
    dirty_timer_sessions: Arc<Mutex<HashSet<u64>>>,
    db_ctx: DesktopDbContext,
    notif_sender: NotificationSender,
}

impl PartialEq for SessionsHandle {
    fn eq(&self, other: &Self) -> bool {
        self.store == other.store && self.price_index == other.price_index
    }
}

impl SessionsHandle {
    fn enqueue(&self, op: DbWriteOp) {
        if *self.auto_persist_blocked.peek() {
            return;
        }
        if let Some(db) = &self.db_ctx.db {
            db.enqueue_write(op);
        }
    }

    fn flush_dirty_timers(&self) {
        if *self.auto_persist_blocked.peek() {
            return;
        }
        let ids: Vec<u64> = {
            let mut guard = self
                .dirty_timer_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.drain().collect()
        };
        if ids.is_empty() {
            return;
        }
        let store = self.store.peek();
        for sid in ids {
            if let Some(s) = store.sessions.iter().find(|s| s.id == sid) {
                let tail_start = s.runs.len().saturating_sub(2);
                self.enqueue(DbWriteOp::UpsertSessionTimers {
                    session_id: s.id,
                    active_map_secs: s.active_map_secs,
                    hideout_secs: s.hideout_secs,
                    afk_secs: s.afk_secs,
                    manual_map_count: s.manual_map_count,
                    next_run_id: s.next_run_id,
                    last_overflow_instance_id: s.last_overflow_instance_id.clone(),
                    last_overflow_instance_seed: s.last_overflow_instance_seed.clone(),
                    pending_map_snapshot: s.pending_map_snapshot.clone(),
                    touched_runs: s.runs[tail_start..].to_vec(),
                });
            }
        }
    }

    fn reload_active_scope(&self) -> Result<(), String> {
        let Some(db) = &self.db_ctx.db else {
            return Err(self
                .db_ctx
                .init_error
                .clone()
                .unwrap_or_else(|| "Could not access the local database.".to_owned()));
        };
        self.flush_dirty_timers();
        db.flush_sync();
        let (game, league_opt) = self.active_scope.peek().clone();
        let loaded = load_scoped_sessions(db, game, league_opt.as_deref())?;
        let mut store_sig = self.store;
        store_sig.set(loaded);
        Ok(())
    }

    /// Synchronously flushes any dirty active session timer deltas and waits for SQLite commit.
    ///
    /// Called on OS `CloseRequested` and `TrayCommand::Quit` so recent edits and
    /// active timer ticks are never lost before process exit.
    pub fn flush_sync(&self) {
        self.flush_dirty_timers();
        self.db_ctx.flush_sync();
    }

    /// Retries migrating/loading sessions data after a startup load error.
    ///
    /// # Errors
    /// Returns a plain-sentence UI message on failure.
    pub fn retry_load(&self) -> Result<(), String> {
        let Some(db) = &self.db_ctx.db else {
            let msg = self
                .db_ctx
                .init_error
                .clone()
                .unwrap_or_else(|| "Could not access the local database.".to_owned());
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg.clone()));
            return Err(msg);
        };
        if let Err(msg) = db.retry_legacy_import_sync(StoreKind::Sessions) {
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg.clone()));
            return Err(msg);
        }
        match self.reload_active_scope() {
            Ok(()) => {
                let mut err_sig = self.load_error;
                let mut blocked_sig = self.auto_persist_blocked;
                err_sig.set(None);
                blocked_sig.set(false);
                Ok(())
            }
            Err(msg) => {
                let mut err_sig = self.load_error;
                err_sig.set(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    /// Explicitly clears a startup legacy load error (preserving the source as `.corrupt.bak`).
    pub fn reset_corrupt_store(&self) {
        let Some(db) = &self.db_ctx.db else {
            return;
        };
        if let Err(msg) = db.reset_corrupt_legacy_sync(StoreKind::Sessions) {
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg));
            return;
        }
        let mut err_sig = self.load_error;
        let mut blocked_sig = self.auto_persist_blocked;
        match self.reload_active_scope() {
            Ok(()) => {
                err_sig.set(None);
                blocked_sig.set(false);
            }
            Err(msg) => {
                err_sig.set(Some(msg));
                blocked_sig.set(true);
            }
        }
    }

    /// Creates and persists a new farming strategy preset.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error.
    pub fn add_preset(&self, preset: FarmingPreset) -> Result<u64, &'static str> {
        let mut store_sig = self.store;
        let id = store_sig.write().add_preset(preset)?;
        if let Some(saved) = store_sig
            .peek()
            .presets
            .iter()
            .find(|p| p.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPreset(saved));
        }
        Ok(id)
    }

    /// Updates and persists an existing farming strategy preset.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or missing-preset error.
    pub fn update_preset(&self, preset: FarmingPreset) -> Result<(), &'static str> {
        let id = preset.id;
        let mut store_sig = self.store;
        store_sig.write().update_preset(preset)?;
        if let Some(saved) = store_sig
            .peek()
            .presets
            .iter()
            .find(|p| p.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPreset(saved));
        }
        Ok(())
    }

    /// Removes preset `id` and deletes from SQLite.
    pub fn remove_preset(&self, id: u64) -> Option<FarmingPreset> {
        let mut store_sig = self.store;
        let removed = store_sig.write().remove_preset(id)?;
        self.enqueue(DbWriteOp::DeletePreset(id));
        Some(removed)
    }

    /// Restores a previously removed preset and persists incrementally.
    pub fn restore_preset(&self, preset: FarmingPreset) -> bool {
        let mut store_sig = self.store;
        if !store_sig.write().restore_preset(preset.clone()) {
            return false;
        }
        self.enqueue(DbWriteOp::UpsertPreset(preset));
        true
    }

    /// Starts a new active farming session and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error.
    pub fn start_session(&self, session: FarmingSession) -> Result<u64, &'static str> {
        let game = session.game;
        let mut store_sig = self.store;
        let prev_active_ids: Vec<u64> = store_sig
            .peek()
            .sessions
            .iter()
            .filter(|s| s.game == game && s.is_active())
            .map(|s| s.id)
            .collect();
        let id = store_sig
            .write()
            .start_session(session, Utc::now().timestamp())?;
        let guard = store_sig.peek();
        let started_name = guard
            .sessions
            .iter()
            .find(|s| s.id == id)
            .map_or_default(|s| s.name.clone());
        for prev_id in prev_active_ids {
            if let Some(paused) = guard.sessions.iter().find(|s| s.id == prev_id).cloned() {
                self.enqueue(DbWriteOp::UpsertSession(paused));
            }
        }
        if let Some(created) = guard.sessions.iter().find(|s| s.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertSession(created));
        }
        drop(guard);
        if !started_name.is_empty() {
            self.emit_toast(format!("Session started: {started_name}"));
        }
        Ok(id)
    }

    /// Pauses active session `id` and persists incrementally.
    pub fn pause_session(&self, id: u64) -> bool {
        let mut store_sig = self.store;
        if !store_sig.write().pause_session(id, Utc::now().timestamp()) {
            return false;
        }
        if let Some(saved) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        true
    }

    /// Resumes session `id` and persists incrementally.
    pub fn resume_session(&self, id: u64) -> bool {
        let mut store_sig = self.store;
        let prev_active_ids: Vec<u64> = store_sig
            .peek()
            .sessions
            .iter()
            .filter(|s| s.id != id && s.is_active())
            .map(|s| s.id)
            .collect();
        if !store_sig.write().resume_session(id, Utc::now().timestamp()) {
            return false;
        }
        let guard = store_sig.peek();
        for prev_id in prev_active_ids {
            if let Some(other) = guard.sessions.iter().find(|s| s.id == prev_id).cloned()
                && !other.is_active()
            {
                self.enqueue(DbWriteOp::UpsertSession(other));
            }
        }
        if let Some(saved) = guard.sessions.iter().find(|s| s.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        true
    }

    /// Completes session `id` and persists incrementally.
    pub fn complete_session(&self, id: u64) -> bool {
        let mut store_sig = self.store;
        if !store_sig
            .write()
            .complete_session(id, Utc::now().timestamp())
        {
            return false;
        }
        if let Some(saved) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        true
    }

    /// Deletes session `id` from SQLite, returning it for Undo.
    pub fn remove_session(&self, id: u64) -> Option<FarmingSession> {
        let mut store_sig = self.store;
        let removed = store_sig.write().remove_session(id)?;
        self.enqueue(DbWriteOp::DeleteSession(id));
        Some(removed)
    }

    /// Restores a previously removed session and persists incrementally.
    pub fn restore_session(&self, session: FarmingSession) -> bool {
        let id = session.id;
        let mut store_sig = self.store;
        if !store_sig
            .write()
            .restore_session(session, Utc::now().timestamp())
        {
            return false;
        }
        if let Some(saved) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        true
    }

    /// Adjusts `manual_map_count` on session `id` by `delta` (`+1` or `-1`).
    pub fn adjust_manual_maps(&self, id: u64, delta: i32) -> bool {
        let mut store_sig = self.store;
        let changed = {
            let mut guard = store_sig.write();
            if let Some(s) = guard.sessions.iter_mut().find(|s| s.id == id) {
                let next = if delta >= 0 {
                    s.manual_map_count
                        .saturating_add(u32::try_from(delta).unwrap_or(0))
                } else {
                    s.manual_map_count
                        .saturating_sub(u32::try_from(-delta).unwrap_or(0))
                };
                if next == s.manual_map_count {
                    false
                } else {
                    s.manual_map_count = next;
                    true
                }
            } else {
                false
            }
        };
        if changed
            && let Some(saved) = store_sig
                .peek()
                .sessions
                .iter()
                .find(|s| s.id == id)
                .cloned()
        {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        changed
    }

    /// Replaces the loadout & extra per-map cost on session `id` and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or missing-session error.
    pub fn update_session_loadout(
        &self,
        id: u64,
        loadout: Vec<LoadoutItem>,
        extra_cost_per_map_base: f64,
    ) -> Result<(), &'static str> {
        if loadout.len() > avarum_core::sessions::MAX_LOADOUT_ITEMS {
            return Err("A session can have at most 32 loadout items.");
        }
        if !extra_cost_per_map_base.is_finite() || extra_cost_per_map_base < 0.0 {
            return Err("Extra cost per map must be zero or greater.");
        }
        for item in &loadout {
            item.validate()?;
        }
        let mut store_sig = self.store;
        {
            let mut guard = store_sig.write();
            let Some(s) = guard.sessions.iter_mut().find(|s| s.id == id) else {
                return Err("Session could not be found.");
            };
            s.loadout = loadout;
            s.extra_cost_per_map_base = extra_cost_per_map_base;
        }
        if let Some(saved) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        Ok(())
    }

    /// Parses a rolled Map, Waystone, or Tablet from `raw_text` and attaches/queues it on session `id`.
    ///
    /// # Errors
    /// Returns a plain-sentence parsing or missing-session error.
    pub fn attach_map_from_text(
        &self,
        id: u64,
        raw_text: &str,
        client_log_enabled: bool,
    ) -> Result<AttachMapOutcome, &'static str> {
        let mut store_sig = self.store;
        let outcome = {
            let mut guard = store_sig.write();
            let Some(s) = guard.sessions.iter_mut().find(|s| s.id == id) else {
                return Err("Session could not be found.");
            };
            attach_map_text_to_session(s, raw_text, Utc::now().timestamp(), client_log_enabled)?
        };
        if let Some(saved) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        Ok(outcome)
    }

    /// Adds a loot line to session `id` and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or missing-session error.
    pub fn add_loot_item(
        &self,
        session_id: u64,
        item: SessionLootItem,
        merge_matching: bool,
    ) -> Result<u64, &'static str> {
        let mut store_sig = self.store;
        let loot_id = {
            let mut guard = store_sig.write();
            let Some(s) = guard.sessions.iter_mut().find(|s| s.id == session_id) else {
                return Err("Session could not be found.");
            };
            s.add_loot_item(item, merge_matching)?
        };
        if let Some(s) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            && let Some(saved) = s.loot.iter().find(|l| l.id == loot_id).cloned()
        {
            self.enqueue(DbWriteOp::UpsertSessionLoot {
                session_id,
                next_loot_id: s.next_loot_id,
                item: saved,
            });
        }
        Ok(loot_id)
    }

    /// Parses clipboard text (`Ctrl+C`) as a loot drop, prices it from the live `PriceIndex`,
    /// adds/merges it into session `session_id`, and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence parsing or missing-session error.
    pub fn add_loot_from_text(
        &self,
        session_id: u64,
        raw_text: &str,
    ) -> Result<ClipboardLootOutcome, &'static str> {
        let idx = self.price_index.peek().clone();
        let mut store_sig = self.store;
        let outcome = {
            let mut guard = store_sig.write();
            let Some(s) = guard.sessions.iter_mut().find(|s| s.id == session_id) else {
                return Err("Session could not be found.");
            };
            add_clipboard_loot_to_session(
                s,
                raw_text,
                idx.as_ref().map(CachedPriceIndex::lookup),
                Utc::now().timestamp(),
            )?
        };
        if let Some(s) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            && let Some(saved) = s.loot.iter().find(|l| l.id == outcome.loot_id).cloned()
        {
            self.enqueue(DbWriteOp::UpsertSessionLoot {
                session_id,
                next_loot_id: s.next_loot_id,
                item: saved,
            });
        }
        Ok(outcome)
    }

    /// Imports matching Price Check ledger entries into session `session_id`, deduplicating
    /// by `price_history_id`.
    pub fn import_from_price_history(
        &self,
        session_id: u64,
        entries: &[PriceHistoryEntry],
        starred_only: bool,
    ) -> PriceCheckImportOutcome {
        let mut store_sig = self.store;
        let prior_ids: HashSet<u64> = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map_or_default(|s| s.loot.iter().map(|l| l.id).collect());
        let out = {
            let mut guard = store_sig.write();
            let Some(s) = guard.sessions.iter_mut().find(|s| s.id == session_id) else {
                return PriceCheckImportOutcome::default();
            };
            import_price_history_into_session(s, entries, starred_only, Utc::now().timestamp())
        };
        if out.imported > 0
            && let Some(s) = store_sig
                .peek()
                .sessions
                .iter()
                .find(|s| s.id == session_id)
        {
            let added: Vec<SessionLootItem> = s
                .loot
                .iter()
                .filter(|l| !prior_ids.contains(&l.id))
                .cloned()
                .collect();
            if !added.is_empty() {
                self.enqueue(DbWriteOp::UpsertSessionLootBatch {
                    session_id,
                    next_loot_id: s.next_loot_id,
                    items: added,
                });
            }
        }
        out
    }

    /// Updates a loot line's quantity and unit price and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence validation or missing-item error.
    pub fn update_loot_item(
        &self,
        session_id: u64,
        loot_id: u64,
        quantity: f64,
        unit_price_base: f64,
        price_source: PriceSource,
    ) -> Result<(), &'static str> {
        let mut store_sig = self.store;
        {
            let mut guard = store_sig.write();
            let Some(s) = guard.sessions.iter_mut().find(|s| s.id == session_id) else {
                return Err("Session could not be found.");
            };
            s.update_loot_item(loot_id, quantity, unit_price_base, price_source)?;
        }
        if let Some(s) = store_sig
            .peek()
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            && let Some(saved) = s.loot.iter().find(|l| l.id == loot_id).cloned()
        {
            self.enqueue(DbWriteOp::UpsertSessionLoot {
                session_id,
                next_loot_id: s.next_loot_id,
                item: saved,
            });
        }
        Ok(())
    }

    /// Removes loot line `loot_id` from session `session_id` and deletes from SQLite.
    pub fn remove_loot_item(&self, session_id: u64, loot_id: u64) -> bool {
        let mut store_sig = self.store;
        let removed = {
            let mut guard = store_sig.write();
            guard
                .sessions
                .iter_mut()
                .find(|s| s.id == session_id)
                .is_some_and(|s| s.remove_loot_item(loot_id))
        };
        if removed {
            self.enqueue(DbWriteOp::DeleteSessionLoot {
                session_id,
                loot_id,
            });
        }
        removed
    }

    /// Refreshes all live-priced loadout & loot lines on session `session_id` from the
    /// cached [`PriceIndexResponse`], returning how many prices updated.
    pub fn refresh_session_live_prices(&self, session_id: u64) -> usize {
        let Some(cached) = self.price_index.peek().clone() else {
            return 0;
        };
        let index = cached.response();
        let mut store_sig = self.store;
        let updated = {
            let mut guard = store_sig.write();
            guard
                .sessions
                .iter_mut()
                .find(|s| s.id == session_id)
                .map_or(0, |s| s.refresh_live_prices(index))
        };
        if updated > 0
            && let Some(saved) = store_sig
                .peek()
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .cloned()
        {
            self.enqueue(DbWriteOp::UpsertSession(saved));
        }
        updated
    }

    /// Refreshes all live-priced loadout lines on preset `preset_id` from the cached
    /// [`PriceIndexResponse`], returning how many prices updated.
    pub fn refresh_preset_live_prices(&self, preset_id: u64) -> usize {
        let Some(cached) = self.price_index.peek().clone() else {
            return 0;
        };
        let index = cached.response();
        let mut store_sig = self.store;
        let updated = {
            let mut guard = store_sig.write();
            guard
                .presets
                .iter_mut()
                .find(|p| p.id == preset_id)
                .map_or(0, |p| p.refresh_live_prices(index))
        };
        if updated > 0
            && let Some(saved) = store_sig
                .peek()
                .presets
                .iter()
                .find(|p| p.id == preset_id)
                .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPreset(saved));
        }
        updated
    }

    /// Emits a concise ephemeral toast notification.
    pub fn emit_toast(&self, msg: impl Into<String>) {
        self.notif_sender.emit(ephemeral_info(msg));
    }
}

/// Inputs required to mount the background sessions timer and `PriceIndex` controller.
pub struct SessionsControllerArgs {
    /// Active desktop game.
    pub active_game: Game,
    /// Active league for `active_game`, if available.
    pub active_league: Option<String>,
    /// Memoized server API client (ETag-cached).
    pub api_client: Option<ApiClient>,
    /// SSE revision signal for `PriceIndex`.
    pub price_index_rev: Signal<u64>,
    /// Shared client log watcher watch receiver.
    pub client_log_rx: watch::Receiver<ClientLogState>,
    /// Shutdown signal broadcast when the desktop app exits.
    pub shutdown_tx: watch::Sender<bool>,
    /// Notification bus sender.
    pub notif_sender: NotificationSender,
}

fn load_scoped_sessions(
    db: &crate::db::DesktopDb,
    game: Game,
    league: Option<&str>,
) -> Result<SessionsStore, String> {
    let lg_opt = league
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let db_clone = db.clone();
    db.block_on(async move {
        match lg_opt {
            Some(lg) => db_clone.load_sessions_for(game, Realm::Pc, &lg).await,
            None => db_clone.load_all_sessions().await,
        }
    })
    .map_err(|e| e.user_message(Some(StoreKind::Sessions)))?
    .map_err(|e| e.user_message(Some(StoreKind::Sessions)))
}

/// Loads the initial scoped sessions store, emitting a startup toast only for store-specific errors.
pub(crate) fn load_initial_sessions(
    db_ctx: &DesktopDbContext,
    game: Game,
    league: Option<&str>,
    notif_sender: &NotificationSender,
) -> (SessionsStore, Option<String>) {
    if let Some(msg) = db_ctx.startup_error_for(StoreKind::Sessions) {
        if db_ctx.init_error.is_none() {
            notif_sender.emit(
                NotificationRequest::click_through(
                    NotificationCategory::System,
                    NotificationSeverity::Warning,
                    "Could not load sessions",
                )
                .with_summary(msg.clone()),
            );
        }
        return (SessionsStore::default(), Some(msg));
    }
    match &db_ctx.db {
        Some(db) => match load_scoped_sessions(db, game, league) {
            Ok(loaded) => (loaded, None),
            Err(msg) => {
                notif_sender.emit(
                    NotificationRequest::click_through(
                        NotificationCategory::System,
                        NotificationSeverity::Warning,
                        "Could not load sessions",
                    )
                    .with_summary(msg.clone()),
                );
                (SessionsStore::default(), Some(msg))
            }
        },
        None => (SessionsStore::default(), db_ctx.init_error.clone()),
    }
}

/// Initializes the persistent [`SessionsHandle`] backed by `desktop.db`,
/// background 1-second session timer driven by [`ClientLogState`], and live ETag-cached
/// `PriceIndex` fetcher.
pub fn use_sessions_controller(args: SessionsControllerArgs) -> SessionsHandle {
    let db_ctx = use_context::<DesktopDbContext>();
    let notif_init = args.notif_sender.clone();
    let init_db_ctx = db_ctx.clone();
    let init_game = args.active_game;
    let init_lg = args.active_league.clone();
    let (initial_store, initial_err) = use_hook(move || {
        load_initial_sessions(&init_db_ctx, init_game, init_lg.as_deref(), &notif_init)
    });
    let initial_blocked = initial_err.is_some();

    let store_sig = use_signal(move || initial_store);
    let load_error_sig = use_signal(move || initial_err);
    let auto_persist_blocked = use_signal(move || initial_blocked);
    let price_index_sig = use_signal(|| Option::<CachedPriceIndex>::None);
    let price_index_error_sig = use_signal(|| Option::<String>::None);
    let mut active_scope = use_signal(|| (args.active_game, args.active_league.clone()));
    let dirty_timer_sessions = use_hook(|| Arc::new(Mutex::new(HashSet::<u64>::new())));

    let handle = SessionsHandle {
        store: store_sig,
        price_index: price_index_sig,
        price_index_error: price_index_error_sig,
        load_error: load_error_sig,
        auto_persist_blocked,
        active_scope,
        dirty_timer_sessions,
        db_ctx,
        notif_sender: args.notif_sender.clone(),
    };
    use_context_provider(|| handle.clone());

    let next_scope = (args.active_game, args.active_league.clone());
    if *active_scope.peek() != next_scope {
        handle.flush_dirty_timers();
        active_scope.set(next_scope);
        if load_error_sig.peek().is_none()
            && let Err(msg) = handle.reload_active_scope()
        {
            let mut err_sig = load_error_sig;
            let mut blocked_sig = auto_persist_blocked;
            err_sig.set(Some(msg));
            blocked_sig.set(true);
        }
    }

    use_price_index_sync(
        args.api_client,
        args.active_game,
        args.active_league,
        args.price_index_rev,
        price_index_sig,
        price_index_error_sig,
    );
    use_session_timer_loop(handle.clone(), args.client_log_rx, &args.shutdown_tx);

    handle
}

fn use_price_index_sync(
    api_client: Option<ApiClient>,
    active_game: Game,
    active_league: Option<String>,
    price_index_rev: Signal<u64>,
    mut price_index_sig: Signal<Option<CachedPriceIndex>>,
    mut price_index_error_sig: Signal<Option<String>>,
) {
    let mut idx_task = use_signal(|| Option::<Task>::None);
    let mut idx_seq = use_signal(|| 0u64);
    let mut last_idx_scope = use_signal(|| (active_game, active_league.clone()));

    use_effect(use_reactive(
        &(api_client, active_game, active_league, price_index_rev()),
        move |(client_opt, game, league_opt, _rev)| {
            if let Some(prev) = idx_task.write().take() {
                prev.cancel();
            }
            let seq = idx_seq.peek().wrapping_add(1);
            idx_seq.set(seq);

            let scope = (game, league_opt.clone());
            if *last_idx_scope.peek() != scope {
                last_idx_scope.set(scope);
                price_index_sig.set(None);
                price_index_error_sig.set(None);
            }

            let (Some(client), Some(league)) = (client_opt, league_opt) else {
                price_index_sig.set(None);
                price_index_error_sig.set(None);
                return;
            };

            let task = spawn(async move {
                match client.price_index(game, &league).await {
                    Ok(resp) => {
                        if *idx_seq.peek() != seq {
                            return;
                        }
                        let lookup = Arc::new(PriceIndexLookup::from_response((*resp).clone()));
                        price_index_sig.set(Some(CachedPriceIndex(lookup)));
                        price_index_error_sig.set(None);
                    }
                    Err(err) => {
                        if *idx_seq.peek() != seq {
                            return;
                        }
                        tracing::warn!(%game, league = %league, error = %err, "sessions price index fetch failed");
                        price_index_error_sig.set(Some(err.user_message()));
                    }
                }
            });
            idx_task.set(Some(task));
        },
    ));
}

fn use_session_timer_loop(
    handle_loop: SessionsHandle,
    client_log_rx: watch::Receiver<ClientLogState>,
    shutdown_tx: &watch::Sender<bool>,
) {
    let shutdown_rx = shutdown_tx.subscribe();
    use_future(move || {
        let handle_loop = handle_loop.clone();
        let mut shutdown_rx = shutdown_rx.clone();
        let client_log_rx = client_log_rx.clone();
        async move {
            let mut secs_since_save = 0u64;
            loop {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            handle_loop.flush_sync();
                            return;
                        }
                    }
                }

                let active_ids: Vec<u64> = handle_loop
                    .store
                    .peek()
                    .sessions
                    .iter()
                    .filter(|s| s.is_active())
                    .map(|s| s.id)
                    .collect();
                if active_ids.is_empty() {
                    secs_since_save = 0;
                    continue;
                }

                let log_snapshot = client_log_rx.borrow().clone();
                let now = Utc::now().timestamp();
                let mut store_sig = handle_loop.store;
                let tick = apply_session_tick(&mut store_sig.write(), &log_snapshot, now, 1);
                if tick.changed {
                    {
                        let mut guard = handle_loop
                            .dirty_timer_sessions
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        for sid in active_ids {
                            guard.insert(sid);
                        }
                    }
                    secs_since_save = secs_since_save.saturating_add(1);
                    if tick.run_transition || secs_since_save >= ACTIVE_PERSIST_INTERVAL_SECS {
                        secs_since_save = 0;
                        handle_loop.flush_dirty_timers();
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use avarum_core::Realm;
    use avarum_core::price_check::{PriceIndexEntry, named_lookup_key};
    use avarum_core::sessions::{FarmingSession, SessionStatus};

    use super::*;
    use crate::client_log::{LogEvent, apply_log_event};

    fn test_session(game: Game) -> FarmingSession {
        FarmingSession {
            id: 0,
            game,
            realm: Realm::Pc,
            league: "Covens".to_owned(),
            name: "Test Session".to_owned(),
            strategy_name: "Strongbox".to_owned(),
            preset_id: None,
            base_unit: match game {
                Game::Poe1 => "c".to_owned(),
                Game::Poe2 => "ex".to_owned(),
            },
            divine_rate: Some(150.0),
            loadout: Vec::new(),
            extra_cost_per_map_base: 10.0,
            started_at: 1_700_000_000,
            status: SessionStatus::Active,
            active_map_secs: 0,
            hideout_secs: 0,
            afk_secs: 0,
            manual_map_count: 0,
            runs: Vec::new(),
            loot: Vec::new(),
            notes: String::new(),
            next_run_id: 1,
            next_loot_id: 1,
            last_overflow_instance_id: None,
            last_overflow_instance_seed: None,
            pending_map_snapshot: None,
        }
    }

    fn make_history_entry(
        id: u64,
        game: Game,
        league: &str,
        checked_at: i64,
        unit: &str,
        instant: Option<f64>,
        starred: bool,
    ) -> PriceHistoryEntry {
        let parsed = parse_item_text(
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 2/20\n",
        )
        .unwrap();
        PriceHistoryEntry {
            id,
            checked_at,
            game,
            league: league.to_owned(),
            item: parsed,
            instant_base: instant,
            instant_unit: unit.to_owned(),
            icon_file: Some("div.png".to_owned()),
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred,
        }
    }

    #[test]
    fn tick_tracks_map_runs_deduplicates_portal_reentry_delayed_cid_and_excludes_afk() {
        let mut store = SessionsStore::default();
        store.start_session(test_session(Game::Poe2), 100).unwrap();

        let mut log = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };

        // Hideout with trailing InstanceId must NOT leak into Map 1.
        let _ = apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(1),
            },
        );
        let _ = apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::InstanceId("hideout-cid".to_owned()),
        );
        let t1 = apply_session_tick(&mut store, &log, 101, 5);
        assert!(t1.changed);
        assert!(!t1.run_transition);
        assert_eq!(store.sessions[0].hideout_secs, 5);
        assert_eq!(store.sessions[0].runs.len(), 0);

        // Enter Map 1: AreaGenerated arrives on tick T, InstanceId arrives on tick T+1.
        let _ = apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapSwampTower".to_owned(),
                area_level: 79,
                seed: Some(77),
            },
        );
        let t2 = apply_session_tick(&mut store, &log, 110, 6);
        assert!(t2.run_transition);
        assert_eq!(store.sessions[0].runs.len(), 1);

        let _ = apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::InstanceId("map1-cid".to_owned()),
        );
        let t2b = apply_session_tick(&mut store, &log, 116, 6);
        assert!(!t2b.run_transition);
        assert_eq!(store.sessions[0].runs.len(), 1);
        assert_eq!(
            store.sessions[0].runs[0].instance_id.as_deref(),
            Some("map1-cid")
        );
        assert_eq!(store.sessions[0].active_map_secs, 12);

        // Portal back to Hideout, then re-enter SAME Waystone instance.
        let _ = apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(1),
            },
        );
        let t3 = apply_session_tick(&mut store, &log, 125, 3);
        assert!(t3.run_transition);
        assert_eq!(store.sessions[0].hideout_secs, 8);

        let _ = apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::InstanceId("map1-cid".to_owned()),
        );
        let _ = apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapSwampTower".to_owned(),
                area_level: 79,
                seed: Some(77),
            },
        );
        let t4 = apply_session_tick(&mut store, &log, 130, 8);
        assert!(!t4.run_transition);
        assert_eq!(store.sessions[0].runs.len(), 1);
        assert_eq!(store.sessions[0].runs[0].active_secs, 20);
        assert_eq!(store.sessions[0].active_map_secs, 20);

        // AFK pauses both map and hideout counters.
        let _ = apply_log_event(&mut log, Game::Poe2, &LogEvent::AfkChanged(true));
        let t5 = apply_session_tick(&mut store, &log, 140, 30);
        assert!(t5.changed);
        assert_eq!(store.sessions[0].afk_secs, 30);
        assert_eq!(store.sessions[0].active_map_secs, 20);
    }

    #[test]
    fn tick_past_500_runs_records_and_deduplicates_unbounded_runs() {
        let mut store = SessionsStore::default();
        let mut s = test_session(Game::Poe1);
        for i in 0..500usize {
            let seed = format!("Map:{i}");
            assert!(s.enter_map_run(
                "Map",
                Some(83),
                None,
                Some(&seed),
                100 + i64::try_from(i).unwrap()
            ));
        }
        store.start_session(s, 1000).unwrap();

        let mut log = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let _ = apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaGenerated {
                area_id: "MapOverflow".to_owned(),
                area_level: 83,
                seed: Some(9999),
            },
        );
        let first = apply_session_tick(&mut store, &log, 1001, 1);
        let second = apply_session_tick(&mut store, &log, 1002, 1);
        let third = apply_session_tick(&mut store, &log, 1003, 1);
        assert!(first.run_transition);
        assert!(!second.run_transition);
        assert!(!third.run_transition);
        assert_eq!(store.sessions[0].runs.len(), 501);
        assert_eq!(store.sessions[0].manual_map_count, 0);
    }

    #[test]
    fn manual_stopwatch_mode_ticks_when_client_log_watcher_is_disabled() {
        let mut store = SessionsStore::default();
        store.start_session(test_session(Game::Poe1), 100).unwrap();
        let log = ClientLogState::default();
        let tick = apply_session_tick(&mut store, &log, 105, 10);
        assert!(tick.changed);
        assert!(!tick.run_transition);
        assert_eq!(store.sessions[0].active_map_secs, 10);
    }

    #[test]
    fn clipboard_attach_and_loot_helpers_validate_scope_and_price() {
        let mut session = test_session(Game::Poe1);
        let map_txt = "Item Class: Maps\nRarity: Rare\nDoom\nCrimson Temple Map\n--------\nMap Tier: 16\nItem Quantity: +105% (augmented)\n";
        let attached = attach_map_text_to_session(&mut session, map_txt, 500, true).unwrap();
        assert!(attached.queued_for_next_map);
        assert_eq!(attached.snapshot.tier, Some(16));
        assert!(session.pending_map_snapshot.is_some());

        let idx_resp = PriceIndexResponse {
            game: Game::Poe1,
            league: "Covens".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![PriceIndexEntry {
                lookup_key: named_lookup_key("Divine Orb"),
                display_name: "Divine Orb".to_owned(),
                base_type: None,
                variant: None,
                category: "Currency".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: None,
                base_value: Some(151.0),
                divine_value: Some(1.0),
                exchange_buy: Some(152.0),
                exchange_sell: Some(150.0),
                listings: Some(100),
                volume_24h: Some(500.0),
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            }],
        };
        let lookup = PriceIndexLookup::from_response(idx_resp);
        let div_txt = "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 3/20\n";
        let out = add_clipboard_loot_to_session(&mut session, div_txt, Some(&lookup), 510).unwrap();
        assert!(out.priced);
        assert!((out.quantity - 3.0).abs() < 1e-6);
        assert!((out.unit_price_base - 150.0).abs() < 1e-6);
    }

    #[test]
    fn import_price_history_filters_unit_time_starred_and_deduplicates() {
        let mut session = test_session(Game::Poe1);
        session.started_at = 1_000;
        let entries = vec![
            make_history_entry(1, Game::Poe1, "Covens", 900, "c", Some(150.0), true),
            make_history_entry(2, Game::Poe1, "Covens", 1_100, "c", Some(150.0), false),
            make_history_entry(3, Game::Poe1, "Covens", 1_200, "ex", Some(15.0), false),
            make_history_entry(4, Game::Poe1, "Covens", 1_250, "c", None, false),
            make_history_entry(5, Game::Poe2, "Covens", 1_300, "c", Some(150.0), true),
        ];

        let r1 = import_price_history_into_session(&mut session, &entries, false, 1_400);
        assert_eq!(r1.imported, 1); // only id 2
        assert_eq!(r1.skipped_unit_mismatch, 1); // id 3
        assert_eq!(r1.skipped_unpriced, 1); // id 4

        let r2 = import_price_history_into_session(&mut session, &entries, false, 1_410);
        assert_eq!(r2.imported, 0);
        assert_eq!(r2.skipped_duplicates, 1);

        let r3 = import_price_history_into_session(&mut session, &entries, true, 1_420);
        assert_eq!(r3.imported, 1); // id 1 (starred before session start)
    }

    #[tokio::test]
    async fn sqlite_round_trips_sessions_store() {
        let db = crate::db::DesktopDb::connect_in_memory().await.unwrap();
        db.migrate().await.unwrap();

        let mut store1 = SessionsStore::default();
        store1
            .start_session(test_session(Game::Poe1), 1234)
            .unwrap();
        store1.sessions[0].manual_map_count = 42;
        db.upsert_session(&store1.sessions[0]).await.unwrap();

        let loaded = db
            .load_sessions_for(Game::Poe1, Realm::Pc, "Covens")
            .await
            .unwrap();
        assert_eq!(loaded, store1);
        assert_eq!(loaded.sessions[0].manual_map_count, 42);
    }
}

//! Persistent local Flip & Realized P&L Ledger store (`desktop.db`), shared
//! Dioxus context handle, 1-click draft builders, and hideout-vs-map session
//! time accumulator.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use avarum_core::best_crafts::CraftRow;
use avarum_core::flips::{
    FlipEntry, FlipStrategy, FlipUpdate, FlipsStore, NewFlipInput, ScopeTimeLedger, TradeDirection,
    TradeWhisperEvent, scope_key,
};
use avarum_core::orders::{ActiveOrder, OrderSide};
use avarum_core::positions::HeldPosition;
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::prelude::*;
use tokio::sync::watch;

use crate::client_log::{ClientLogState, ZoneKind};
use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};
use crate::price_history::PriceHistoryEntry;
use crate::sessions::CachedPriceIndex;

/// Persist interval (seconds) for periodic hideout/map time checkpoints.
const TIME_PERSIST_INTERVAL_SECS: u64 = 15;

/// Prefilled flip draft constructed from another tool (`Best Crafts`, `Price Check`,
/// `Orders`, `Positions`, or a captured `Client.txt` trade whisper).
#[derive(Debug, Clone, PartialEq)]
pub struct FlipDraft {
    /// Attributed source strategy.
    pub strategy: FlipStrategy,
    /// Item display label.
    pub item: String,
    /// Quantity traded.
    pub quantity: f64,
    /// Estimated or actual cost basis in `unit`.
    pub cost_basis: f64,
    /// Currency short unit (`"div"`, `"c"`, `"ex"`).
    pub unit: String,
    /// Optional Divine conversion rate (`base units per 1 div`).
    pub divine_rate: Option<f64>,
    /// Optional gold spent.
    pub gold_spent: Option<u64>,
    /// Optional realized exit if logging a completed sale/flip.
    pub realized_exit: Option<f64>,
    /// Optional prefilled notes.
    pub notes: String,
}

impl FlipDraft {
    /// Builds a 1-click flip draft from a `Best Crafts` row.
    #[must_use]
    pub fn from_craft(row: &CraftRow, divine_rate: Option<f64>, base_unit: &str) -> Self {
        let use_div = divine_rate.is_some_and(|r| r.is_finite() && r > 0.0) && row.cost >= 200.0;
        let (cost_basis, unit) = if use_div && let Some(div_r) = divine_rate {
            (row.cost / div_r, "div".to_owned())
        } else {
            (row.cost, base_unit.to_owned())
        };
        let item = row
            .to_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&row.label)
            .to_owned();
        Self {
            strategy: FlipStrategy::BestCrafts,
            item,
            quantity: f64::from(row.out_qty.max(1)),
            cost_basis,
            unit,
            divine_rate,
            gold_spent: row.gold.gold,
            realized_exit: None,
            notes: row.label.clone(),
        }
    }

    /// Builds a 1-click flip draft from a `Price Check` history entry.
    #[must_use]
    pub fn from_price_check(entry: &PriceHistoryEntry, divine_rate: Option<f64>) -> Self {
        let unit_val = entry.best_base_value().unwrap_or(0.0);
        let qty = entry.item.stack_size.map_or(1, |s| s.current.max(1));
        Self {
            strategy: FlipStrategy::PriceCheck,
            item: entry.item.name.clone(),
            quantity: f64::from(qty),
            cost_basis: unit_val * f64::from(qty),
            unit: entry.instant_unit.clone(),
            divine_rate,
            gold_spent: None,
            realized_exit: None,
            notes: String::new(),
        }
    }

    /// Builds a 1-click flip draft from an `Invest -> Orders` active Faustus order.
    #[must_use]
    pub fn from_order(order: &ActiveOrder, divine_rate: Option<f64>) -> Self {
        let total = order.total_pricing_value();
        let (cost_basis, realized_exit) = match order.side {
            OrderSide::Buy => (total, None),
            OrderSide::Sell => (0.0, Some(total)),
        };
        Self {
            strategy: FlipStrategy::Orders,
            item: order.item.clone(),
            quantity: order.quantity,
            cost_basis,
            unit: order.unit.clone(),
            divine_rate,
            gold_spent: None,
            realized_exit,
            notes: format!("Slot {} ({})", order.slot, order.side.label()),
        }
    }

    /// Builds a 1-click flip draft from an `Invest -> Positions` held position.
    #[must_use]
    pub fn from_position(pos: &HeldPosition, divine_rate: Option<f64>) -> Self {
        let total_cost = pos.entry_cost_quote();
        let realized_exit = match pos.status {
            avarum_core::positions::PositionStatus::Closed { exit_price, .. }
                if pos.entry_unit.eq_ignore_ascii_case(&pos.exit_unit) =>
            {
                Some(exit_price * pos.quantity)
            }
            _ => None,
        };
        Self {
            strategy: FlipStrategy::Positions,
            item: pos.item.clone(),
            quantity: pos.quantity,
            cost_basis: total_cost,
            unit: pos.entry_unit.clone(),
            divine_rate,
            gold_spent: None,
            realized_exit,
            notes: pos.origin.label().to_owned(),
        }
    }

    /// Builds a 1-click flip draft from a live `Client.txt` trade whisper.
    #[must_use]
    pub fn from_whisper(whisper: &TradeWhisperEvent, divine_rate: Option<f64>) -> Self {
        match whisper.direction {
            TradeDirection::OutgoingBuy => Self {
                strategy: FlipStrategy::TradeWhisper,
                item: whisper.item.clone(),
                quantity: whisper.quantity,
                cost_basis: whisper.price,
                unit: whisper.unit.clone(),
                divine_rate,
                gold_spent: None,
                realized_exit: None,
                notes: format!("Bought from {}", whisper.player),
            },
            TradeDirection::IncomingSale => Self {
                strategy: FlipStrategy::TradeWhisper,
                item: whisper.item.clone(),
                quantity: whisper.quantity,
                cost_basis: 0.0,
                unit: whisper.unit.clone(),
                divine_rate,
                gold_spent: None,
                realized_exit: Some(whisper.price),
                notes: format!("Sold to {}", whisper.player),
            },
        }
    }

    /// Converts this draft into a [`NewFlipInput`] scoped to `(game, realm, league)`.
    #[must_use]
    pub fn into_input(self, game: Game, realm: Realm, league: String) -> NewFlipInput {
        NewFlipInput {
            game,
            realm,
            league,
            strategy: self.strategy,
            item: self.item,
            quantity: self.quantity,
            cost_basis: self.cost_basis,
            unit: self.unit,
            divine_rate: self.divine_rate,
            gold_spent: self.gold_spent,
            realized_exit: self.realized_exit,
            notes: self.notes,
        }
    }
}

/// Exact deduplication key for a captured trade whisper so same-second whispers
/// with distinct direction, price, quantity, or currency never collide.
pub type WhisperKey = (TradeDirection, String, String, u64, u64, String, i64);

/// Builds the canonical [`WhisperKey`] for `whisper`.
#[must_use]
pub fn whisper_key(whisper: &TradeWhisperEvent) -> WhisperKey {
    (
        whisper.direction,
        whisper.player.clone(),
        whisper.item.clone(),
        whisper.quantity.to_bits(),
        whisper.price.to_bits(),
        whisper.unit.clone(),
        whisper.observed_at,
    )
}

/// Shared Dioxus context handle managing the local flip ledger (`desktop.db`).
#[derive(Clone)]
pub struct FlipsHandle {
    /// Reactive in-memory flip entries store (never mutated by 1-second time ticks).
    pub store: Signal<FlipsStore>,
    /// Separate reactive hideout/map time ledger updated at 1 Hz without re-cloning flip rows.
    pub time_by_scope: Signal<HashMap<String, ScopeTimeLedger>>,
    /// Startup/reload failure message preventing destructive overwrites of corrupt legacy files.
    pub load_error: Signal<Option<String>>,
    /// Non-blocking save error banner.
    pub save_error: Signal<Option<String>>,
    /// Live Divine conversion rate cache per `(game, league)` populated by Exchange/PriceIndex.
    pub live_div_rates: Signal<HashMap<(Game, String), f64>>,
    /// Dismissed whisper keys for the current session.
    pub dismissed_whispers: Signal<Vec<WhisperKey>>,
    db: DesktopDbContext,
    active_game: Signal<Game>,
    active_league: Signal<Option<String>>,
    dirty_time_scopes: Arc<Mutex<HashSet<(Game, Realm, String)>>>,
}

impl PartialEq for FlipsHandle {
    fn eq(&self, other: &Self) -> bool {
        self.store == other.store && self.db == other.db
    }
}

impl FlipsHandle {
    /// Logs a new flip entry and persists incrementally to `desktop.db`.
    ///
    /// # Errors
    /// Returns a plain-sentence error if the store is locked by a load error or validation fails.
    pub fn add_flip(&self, input: NewFlipInput) -> Result<u64, String> {
        if self.load_error.peek().is_some() {
            return Err("Resolve the flip ledger load error before saving new entries.".to_owned());
        }
        let mut store = self.store;
        let id = store.write().add_flip(input, Utc::now().timestamp())?;
        if let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue_op(DbWriteOp::UpsertFlip {
                entry,
                source_merchant_id: None,
                source_order_id: None,
                source_position_id: None,
            });
        }
        Ok(id)
    }

    /// Closes an open flip with `realized_exit` proceeds and persists.
    ///
    /// # Errors
    /// Returns a plain-sentence error on validation failure or missing entry.
    pub fn close_flip(
        &self,
        id: u64,
        realized_exit: f64,
        divine_rate: Option<f64>,
        gold_extra: Option<u64>,
    ) -> Result<(), String> {
        let mut store = self.store;
        store.write().close_flip(
            id,
            realized_exit,
            divine_rate,
            gold_extra,
            Utc::now().timestamp(),
        )?;
        if let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue_op(DbWriteOp::UpsertFlip {
                entry,
                source_merchant_id: None,
                source_order_id: None,
                source_position_id: None,
            });
        }
        Ok(())
    }

    /// Reopens a closed flip entry and persists.
    pub fn reopen_flip(&self, id: u64) -> bool {
        let mut store = self.store;
        let changed = store.write().reopen_flip(id);
        if changed && let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue_op(DbWriteOp::UpsertFlip {
                entry,
                source_merchant_id: None,
                source_order_id: None,
                source_position_id: None,
            });
        }
        changed
    }

    /// Updates editable metadata on an existing flip entry and persists.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error if inputs are invalid.
    pub fn update_flip(&self, id: u64, update: &FlipUpdate) -> Result<(), String> {
        let mut store = self.store;
        store.write().update_flip(id, update)?;
        if let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue_op(DbWriteOp::UpsertFlip {
                entry,
                source_merchant_id: None,
                source_order_id: None,
                source_position_id: None,
            });
        }
        Ok(())
    }

    /// Removes a flip entry by `id`, returning it for Undo support, and persists.
    pub fn remove_flip(&self, id: u64) -> Option<FlipEntry> {
        let mut store = self.store;
        let removed = store.write().remove_flip(id)?;
        self.enqueue_op(DbWriteOp::DeleteFlip(id));
        Some(removed)
    }

    /// Restores a previously removed flip entry and persists.
    pub fn restore_flip(&self, entry: FlipEntry) {
        let mut store = self.store;
        store.write().restore_flip(entry.clone());
        self.enqueue_op(DbWriteOp::UpsertFlip {
            entry,
            source_merchant_id: None,
            source_order_id: None,
            source_position_id: None,
        });
    }

    /// Resets hideout/map time counters for `(game, realm, league)` and persists,
    /// returning the prior counters for Undo support.
    pub fn reset_scope_time(&self, game: Game, realm: Realm, league: &str) -> ScopeTimeLedger {
        let key = scope_key(game, realm, league);
        let mut time_sig = self.time_by_scope;
        let prior = time_sig.write().remove(&key).unwrap_or_default();
        let mut store = self.store;
        let _ = store.write().reset_scope_time(game, realm, league);
        {
            let mut dirty = self
                .dirty_time_scopes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            dirty.remove(&(game, realm, league.to_owned()));
        }
        self.enqueue_op(DbWriteOp::DeleteFlipScopeTime {
            game,
            realm,
            league: league.to_owned(),
        });
        prior
    }

    /// Restores previously captured hideout/map time counters for `(game, realm, league)` and persists.
    pub fn restore_scope_time(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        prior: ScopeTimeLedger,
    ) {
        if prior.hideout_secs == 0 && prior.map_secs == 0 {
            return;
        }
        let key = scope_key(game, realm, league);
        let updated = {
            let mut time_sig = self.time_by_scope;
            let mut guard = time_sig.write();
            let entry = guard.entry(key).or_default();
            entry.hideout_secs = entry.hideout_secs.saturating_add(prior.hideout_secs);
            entry.map_secs = entry.map_secs.saturating_add(prior.map_secs);
            *entry
        };
        let mut store = self.store;
        store.write().restore_scope_time(game, realm, league, prior);
        {
            let mut dirty = self
                .dirty_time_scopes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            dirty.remove(&(game, realm, league.to_owned()));
        }
        self.enqueue_op(DbWriteOp::UpsertFlipScopeTime {
            game,
            realm,
            league: league.to_owned(),
            time: updated,
        });
    }

    /// Returns the live hideout/map [`ScopeTimeLedger`] for `(game, realm, league)`.
    #[must_use]
    pub fn scope_time(&self, game: Game, realm: Realm, league: &str) -> ScopeTimeLedger {
        let key = scope_key(game, realm, league);
        self.time_by_scope
            .read()
            .get(&key)
            .copied()
            .unwrap_or_default()
    }

    /// Records the latest known Divine rate (`base units per 1 div`) for `(game, league)`.
    pub fn set_live_div_rate(&self, game: Game, league: &str, rate: f64) {
        if !rate.is_finite() || rate <= 0.0 {
            return;
        }
        let key = (game, league.to_owned());
        if self.live_div_rates.peek().get(&key).copied() == Some(rate) {
            return;
        }
        let mut rates = self.live_div_rates;
        rates.write().insert(key, rate);
    }

    /// Returns the cached live Divine rate for `(game, league)`, if known.
    #[must_use]
    pub fn live_div_rate(&self, game: Game, league: &str) -> Option<f64> {
        self.live_div_rates
            .read()
            .get(&(game, league.to_owned()))
            .copied()
    }

    /// Dismisses a trade whisper shortcut from the recent whispers strip.
    pub fn dismiss_whisper(&self, whisper: &TradeWhisperEvent) {
        let key = whisper_key(whisper);
        let mut dismissed = self.dismissed_whispers;
        let mut guard = dismissed.write();
        if !guard.contains(&key) {
            guard.push(key);
            if guard.len() > 60 {
                let overflow = guard.len() - 60;
                guard.drain(0..overflow);
            }
        }
    }

    /// Returns `true` when `whisper` has already been logged or dismissed.
    #[must_use]
    pub fn is_whisper_dismissed(&self, whisper: &TradeWhisperEvent) -> bool {
        let key = whisper_key(whisper);
        self.dismissed_whispers.read().contains(&key)
    }

    /// Reloads flips and hideout/map time from `desktop.db` for `(game, league)`.
    pub fn reload_for_scope(&self, game: Game, league: Option<&str>) {
        if self.load_error.peek().is_some() {
            return;
        }
        let Some(db) = &self.db.db else {
            return;
        };
        self.enqueue_dirty_time_scopes();
        db.flush_sync();
        let db_clone = db.clone();
        let league_owned = league.map(str::to_owned);
        let loaded = db.block_on(async move {
            match league_owned {
                Some(lg) => db_clone.load_flips_for(game, Realm::Pc, &lg).await,
                None => db_clone.load_all_flips().await,
            }
        });
        match loaded {
            Ok(Ok(store)) => {
                let mut time_sig = self.time_by_scope;
                let mut store_sig = self.store;
                let mut save_err = self.save_error;
                time_sig.set(store.time_by_scope.clone());
                store_sig.set(store);
                if save_err.peek().is_some() {
                    save_err.set(None);
                }
            }
            Ok(Err(err)) | Err(err) => {
                let mut save_err = self.save_error;
                save_err.set(Some(err.user_message(Some(StoreKind::Flips))));
            }
        }
    }

    /// Retries legacy `flips.json` import and reloads from `desktop.db` after a startup error.
    pub fn retry_load(&self) {
        let mut load_err = self.load_error;
        let Some(db) = &self.db.db else {
            load_err.set(self.db.startup_error_for(StoreKind::Flips));
            return;
        };
        match db.retry_legacy_import_sync(StoreKind::Flips) {
            Ok(()) => {
                load_err.set(None);
                let game = *self.active_game.peek();
                let league = self.active_league.peek().clone();
                self.reload_for_scope(game, league.as_deref());
            }
            Err(msg) => {
                load_err.set(Some(msg));
            }
        }
    }

    /// Abandons a corrupt legacy `flips.json` (preserving it as `.corrupt.bak`) and starts clean.
    pub fn reset_corrupt_store(&self) {
        let mut load_err = self.load_error;
        let Some(db) = &self.db.db else {
            return;
        };
        match db.reset_corrupt_legacy_sync(StoreKind::Flips) {
            Ok(()) => {
                load_err.set(None);
                let game = *self.active_game.peek();
                let league = self.active_league.peek().clone();
                self.reload_for_scope(game, league.as_deref());
            }
            Err(msg) => {
                load_err.set(Some(msg));
            }
        }
    }

    /// Flushes any dirty hideout/map timers and pending SQLite writes synchronously
    /// (called on window close / tray quit).
    pub fn flush_sync(&self) {
        if self.load_error.peek().is_some() {
            return;
        }
        self.enqueue_dirty_time_scopes();
        self.db.flush_sync();
    }

    fn enqueue_dirty_time_scopes(&self) {
        if self.load_error.peek().is_some() {
            return;
        }
        let scopes: Vec<(Game, Realm, String)> = {
            let mut dirty = self
                .dirty_time_scopes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            dirty.drain().collect()
        };
        if scopes.is_empty() {
            return;
        }
        let time_map = self.time_by_scope.peek();
        for (game, realm, league) in scopes {
            let key = scope_key(game, realm, &league);
            if let Some(&time) = time_map.get(&key) {
                self.enqueue_op(DbWriteOp::UpsertFlipScopeTime {
                    game,
                    realm,
                    league,
                    time,
                });
            }
        }
    }

    fn enqueue_op(&self, op: DbWriteOp) {
        if self.load_error.peek().is_some() {
            return;
        }
        if let Some(db) = &self.db.db {
            db.enqueue_write(op);
        }
    }
}

/// Arguments passed to [`use_flips_controller`] from the root `App` shell.
pub struct FlipsControllerArgs {
    /// Currently selected game.
    pub active_game: Game,
    /// Currently selected league name, if resolved.
    pub active_league: Option<String>,
    /// Live `ClientLogState` receiver for hideout-vs-map time accumulation.
    pub client_log_rx: watch::Receiver<ClientLogState>,
    /// Shared live `PriceIndex` signal (from `SessionsHandle`) supplying Divine conversion rates.
    pub price_index: Signal<Option<CachedPriceIndex>>,
    /// App shutdown signal.
    pub shutdown_tx: watch::Sender<bool>,
}

/// Initializes the root-scoped [`FlipsHandle`] context, `desktop.db` persistence,
/// live Divine rate sync, and 1-second active hideout-vs-map time tracker driven
/// by `ClientLogState`.
#[allow(clippy::too_many_lines)]
pub fn use_flips_controller(args: FlipsControllerArgs) -> FlipsHandle {
    let db = use_context::<DesktopDbContext>();
    let init_game = args.active_game;
    let init_league = args.active_league.clone();
    let db_init = db.clone();
    let (init_store, init_err) = use_hook(move || {
        if let Some(err) = db_init.startup_error_for(StoreKind::Flips) {
            return (FlipsStore::default(), Some(err));
        }
        let Some(handle) = &db_init.db else {
            return (FlipsStore::default(), None);
        };
        let handle_clone = handle.clone();
        let lg = init_league;
        match handle.block_on(async move {
            match lg {
                Some(league) => {
                    handle_clone
                        .load_flips_for(init_game, Realm::Pc, &league)
                        .await
                }
                None => handle_clone.load_all_flips().await,
            }
        }) {
            Ok(Ok(store)) => (store, None),
            Ok(Err(err)) | Err(err) => (
                FlipsStore::default(),
                Some(err.user_message(Some(StoreKind::Flips))),
            ),
        }
    });

    let mut game_sig = use_signal(|| args.active_game);
    if *game_sig.peek() != args.active_game {
        game_sig.set(args.active_game);
    }
    let mut league_sig = use_signal(|| args.active_league.clone());
    if *league_sig.peek() != args.active_league {
        league_sig.set(args.active_league.clone());
    }

    let init_time = init_store.time_by_scope.clone();
    let store_sig = use_signal(move || init_store);
    let time_by_scope = use_signal(move || init_time);
    let load_error = use_signal(move || init_err);
    let mut save_error = use_signal(|| Option::<String>::None);
    let live_div_rates = use_signal(HashMap::<(Game, String), f64>::new);
    let dismissed_whispers = use_signal(Vec::<WhisperKey>::new);
    let dirty_time_scopes = use_hook(|| Arc::new(Mutex::new(HashSet::new())));

    // Subscribe to background SQLite write errors for the flip ledger.
    let db_err_ctx = db.clone();
    use_hook(move || {
        let Some(handle) = db_err_ctx.db else {
            return;
        };
        let mut rx = handle.subscribe_errors();
        spawn(async move {
            loop {
                match rx.recv().await {
                    Ok((StoreKind::Flips, msg)) => {
                        save_error.set(Some(msg));
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    });

    let handle = FlipsHandle {
        store: store_sig,
        time_by_scope,
        load_error,
        save_error,
        live_div_rates,
        dismissed_whispers,
        db,
        active_game: game_sig,
        active_league: league_sig,
        dirty_time_scopes,
    };
    use_context_provider(|| handle.clone());

    // Reload active-league slice from `desktop.db` whenever `(game, league)` changes.
    let mut loaded_scope = use_signal(|| (args.active_game, args.active_league.clone()));
    let next_scope = (args.active_game, args.active_league);
    if *loaded_scope.peek() != next_scope {
        loaded_scope.set(next_scope.clone());
        handle.reload_for_scope(next_scope.0, next_scope.1.as_deref());
    }

    // Mirror live Divine conversion rates from the shared `PriceIndex` cache.
    let handle_rates = handle.clone();
    let price_index = args.price_index;
    use_effect(move || {
        if let Some(cached) = price_index.read().as_ref() {
            let resp = cached.0.response();
            if let Some(div_rate) = resp.divine_rate {
                handle_rates.set_live_div_rate(resp.game, &resp.league, div_rate);
            }
        }
    });

    // 1-second active hideout vs. map time accumulator driven by opt-in `ClientLogState`.
    use_flips_timer_loop(
        handle.clone(),
        game_sig,
        league_sig,
        args.client_log_rx,
        args.shutdown_tx,
    );

    handle
}

fn use_flips_timer_loop(
    handle_timer: FlipsHandle,
    game_sig: Signal<Game>,
    league_sig: Signal<Option<String>>,
    client_log_rx: watch::Receiver<ClientLogState>,
    shutdown_tx: watch::Sender<bool>,
) {
    use_hook(move || {
        let mut rx = shutdown_tx.subscribe();
        let log_rx = client_log_rx;
        spawn(async move {
            let mut ticks_since_save = 0u64;
            loop {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    _ = rx.changed() => {
                        if *rx.borrow() {
                            break;
                        }
                    }
                }
                if *rx.borrow() {
                    break;
                }
                if handle_timer.load_error.peek().is_some() {
                    continue;
                }
                let log_snap = log_rx.borrow().clone();
                if !log_snap.enabled {
                    continue;
                }
                let game = *game_sig.peek();
                // Gate strictly on live active_game so startup-seeded historical tail lines
                // or an idle background game client never tick active hideout/map time.
                if log_snap.active_game != Some(game) {
                    continue;
                }
                let Some(league) = league_sig.peek().clone() else {
                    continue;
                };
                let st = log_snap.for_game(game);
                if st.afk {
                    continue;
                }
                let Some(zone) = &st.zone else {
                    continue;
                };
                let (hideout_d, map_d) = match zone.kind {
                    ZoneKind::Hideout | ZoneKind::Town => (1u64, 0u64),
                    ZoneKind::Map => (0u64, 1u64),
                    ZoneKind::Unknown | ZoneKind::Campaign => (0u64, 0u64),
                };
                if hideout_d == 0 && map_d == 0 {
                    continue;
                }
                let key = scope_key(game, Realm::Pc, &league);
                let mut t = handle_timer.time_by_scope;
                {
                    let mut guard = t.write();
                    let entry = guard.entry(key).or_default();
                    entry.hideout_secs = entry.hideout_secs.saturating_add(hideout_d);
                    entry.map_secs = entry.map_secs.saturating_add(map_d);
                }
                {
                    let mut dirty = handle_timer
                        .dirty_time_scopes
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    dirty.insert((game, Realm::Pc, league));
                }
                ticks_since_save += 1;
                if ticks_since_save >= TIME_PERSIST_INTERVAL_SECS {
                    ticks_since_save = 0;
                    handle_timer.enqueue_dirty_time_scopes();
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sqlite_flips_store_roundtrip_entries_and_scope_time() {
        let db = crate::db::DesktopDb::connect_in_memory().await.unwrap();
        db.migrate().await.unwrap();

        let mut s1 = FlipsStore::default();
        let id = s1
            .add_flip(
                NewFlipInput {
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    strategy: FlipStrategy::Spreads,
                    item: "Divine Orb".to_owned(),
                    quantity: 10.0,
                    cost_basis: 1450.0,
                    unit: "c".to_owned(),
                    divine_rate: Some(150.0),
                    gold_spent: Some(25_000),
                    realized_exit: Some(1520.0),
                    notes: "Spread pass".to_owned(),
                },
                1_000,
            )
            .unwrap();
        let entry = s1.entries.iter().find(|e| e.id == id).unwrap();
        db.upsert_flip(entry, None, None, None).await.unwrap();
        db.upsert_flip_scope_time(
            Game::Poe1,
            Realm::Pc,
            "Covens",
            ScopeTimeLedger {
                hideout_secs: 120,
                map_secs: 600,
            },
        )
        .await
        .unwrap();

        let loaded = db
            .load_flips_for(Game::Poe1, Realm::Pc, "Covens")
            .await
            .unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].item, "Divine Orb");
        assert_eq!(
            loaded
                .time_by_scope
                .get(&scope_key(Game::Poe1, Realm::Pc, "Covens"))
                .copied(),
            Some(ScopeTimeLedger {
                hideout_secs: 120,
                map_secs: 600,
            })
        );
    }

    #[test]
    fn flip_draft_builders_preserve_stack_totals_and_order_direction() {
        use avarum_core::item_parser::{ItemRarity, ParsedItem, StackSize};
        use avarum_core::orders::OrderOrigin;

        let pc_entry = PriceHistoryEntry {
            id: 1,
            checked_at: 1_000,
            game: Game::Poe1,
            league: "Covens".to_owned(),
            item: ParsedItem {
                game_hint: Some(Game::Poe1),
                item_class: "Stackable Currency".to_owned(),
                rarity: ItemRarity::Currency,
                name: "Sacred Orb".to_owned(),
                base_type: "Sacred Orb".to_owned(),
                flags: std::collections::BTreeSet::new(),
                influences: Vec::new(),
                item_level: None,
                required_level: None,
                quality: None,
                quality_type: None,
                stack_size: Some(StackSize {
                    current: 10,
                    max: 20,
                }),
                sockets: None,
                gem: None,
                map: None,
                defences: None,
                weapon: None,
                cluster_passives: None,
                divination_reward: None,
                mods: Vec::new(),
                note: None,
                has_advanced_mods: false,
                fingerprint: "fp".to_owned(),
                raw_text: String::new(),
            },
            instant_base: Some(45.0),
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred: false,
        };
        let pc_draft = FlipDraft::from_price_check(&pc_entry, Some(150.0));
        assert!((pc_draft.quantity - 10.0).abs() < 1e-6);
        assert!((pc_draft.cost_basis - 450.0).abs() < 1e-6);

        let sell_order = ActiveOrder {
            id: 7,
            revision: 1,
            slot: 2,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Covens".to_owned(),
            origin: OrderOrigin::Spreads,
            side: OrderSide::Sell,
            item: "Divine Orb".to_owned(),
            item_path: None,
            icon: None,
            market_id: 1,
            unit: "c".to_owned(),
            want_qty: 1550,
            have_qty: 10,
            posted_rate: 155.0,
            quantity: 10.0,
            paired_sell_market_id: None,
            paired_sell_unit: None,
            paired_sell_rate: None,
            posted_at: 1_000,
            alert_enabled: true,
            last_status_alert_key: None,
            last_alerted_status: None,
        };
        let sell_draft = FlipDraft::from_order(&sell_order, Some(150.0));
        assert!((sell_draft.cost_basis - 0.0).abs() < 1e-6);
        assert_eq!(sell_draft.realized_exit, Some(1550.0));

        let buy_order = ActiveOrder {
            side: OrderSide::Buy,
            ..sell_order
        };
        let buy_draft = FlipDraft::from_order(&buy_order, Some(150.0));
        assert!((buy_draft.cost_basis - 1550.0).abs() < 1e-6);
        assert_eq!(buy_draft.realized_exit, None);
    }

    #[test]
    fn whisper_key_distinguishes_same_second_whispers() {
        let w1 = TradeWhisperEvent {
            direction: TradeDirection::IncomingSale,
            player: "Exile".to_owned(),
            item: "Divine Orb".to_owned(),
            quantity: 10.0,
            price: 1500.0,
            unit: "c".to_owned(),
            league: Some("Covens".to_owned()),
            observed_at: 1_700_000_000,
        };
        let w2 = TradeWhisperEvent {
            quantity: 20.0,
            price: 3000.0,
            ..w1.clone()
        };
        assert_ne!(whisper_key(&w1), whisper_key(&w2));
    }
}

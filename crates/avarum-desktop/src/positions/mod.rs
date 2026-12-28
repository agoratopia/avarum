//! Persistent local Held Positions store (`desktop.db`), shared
//! Dioxus context handle, and live SSE + UTC top-of-hour `Orders` alert controller.

pub mod evaluator;

use std::collections::HashMap;
use std::time::Duration;

use avarum_core::invest::{BuyNowDetail, BuyNowKind, BuyNowPlay};
use avarum_core::positions::{
    HeldPosition, PositionMarkToMarket, PositionOrigin, PositionStatus, PositionUpdate,
    PositionsStore, SellWindow,
};
use avarum_core::pricing::{DivineWorth, PricingCurrency};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::config::{AppConfig, NotificationCategory};
use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};
use crate::notifications::{NotificationRequest, NotificationSender, NotificationSeverity};
use crate::positions::evaluator::{PositionsEvalOutput, evaluate_positions};
use crate::routes::ToolId;
use crate::watchlist::evaluator::secs_until_next_utc_hour;

/// Pre-filled draft built from an `Invest` (`Faustus` or `Buy Now`) play for 1-click pinning.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionDraft {
    /// Target game.
    pub game: Game,
    /// Target league name.
    pub league: String,
    /// Source signal or play category.
    pub origin: PositionOrigin,
    /// Item display name.
    pub item: String,
    /// Optional cached server icon filename.
    pub icon: Option<String>,
    /// Buy-leg CX market ID.
    pub buy_market_id: i64,
    /// Sell-leg CX market ID.
    pub sell_market_id: i64,
    /// Entry currency unit (`"c"`, `"ex"`, `"div"`).
    pub entry_unit: String,
    /// Exit currency unit (`"c"`, `"ex"`, `"div"`).
    pub exit_unit: String,
    /// Suggested per-unit entry price in `entry_unit`.
    pub entry_price: f64,
    /// Worth of 1 `entry_unit` in Divine Orbs, when known.
    pub entry_div_each: Option<f64>,
    /// Suggested quantity to track.
    pub quantity: f64,
    /// Optional suggested target exit price in `exit_unit`.
    pub target_exit_price: Option<f64>,
    /// Optional Swing sell window.
    pub sell_window: Option<SellWindow>,
}

/// Resolves the Divine conversion factor (`1 unit = x div`) for `unit` using
/// `divine_worth` first and falling back to Exchange-derived `unit_rates`.
#[must_use]
pub(crate) fn unit_div_each_str(
    unit: &str,
    divine_worth: Option<DivineWorth>,
    unit_rates: &HashMap<String, f64>,
) -> Option<f64> {
    let lower = unit.to_ascii_lowercase();
    if lower == "div" {
        return Some(1.0);
    }
    if let Some(dw) = divine_worth
        && dw.currency != PricingCurrency::Unknown
        && dw.currency.unit().eq_ignore_ascii_case(&lower)
        && dw.rate.is_finite()
        && dw.rate > 0.0
    {
        return Some(1.0 / dw.rate);
    }
    unit_rates
        .get(&lower)
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
}

impl PositionDraft {
    /// Builds a pre-filled draft from an `Invest -> Buy Now` play.
    #[must_use]
    pub fn from_buy_now(
        game: Game,
        league: &str,
        play: &BuyNowPlay,
        divine_worth: Option<DivineWorth>,
        unit_rates: &HashMap<String, f64>,
    ) -> Self {
        let origin = match play.kind {
            BuyNowKind::Swing => PositionOrigin::Swing,
            BuyNowKind::Dump => PositionOrigin::Dump,
            BuyNowKind::Dip => PositionOrigin::Dip,
            BuyNowKind::FxLag => PositionOrigin::FxLag,
            BuyNowKind::Trend => PositionOrigin::Trend,
            BuyNowKind::Unknown => PositionOrigin::Manual,
        };
        let sell_window = match &play.detail {
            BuyNowDetail::DailySwing { sell_hour, .. } => Some(SellWindow::Daily {
                sell_hour: *sell_hour,
            }),
            BuyNowDetail::WeeklySwing { sell_day, .. } => Some(SellWindow::Weekly {
                sell_day: *sell_day,
            }),
            _ => None,
        };
        let entry_div_each = unit_div_each_str(&play.price_unit, divine_worth, unit_rates);
        let quantity = match entry_div_each {
            Some(each)
                if play.sized_capital_div.is_finite()
                    && play.sized_capital_div > 0.0
                    && play.entry_price.is_finite()
                    && play.entry_price > 0.0 =>
            {
                let unit_div = play.entry_price * each;
                if unit_div > 0.0 {
                    (play.sized_capital_div / unit_div).floor().max(1.0)
                } else {
                    1.0
                }
            }
            _ => 1.0,
        };

        Self {
            game,
            league: league.to_owned(),
            origin,
            item: play.market.item.clone(),
            icon: play.market.item_icon.clone(),
            buy_market_id: play.market.id,
            sell_market_id: play.market.id,
            entry_unit: play.price_unit.clone(),
            exit_unit: play.price_unit.clone(),
            entry_price: play.entry_price,
            entry_div_each,
            quantity,
            target_exit_price: play.target_price.filter(|v| v.is_finite() && *v > 0.0),
            sell_window,
        }
    }

    /// Converts this draft into a new open [`HeldPosition`] with custom user-edited fields.
    #[must_use]
    pub fn into_position(
        self,
        entry_price: f64,
        quantity: f64,
        target_exit_price: Option<f64>,
        alert_enabled: bool,
        opened_at: i64,
    ) -> HeldPosition {
        HeldPosition {
            id: 0,
            revision: 0,
            game: self.game,
            realm: Realm::Pc,
            league: self.league,
            origin: self.origin,
            item: self.item,
            icon: self.icon,
            buy_market_id: self.buy_market_id,
            sell_market_id: self.sell_market_id,
            entry_unit: self.entry_unit,
            exit_unit: self.exit_unit,
            entry_price,
            entry_div_each: self.entry_div_each,
            quantity,
            target_exit_price,
            sell_window: self.sell_window,
            opened_at,
            alert_enabled,
            last_target_alert_key: None,
            last_window_alert_key: None,
            target_was_met: false,
            window_was_open: false,
            status: PositionStatus::Open,
        }
    }
}

/// Shared reactive handle provided via Dioxus context so `Invest` and notifications
/// share one persistent `desktop.db` positions store and live mark-to-market cache.
#[derive(Clone)]
pub struct PositionsHandle {
    /// Persisted positions store signal.
    pub store: Signal<PositionsStore>,
    /// Latest live mark-to-market calculations keyed by position ID.
    pub mtms: Signal<HashMap<u64, PositionMarkToMarket>>,
    /// Latest live currency Divine factors (`unit -> 1 unit in div`) from Exchange.
    pub unit_div_rates: Signal<HashMap<String, f64>>,
    /// Bumped whenever positions change so the background evaluator refreshes MTM immediately.
    pub eval_trigger_rev: Signal<u64>,
    /// Startup load error message when legacy `positions.json` or `desktop.db` could not be loaded.
    pub load_error: Signal<Option<String>>,
    /// Blocks background writes after a startup load failure so damaged legacy files are protected.
    auto_persist_blocked: Signal<bool>,
    active_scope: Signal<(Game, Option<String>)>,
    db_ctx: DesktopDbContext,
    notif_sender: NotificationSender,
}

impl PartialEq for PositionsHandle {
    fn eq(&self, other: &Self) -> bool {
        self.store == other.store && self.mtms == other.mtms
    }
}

impl PositionsHandle {
    fn enqueue(&self, op: DbWriteOp) {
        if *self.auto_persist_blocked.peek() {
            return;
        }
        if let Some(db) = &self.db_ctx.db {
            db.enqueue_write(op);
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
        db.flush_sync();
        let (game, league_opt) = self.active_scope.peek().clone();
        let loaded = load_scoped_positions(db, game, league_opt.as_deref())?;
        let mut store_sig = self.store;
        store_sig.set(loaded);
        Ok(())
    }

    /// Retries migrating/loading positions data after a startup load error.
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
        if let Err(msg) = db.retry_legacy_import_sync(StoreKind::Positions) {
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
                self.bump_eval();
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
        if let Err(msg) = db.reset_corrupt_legacy_sync(StoreKind::Positions) {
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

    /// Validates, inserts, and persists a new position, refreshing live MTM immediately.
    ///
    /// # Errors
    /// Returns a human-readable validation sentence.
    pub fn add_position(&self, pos: HeldPosition) -> Result<u64, &'static str> {
        let mut store_sig = self.store;
        let id = store_sig.write().add_position(pos)?;
        if let Some(saved) = store_sig
            .peek()
            .positions
            .iter()
            .find(|p| p.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPosition(saved));
        }
        self.bump_eval();
        Ok(id)
    }

    /// Validates, updates, and persists an existing position, refreshing live MTM immediately.
    ///
    /// # Errors
    /// Returns a human-readable validation or missing-position sentence.
    pub fn update_position(&self, id: u64, patch: PositionUpdate) -> Result<(), &'static str> {
        let mut store_sig = self.store;
        store_sig.write().update_position(id, patch)?;
        if let Some(saved) = store_sig
            .peek()
            .positions
            .iter()
            .find(|p| p.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPosition(saved));
        }
        self.bump_eval();
        Ok(())
    }

    /// Marks open position `id` closed at `exit_price`, recording realized P&L and persisting.
    ///
    /// # Errors
    /// Returns a human-readable validation or state sentence.
    pub fn close_position(
        &self,
        id: u64,
        exit_price: f64,
        divine_worth: Option<DivineWorth>,
    ) -> Result<(), &'static str> {
        let mut store_sig = self.store;
        let rates = self.unit_div_rates.peek().clone();
        let (exit_each, entry_each) = {
            let guard = store_sig.peek();
            let Some(pos) = guard.positions.iter().find(|p| p.id == id) else {
                return Err("Position could not be found.");
            };
            (
                unit_div_each_str(&pos.exit_unit, divine_worth, &rates),
                unit_div_each_str(&pos.entry_unit, divine_worth, &rates),
            )
        };
        store_sig.write().close_position(
            id,
            exit_price,
            Utc::now().timestamp(),
            exit_each,
            entry_each,
        )?;
        let mut mtm_sig = self.mtms;
        mtm_sig.write().remove(&id);
        if let Some(saved) = store_sig
            .peek()
            .positions
            .iter()
            .find(|p| p.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPosition(saved));
        }
        Ok(())
    }

    /// Re-opens a closed position and refreshes its live MTM immediately.
    pub fn reopen_position(&self, id: u64) -> bool {
        let mut store_sig = self.store;
        if !store_sig.write().reopen_position(id) {
            return false;
        }
        if let Some(saved) = store_sig
            .peek()
            .positions
            .iter()
            .find(|p| p.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPosition(saved));
        }
        self.bump_eval();
        true
    }

    /// Toggles `alert_enabled` on position `id` and persists incrementally.
    pub fn toggle_alert(&self, id: u64) -> Option<bool> {
        let mut store_sig = self.store;
        let next = store_sig.write().toggle_alert(id)?;
        if let Some(saved) = store_sig
            .peek()
            .positions
            .iter()
            .find(|p| p.id == id)
            .cloned()
        {
            self.enqueue(DbWriteOp::UpsertPosition(saved));
        }
        if next {
            self.bump_eval();
        }
        Some(next)
    }

    /// Removes position `id` and deletes from SQLite, returning it for Undo.
    pub fn remove_position(&self, id: u64) -> Option<HeldPosition> {
        let mut store_sig = self.store;
        let removed = store_sig.write().remove_position(id)?;
        let mut mtm_sig = self.mtms;
        mtm_sig.write().remove(&id);
        self.enqueue(DbWriteOp::DeletePosition(id));
        Some(removed)
    }

    /// Restores a previously removed position and persists incrementally.
    pub fn restore_position(&self, pos: HeldPosition) -> bool {
        let was_open = pos.is_open();
        let mut store_sig = self.store;
        if !store_sig.write().restore_position(pos.clone()) {
            return false;
        }
        self.enqueue(DbWriteOp::UpsertPosition(pos));
        if was_open {
            self.bump_eval();
        }
        true
    }

    /// Clears all closed positions in `(game, league)`, deletes from SQLite, and returns
    /// the removed records for an inline Undo banner.
    pub fn clear_closed(&self, game: Game, league: &str) -> Vec<HeldPosition> {
        let mut store_sig = self.store;
        let removed = store_sig.write().clear_closed(game, Realm::Pc, league);
        if !removed.is_empty() {
            let ids: Vec<u64> = removed.iter().map(|p| p.id).collect();
            self.enqueue(DbWriteOp::DeletePositions(ids));
        }
        removed
    }

    /// Re-inserts a batch of previously cleared positions and persists incrementally.
    pub fn restore_positions(&self, positions: Vec<HeldPosition>) -> usize {
        if positions.is_empty() {
            return 0;
        }
        let any_open = positions.iter().any(HeldPosition::is_open);
        let candidate_ids: Vec<u64> = positions.iter().map(|p| p.id).collect();
        let mut store_sig = self.store;
        let restored = store_sig.write().restore_positions(positions);
        if restored > 0 {
            let persisted: Vec<HeldPosition> = store_sig
                .peek()
                .positions
                .iter()
                .filter(|p| candidate_ids.contains(&p.id))
                .cloned()
                .collect();
            if !persisted.is_empty() {
                self.enqueue(DbWriteOp::UpsertPositions(persisted));
            }
            if any_open {
                self.bump_eval();
            }
        }
        restored
    }

    /// Emits a brief ephemeral toast confirming a newly pinned position.
    pub fn emit_pinned_toast(&self, item: &str) {
        self.notif_sender.emit(
            NotificationRequest::click_through(
                NotificationCategory::Orders,
                NotificationSeverity::Info,
                format!("Pinned: {item}"),
            )
            .ephemeral(),
        );
    }

    /// Emits a brief ephemeral toast confirming a closed position.
    pub fn emit_closed_toast(&self, item: &str) {
        self.notif_sender.emit(
            NotificationRequest::click_through(
                NotificationCategory::Orders,
                NotificationSeverity::Info,
                format!("Closed: {item}"),
            )
            .ephemeral(),
        );
    }

    /// Triggers an immediate MTM and alert re-evaluation using ETag-cached Exchange reads.
    pub fn bump_eval(&self) {
        let mut rev = self.eval_trigger_rev;
        let next = rev.peek().wrapping_add(1);
        rev.set(next);
    }
}

/// Inputs required to mount the background SSE + top-of-hour positions controller.
pub struct PositionsControllerArgs {
    /// Reactive desktop configuration signal.
    pub cfg: Signal<AppConfig>,
    /// Active desktop tool view.
    pub active_tool: Signal<ToolId>,
    /// Active league name for the current game.
    pub active_league: Option<String>,
    /// Memoized server API client (ETag-cached).
    pub api_client: Option<ApiClient>,
    /// SSE revision signal for `Exchange`.
    pub exchange_rev: Signal<u64>,
    /// Notification bus sender.
    pub notif_sender: NotificationSender,
}

fn evaluate_with_mute_guard<F>(
    positions_snapshot: &[HeldPosition],
    alerts_enabled: bool,
    eval_fn: F,
) -> (Vec<HeldPosition>, PositionsEvalOutput)
where
    F: FnOnce(&mut [HeldPosition]) -> PositionsEvalOutput,
{
    let mut working = positions_snapshot.to_vec();
    let mut out = eval_fn(&mut working);
    if !alerts_enabled {
        out.alerts.clear();
        out.state_changed = false;
    }
    (working, out)
}

/// Merges mutated alert latch fields from `evaluated` back into `store.positions`
/// by `(id, revision)` so concurrent user edits or deletions are never clobbered.
fn merge_eval_state(store: &mut PositionsStore, evaluated: &[HeldPosition]) -> Vec<HeldPosition> {
    let by_id: HashMap<u64, &HeldPosition> = evaluated.iter().map(|p| (p.id, p)).collect();
    let mut changed = Vec::new();
    for pos in &mut store.positions {
        let Some(updated) = by_id.get(&pos.id).copied() else {
            continue;
        };
        if pos.revision != updated.revision {
            continue;
        }
        if pos.last_target_alert_key != updated.last_target_alert_key
            || pos.last_window_alert_key != updated.last_window_alert_key
            || pos.target_was_met != updated.target_was_met
            || pos.window_was_open != updated.window_was_open
        {
            pos.last_target_alert_key
                .clone_from(&updated.last_target_alert_key);
            pos.last_window_alert_key
                .clone_from(&updated.last_window_alert_key);
            pos.target_was_met = updated.target_was_met;
            pos.window_was_open = updated.window_was_open;
            changed.push(pos.clone());
        }
    }
    changed
}

/// Merges newly evaluated MTM snapshots into `existing`. When `has_board` is
/// `false` (transient Exchange fetch failure), preserves prior quote-derived
/// fields and only updates `sell_window_open` for positions already cached.
fn merge_mtm_snapshots(
    existing: &mut HashMap<u64, PositionMarkToMarket>,
    incoming: HashMap<u64, PositionMarkToMarket>,
    has_board: bool,
) {
    for (id, next) in incoming {
        if !has_board && let Some(prev) = existing.get_mut(&id) {
            prev.sell_window_open = next.sell_window_open;
        } else {
            existing.insert(id, next);
        }
    }
}

fn apply_eval_output(
    handle: &PositionsHandle,
    out: PositionsEvalOutput,
    changed_positions: Vec<HeldPosition>,
    has_board: bool,
    alerts_enabled: bool,
    notif_sender: &NotificationSender,
) {
    if !out.mtms.is_empty() {
        let mut mtm_sig = handle.mtms;
        merge_mtm_snapshots(&mut mtm_sig.write(), out.mtms, has_board);
    }
    if has_board && !out.unit_div_rates.is_empty() {
        let mut rates_sig = handle.unit_div_rates;
        rates_sig.set(out.unit_div_rates);
    }
    if !changed_positions.is_empty() {
        handle.enqueue(DbWriteOp::UpsertPositions(changed_positions));
    }
    if alerts_enabled {
        for alert in out.alerts.into_iter().rev() {
            notif_sender.emit(alert);
        }
    }
}

fn load_scoped_positions(
    db: &crate::db::DesktopDb,
    game: Game,
    league: Option<&str>,
) -> Result<PositionsStore, String> {
    let lg_opt = league
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let db_clone = db.clone();
    db.block_on(async move {
        match lg_opt {
            Some(lg) => db_clone.load_positions_for(game, Realm::Pc, &lg).await,
            None => db_clone.load_all_positions().await,
        }
    })
    .map_err(|e| e.user_message(Some(StoreKind::Positions)))?
    .map_err(|e| e.user_message(Some(StoreKind::Positions)))
}

/// Loads the initial scoped positions store, emitting a startup toast only for store-specific errors.
pub(crate) fn load_initial_positions(
    db_ctx: &DesktopDbContext,
    game: Game,
    league: Option<&str>,
    notif_sender: &NotificationSender,
) -> (PositionsStore, Option<String>) {
    if let Some(msg) = db_ctx.startup_error_for(StoreKind::Positions) {
        if db_ctx.init_error.is_none() {
            notif_sender.emit(
                NotificationRequest::click_through(
                    NotificationCategory::System,
                    NotificationSeverity::Warning,
                    "Could not load positions",
                )
                .with_summary(msg.clone()),
            );
        }
        return (PositionsStore::default(), Some(msg));
    }
    match &db_ctx.db {
        Some(db) => match load_scoped_positions(db, game, league) {
            Ok(loaded) => (loaded, None),
            Err(msg) => {
                notif_sender.emit(
                    NotificationRequest::click_through(
                        NotificationCategory::System,
                        NotificationSeverity::Warning,
                        "Could not load positions",
                    )
                    .with_summary(msg.clone()),
                );
                (PositionsStore::default(), Some(msg))
            }
        },
        None => (PositionsStore::default(), db_ctx.init_error.clone()),
    }
}

struct PositionsEvalScope {
    handle: PositionsHandle,
    notif_sender: NotificationSender,
    api_client: Option<ApiClient>,
    active_game: Game,
    active_league: Option<String>,
    needs_fetch: bool,
    alerts_enabled: bool,
    trigger_rev: u64,
}

fn use_positions_eval_watcher(scope: PositionsEvalScope) {
    let mut eval_task = use_signal(|| Option::<Task>::None);
    let mut eval_seq = use_signal(|| 0u64);
    let mut last_fx_scope = use_signal(|| (scope.active_game, scope.active_league.clone()));
    let handle = scope.handle;
    let notif_sender = scope.notif_sender;

    use_effect(use_reactive(
        &(
            scope.api_client,
            scope.active_game,
            scope.active_league,
            scope.needs_fetch,
            scope.alerts_enabled,
            scope.trigger_rev,
        ),
        move |(client_opt, g, lg_opt, fetch_ok, enabled, _rev)| {
            if let Some(prev) = eval_task.write().take() {
                prev.cancel();
            }
            let seq = eval_seq.peek().wrapping_add(1);
            eval_seq.set(seq);

            // Clear cached league FX rates & MTM whenever (game, league) changes or disconnects
            // so PoE 1 rates never leak into PoE 2 pins or closes.
            let next_scope = (g, lg_opt.clone());
            if *last_fx_scope.peek() != next_scope || client_opt.is_none() || lg_opt.is_none() {
                last_fx_scope.set(next_scope);
                let mut rates_sig = handle.unit_div_rates;
                rates_sig.write().clear();
                let mut mtm_sig = handle.mtms;
                mtm_sig.write().clear();
            }

            let (Some(client), Some(lg)) = (client_opt, lg_opt) else {
                return;
            };
            if !fetch_ok {
                return;
            }
            let h = handle.clone();
            let notif = notif_sender.clone();
            let task = spawn(async move {
                let board_opt = match client.exchange(g, &lg).await {
                    Ok(resp) => Some(resp.board),
                    Err(err) => {
                        tracing::warn!(
                            %g,
                            league = %lg,
                            error = %err,
                            "positions exchange eval fetch failed"
                        );
                        None
                    }
                };
                if *eval_seq.peek() != seq {
                    return;
                }
                let has_board = board_opt.is_some();
                let positions_snapshot = h.store.peek().positions.clone();
                let now = Utc::now();
                let (evaluated, out) =
                    evaluate_with_mute_guard(&positions_snapshot, enabled, |positions| {
                        evaluate_positions(positions, g, Realm::Pc, &lg, board_opt.as_ref(), now)
                    });
                let changed_positions = if enabled && out.state_changed {
                    let mut store_sig = h.store;
                    merge_eval_state(&mut store_sig.write(), &evaluated)
                } else {
                    Vec::new()
                };
                apply_eval_output(&h, out, changed_positions, has_board, enabled, &notif);
            });
            eval_task.set(Some(task));
        },
    ));
}

/// Mounts the shared [`PositionsHandle`] provider and reactive SSE + UTC top-of-hour
/// mark-to-market & `Orders` alert controller in `App`.
pub fn use_positions_controller(args: PositionsControllerArgs) -> PositionsHandle {
    let db_ctx = use_context::<DesktopDbContext>();
    let cfg = args.cfg;
    let active_game = cfg().last_game;
    let init_db_ctx = db_ctx.clone();
    let init_lg = args.active_league.clone();
    let init_notif = args.notif_sender.clone();
    let (initial_store, initial_load_err) = use_hook(move || {
        load_initial_positions(&init_db_ctx, active_game, init_lg.as_deref(), &init_notif)
    });
    let store = use_signal(move || initial_store);
    let load_error = use_signal(move || initial_load_err.clone());
    let auto_persist_blocked = use_signal(|| load_error.peek().is_some());
    let mtms = use_signal(HashMap::<u64, PositionMarkToMarket>::new);
    let unit_div_rates = use_signal(HashMap::<String, f64>::new);
    let eval_trigger_rev = use_signal(|| 0u64);
    let mut window_hour_tick_rev = use_signal(|| 0u64);
    let mut active_scope = use_signal(|| (active_game, args.active_league.clone()));

    let handle = PositionsHandle {
        store,
        mtms,
        unit_div_rates,
        eval_trigger_rev,
        load_error,
        auto_persist_blocked,
        active_scope,
        db_ctx,
        notif_sender: args.notif_sender.clone(),
    };
    use_context_provider({
        let provided = handle.clone();
        move || provided.clone()
    });

    let next_scope = (active_game, args.active_league.clone());
    if *active_scope.peek() != next_scope {
        active_scope.set(next_scope);
        if load_error.peek().is_none()
            && let Err(msg) = handle.reload_active_scope()
        {
            let mut err_sig = load_error;
            let mut blocked_sig = auto_persist_blocked;
            err_sig.set(Some(msg));
            blocked_sig.set(true);
        }
    }

    let viewing_invest = (args.active_tool)() == ToolId::Invest;
    let alerts_enabled_memo = use_memo(move || {
        let n = cfg().notifications;
        n.enabled && n.category_prefs(NotificationCategory::Orders).enabled
    });

    let (has_open, has_window) = args.active_league.as_deref().map_or((false, false), |lg| {
        let guard = store.read();
        (
            guard.has_open_positions(active_game, Realm::Pc, lg),
            guard.has_open_sell_window(active_game, Realm::Pc, lg),
        )
    });

    let mut window_timer_task = use_signal(|| Option::<Task>::None);
    use_effect(use_reactive(&has_window, move |needs_timer| {
        if let Some(prev) = window_timer_task.write().take() {
            prev.cancel();
        }
        if !needs_timer {
            return;
        }
        let task = spawn(async move {
            loop {
                let wait = Duration::from_secs(secs_until_next_utc_hour(Utc::now()))
                    + crate::api::random_jitter_up_to(crate::api::UTC_HOUR_ROLLOVER_MAX_JITTER);
                tokio::time::sleep(wait).await;
                let next = window_hour_tick_rev.peek().wrapping_add(1);
                window_hour_tick_rev.set(next);
            }
        });
        window_timer_task.set(Some(task));
    }));

    let trigger_rev = (args.exchange_rev)()
        .wrapping_add(window_hour_tick_rev())
        .wrapping_add(eval_trigger_rev());
    use_positions_eval_watcher(PositionsEvalScope {
        handle: handle.clone(),
        notif_sender: args.notif_sender,
        api_client: args.api_client,
        active_game,
        active_league: args.active_league,
        needs_fetch: has_open || viewing_invest,
        alerts_enabled: alerts_enabled_memo(),
        trigger_rev,
    });

    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::system::ephemeral_info;

    fn sample_position() -> HeldPosition {
        HeldPosition {
            id: 0,
            revision: 0,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: PositionOrigin::Dump,
            item: "Veiled Chaos Orb".to_owned(),
            icon: None,
            buy_market_id: 42,
            sell_market_id: 42,
            entry_unit: "c".to_owned(),
            exit_unit: "c".to_owned(),
            entry_price: 50.0,
            entry_div_each: Some(0.01),
            quantity: 10.0,
            target_exit_price: Some(60.0),
            sell_window: None,
            opened_at: 1_700_000_000,
            alert_enabled: true,
            last_target_alert_key: None,
            last_window_alert_key: None,
            target_was_met: false,
            window_was_open: false,
            status: PositionStatus::Open,
        }
    }

    #[tokio::test]
    async fn sqlite_round_trips_positions() {
        let db = crate::db::DesktopDb::connect_in_memory().await.unwrap();
        db.migrate().await.unwrap();

        let empty = db
            .load_positions_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(empty.positions, Vec::new());

        let mut store = PositionsStore::default();
        let id = store.add_position(sample_position()).unwrap();
        assert_eq!(id, 1);

        db.upsert_position(&store.positions[0]).await.unwrap();
        let loaded = db
            .load_positions_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(loaded, store);
    }

    #[test]
    fn mute_guard_and_revision_isolation_protect_concurrent_edits() {
        let mut store = PositionsStore::default();
        let _ = store.add_position(sample_position()).unwrap();

        let (evaluated, muted) = evaluate_with_mute_guard(&store.positions, false, |positions| {
            positions[0].target_was_met = true;
            PositionsEvalOutput {
                alerts: vec![ephemeral_info("test")],
                mtms: HashMap::new(),
                unit_div_rates: HashMap::new(),
                state_changed: true,
            }
        });
        assert_eq!(muted.alerts, Vec::new());
        assert!(!muted.state_changed);
        assert!(!store.positions[0].target_was_met);

        // Concurrent user edit bumps revision -> stale merge ignored.
        store.positions[0].revision += 1;
        assert_eq!(merge_eval_state(&mut store, &evaluated), Vec::new());
        assert!(!store.positions[0].target_was_met);

        // Matching revision merges cleanly.
        let mut matching = evaluated;
        matching[0].revision = store.positions[0].revision;
        assert_eq!(merge_eval_state(&mut store, &matching).len(), 1);
        assert!(store.positions[0].target_was_met);
    }

    #[test]
    fn merge_mtm_snapshots_preserves_live_quotes_on_board_fetch_failure() {
        let mut existing = HashMap::new();
        existing.insert(
            1,
            PositionMarkToMarket {
                live_price: Some(62.0),
                used_traded_fallback: false,
                cost_div: Some(5.0),
                value_div: Some(6.2),
                pnl_quote: Some(120.0),
                pnl_div: Some(1.2),
                pnl_pct: Some(0.24),
                target_hit: true,
                sell_window_open: false,
                updated_at: Some(1_700_003_600),
            },
        );
        let mut incoming = HashMap::new();
        incoming.insert(
            1,
            PositionMarkToMarket {
                live_price: None,
                used_traded_fallback: false,
                cost_div: Some(5.0),
                value_div: None,
                pnl_quote: None,
                pnl_div: None,
                pnl_pct: None,
                target_hit: false,
                sell_window_open: true,
                updated_at: None,
            },
        );

        merge_mtm_snapshots(&mut existing, incoming, false);
        let preserved = &existing[&1];
        assert_eq!(preserved.live_price, Some(62.0));
        assert_eq!(preserved.pnl_div, Some(1.2));
        assert!(preserved.target_hit);
        assert!(preserved.sell_window_open);
    }

    #[test]
    fn draft_from_buy_now_maps_swing_window_and_sizing() {
        use avarum_core::exchange::ResolvedMarket;
        use avarum_core::pricing::{CHAOS_PATH, Orientation, PricingCurrency, Side};

        let dw = Some(DivineWorth {
            currency: PricingCurrency::Chaos,
            rate: 100.0,
        });
        let rates = HashMap::new();
        let swing = BuyNowPlay {
            id: "sw-d:42".to_owned(),
            kind: BuyNowKind::Swing,
            market: ResolvedMarket {
                id: 42,
                ggg_id: "c|veiled".to_owned(),
                orientation: Orientation {
                    pricing: CHAOS_PATH.to_owned(),
                    item: "Metadata/Items/Veiled".to_owned(),
                    currency: Some(PricingCurrency::Chaos),
                    side: Side::Base,
                },
                item: "Veiled Chaos Orb".to_owned(),
                pricing: "Chaos Orb".to_owned(),
                item_icon: None,
                pricing_icon: None,
            },
            entry_price: 50.0,
            target_price: Some(62.0),
            price_unit: "c".to_owned(),
            upside_pct: Some(0.24),
            move_pct: 0.0,
            liquidity_div: 25.0,
            sized_capital_div: 10.0, // 10 div / (50 c * 0.01 div/c) = 20 items
            est_profit_div: Some(2.4),
            horizon: "6h".to_owned(),
            signal_note: "6/7".to_owned(),
            risky: false,
            hour: 0,
            detail: BuyNowDetail::DailySwing {
                buy_hour: 12,
                sell_hour: 18,
                wait_hours: 6,
                hist_buy_price: 50.0,
                hist_sell_price: 62.0,
                won: 6,
                days: 7,
            },
        };
        let s_draft = PositionDraft::from_buy_now(Game::Poe1, "Mirage", &swing, dw, &rates);
        assert_eq!(s_draft.origin, PositionOrigin::Swing);
        assert!((s_draft.quantity - 20.0).abs() < 1e-9);
        assert_eq!(s_draft.target_exit_price, Some(62.0));
        assert_eq!(
            s_draft.sell_window,
            Some(SellWindow::Daily { sell_hour: 18 })
        );
        assert_eq!(s_draft.entry_div_each, Some(0.01));

        let mut fx_lag = swing;
        fx_lag.id = "fxlag:42".to_owned();
        fx_lag.kind = BuyNowKind::FxLag;
        fx_lag.detail = BuyNowDetail::FxLag {
            fx_move_pct: 0.10,
            fx_window_hours: 24,
            baseline_div_price: 0.50,
            div_iqr: 0.04,
            recent_24h_divines: 40.0,
            baseline_div_trend: 0.01,
        };
        let fx_draft = PositionDraft::from_buy_now(Game::Poe1, "Mirage", &fx_lag, dw, &rates);
        assert_eq!(fx_draft.origin, PositionOrigin::FxLag);
        assert_eq!(fx_draft.sell_window, None);
    }

    #[test]
    fn unit_div_each_str_ignores_unknown_divine_worth_currency() {
        let unknown_dw = Some(DivineWorth {
            rate: 100.0,
            currency: PricingCurrency::Unknown,
        });
        let rates = HashMap::new();
        assert_eq!(unit_div_each_str("?", unknown_dw, &rates), None);
        assert_eq!(unit_div_each_str("c", unknown_dw, &rates), None);
        assert_eq!(unit_div_each_str("div", unknown_dw, &rates), Some(1.0));
    }
}

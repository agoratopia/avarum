//! Persistent local Watchlist store (`desktop.db`), shared Dioxus
//! context handle, and live SSE + UTC top-of-hour alert controller.

pub mod evaluator;

use std::collections::HashMap;
use std::time::Duration;

use avarum_core::api::{ExchangeResponse, SwingsResponse};
use avarum_core::best_crafts::{BestCraftsBoard, BestCraftsFilter};
use avarum_core::shocks::ShocksBoard;
use avarum_core::spreads::{SpreadSort, SpreadsBoard};
use avarum_core::watchlist::{
    RearmMode, WatchCondition, WatchRuleKind, WatchlistBoardNeeds, WatchlistRule, WatchlistStore,
};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::config::{AppConfig, NotificationCategory};
use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};
use crate::notifications::{NotificationRequest, NotificationSender, NotificationSeverity};
use crate::routes::ToolId;
use crate::watchlist::evaluator::{
    RuleLiveStatus, WatchlistEvalOutput, evaluate_craft_rules, evaluate_exchange_rules,
    evaluate_shock_rules, evaluate_spread_rules, evaluate_swing_rules, secs_until_next_utc_hour,
};

/// Pre-filled draft handed from a board detail pane (`Exchange`, `Shocks`,
/// `Swings`, `Spreads`, `Best Crafts`) to the `Watchlist` rule composer.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchlistDraft {
    /// Target game.
    pub game: Game,
    /// Target league name.
    pub league: String,
    /// Display title (item or craft name).
    pub label: String,
    /// Optional cached server icon filename.
    pub icon: Option<String>,
    /// Pre-filled condition.
    pub condition: WatchCondition,
    /// Suggested re-arm mode.
    pub rearm: RearmMode,
}

/// Shared reactive handle provided via Dioxus context so any board detail pane
/// can check watched status and launch a pre-filled `Watchlist` rule composer.
#[derive(Clone)]
pub struct WatchlistHandle {
    /// Persisted rule store signal.
    pub store: Signal<WatchlistStore>,
    /// Latest computed live readings keyed by rule ID.
    pub live_statuses: Signal<HashMap<u64, RuleLiveStatus>>,
    /// Pending draft handed off from another board's 1-click Watch button.
    pub pending_draft: Signal<Option<WatchlistDraft>>,
    /// Monotonic counter bumped whenever `pending_draft` is updated.
    pub draft_seq: Signal<u64>,
    /// Bumped whenever rules change so the background evaluator refreshes live readings.
    pub eval_trigger_rev: Signal<u64>,
    /// Startup load error message when legacy `watchlist.json` or `desktop.db` could not be loaded.
    pub load_error: Signal<Option<String>>,
    /// Blocks background writes after a startup load failure so damaged legacy files are never clobbered.
    auto_persist_blocked: Signal<bool>,
    active_scope: Signal<(Game, Option<String>)>,
    db_ctx: DesktopDbContext,
    on_open_watchlist: EventHandler<()>,
    notif_sender: NotificationSender,
}

impl PartialEq for WatchlistHandle {
    fn eq(&self, other: &Self) -> bool {
        self.store == other.store && self.live_statuses == other.live_statuses
    }
}

impl WatchlistHandle {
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
        let loaded = load_scoped_watchlist(db, game, league_opt.as_deref())?;
        let mut store_sig = self.store;
        store_sig.set(loaded);
        Ok(())
    }

    /// Retries migrating/loading watchlist data after a startup load error.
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
        if let Err(msg) = db.retry_legacy_import_sync(StoreKind::Watchlist) {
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
        if let Err(msg) = db.reset_corrupt_legacy_sync(StoreKind::Watchlist) {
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

    /// Emits a brief ephemeral toast confirming a created or updated watchlist alert.
    pub fn emit_saved_toast(&self, label: &str, updated: bool) {
        self.notif_sender
            .emit(build_watchlist_saved_toast(label, updated));
    }

    /// Opens the `Watchlist` view with `draft` pre-loaded into the rule composer.
    pub fn open_draft(&self, draft: WatchlistDraft) {
        let mut pending = self.pending_draft;
        let mut seq = self.draft_seq;
        pending.set(Some(draft));
        let next = seq.peek().wrapping_add(1);
        seq.set(next);
        self.on_open_watchlist.call(());
    }

    /// Returns `true` when at least one saved rule in `(game, league)` watches `market_id`.
    pub fn has_market_rule(
        &self,
        game: Game,
        league: &str,
        market_id: i64,
        kind: Option<WatchRuleKind>,
    ) -> bool {
        self.store
            .read()
            .has_market_rule(game, Realm::Pc, league, market_id, kind)
    }

    /// Returns `true` when at least one saved rule in `(game, league)` watches `craft_id`.
    pub fn has_craft_rule(&self, game: Game, league: &str, craft_id: &str) -> bool {
        self.store
            .read()
            .has_craft_rule(game, Realm::Pc, league, craft_id)
    }

    /// Validates, inserts, and persists a new rule, bumping evaluation immediately.
    ///
    /// # Errors
    /// Returns a human-readable validation sentence.
    pub fn add_rule(&self, rule: WatchlistRule) -> Result<u64, &'static str> {
        let mut store_sig = self.store;
        let id = store_sig.write().add_rule(rule)?;
        if let Some(saved) = store_sig.peek().rules.iter().find(|r| r.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertWatchlistRule(saved));
        }
        self.bump_eval();
        Ok(id)
    }

    /// Validates, updates, and persists an existing rule, bumping evaluation immediately.
    ///
    /// # Errors
    /// Returns a human-readable validation or missing-rule sentence.
    pub fn update_rule(&self, rule: WatchlistRule) -> Result<(), &'static str> {
        let id = rule.id;
        let mut store_sig = self.store;
        store_sig.write().update_rule(rule)?;
        if let Some(saved) = store_sig.peek().rules.iter().find(|r| r.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertWatchlistRule(saved));
        }
        self.bump_eval();
        Ok(())
    }

    /// Toggles `enabled` on `id` and persists incrementally.
    pub fn toggle_rule(&self, id: u64) -> Option<bool> {
        let mut store_sig = self.store;
        let next = store_sig.write().toggle_enabled(id)?;
        if let Some(saved) = store_sig.peek().rules.iter().find(|r| r.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertWatchlistRule(saved));
        }
        if next {
            self.bump_eval();
        }
        Some(next)
    }

    /// Removes rule `id`, cleans up its live status, and deletes from SQLite, returning it for Undo.
    pub fn remove_rule(&self, id: u64) -> Option<WatchlistRule> {
        let mut store_sig = self.store;
        let removed = store_sig.write().remove_rule(id)?;
        let mut statuses = self.live_statuses;
        statuses.write().remove(&id);
        self.enqueue(DbWriteOp::DeleteWatchlistRule(id));
        Some(removed)
    }

    /// Restores a previously deleted rule and persists incrementally.
    pub fn restore_rule(&self, rule: WatchlistRule) -> bool {
        let mut store_sig = self.store;
        if !store_sig.write().restore_rule(rule.clone()) {
            return false;
        }
        self.enqueue(DbWriteOp::UpsertWatchlistRule(rule));
        self.bump_eval();
        true
    }

    /// Triggers a live reading re-evaluation using ETag-cached board reads.
    pub fn bump_eval(&self) {
        let mut rev = self.eval_trigger_rev;
        let next = rev.peek().wrapping_add(1);
        rev.set(next);
    }
}

/// Inputs required to mount the background SSE + top-of-hour watchlist controller.
pub struct WatchlistControllerArgs {
    /// Reactive desktop configuration signal.
    pub cfg: Signal<AppConfig>,
    /// Active desktop tool view (`Watchlist` computes live readings even for paused rules).
    pub active_tool: Signal<ToolId>,
    /// Active league name for the current game.
    pub active_league: Option<String>,
    /// Memoized server API client (ETag-cached).
    pub api_client: Option<ApiClient>,
    /// SSE revision signal for `Exchange`.
    pub exchange_rev: Signal<u64>,
    /// SSE revision signal for `Shocks`.
    pub shocks_rev: Signal<u64>,
    /// SSE revision signal for `Swings`.
    pub swings_rev: Signal<u64>,
    /// SSE revision signal for `Spreads`.
    pub spreads_rev: Signal<u64>,
    /// SSE revision signal for `BestCrafts`.
    pub best_crafts_rev: Signal<u64>,
    /// Callback invoked when a board's Watch button navigates to `ToolId::Watchlist`.
    pub on_open_watchlist: EventHandler<()>,
    /// Notification bus sender.
    pub notif_sender: NotificationSender,
}

fn board_needs_for_rules(
    store: &WatchlistStore,
    game: Game,
    league: &str,
    include_paused: bool,
) -> WatchlistBoardNeeds {
    if !include_paused {
        return store.active_board_needs(game, Realm::Pc, league);
    }
    let mut needs = WatchlistBoardNeeds::default();
    for rule in store.rules_for(game, Realm::Pc, league) {
        match rule.condition {
            WatchCondition::ExchangeRate { .. } => needs.exchange = true,
            WatchCondition::Shock { .. } => needs.shocks = true,
            WatchCondition::SwingWindow { .. } => needs.swings = true,
            WatchCondition::Spread { .. } => needs.spreads = true,
            WatchCondition::BestCraft { .. } => needs.best_crafts = true,
        }
    }
    needs
}

fn apply_eval_output(
    handle: &WatchlistHandle,
    out: WatchlistEvalOutput,
    changed_rules: Vec<WatchlistRule>,
    alerts_enabled: bool,
    notif_sender: &NotificationSender,
) {
    if !out.statuses.is_empty() {
        let mut status_sig = handle.live_statuses;
        let mut map = status_sig.write();
        for (id, status) in out.statuses {
            map.insert(id, status);
        }
    }
    if !changed_rules.is_empty() {
        handle.enqueue(DbWriteOp::UpsertWatchlistRules(changed_rules));
    }
    if alerts_enabled {
        for alert in out.alerts.into_iter().rev() {
            notif_sender.emit(alert);
        }
    }
}

/// Evaluates `rules_snapshot` cleanly without mutating the caller's live signal,
/// stripping alerts and suppressing state changes when notifications are muted.
fn evaluate_with_mute_guard<F>(
    rules_snapshot: &[WatchlistRule],
    alerts_enabled: bool,
    eval_fn: F,
) -> (Vec<WatchlistRule>, WatchlistEvalOutput)
where
    F: FnOnce(&mut [WatchlistRule]) -> WatchlistEvalOutput,
{
    let mut working = rules_snapshot.to_vec();
    let mut out = eval_fn(&mut working);
    if !alerts_enabled {
        out.alerts.clear();
        out.state_changed = false;
    }
    (working, out)
}

/// Merges mutated trigger tracking fields from `evaluated` back into `store.rules`
/// by `(id, revision)` so concurrent user edits or rule deletions are never clobbered.
/// Returns the changed rules so callers can persist them incrementally.
fn merge_eval_state(store: &mut WatchlistStore, evaluated: &[WatchlistRule]) -> Vec<WatchlistRule> {
    let by_id: HashMap<u64, &WatchlistRule> = evaluated.iter().map(|r| (r.id, r)).collect();
    let mut changed = Vec::new();
    for rule in &mut store.rules {
        let Some(updated) = by_id.get(&rule.id).copied() else {
            continue;
        };
        if rule.revision != updated.revision {
            continue;
        }
        if rule.enabled != updated.enabled
            || rule.last_triggered_at != updated.last_triggered_at
            || rule.last_triggered_key != updated.last_triggered_key
            || rule.condition_was_met != updated.condition_was_met
        {
            rule.enabled = updated.enabled;
            rule.last_triggered_at = updated.last_triggered_at;
            rule.last_triggered_key
                .clone_from(&updated.last_triggered_key);
            rule.condition_was_met = updated.condition_was_met;
            changed.push(rule.clone());
        }
    }
    changed
}

#[derive(Clone, Copy)]
enum BoardWatcherKind {
    Exchange,
    Shocks,
    Swings,
    Spreads,
    BestCrafts,
}

impl BoardWatcherKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Exchange => "exchange",
            Self::Shocks => "shocks",
            Self::Swings => "swings",
            Self::Spreads => "spreads",
            Self::BestCrafts => "best_crafts",
        }
    }
}

enum FetchedBoardData {
    Exchange(Box<ExchangeResponse>),
    Shocks(Box<ShocksBoard>),
    Swings(Box<SwingsResponse>),
    Spreads(Box<SpreadsBoard>),
    BestCrafts(Box<BestCraftsBoard>),
}

async fn fetch_board_data(
    kind: BoardWatcherKind,
    client: &ApiClient,
    game: Game,
    league: &str,
) -> Result<FetchedBoardData, crate::api::ApiClientError> {
    match kind {
        BoardWatcherKind::Exchange => Ok(FetchedBoardData::Exchange(Box::new(
            client.exchange(game, league).await?,
        ))),
        BoardWatcherKind::Shocks => Ok(FetchedBoardData::Shocks(Box::new(
            client.shocks(game, league).await?,
        ))),
        BoardWatcherKind::Swings => Ok(FetchedBoardData::Swings(Box::new(
            client.swings(game, league).await?,
        ))),
        BoardWatcherKind::Spreads => Ok(FetchedBoardData::Spreads(Box::new(
            client
                .spreads(game, league, None, None, SpreadSort::Margin)
                .await?,
        ))),
        BoardWatcherKind::BestCrafts => {
            let filter = BestCraftsFilter::default();
            Ok(FetchedBoardData::BestCrafts(Box::new(
                client.best_crafts(game, league, &filter).await?,
            )))
        }
    }
}

fn evaluate_fetched_board(
    data: &FetchedBoardData,
    rules_snapshot: &[WatchlistRule],
    game: Game,
    league: &str,
    alerts_enabled: bool,
) -> (Vec<WatchlistRule>, WatchlistEvalOutput) {
    let now = Utc::now();
    evaluate_with_mute_guard(rules_snapshot, alerts_enabled, |rules| match data {
        FetchedBoardData::Exchange(resp) => {
            evaluate_exchange_rules(rules, game, Realm::Pc, league, &resp.board, now)
        }
        FetchedBoardData::Shocks(board) => {
            evaluate_shock_rules(rules, game, Realm::Pc, league, board, now)
        }
        FetchedBoardData::Swings(swings) => {
            evaluate_swing_rules(rules, game, Realm::Pc, league, swings, now)
        }
        FetchedBoardData::Spreads(board) => {
            evaluate_spread_rules(rules, game, Realm::Pc, league, board, now)
        }
        FetchedBoardData::BestCrafts(board) => {
            evaluate_craft_rules(rules, game, Realm::Pc, league, board, now)
        }
    })
}

#[derive(Clone)]
struct WatcherScope {
    handle: WatchlistHandle,
    notif_sender: NotificationSender,
    api_client: Option<ApiClient>,
    game: Game,
    league: Option<String>,
    alerts_enabled: bool,
    eval_rev: u64,
}

fn use_board_rule_watcher(kind: BoardWatcherKind, scope: &WatcherScope, needed: bool, rev: u64) {
    let mut task_sig = use_signal(|| Option::<Task>::None);
    let mut seq_sig = use_signal(|| 0u64);
    let handle = scope.handle.clone();
    let notif_sender = scope.notif_sender.clone();
    use_effect(use_reactive(
        &(
            scope.api_client.clone(),
            scope.game,
            scope.league.clone(),
            needed,
            scope.alerts_enabled,
            rev,
            scope.eval_rev,
        ),
        move |(client_opt, g, lg_opt, is_needed, enabled, _ra, _rb)| {
            if let Some(prev) = task_sig.write().take() {
                prev.cancel();
            }
            let seq = seq_sig.peek().wrapping_add(1);
            seq_sig.set(seq);
            let (Some(client), Some(lg)) = (client_opt, lg_opt) else {
                return;
            };
            if !is_needed {
                return;
            }
            let h = handle.clone();
            let notif = notif_sender.clone();
            let task = spawn(async move {
                match fetch_board_data(kind, &client, g, &lg).await {
                    Ok(fetched) => {
                        // Guard stale responses BEFORE evaluating or mutating rule state.
                        if *seq_sig.peek() != seq {
                            return;
                        }
                        let rules_snapshot = h.store.peek().rules.clone();
                        let (evaluated, out) =
                            evaluate_fetched_board(&fetched, &rules_snapshot, g, &lg, enabled);
                        let changed_rules = if enabled && out.state_changed {
                            let mut store_sig = h.store;
                            merge_eval_state(&mut store_sig.write(), &evaluated)
                        } else {
                            Vec::new()
                        };
                        apply_eval_output(&h, out, changed_rules, enabled, &notif);
                    }
                    Err(err) => {
                        tracing::warn!(
                            %g,
                            league = %lg,
                            board = kind.label(),
                            error = %err,
                            "watchlist board eval failed"
                        );
                    }
                }
            });
            task_sig.set(Some(task));
        },
    ));
}

fn load_scoped_watchlist(
    db: &crate::db::DesktopDb,
    game: Game,
    league: Option<&str>,
) -> Result<WatchlistStore, String> {
    let lg_opt = league
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let db_clone = db.clone();
    db.block_on(async move {
        match lg_opt {
            Some(lg) => db_clone.load_watchlist_for(game, Realm::Pc, &lg).await,
            None => db_clone.load_all_watchlist().await,
        }
    })
    .map_err(|e| e.user_message(Some(StoreKind::Watchlist)))?
    .map_err(|e| e.user_message(Some(StoreKind::Watchlist)))
}

/// Loads the initial scoped watchlist store, emitting a startup toast only for store-specific errors.
pub(crate) fn load_initial_watchlist(
    db_ctx: &DesktopDbContext,
    game: Game,
    league: Option<&str>,
    notif_sender: &NotificationSender,
) -> (WatchlistStore, Option<String>) {
    if let Some(msg) = db_ctx.startup_error_for(StoreKind::Watchlist) {
        if db_ctx.init_error.is_none() {
            notif_sender.emit(
                NotificationRequest::click_through(
                    NotificationCategory::System,
                    NotificationSeverity::Warning,
                    "Could not load watchlist",
                )
                .with_summary(msg.clone()),
            );
        }
        return (WatchlistStore::default(), Some(msg));
    }
    match &db_ctx.db {
        Some(db) => match load_scoped_watchlist(db, game, league) {
            Ok(loaded) => (loaded, None),
            Err(msg) => {
                notif_sender.emit(
                    NotificationRequest::click_through(
                        NotificationCategory::System,
                        NotificationSeverity::Warning,
                        "Could not load watchlist",
                    )
                    .with_summary(msg.clone()),
                );
                (WatchlistStore::default(), Some(msg))
            }
        },
        None => (WatchlistStore::default(), db_ctx.init_error.clone()),
    }
}

/// Mounts the shared [`WatchlistHandle`] provider and reactive SSE + UTC top-of-hour
/// alert evaluation tasks in `App`.
#[allow(clippy::too_many_lines)]
pub fn use_watchlist_controller(args: WatchlistControllerArgs) -> WatchlistHandle {
    let db_ctx = use_context::<DesktopDbContext>();
    let cfg = args.cfg;
    let active_game = cfg().last_game;
    let init_db_ctx = db_ctx.clone();
    let init_lg = args.active_league.clone();
    let init_notif = args.notif_sender.clone();
    let (initial_store, initial_load_err) = use_hook(move || {
        load_initial_watchlist(&init_db_ctx, active_game, init_lg.as_deref(), &init_notif)
    });
    let store = use_signal(move || initial_store);
    let load_error = use_signal(move || initial_load_err.clone());
    let auto_persist_blocked = use_signal(|| load_error.peek().is_some());
    let live_statuses = use_signal(HashMap::<u64, RuleLiveStatus>::new);
    let pending_draft = use_signal(|| Option::<WatchlistDraft>::None);
    let draft_seq = use_signal(|| 0u64);
    let eval_trigger_rev = use_signal(|| 0u64);
    let mut swing_hour_tick_rev = use_signal(|| 0u64);
    let mut active_scope = use_signal(|| (active_game, args.active_league.clone()));

    let handle = WatchlistHandle {
        store,
        live_statuses,
        pending_draft,
        draft_seq,
        eval_trigger_rev,
        load_error,
        auto_persist_blocked,
        active_scope,
        db_ctx,
        on_open_watchlist: args.on_open_watchlist,
        notif_sender: args.notif_sender.clone(),
    };
    use_context_provider({
        let provided = handle.clone();
        move || provided.clone()
    });

    // Reload active-league rules from SQLite whenever `(game, league)` changes.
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

    let viewing_watchlist = (args.active_tool)() == ToolId::Watchlist;
    let alerts_enabled_memo = use_memo(move || {
        let n = cfg().notifications;
        n.enabled && n.category_prefs(NotificationCategory::Watchlist).enabled
    });
    let needs = args
        .active_league
        .as_deref()
        .map_or_else(WatchlistBoardNeeds::default, |lg| {
            board_needs_for_rules(&store.read(), active_game, lg, viewing_watchlist)
        });

    let mut swing_timer_task = use_signal(|| Option::<Task>::None);
    use_effect(use_reactive(&needs.swings, move |has_swings| {
        if let Some(prev) = swing_timer_task.write().take() {
            prev.cancel();
        }
        if !has_swings {
            return;
        }
        let task = spawn(async move {
            loop {
                let wait = Duration::from_secs(secs_until_next_utc_hour(Utc::now()))
                    + crate::api::random_jitter_up_to(crate::api::UTC_HOUR_ROLLOVER_MAX_JITTER);
                tokio::time::sleep(wait).await;
                let next = swing_hour_tick_rev.peek().wrapping_add(1);
                swing_hour_tick_rev.set(next);
            }
        });
        swing_timer_task.set(Some(task));
    }));

    let scope = WatcherScope {
        handle: handle.clone(),
        notif_sender: args.notif_sender,
        api_client: args.api_client,
        game: active_game,
        league: args.active_league,
        alerts_enabled: alerts_enabled_memo(),
        eval_rev: eval_trigger_rev(),
    };
    use_board_rule_watcher(
        BoardWatcherKind::Exchange,
        &scope,
        needs.exchange,
        (args.exchange_rev)(),
    );
    use_board_rule_watcher(
        BoardWatcherKind::Shocks,
        &scope,
        needs.shocks,
        (args.shocks_rev)(),
    );
    use_board_rule_watcher(
        BoardWatcherKind::Swings,
        &scope,
        needs.swings,
        (args.swings_rev)().wrapping_add(swing_hour_tick_rev()),
    );
    use_board_rule_watcher(
        BoardWatcherKind::Spreads,
        &scope,
        needs.spreads,
        (args.spreads_rev)(),
    );
    use_board_rule_watcher(
        BoardWatcherKind::BestCrafts,
        &scope,
        needs.best_crafts,
        (args.best_crafts_rev)(),
    );

    handle
}

/// Helper building an ephemeral confirmation toast for a saved watchlist alert.
pub fn build_watchlist_saved_toast(label: &str, updated: bool) -> NotificationRequest {
    let verb = if updated { "Updated alert" } else { "Watching" };
    NotificationRequest::click_through(
        NotificationCategory::Watchlist,
        NotificationSeverity::Info,
        format!("{verb}: {label}"),
    )
    .ephemeral()
}

#[cfg(test)]
mod tests {
    use avarum_core::watchlist::{ExchangeRateMetric, ThresholdDirection};

    use super::*;

    #[tokio::test]
    async fn sqlite_round_trips_watchlist_rules() {
        let db = crate::db::DesktopDb::connect_in_memory().await.unwrap();
        db.migrate().await.unwrap();

        let empty = db
            .load_watchlist_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(empty.rules, Vec::new());

        let mut store = WatchlistStore::default();
        let id = store
            .add_rule(WatchlistRule {
                id: 0,
                game: Game::Poe1,
                realm: Realm::Pc,
                league: "Mirage".to_owned(),
                enabled: true,
                label: "Divine Orb".to_owned(),
                icon: Some("divine.png".to_owned()),
                condition: WatchCondition::ExchangeRate {
                    market_id: 7,
                    pricing_label: "Chaos Orb".to_owned(),
                    unit: "c".to_owned(),
                    metric: ExchangeRateMetric::Traded,
                    direction: ThresholdDirection::AtOrBelow,
                    threshold: 155.0,
                },
                rearm: RearmMode::default(),
                created_at: 1_700_000_000,
                last_triggered_at: None,
                last_triggered_key: None,
                condition_was_met: false,
                revision: 0,
            })
            .unwrap();
        assert_eq!(id, 1);

        db.upsert_watchlist_rule(&store.rules[0]).await.unwrap();
        let loaded = db
            .load_watchlist_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(loaded, store);
    }

    #[test]
    fn board_needs_and_mute_guard_respect_paused_and_revision_isolation() {
        let mut store = WatchlistStore::default();
        let id = store
            .add_rule(WatchlistRule {
                id: 0,
                game: Game::Poe1,
                realm: Realm::Pc,
                league: "Mirage".to_owned(),
                enabled: false,
                label: "Divine Orb".to_owned(),
                icon: None,
                condition: WatchCondition::ExchangeRate {
                    market_id: 7,
                    pricing_label: "Chaos Orb".to_owned(),
                    unit: "c".to_owned(),
                    metric: ExchangeRateMetric::Traded,
                    direction: ThresholdDirection::AtOrBelow,
                    threshold: 155.0,
                },
                rearm: RearmMode::OneShot,
                created_at: 1_700_000_000,
                last_triggered_at: None,
                last_triggered_key: None,
                condition_was_met: false,
                revision: 0,
            })
            .unwrap();

        // Background mode skips paused rules; viewing Watchlist still computes live readings.
        assert!(!board_needs_for_rules(&store, Game::Poe1, "Mirage", false).exchange);
        assert!(board_needs_for_rules(&store, Game::Poe1, "Mirage", true).exchange);

        // Re-enable rule and verify mute guard suppresses alerts & state changes.
        assert_eq!(store.toggle_enabled(id), Some(true));
        let (evaluated, muted_out) = evaluate_with_mute_guard(&store.rules, false, |rules| {
            rules[0].enabled = false;
            WatchlistEvalOutput {
                alerts: vec![build_watchlist_saved_toast("Divine Orb", false)],
                statuses: HashMap::new(),
                state_changed: true,
            }
        });
        assert_eq!(muted_out.alerts, Vec::new());
        assert!(!muted_out.state_changed);
        assert!(store.rules[0].enabled);

        // Concurrent revision bump prevents stale evaluated state from overwriting.
        store.rules[0].revision += 1;
        assert_eq!(merge_eval_state(&mut store, &evaluated), Vec::new());
        assert!(store.rules[0].enabled);

        // Matching revision merges cleanly.
        let mut matching = evaluated;
        matching[0].revision = store.rules[0].revision;
        assert_eq!(merge_eval_state(&mut store, &matching).len(), 1);
        assert!(!store.rules[0].enabled);
    }
}

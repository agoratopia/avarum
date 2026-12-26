//! Local persistent price-check session history model stored in `desktop.db`.

use std::collections::HashSet;

use avarum_core::item_parser::{ItemFlag, ItemRarity, ParsedItem, strip_magic_affixes};
use avarum_core::price_check::{PriceIndexEntry, PriceIndexLookup, ProfitHook};
use avarum_core::trade_query::{ActiveFilters, StatIndex, is_broad_price_currency};
use avarum_core::{Game, Realm};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};

/// Deduplication window (seconds) for re-checking the exact same item.
pub const DEDUPE_WINDOW_SECS: i64 = 300;

/// One logged item price check in the persistent session ledger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceHistoryEntry {
    /// Unique monotonic entry ID within the local history store.
    pub id: u64,
    /// Unix timestamp (seconds) when the item was last checked.
    pub checked_at: i64,
    /// Game this check belongs to.
    pub game: Game,
    /// League active when the item was checked.
    pub league: String,
    /// Parsed item snapshot.
    pub item: ParsedItem,
    /// Instant valuation from `PriceIndex` in base currency, if matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instant_base: Option<f64>,
    /// Base currency short unit (`"c"` or `"ex"`).
    pub instant_unit: String,
    /// Optional cached icon filename (`/icons/<file>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_file: Option<String>,
    /// Optional exchange market ID (`cx_markets.id`) for chart embedding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_id: Option<i64>,
    /// Median price from live GGG Trade listings in base currency, if searched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_median_base: Option<f64>,
    /// Top `Avarum` profit hook, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_hook: Option<ProfitHook>,
    /// Whether the player starred/pinned this item for dump-tab valuation.
    #[serde(default)]
    pub starred: bool,
}

impl PriceHistoryEntry {
    /// Returns the best available valuation in base currency (preferring live median).
    pub fn best_base_value(&self) -> Option<f64> {
        self.live_median_base.or(self.instant_base)
    }
}

/// Returns `true` when `entry` represents an Exchange-traded item (carrying
/// `market_id`, `exchange_sell`, or `exchange_buy`).
pub const fn is_exchange_index_entry(entry: &PriceIndexEntry) -> bool {
    entry.market_id.is_some() || entry.exchange_sell.is_some() || entry.exchange_buy.is_some()
}

/// Returns the default league base currency short unit for `game` when no live
/// `PriceIndex` is loaded (`"c"` for PoE 1, `"ex"` for PoE 2).
pub const fn default_history_base_unit(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "c",
        Game::Poe2 => "ex",
    }
}

/// Selects the highest positive finite [`ProfitHook`] from `hooks`, matching
/// Triage and Ledger valuation rules across every desktop surface.
pub fn best_positive_hook(hooks: &[ProfitHook]) -> Option<ProfitHook> {
    hooks
        .iter()
        .filter(|h| h.profit_base.is_finite() && h.profit_base > 0.0)
        .max_by(|a, b| a.profit_base.total_cmp(&b.profit_base))
        .cloned()
}

/// Resolves the canonical instant-sell unit valuation in base currency for a
/// [`PriceIndexEntry`]: prefers `exchange_sell` (instant-sell bid) for Exchange
/// entries, falling back to `base_value` and finally `exchange_buy`.
pub fn resolve_index_entry_unit_base(entry: &PriceIndexEntry) -> Option<f64> {
    let valid = |opt: Option<f64>| opt.filter(|v| v.is_finite() && *v > 0.0);
    if is_exchange_index_entry(entry) {
        valid(entry.exchange_sell)
            .or_else(|| valid(entry.base_value))
            .or_else(|| valid(entry.exchange_buy))
    } else {
        valid(entry.base_value)
    }
}

/// Returns `true` when `entry.instant_unit` matches `live_base_unit` (or when
/// offline / `live_base_unit` is `None`), preventing mismatched `"c"` vs `"ex"`
/// cached numbers from being rendered or summed under the wrong currency unit.
pub fn entry_unit_matches_live(entry: &PriceHistoryEntry, live_base_unit: Option<&str>) -> bool {
    live_base_unit.is_none_or(|bu| entry.instant_unit.eq_ignore_ascii_case(bu))
}

/// Resolves `(unit_base, is_live, unit_str)` for a [`PriceHistoryEntry`]
/// consistently across Overlay, Workbench Glance, Ledger, Starred pill, and
/// Triage: prefers live `PriceIndex` (with `exchange_sell` for Exchange items)
/// when loaded, preserves matching `live_median_base`, and falls back to
/// `entry.instant_base` when offline.
pub fn resolve_entry_valuation<'a>(
    entry: &'a PriceHistoryEntry,
    price_index: Option<&'a PriceIndexLookup>,
    live_base_unit: Option<&'a str>,
) -> (Option<f64>, bool, &'a str) {
    let eff_live_unit =
        live_base_unit.or_else(|| price_index.map(|i| i.response().base_unit.as_str()));
    let unit_ok = entry_unit_matches_live(entry, eff_live_unit);
    let unit = eff_live_unit.unwrap_or(entry.instant_unit.as_str());
    let valid = |opt: Option<f64>| opt.filter(|v| v.is_finite() && *v > 0.0);
    if unit_ok && let Some(live) = valid(entry.live_median_base) {
        return (Some(live), true, unit);
    }
    if let Some(matched) = price_index.and_then(|idx| idx.lookup(&entry.item))
        && let Some(val) = resolve_index_entry_unit_base(matched)
    {
        return (Some(val), false, unit);
    }
    if unit_ok && let Some(cached) = valid(entry.instant_base) {
        return (Some(cached), false, unit);
    }
    (None, false, unit)
}

/// Returns `true` when a completed non-What-If live trade search should persist
/// `median_base` into `PriceHistory`: rejects `None`/non-positive values (0-result
/// or offline searches), narrow single-currency slice clicks (`div`/`c`/`ex`),
/// and ambiguous/identified queries on unidentified uniques.
pub fn should_persist_live_median(
    item: &ParsedItem,
    filters: &ActiveFilters,
    game: Game,
    is_ambiguous_unid_unique: bool,
    median_base: Option<f64>,
) -> bool {
    let Some(med) = median_base else {
        return false;
    };
    if !med.is_finite() || med <= 0.0 {
        return false;
    }
    if !is_broad_price_currency(filters.price_currency.as_deref(), game) {
        return false;
    }
    !item.has_flag(ItemFlag::Unidentified)
        || (!is_ambiguous_unid_unique && filters.identified == Some(false))
}

/// Persistent session ledger of checked items (newest first).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PriceHistoryStore {
    /// Next monotonic ID to assign.
    pub next_id: u64,
    /// Checked items ordered newest first.
    pub entries: Vec<PriceHistoryEntry>,
}

impl PriceHistoryStore {
    /// Records a price check, deduplicating identical fingerprints checked within
    /// [`DEDUPE_WINDOW_SECS`] and preserving starred entries on trim.
    ///
    /// Returns the assigned (or updated) entry ID.
    pub fn record(&mut self, mut entry: PriceHistoryEntry) -> u64 {
        if let Some(pos) = self.entries.iter().position(|e| {
            e.game == entry.game
                && e.league == entry.league
                && e.item.fingerprint == entry.item.fingerprint
                && entry.checked_at.saturating_sub(e.checked_at).abs() <= DEDUPE_WINDOW_SECS
        }) {
            let mut existing = self.entries.remove(pos);
            let unit_changed = !existing
                .instant_unit
                .eq_ignore_ascii_case(&entry.instant_unit);
            existing.checked_at = entry.checked_at;
            existing.item = entry.item;
            existing.instant_unit = entry.instant_unit;
            if unit_changed {
                existing.instant_base = entry.instant_base;
                existing.live_median_base = entry.live_median_base;
                existing.top_hook = entry.top_hook;
            } else {
                existing.instant_base = entry.instant_base.or(existing.instant_base);
                if entry.live_median_base.is_some() {
                    existing.live_median_base = entry.live_median_base;
                }
                if entry.top_hook.is_some() {
                    existing.top_hook = entry.top_hook;
                }
            }
            existing.icon_file = entry.icon_file.or(existing.icon_file);
            existing.market_id = entry.market_id.or(existing.market_id);
            let id = existing.id;
            self.entries.insert(0, existing);
            return id;
        }

        let id = self.next_id.max(1);
        self.next_id = id.wrapping_add(1);
        entry.id = id;
        self.entries.insert(0, entry);
        id
    }

    /// Returns a cloned entry by `id`, when present.
    #[must_use]
    pub fn get_entry(&self, id: u64) -> Option<PriceHistoryEntry> {
        self.entries.iter().find(|e| e.id == id).cloned()
    }

    /// Updates `live_median_base` on `id` and reconciles `instant_unit` with
    /// `active_unit`, clearing stale `instant_base`/`top_hook` if the league's
    /// base currency unit changed since the entry was first captured.
    ///
    /// Returns `true` when `instant_unit` changed so callers can upsert the
    /// reconciled entry in SQLite instead of only updating `live_median_base`.
    pub fn update_live_median_with_unit(
        &mut self,
        id: u64,
        live_median_base: Option<f64>,
        active_unit: &str,
    ) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        let trimmed_unit = active_unit.trim();
        let unit_changed =
            !trimmed_unit.is_empty() && !entry.instant_unit.eq_ignore_ascii_case(trimmed_unit);
        if unit_changed {
            trimmed_unit.clone_into(&mut entry.instant_unit);
            entry.instant_base = None;
            entry.top_hook = None;
        }
        entry.live_median_base = live_median_base;
        unit_changed
    }

    /// Toggles the starred state of entry `id`.
    pub fn toggle_star(&mut self, id: u64) -> Option<bool> {
        let entry = self.entries.iter_mut().find(|e| e.id == id)?;
        entry.starred = !entry.starred;
        Some(entry.starred)
    }

    /// Removes a single entry by `id`, returning it when present.
    pub fn remove_entry(&mut self, id: u64) -> Option<PriceHistoryEntry> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(pos))
    }

    /// Clears all non-starred entries for `(game, league)`, keeping starred items
    /// intact and returning the removed entries so the caller can offer Undo.
    pub fn clear_unstarred(&mut self, game: Game, league: &str) -> Vec<PriceHistoryEntry> {
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if !entry.starred && entry.game == game && entry.league == league {
                removed.push(entry);
            } else {
                kept.push(entry);
            }
        }
        self.entries = kept;
        removed
    }

    /// Clears non-starred entries for `(game, league)` whose IDs are in `ids`,
    /// preserving starred items and entries outside `ids` and returning removed
    /// entries so the caller can offer Undo.
    pub fn clear_unstarred_by_ids(
        &mut self,
        game: Game,
        league: &str,
        ids: &HashSet<u64>,
    ) -> Vec<PriceHistoryEntry> {
        if ids.is_empty() {
            return Vec::new();
        }
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if !entry.starred
                && entry.game == game
                && entry.league == league
                && ids.contains(&entry.id)
            {
                removed.push(entry);
            } else {
                kept.push(entry);
            }
        }
        self.entries = kept;
        removed
    }

    /// Re-inserts previously removed entries (skipping any IDs already present)
    /// and restores newest-first ordering.
    pub fn restore_entries(&mut self, entries: Vec<PriceHistoryEntry>) {
        for entry in entries {
            if !self.entries.iter().any(|e| e.id == entry.id) {
                self.entries.push(entry);
            }
        }
        self.entries.sort_by(|a, b| {
            b.checked_at
                .cmp(&a.checked_at)
                .then_with(|| b.id.cmp(&a.id))
        });
    }

    /// Returns `true` when at least one entry for `game` is an identified Magic
    /// item whose `base_type` still needs affix stripping or catalog resolution.
    pub fn has_unresolved_magic_items(&self, game: Game) -> bool {
        self.entries.iter().any(|entry| {
            entry.game == game
                && entry.item.rarity == ItemRarity::Magic
                && !entry.item.has_flag(ItemFlag::Unidentified)
                && !entry.item.has_clean_base_type()
        })
    }

    /// Resolves unstripped Magic item `base_type`s for `game` in place using
    /// `Ctrl+Alt+C` affix headers and `stat_index`'s catalog base types.
    ///
    /// Returns the modified entries so callers can persist them incrementally.
    pub fn resolve_magic_base_types_entries(
        &mut self,
        game: Game,
        stat_index: &StatIndex,
    ) -> Vec<PriceHistoryEntry> {
        let mut modified = Vec::new();
        for entry in &mut self.entries {
            if entry.game != game {
                continue;
            }
            let mut changed = false;
            if strip_magic_affixes(&mut entry.item) {
                changed = true;
            }
            if stat_index.resolve_magic_item_base_type(&mut entry.item) {
                changed = true;
            }
            if changed {
                modified.push(entry.clone());
            }
        }
        modified
    }

    /// Computes `(starred_count, total_base_value)` for `(game, league)` using
    /// persisted entry valuations only (offline fallback).
    #[cfg(test)]
    pub fn starred_total(&self, game: Game, league: &str) -> (usize, f64) {
        self.starred_total_with_index(game, league, None)
    }

    /// Computes `(starred_count, total_base_value)` for `(game, league)`,
    /// preferring live `price_index` (`exchange_sell` for Exchange items) when
    /// loaded and guarding against mismatched `instant_unit` values (falling back
    /// to [`default_history_base_unit`] when offline so `"c"` and `"ex"` totals
    /// are never summed together).
    pub fn starred_total_with_index(
        &self,
        game: Game,
        league: &str,
        price_index: Option<&PriceIndexLookup>,
    ) -> (usize, f64) {
        let live_unit = Some(price_index.map_or_else(
            || default_history_base_unit(game),
            |idx| idx.response().base_unit.as_str(),
        ));
        let mut count = 0usize;
        let mut sum = 0.0f64;
        for entry in self
            .entries
            .iter()
            .filter(|e| e.starred && e.game == game && e.league == league)
        {
            count += 1;
            let (val_opt, _, _) = resolve_entry_valuation(entry, price_index, live_unit);
            if let Some(val) = val_opt
                && val.is_finite()
                && val > 0.0
            {
                let qty = f64::from(entry.item.stack_size.map_or(1, |s| s.current.max(1)));
                sum += val * qty;
            }
        }
        (count, sum)
    }
}

/// Shared Dioxus context handle guarding `desktop.db` persistence and corrupt-legacy
/// recovery (`Retry` / `Reset`) for [`PriceHistoryStore`].
#[derive(Clone, Copy)]
pub struct PriceHistoryHandle {
    /// Reactive in-memory price history signal for the active scope.
    pub store: Signal<PriceHistoryStore>,
    /// Startup/reload error blocking writes until recovered via `Retry` or `Reset`.
    pub load_error: Signal<Option<String>>,
    db_ctx: Signal<DesktopDbContext>,
    active_scope: Signal<(Game, Option<String>)>,
}

impl PriceHistoryHandle {
    /// Creates a new [`PriceHistoryHandle`] backed by `desktop.db`.
    #[must_use]
    pub const fn new(
        store: Signal<PriceHistoryStore>,
        load_error: Signal<Option<String>>,
        db_ctx: Signal<DesktopDbContext>,
        active_scope: Signal<(Game, Option<String>)>,
    ) -> Self {
        Self {
            store,
            load_error,
            db_ctx,
            active_scope,
        }
    }

    /// Enqueues an incremental `desktop.db` write unless a load/recovery error is active.
    pub fn enqueue_op(&self, op: DbWriteOp) {
        if self.load_error.peek().is_some() {
            return;
        }
        if let Some(handle) = &self.db_ctx.peek().db {
            handle.enqueue_write(op);
        }
    }

    /// Reloads price history for `(game, league)` after flushing pending writes.
    ///
    /// On failure, preserves the current in-memory store and sets `load_error` so
    /// subsequent writes cannot clobber unmigrated or unread IDs.
    ///
    /// # Errors
    /// Returns a plain-sentence UI error message if the SQLite read fails.
    pub fn reload_for_scope(&self, game: Game, league: Option<&str>) -> Result<(), String> {
        let Some(handle) = &self.db_ctx.peek().db else {
            return Ok(());
        };
        handle.flush_sync();
        let handle_clone = handle.clone();
        let lg_opt = league.map(str::to_owned);
        let res = handle
            .block_on(async move {
                match lg_opt {
                    Some(lg) => {
                        handle_clone
                            .load_price_history_for(game, Realm::Pc, &lg)
                            .await
                    }
                    None => handle_clone.load_all_price_history().await,
                }
            })
            .map_err(|err| err.user_message(Some(StoreKind::PriceHistory)))?
            .map_err(|err| err.user_message(Some(StoreKind::PriceHistory)));
        match res {
            Ok(loaded) => {
                let mut store_sig = self.store;
                let mut err_sig = self.load_error;
                store_sig.set(loaded);
                err_sig.set(None);
                Ok(())
            }
            Err(msg) => {
                let mut err_sig = self.load_error;
                err_sig.set(Some(msg.clone()));
                Err(msg)
            }
        }
    }

    /// Retries legacy `price_history.json` import and reloads the active scope.
    pub fn retry_load(&self) {
        let Some(db) = self.db_ctx.peek().db.clone() else {
            let mut err_sig = self.load_error;
            err_sig.set(
                self.db_ctx
                    .peek()
                    .startup_error_for(StoreKind::PriceHistory),
            );
            return;
        };
        if let Err(msg) = db.retry_legacy_import_sync(StoreKind::PriceHistory) {
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg));
            return;
        }
        let (game, league) = self.active_scope.peek().clone();
        let _ = self.reload_for_scope(game, league.as_deref());
    }

    /// Abandons a corrupt legacy `price_history.json` (preserving it as `.corrupt.bak`)
    /// and reloads the active scope cleanly.
    pub fn reset_corrupt_store(&self) {
        let Some(db) = self.db_ctx.peek().db.clone() else {
            return;
        };
        if let Err(msg) = db.reset_corrupt_legacy_sync(StoreKind::PriceHistory) {
            let mut err_sig = self.load_error;
            err_sig.set(Some(msg));
            return;
        }
        let (game, league) = self.active_scope.peek().clone();
        let _ = self.reload_for_scope(game, league.as_deref());
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::item_parser::parse_item_text;

    use super::*;

    fn sample_item(name: &str) -> ParsedItem {
        let raw =
            format!("Item Class: Currency\nRarity: Currency\n{name}\n--------\nStack Size: 5/20\n");
        parse_item_text(&raw).unwrap()
    }

    fn make_entry(name: &str, ts: i64, base: f64) -> PriceHistoryEntry {
        PriceHistoryEntry {
            id: 0,
            checked_at: ts,
            game: Game::Poe1,
            league: "Settlers".to_owned(),
            item: sample_item(name),
            instant_base: Some(base),
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred: false,
        }
    }

    #[test]
    fn deduplicates_within_five_minutes_and_preserves_stars() {
        let mut store = PriceHistoryStore::default();
        let id1 = store.record(make_entry("Divine Orb", 1_000, 150.0));
        assert_eq!(store.toggle_star(id1), Some(true));

        // Same item 60s later deduplicates and keeps starred=true.
        let id2 = store.record(make_entry("Divine Orb", 1_060, 155.0));
        assert_eq!(id1, id2);
        assert_eq!(store.entries.len(), 1);
        assert!(store.entries[0].starred);
        assert_eq!(store.entries[0].instant_base, Some(155.0));

        // Same item 10 minutes later creates a new ledger row.
        let id3 = store.record(make_entry("Divine Orb", 1_700, 160.0));
        assert_ne!(id1, id3);
        assert_eq!(store.entries.len(), 2);

        // Starred total multiplies stack size (5 * 155 = 775).
        let (count, total) = store.starred_total(Game::Poe1, "Settlers");
        assert_eq!(count, 1);
        assert!((total - 775.0).abs() < 1e-6);

        let removed = store.clear_unstarred(Game::Poe1, "Settlers");
        assert_eq!(removed.len(), 1);
        assert_eq!(store.entries.len(), 1);
        assert!(store.entries[0].starred);

        // Undo restore brings cleared items back in newest-first order without duplicating.
        store.restore_entries(removed);
        assert_eq!(store.entries.len(), 2);
        assert_eq!(store.entries[0].id, id3);

        // Single-row remove drops only that entry.
        let popped = store.remove_entry(id3);
        assert!(popped.is_some());
        assert_eq!(store.entries.len(), 1);
    }

    #[test]
    fn preserves_unbounded_history_past_500_entries() {
        let mut store = PriceHistoryStore::default();
        for i in 0..550i64 {
            let _ = store.record(make_entry(&format!("Orb {i}"), 1_000 + i * 400, 1.0));
        }
        assert_eq!(store.entries.len(), 550);
    }

    #[test]
    fn single_row_remove_and_restore_round_trips_entry_with_star() {
        let mut store = PriceHistoryStore::default();
        let id1 = store.record(make_entry("Divine Orb", 1_000, 150.0));
        let id2 = store.record(make_entry("Mirror of Kalandra", 2_000, 50_000.0));
        assert_eq!(store.toggle_star(id2), Some(true));

        let removed = store.remove_entry(id2).expect("entry should be removed");
        assert!(removed.starred);
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.entries[0].id, id1);

        store.restore_entries(vec![removed]);
        assert_eq!(store.entries.len(), 2);
        assert_eq!(store.entries[0].id, id2);
        assert!(store.entries[0].starred);
    }

    #[test]
    fn clear_unstarred_by_ids_removes_only_matching_unstarred_entries_in_scope() {
        let mut store = PriceHistoryStore::default();
        let id1 = store.record(make_entry("Divine Orb", 1_000, 150.0));
        let id2 = store.record(make_entry("Chaos Orb", 1_100, 1.0));
        let id3 = store.record(make_entry("Exalted Orb", 1_200, 12.0));
        let mut other_league = make_entry("Alchemy Orb", 1_300, 0.5);
        other_league.league = "Standard".to_owned();
        let id_other_league = store.record(other_league);
        let mut other_game = make_entry("Regal Orb", 1_400, 2.0);
        other_game.game = Game::Poe2;
        other_game.league = "Settlers".to_owned();
        let id_other_game = store.record(other_game);
        assert_eq!(store.toggle_star(id1), Some(true));

        let ids: HashSet<u64> = [id1, id2, id_other_league, id_other_game]
            .into_iter()
            .collect();
        let removed = store.clear_unstarred_by_ids(Game::Poe1, "Settlers", &ids);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].id, id2);
        assert_eq!(store.entries.len(), 4);
        assert!(store.entries.iter().any(|e| e.id == id1 && e.starred));
        assert!(store.entries.iter().any(|e| e.id == id3));
        assert!(store.entries.iter().any(|e| e.id == id_other_league));
        assert!(store.entries.iter().any(|e| e.id == id_other_game));

        store.restore_entries(removed);
        assert_eq!(store.entries.len(), 5);
    }

    #[tokio::test]
    async fn heals_legacy_magic_base_types_on_load_and_catalog_resolution() {
        use avarum_core::price_check::{TradeCatalogResponse, TradeItemEntry};

        // Simulate a legacy price_history.json entry saved before Ctrl+Alt+C affix stripping.
        let mut legacy_adv = parse_item_text(
            "\
Item Class: Gloves
Rarity: Magic
Hale Stocky Mitts of the Whelpling
--------
Requires: Level 12
--------
{ Prefix Modifier \"Hale\" (Tier: 8) — Life }
+15(10-19) to maximum Life
{ Suffix Modifier \"of the Whelpling\" (Tier: 8) — Elemental, Fire, Resistance }
+9(6-11)% to Fire Resistance",
        )
        .unwrap();
        legacy_adv.base_type = "Hale Stocky Mitts of the Whelpling".to_owned();

        let ctrl_c_belt = parse_item_text(
            "Item Class: Belts\nRarity: Magic\nHealthy Wide Belt of the Penguin\n--------\nRequires: Level 14",
        )
        .unwrap();
        assert_eq!(ctrl_c_belt.base_type, "Healthy Wide Belt of the Penguin");

        let mut store = PriceHistoryStore::default();
        store.record(PriceHistoryEntry {
            id: 0,
            checked_at: 1_000,
            game: Game::Poe2,
            league: "Conquerors of Wraeclast".to_owned(),
            item: legacy_adv,
            instant_base: None,
            instant_unit: "ex".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred: false,
        });
        store.record(PriceHistoryEntry {
            id: 0,
            checked_at: 1_100,
            game: Game::Poe2,
            league: "Conquerors of Wraeclast".to_owned(),
            item: ctrl_c_belt,
            instant_base: None,
            instant_unit: "ex".to_owned(),
            icon_file: None,
            market_id: None,
            live_median_base: None,
            top_hook: None,
            starred: false,
        });

        // Round-trip through SQLite so production `decode_price_history_row` heals the Ctrl+Alt+C entry.
        let db = crate::db::DesktopDb::connect_in_memory().await.unwrap();
        db.migrate().await.unwrap();
        db.upsert_price_history_entries(&store.entries)
            .await
            .unwrap();
        let mut loaded = db
            .load_price_history_for(Game::Poe2, Realm::Pc, "Conquerors of Wraeclast")
            .await
            .unwrap();
        assert_eq!(loaded.entries[1].item.base_type, "Stocky Mitts");
        assert_eq!(
            loaded.entries[0].item.base_type,
            "Healthy Wide Belt of the Penguin"
        );

        let catalog = TradeCatalogResponse {
            game: Game::Poe2,
            updated_at: None,
            stats: Vec::new(),
            items: vec![TradeItemEntry {
                base_type: "Wide Belt".to_owned(),
                name: None,
                category: "Accessories".to_owned(),
                unique: false,
                disc: None,
            }],
            currencies: Vec::new(),
        };
        let idx = StatIndex::from_catalog(&catalog);
        assert!(!loaded.has_unresolved_magic_items(Game::Poe1));
        assert!(loaded.has_unresolved_magic_items(Game::Poe2));
        assert_eq!(
            loaded.resolve_magic_base_types_entries(Game::Poe1, &idx),
            Vec::new()
        );
        let modified = loaded.resolve_magic_base_types_entries(Game::Poe2, &idx);
        assert_eq!(modified.len(), 1);
        assert_eq!(loaded.entries[0].item.base_type, "Wide Belt");
        assert!(!loaded.has_unresolved_magic_items(Game::Poe2));
        assert_eq!(
            loaded.resolve_magic_base_types_entries(Game::Poe2, &idx),
            Vec::new()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn unified_valuation_exchange_sell_starred_totals_persist_guard_and_unit_switch() {
        let div_stack = avarum_core::item_parser::parse_item_text(
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 3/20\n",
        )
        .unwrap();
        let entry = PriceHistoryEntry {
            id: 1,
            checked_at: 1_700_000_000,
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            item: div_stack,
            instant_base: Some(120.0),
            instant_unit: "c".to_owned(),
            icon_file: None,
            market_id: Some(7),
            live_median_base: None,
            top_hook: None,
            starred: true,
        };
        let lookup =
            PriceIndexLookup::from_response(avarum_core::price_check::PriceIndexResponse {
                game: Game::Poe1,
                league: "Mirage".to_owned(),
                base_unit: "c".to_owned(),
                divine_rate: Some(150.0),
                exalted_rate: Some(15.0),
                exchange_updated_at: Some(1_700_000_100),
                ninja_updated_at: Some(1_700_000_100),
                entries: vec![PriceIndexEntry {
                    lookup_key: "item:divine orb".to_owned(),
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
                    base_value: Some(150.0),
                    divine_value: Some(1.0),
                    exchange_buy: Some(152.0),
                    exchange_sell: Some(148.0),
                    listings: Some(100),
                    volume_24h: None,
                    change_24h: None,
                    sparkline_48h: Vec::new(),
                    market_id: Some(7),
                    stale: false,
                    profit_hooks: Vec::new(),
                }],
            });

        // Live index prefers exchange_sell (148c), while offline falls back to instant_base (120c).
        assert_eq!(
            resolve_entry_valuation(&entry, Some(&lookup), Some("c")),
            (Some(148.0), false, "c")
        );
        assert_eq!(
            resolve_entry_valuation(&entry, None, None),
            (Some(120.0), false, "c")
        );
        // Starred total uses live exchange_sell * stack qty (148 * 3 = 444c).
        let mut store = PriceHistoryStore::default();
        store.record(entry.clone());
        assert_eq!(
            store.starred_total_with_index(Game::Poe1, "Mirage", Some(&lookup)),
            (1, 444.0)
        );

        // Dedupe with changed instant_unit clears stale base values instead of mixing "c" and "ex".
        let mut unit_switched = entry.clone();
        unit_switched.checked_at += 10;
        unit_switched.instant_base = Some(25.0);
        unit_switched.instant_unit = "ex".to_owned();
        unit_switched.live_median_base = None;
        let id = store.record(unit_switched);
        let saved = store.get_entry(id).unwrap();
        assert_eq!(saved.instant_unit, "ex");
        assert_eq!(saved.instant_base, Some(25.0));
        assert_eq!(saved.live_median_base, None);

        // should_persist_live_median rejects None (0-result/offline) and narrow single-currency slices.
        let rare = avarum_core::item_parser::parse_item_text(
            "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 84\n",
        )
        .unwrap();
        let mut f = avarum_core::trade_query::build_smart_filters(
            &rare,
            &StatIndex::default(),
            Game::Poe1,
            80,
        );
        assert!(should_persist_live_median(
            &rare,
            &f,
            Game::Poe1,
            false,
            Some(25.0)
        ));
        assert!(!should_persist_live_median(
            &rare,
            &f,
            Game::Poe1,
            false,
            None
        ));
        f.price_currency = Some("divine".to_owned());
        assert!(!should_persist_live_median(
            &rare,
            &f,
            Game::Poe1,
            false,
            Some(300.0)
        ));

        // Unit mismatch: cached "ex" entry on PoE 1 ("c") is excluded online AND offline,
        // and update_live_median_with_unit reconciles unit + clears stale instant_base.
        assert_eq!(
            resolve_entry_valuation(&saved, None, Some("c")),
            (None, false, "c")
        );
        assert_eq!(
            store.starred_total_with_index(Game::Poe1, "Mirage", None),
            (1, 0.0)
        );
        assert!(store.update_live_median_with_unit(id, Some(155.0), "c"));
        let reconciled = store.get_entry(id).unwrap();
        assert_eq!(reconciled.instant_unit, "c");
        assert_eq!(reconciled.instant_base, None);
        assert_eq!(reconciled.live_median_base, Some(155.0));

        // Unidentified unique persistence: blocked when ambiguous or when searching identified copies.
        let unid_belt = avarum_core::item_parser::parse_item_text(
            "Item Class: Belts\nRarity: Unique\nHeavy Belt\n--------\nItem Level: 85\n--------\nUnidentified\n",
        )
        .unwrap();
        let mut unid_f = avarum_core::trade_query::build_smart_filters(
            &unid_belt,
            &StatIndex::default(),
            Game::Poe1,
            80,
        );
        unid_f.identified = Some(false);
        assert!(!should_persist_live_median(
            &unid_belt,
            &unid_f,
            Game::Poe1,
            true,
            Some(500.0)
        ));
        assert!(should_persist_live_median(
            &unid_belt,
            &unid_f,
            Game::Poe1,
            false,
            Some(500.0)
        ));
        unid_f.identified = Some(true);
        assert!(!should_persist_live_median(
            &unid_belt,
            &unid_f,
            Game::Poe1,
            false,
            Some(500.0)
        ));
    }
}

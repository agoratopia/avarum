//! Persistent local Merchant Tab sales ledger (`desktop.db`),
//! clipboard `Ctrl+C` listing capture, live `PriceIndex` floor lookup, and shared
//! Dioxus context handle.

use std::collections::HashSet;

use avarum_core::item_parser::ParsedItem;
use avarum_core::merchant::{
    ImportedMerchantSale, MerchantCategory, MerchantEntry, MerchantStore, MerchantUpdate,
    NewMerchantInput,
};
use avarum_core::price_check::PriceIndexLookup;
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::prelude::*;

use crate::db::{DbWriteOp, DesktopDbContext, StoreKind};
use crate::sessions::CachedPriceIndex;

/// Prefilled Merchant Tab listing draft constructed from a copied `Ctrl+C` item.
#[derive(Debug, Clone, PartialEq)]
pub struct MerchantDraft {
    /// Item display name.
    pub item_name: String,
    /// Item base type.
    pub base_type: String,
    /// Inferred category.
    pub category: MerchantCategory,
    /// Quantity (`>= 1`).
    pub quantity: f64,
    /// Parsed asking price from `Note: ~b/o ...` (or `None` when unpriced).
    pub listed_price: Option<f64>,
    /// Canonical short unit (`"div"`, `"c"`, `"ex"`).
    pub listed_unit: String,
    /// Full permanent [`ParsedItem`] snapshot.
    pub item_snapshot: ParsedItem,
}

/// Parses raw PoE clipboard text into a [`MerchantDraft`], extracting `~b/o` / `~price`
/// note pricing automatically when present.
///
/// # Errors
/// Returns a plain-sentence error if `raw_text` is not a valid Path of Exile item.
#[cfg(any(windows, test))]
pub fn draft_from_clipboard_text(raw_text: &str, game: Game) -> Result<MerchantDraft, String> {
    let parsed = avarum_core::item_parser::parse_item_text(raw_text).map_err(|_| {
        "Clipboard text is not a Path of Exile item. Copy an item with Ctrl+C first.".to_owned()
    })?;
    let default_unit = match game {
        Game::Poe1 => "c",
        Game::Poe2 => "ex",
    };
    let quantity = f64::from(parsed.stack_size.map_or(1, |s| s.current.max(1)));
    let (listed_price, listed_unit) = parsed
        .note
        .as_deref()
        .and_then(avarum_core::merchant::parse_stash_price_note)
        .map_or_else(
            || (None, default_unit.to_owned()),
            // PoE stash notes (`~b/o 5 chaos`, `~b/o 100/20 chaos`) are per-unit prices;
            // multiply by `quantity` so `MerchantEntry.listed_price` consistently holds total stack ask.
            |(unit_price, unit)| (Some(unit_price * quantity), unit),
        );
    let category = MerchantCategory::infer_from_parsed(&parsed);
    Ok(MerchantDraft {
        item_name: parsed.name.clone(),
        base_type: parsed.base_type.clone(),
        category,
        quantity,
        listed_price,
        listed_unit,
        item_snapshot: parsed,
    })
}

/// Reads the current system clipboard text and builds a [`MerchantDraft`].
///
/// # Errors
/// Returns a plain-sentence error if the clipboard cannot be accessed or does not contain a PoE item.
#[cfg(windows)]
pub fn read_clipboard_merchant_draft(game: Game) -> Result<MerchantDraft, String> {
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|_| "Could not access the system clipboard.".to_owned())?;
    let raw = clipboard.get_text().map_err(|_| {
        "Clipboard is empty. Copy an item in Path of Exile with Ctrl+C first.".to_owned()
    })?;
    draft_from_clipboard_text(&raw, game)
}

/// Non-Windows fallback for [`read_clipboard_merchant_draft`].
///
/// # Errors
/// Always returns a plain-sentence message indicating Windows clipboard capture is unavailable.
#[cfg(not(windows))]
pub fn read_clipboard_merchant_draft(_game: Game) -> Result<MerchantDraft, String> {
    Err("Clipboard item capture is only available on Windows.".to_owned())
}

/// Looks up the current per-unit market floor price (in `game`'s base currency)
/// for `entry` against a scoped [`PriceIndexLookup`], if available.
#[must_use]
pub fn lookup_listing_floor_base(
    entry: &MerchantEntry,
    lookup: Option<&PriceIndexLookup>,
) -> Option<f64> {
    let idx = lookup?;
    let resp = idx.response();
    if resp.game != entry.game || resp.league != entry.league {
        return None;
    }
    if let Some(ref snap) = entry.item_snapshot
        && let Some(matched) = idx.lookup(snap)
        && let Some(val) = matched.base_value
        && val.is_finite()
        && val > 0.0
    {
        return Some(val);
    }
    None
}

/// Shared Dioxus context handle managing the local Merchant Tab ledger in `desktop.db`.
#[derive(Clone)]
pub struct MerchantHandle {
    /// Reactive in-memory Merchant Tab store for the active `(game, realm, league)`.
    pub store: Signal<MerchantStore>,
    /// Shared live `PriceIndex` signal (from `SessionsHandle`) for floor-drift checks & Divine rates.
    pub price_index: Signal<Option<CachedPriceIndex>>,
    /// Startup/reload failure message preventing destructive overwrites of corrupt legacy files.
    pub load_error: Signal<Option<String>>,
    /// Non-blocking save error banner.
    pub save_error: Signal<Option<String>>,
    active_scope: Signal<(Game, Option<String>)>,
    db_ctx: DesktopDbContext,
}

impl PartialEq for MerchantHandle {
    fn eq(&self, other: &Self) -> bool {
        self.store == other.store && self.db_ctx == other.db_ctx
    }
}

impl MerchantHandle {
    /// Returns the live Divine rate (`base units per 1 div`) for `(game, league)` when cached.
    #[must_use]
    pub fn live_div_rate(&self, game: Game, league: &str) -> Option<f64> {
        let guard = self.price_index.read();
        let cached = guard.as_ref()?;
        let resp = cached.0.response();
        (resp.game == game && resp.league == league)
            .then_some(resp.divine_rate)
            .flatten()
    }

    fn enqueue(&self, op: DbWriteOp) {
        if self.load_error.peek().is_some() {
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
        let loaded = load_scoped_merchant(db, game, league_opt.as_deref())?;
        let mut store_sig = self.store;
        store_sig.set(loaded);
        Ok(())
    }

    /// Adds a new Merchant Tab listing or completed sale and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence error if locked by a load error or validation fails.
    pub fn add_entry(&self, input: NewMerchantInput) -> Result<u64, String> {
        if self.load_error.peek().is_some() {
            return Err(
                "Resolve the merchant ledger load error before saving new entries.".to_owned(),
            );
        }
        let mut store = self.store;
        let id = store.write().add_entry(input, Utc::now().timestamp())?;
        if let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertMerchantEntry(entry));
        }
        Ok(id)
    }

    /// Marks an entry as sold and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence error on load-error lock, validation failure, or missing entry.
    pub fn mark_sold(
        &self,
        id: u64,
        sold_price: f64,
        sold_unit: &str,
        divine_rate: Option<f64>,
    ) -> Result<(), String> {
        if self.load_error.peek().is_some() {
            return Err(
                "Resolve the merchant ledger load error before modifying entries.".to_owned(),
            );
        }
        let mut store = self.store;
        store.write().mark_sold(
            id,
            sold_price,
            sold_unit,
            divine_rate,
            Utc::now().timestamp(),
        )?;
        if let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertMerchantEntry(entry));
        }
        Ok(())
    }

    /// Marks an entry as pulled/delisted without sale and persists incrementally.
    pub fn mark_pulled(&self, id: u64) -> bool {
        if self.load_error.peek().is_some() {
            return false;
        }
        let mut store = self.store;
        let changed = store.write().mark_pulled(id, Utc::now().timestamp());
        if changed && let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertMerchantEntry(entry));
        }
        changed
    }

    /// Re-lists a sold or pulled entry back to active `Listed` state and persists incrementally.
    pub fn relist_entry(&self, id: u64) -> bool {
        if self.load_error.peek().is_some() {
            return false;
        }
        let mut store = self.store;
        let changed = store.write().relist_entry(id, Utc::now().timestamp());
        if changed && let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertMerchantEntry(entry));
        }
        changed
    }

    /// Updates editable metadata or reprices an existing entry and persists incrementally.
    ///
    /// # Errors
    /// Returns a plain-sentence validation error on load-error lock or invalid inputs.
    pub fn update_entry(&self, id: u64, update: &MerchantUpdate) -> Result<(), String> {
        if self.load_error.peek().is_some() {
            return Err(
                "Resolve the merchant ledger load error before modifying entries.".to_owned(),
            );
        }
        let mut store = self.store;
        store
            .write()
            .update_entry(id, update, Utc::now().timestamp())?;
        if let Some(entry) = store.peek().entries.iter().find(|e| e.id == id).cloned() {
            self.enqueue(DbWriteOp::UpsertMerchantEntry(entry));
        }
        Ok(())
    }

    /// Removes a merchant entry by `id`, returning it for Undo support, and deletes from SQLite.
    pub fn remove_entry(&self, id: u64) -> Option<MerchantEntry> {
        if self.load_error.peek().is_some() {
            return None;
        }
        let mut store = self.store;
        let removed = store.write().remove_entry(id)?;
        self.enqueue(DbWriteOp::DeleteMerchantEntry(id));
        Some(removed)
    }

    /// Restores a previously removed merchant entry and persists incrementally.
    pub fn restore_entry(&self, entry: MerchantEntry) {
        if self.load_error.peek().is_some() {
            return;
        }
        let mut store = self.store;
        store.write().restore_entry(entry.clone());
        self.enqueue(DbWriteOp::UpsertMerchantEntry(entry));
    }

    /// Imports completed sales into `(game, realm, league)`, deduplicating by `external_id`.
    ///
    /// # Errors
    /// Returns a plain-sentence error if locked by a load error or validation fails.
    pub fn import_sales(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        sales: &[ImportedMerchantSale],
        divine_rate: Option<f64>,
    ) -> Result<(usize, usize), String> {
        if self.load_error.peek().is_some() {
            return Err(
                "Resolve the merchant ledger load error before importing sales.".to_owned(),
            );
        }
        let mut store = self.store;
        let prior_ext_ids: HashSet<String> = store
            .peek()
            .entries
            .iter()
            .filter_map(|e| e.external_id.clone())
            .collect();
        let outcome = store.write().import_sales(
            game,
            realm,
            league,
            sales,
            divine_rate,
            Utc::now().timestamp(),
        )?;
        if outcome.0 > 0 {
            let touched: Vec<MerchantEntry> = store
                .peek()
                .entries
                .iter()
                .filter(|e| {
                    e.external_id
                        .as_deref()
                        .is_some_and(|ext| !prior_ext_ids.contains(ext))
                })
                .cloned()
                .collect();
            if !touched.is_empty() {
                self.enqueue(DbWriteOp::UpsertMerchantEntries(touched));
            }
        }
        Ok(outcome)
    }

    /// Updates the stale-listing age threshold (hours) and persists.
    pub fn set_stale_threshold_hours(&self, hours: u64) {
        if self.load_error.peek().is_some() {
            return;
        }
        let clamped = hours.clamp(1, 720);
        let mut store = self.store;
        if store.peek().stale_threshold_hours == clamped {
            return;
        }
        let drift_pct = {
            let mut guard = store.write();
            guard.stale_threshold_hours = clamped;
            guard.floor_drift_pct
        };
        self.enqueue(DbWriteOp::SetMerchantSettings {
            stale_threshold_hours: clamped,
            floor_drift_pct: drift_pct,
        });
    }

    /// Retries migrating/loading Merchant Tab data after a startup corruption/I/O error.
    pub fn retry_load(&self) {
        let mut load_err = self.load_error;
        let Some(db) = &self.db_ctx.db else {
            return;
        };
        if let Err(msg) = db.retry_legacy_import_sync(StoreKind::Merchant) {
            load_err.set(Some(msg));
            return;
        }
        match self.reload_active_scope() {
            Ok(()) => load_err.set(None),
            Err(msg) => load_err.set(Some(msg)),
        }
    }

    /// Resets a corrupt legacy `merchant.json` (preserving it as `.corrupt.bak`) and starts clean.
    pub fn reset_corrupt_store(&self) {
        let mut load_err = self.load_error;
        let Some(db) = &self.db_ctx.db else {
            return;
        };
        if let Err(msg) = db.reset_corrupt_legacy_sync(StoreKind::Merchant) {
            load_err.set(Some(msg));
            return;
        }
        match self.reload_active_scope() {
            Ok(()) => load_err.set(None),
            Err(msg) => load_err.set(Some(msg)),
        }
    }
}

fn load_scoped_merchant(
    db: &crate::db::DesktopDb,
    game: Game,
    league: Option<&str>,
) -> Result<MerchantStore, String> {
    let lg_opt = league
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let db_clone = db.clone();
    db.block_on(async move {
        match lg_opt {
            Some(lg) => db_clone.load_merchant_for(game, Realm::Pc, &lg).await,
            None => db_clone.load_all_merchant().await,
        }
    })
    .map_err(|e| e.user_message(Some(StoreKind::Merchant)))?
    .map_err(|e| e.user_message(Some(StoreKind::Merchant)))
}

/// Initializes the root-scoped [`MerchantHandle`] backed by `desktop.db`.
pub fn use_merchant_controller(
    price_index: Signal<Option<CachedPriceIndex>>,
    active_game: Game,
    active_league: Option<String>,
) -> MerchantHandle {
    let db_ctx = use_context::<DesktopDbContext>();
    let init_err_seed = db_ctx.startup_error_for(StoreKind::Merchant);
    let init_db_ctx = db_ctx.clone();
    let init_lg = active_league.clone();
    let (init_store, init_err) = use_hook(move || {
        if let Some(err) = init_err_seed {
            return (MerchantStore::default(), Some(err));
        }
        match &init_db_ctx.db {
            Some(db) => match load_scoped_merchant(db, active_game, init_lg.as_deref()) {
                Ok(store) => (store, None),
                Err(msg) => (MerchantStore::default(), Some(msg)),
            },
            None => (MerchantStore::default(), init_db_ctx.init_error.clone()),
        }
    });

    let store_sig = use_signal(move || init_store);
    let load_error = use_signal(move || init_err);
    let mut save_error = use_signal(|| Option::<String>::None);
    let mut active_scope = use_signal(|| (active_game, active_league.clone()));

    let handle = MerchantHandle {
        store: store_sig,
        price_index,
        load_error,
        save_error,
        active_scope,
        db_ctx: db_ctx.clone(),
    };
    use_context_provider(|| handle.clone());

    // Reload active-league rows from SQLite whenever `(game, league)` switches.
    let next_scope = (active_game, active_league);
    if *active_scope.peek() != next_scope {
        active_scope.set(next_scope);
        if load_error.peek().is_none()
            && let Err(msg) = handle.reload_active_scope()
        {
            save_error.set(Some(msg));
        }
    }

    // Surface background SQLite write failures on the Merchant banner.
    let db_for_err = db_ctx.db;
    use_hook(move || {
        let Some(db) = db_for_err else {
            return;
        };
        let mut rx = db.subscribe_errors();
        spawn(async move {
            loop {
                match rx.recv().await {
                    Ok((StoreKind::Merchant, msg)) => save_error.set(Some(msg)),
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    });

    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sqlite_round_trips_merchant_entry_and_settings() {
        let db = crate::db::DesktopDb::connect_in_memory().await.unwrap();
        db.migrate().await.unwrap();

        let mut store = MerchantStore::default();
        store
            .add_entry(
                NewMerchantInput {
                    external_id: None,
                    game: Game::Poe1,
                    realm: Realm::Pc,
                    league: "Covens".to_owned(),
                    item_name: "Mageblood".to_owned(),
                    base_type: "Heavy Belt".to_owned(),
                    category: MerchantCategory::Unique,
                    craft_tag: String::new(),
                    quantity: 1.0,
                    listed_price: 185.0,
                    listed_unit: "div".to_owned(),
                    divine_rate: Some(150.0),
                    listed_at: Some(1_700_000_000),
                    tab_name: "Sales".to_owned(),
                    item_snapshot: None,
                    sold: None,
                    notes: String::new(),
                },
                1_700_000_000,
            )
            .unwrap();

        db.upsert_merchant_entry(&store.entries[0]).await.unwrap();
        db.set_merchant_settings(48, 0.20).await.unwrap();

        let loaded = db
            .load_merchant_for(Game::Poe1, Realm::Pc, "Covens")
            .await
            .unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].item_name, "Mageblood");
        assert_eq!(loaded.stale_threshold_hours, 48);
        assert!((loaded.floor_drift_pct - 0.20).abs() < 1e-9);
    }

    #[test]
    fn draft_from_clipboard_text_extracts_stash_price_note_and_stack_total() {
        let raw = "Item Class: Belts\nRarity: Unique\nMageblood\nHeavy Belt\n--------\nItem Level: 85\n--------\nNote: ~b/o 190 divine\n";
        let draft = draft_from_clipboard_text(raw, Game::Poe1).expect("should parse unique");
        assert_eq!(draft.item_name, "Mageblood");
        assert_eq!(draft.base_type, "Heavy Belt");
        assert_eq!(draft.category, MerchantCategory::Unique);
        assert_eq!(draft.listed_price, Some(190.0));
        assert_eq!(draft.listed_unit, "div");

        let stack_raw = "Item Class: Stackable Currency\nRarity: Currency\nSacred Orb\n--------\nStack Size: 20/20\n--------\nNote: ~b/o 100/20 chaos\n";
        let stack_draft =
            draft_from_clipboard_text(stack_raw, Game::Poe1).expect("should parse stack");
        assert!((stack_draft.quantity - 20.0).abs() < 1e-6);
        assert!((stack_draft.listed_price.unwrap() - 100.0).abs() < 1e-6);
        assert_eq!(stack_draft.listed_unit, "c");
    }
}

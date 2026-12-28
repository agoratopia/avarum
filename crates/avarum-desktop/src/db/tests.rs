//! Hermetic SQLite WAL, schema migration, repository, and legacy JSON import tests.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use avarum_core::flips::{
    FlipEntry, FlipStrategy, FlipsStore, NewFlipInput, ScopeTimeLedger, scope_key,
};
use avarum_core::item_parser::{ItemRarity, ParsedItem};
use avarum_core::merchant::{MerchantCategory, MerchantStore, NewMerchantInput};
use avarum_core::orders::{
    ActiveOrder, NewOrderInput, OrderHistoryEntry, OrderHistoryOutcome, OrderOrigin, OrderSide,
    OrdersStore,
};
use avarum_core::positions::{HeldPosition, PositionOrigin, PositionStatus, PositionsStore};
use avarum_core::sessions::{
    FarmingPreset, FarmingSession, LoadoutItem, LootSource, PriceSource, SessionLootItem,
    SessionRun, SessionStatus, SessionsStore,
};
use avarum_core::watchlist::{
    ExchangeRateMetric, RearmMode, ThresholdDirection, WatchCondition, WatchlistRule,
    WatchlistStore,
};
use avarum_core::{Game, Realm};
use sqlx::migrate::{Migration, Migrator};
use sqlx::{AssertSqlSafe, SqlSafeStr as _};

use super::{
    DbError, DbWriteOp, DesktopDb, DesktopDbContext, LegacyImportReport, MIGRATOR,
    PendingBossPromptRecord, StoreKind, migration_checksum_for_sql, normalize_sql_crlf,
    normalize_sql_lf, reconcile_migration_eol_checksums,
};
use crate::price_history::{PriceHistoryEntry, PriceHistoryStore};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "avarum-desktop-db-{prefix}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sample_parsed_item(game: Game, name: &str, base_type: &str) -> ParsedItem {
    ParsedItem {
        game_hint: Some(game),
        item_class: "Belts".to_owned(),
        rarity: ItemRarity::Unique,
        name: name.to_owned(),
        base_type: base_type.to_owned(),
        flags: BTreeSet::new(),
        influences: Vec::new(),
        item_level: Some(85),
        required_level: Some(44),
        quality: None,
        quality_type: None,
        stack_size: None,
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
        fingerprint: format!("fp:{name}:{base_type}"),
        raw_text: String::new(),
    }
}

fn sample_session(id: u64, game: Game, league: &str, status: SessionStatus) -> FarmingSession {
    FarmingSession {
        id,
        game,
        realm: Realm::Pc,
        league: league.to_owned(),
        name: format!("Strongboxes ({league})"),
        preset_id: None,
        strategy_name: "Strongboxes".to_owned(),
        base_unit: match game {
            Game::Poe1 => "c".to_owned(),
            Game::Poe2 => "ex".to_owned(),
        },
        divine_rate: Some(150.0),
        loadout: vec![LoadoutItem {
            name: "Ambush Scarab".to_owned(),
            lookup_key: None,
            base_type: None,
            variant: None,
            icon: None,
            quantity_per_map: 2.0,
            unit_price_base: 5.0,
            price_source: PriceSource::LiveIndex,
        }],
        extra_cost_per_map_base: 0.0,
        status,
        started_at: 1_700_000_000,
        active_map_secs: 600,
        hideout_secs: 120,
        afk_secs: 30,
        manual_map_count: 0,
        runs: Vec::new(),
        loot: Vec::new(),
        next_run_id: 1,
        next_loot_id: 1,
        notes: "Test session".to_owned(),
        last_overflow_instance_id: None,
        last_overflow_instance_seed: None,
        pending_map_snapshot: None,
    }
}

fn sample_merchant_input(game: Game, league: &str, item: &str) -> NewMerchantInput {
    NewMerchantInput {
        external_id: None,
        game,
        realm: Realm::Pc,
        league: league.to_owned(),
        item_name: item.to_owned(),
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
    }
}

fn sample_flip_input(game: Game, league: &str, item: &str) -> NewFlipInput {
    NewFlipInput {
        game,
        realm: Realm::Pc,
        league: league.to_owned(),
        strategy: FlipStrategy::Spreads,
        item: item.to_owned(),
        quantity: 10.0,
        cost_basis: 1450.0,
        unit: "c".to_owned(),
        divine_rate: Some(150.0),
        gold_spent: Some(15_000),
        realized_exit: Some(1520.0),
        notes: "Spread flip".to_owned(),
    }
}

fn sample_order_input(slot: u8, game: Game, league: &str, item: &str) -> NewOrderInput {
    NewOrderInput {
        slot,
        game,
        realm: Realm::Pc,
        league: league.to_owned(),
        origin: OrderOrigin::Faustus,
        side: OrderSide::Buy,
        item: item.to_owned(),
        item_path: None,
        icon: None,
        market_id: 7,
        unit: "c".to_owned(),
        want_qty: 10,
        have_qty: 1500,
        paired_sell_market_id: Some(7),
        paired_sell_unit: Some("c".to_owned()),
        paired_sell_rate: Some(155.0),
        alert_enabled: true,
    }
}

fn sample_position(game: Game, league: &str, item: &str) -> HeldPosition {
    HeldPosition {
        id: 0,
        revision: 0,
        game,
        realm: Realm::Pc,
        league: league.to_owned(),
        origin: PositionOrigin::Dump,
        item: item.to_owned(),
        icon: None,
        buy_market_id: 42,
        sell_market_id: 42,
        entry_unit: "c".to_owned(),
        exit_unit: "c".to_owned(),
        entry_price: 50.0,
        entry_div_each: Some(0.33),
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

fn sample_watchlist_rule(game: Game, league: &str, label: &str) -> WatchlistRule {
    WatchlistRule {
        id: 0,
        game,
        realm: Realm::Pc,
        league: league.to_owned(),
        enabled: true,
        label: label.to_owned(),
        icon: None,
        condition: WatchCondition::ExchangeRate {
            market_id: 7,
            pricing_label: "Chaos Orb".to_owned(),
            unit: "c".to_owned(),
            metric: ExchangeRateMetric::Traded,
            direction: ThresholdDirection::AtOrBelow,
            threshold: 150.0,
        },
        rearm: RearmMode::default(),
        created_at: 1_700_000_000,
        last_triggered_at: None,
        last_triggered_key: None,
        condition_was_met: false,
        revision: 0,
    }
}

#[tokio::test]
async fn migrations_are_idempotent_and_create_all_tables() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();
    db.migrate().await.unwrap();

    let tables: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_sqlx_%' ORDER BY name",
    )
    .fetch_all(db.readers())
    .await
    .unwrap();
    let names: Vec<&str> = tables.iter().map(|(n,)| n.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "desktop_meta",
            "flip_scope_times",
            "flips",
            "merchant_entries",
            "order_history",
            "orders",
            "pending_boss_prompts",
            "positions",
            "price_history",
            "session_loot",
            "session_presets",
            "session_runs",
            "sessions",
            "watchlist_rules",
        ]
    );
    db.set_meta("test:key", "ok").await.unwrap();
    assert_eq!(
        db.get_meta("test:key").await.unwrap().as_deref(),
        Some("ok")
    );
    db.close().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn sessions_crud_timer_checkpoints_unbounded_runs_and_cascade_delete() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();

    let preset = FarmingPreset {
        id: 1,
        game: Game::Poe1,
        realm: Realm::Pc,
        league: "Mirage".to_owned(),
        name: "8-Mod Jungle Valley".to_owned(),
        notes: "Fast".to_owned(),
        loadout: Vec::new(),
        extra_cost_per_map_base: 0.0,
        created_at: 1_700_000_000,
        updated_at: 1_700_000_000,
    };
    db.upsert_preset(&preset).await.unwrap();

    let mut session = sample_session(1, Game::Poe1, "Mirage", SessionStatus::Active);
    // Verify artificial 500-run cap is gone in SQLite storage.
    for i in 1..=520u64 {
        session.runs.push(SessionRun {
            id: i,
            area_name: "Jungle Valley".to_owned(),
            area_level: Some(83),
            instance_seed: Some(format!("seed-{i}")),
            instance_id: Some(format!("inst-{i}")),
            started_at: 1_700_000_000 + i64::try_from(i).unwrap(),
            ended_at: Some(1_700_000_010 + i64::try_from(i).unwrap()),
            active_secs: 10,
            cost_override_base: None,
            map_snapshot: None,
        });
    }
    session.next_run_id = 521;
    let loot_item = SessionLootItem {
        id: 1,
        name: "Divine Orb".to_owned(),
        lookup_key: None,
        base_type: None,
        variant: None,
        icon: None,
        quantity: 2.0,
        unit_price_base: 150.0,
        price_source: PriceSource::Manual,
        source: LootSource::Manual,
        thin: false,
        added_at: 1_700_001_000,
        price_history_id: None,
    };
    session.loot.push(loot_item);
    session.next_loot_id = 2;

    db.upsert_session(&session).await.unwrap();

    // Lightweight timer checkpoint updates timers and appends run 521 without wiping earlier runs/loot.
    let run_521 = SessionRun {
        id: 521,
        area_name: "Dunes".to_owned(),
        area_level: Some(83),
        instance_seed: Some("seed-521".to_owned()),
        instance_id: Some("inst-521".to_owned()),
        started_at: 1_700_002_000,
        ended_at: None,
        active_secs: 45,
        cost_override_base: None,
        map_snapshot: None,
    };
    db.upsert_session_timers(
        1,
        645,
        130,
        30,
        3,
        522,
        None,
        None,
        None,
        std::slice::from_ref(&run_521),
    )
    .await
    .unwrap();

    // Incremental loot upsert + delete.
    let loot_2 = SessionLootItem {
        id: 2,
        name: "Exalted Orb".to_owned(),
        lookup_key: None,
        base_type: None,
        variant: None,
        icon: None,
        quantity: 5.0,
        unit_price_base: 12.0,
        price_source: PriceSource::LiveIndex,
        source: LootSource::Clipboard,
        thin: false,
        added_at: 1_700_002_100,
        price_history_id: None,
    };
    db.upsert_session_loot(1, 3, &loot_2).await.unwrap();

    // Active session must remain visible even when loading a different league OR the other game,
    // while league-scoped presets remain strictly isolated to `"Mirage"`.
    let other_league = db
        .load_sessions_for(Game::Poe1, Realm::Pc, "Standard")
        .await
        .unwrap();
    assert_eq!(other_league.sessions.len(), 1);
    assert_eq!(other_league.sessions[0].runs.len(), 521);
    assert_eq!(other_league.sessions[0].loot.len(), 2);
    assert_eq!(other_league.sessions[0].active_map_secs, 645);
    assert_eq!(other_league.presets.len(), 0);

    let other_game = db
        .load_sessions_for(Game::Poe2, Realm::Pc, "Fate")
        .await
        .unwrap();
    assert_eq!(other_game.sessions.len(), 1);
    assert_eq!(other_game.sessions[0].game, Game::Poe1);
    assert_eq!(other_game.presets.len(), 0);

    db.delete_session_loot(1, 2).await.unwrap();
    let after_loot_del = db
        .load_sessions_for(Game::Poe1, Realm::Pc, "Mirage")
        .await
        .unwrap();
    assert_eq!(after_loot_del.presets.len(), 1);
    assert_eq!(after_loot_del.sessions[0].loot.len(), 1);

    // Deleting session cascades to session_runs and session_loot.
    db.delete_session(1).await.unwrap();
    db.delete_preset(1).await.unwrap();

    let (run_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM session_runs")
        .fetch_one(db.readers())
        .await
        .unwrap();
    let (loot_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM session_loot")
        .fetch_one(db.readers())
        .await
        .unwrap();
    assert_eq!(run_count, 0);
    assert_eq!(loot_count, 0);
}

#[tokio::test]
async fn cross_ledger_flip_fks_preserve_on_update_and_set_null_on_source_delete() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();

    let mut merchant = MerchantStore::default();
    let m_id = merchant
        .add_entry(
            sample_merchant_input(Game::Poe1, "Mirage", "Mageblood"),
            1_000,
        )
        .unwrap();
    db.upsert_merchant_entry(&merchant.entries[0])
        .await
        .unwrap();

    let mut orders = OrdersStore::default();
    let o_id = orders
        .add_order(
            sample_order_input(1, Game::Poe1, "Mirage", "Divine Orb"),
            1_000,
        )
        .unwrap()
        .id;
    db.upsert_order(&orders.orders[0]).await.unwrap();

    let mut positions = PositionsStore::default();
    let p_id = positions
        .add_position(sample_position(Game::Poe1, "Mirage", "Veiled Chaos Orb"))
        .unwrap();
    db.upsert_position(&positions.positions[0]).await.unwrap();

    let mut flips = FlipsStore::default();
    let f_id = flips
        .add_flip(sample_flip_input(Game::Poe1, "Mirage", "Divine Orb"), 1_000)
        .unwrap();
    db.upsert_flip(&flips.entries[0], Some(m_id), Some(o_id), Some(p_id))
        .await
        .unwrap();

    // Updating flip metadata with None provenance FKs must preserve existing FKs via COALESCE.
    flips.entries[0].notes = "Closed cleanly".to_owned();
    db.upsert_flip(&flips.entries[0], None, None, None)
        .await
        .unwrap();
    let fks: (Option<i64>, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT source_merchant_id, source_order_id, source_position_id FROM flips WHERE id = ?",
    )
    .bind(i64::try_from(f_id).unwrap())
    .fetch_one(db.readers())
    .await
    .unwrap();
    assert_eq!(
        fks,
        (
            Some(i64::try_from(m_id).unwrap()),
            Some(i64::try_from(o_id).unwrap()),
            Some(i64::try_from(p_id).unwrap()),
        )
    );

    // Deleting source rows must SET NULL without deleting the flip entry.
    db.delete_merchant_entry(m_id).await.unwrap();
    db.delete_order(o_id).await.unwrap();
    db.delete_position(p_id).await.unwrap();

    let fks_after: (Option<i64>, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT source_merchant_id, source_order_id, source_position_id FROM flips WHERE id = ?",
    )
    .bind(i64::try_from(f_id).unwrap())
    .fetch_one(db.readers())
    .await
    .unwrap();
    assert_eq!(fks_after, (None, None, None));

    let fk_check = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(db.readers())
        .await
        .unwrap();
    assert!(fk_check.is_empty());
}

#[tokio::test]
async fn orders_positions_watchlist_and_price_history_crud_and_search() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();

    // Orders: flip + remove with history + unbounded history.
    let mut orders = OrdersStore::default();
    let oid = orders
        .add_order(
            sample_order_input(1, Game::Poe1, "Mirage", "Divine Orb"),
            1_000,
        )
        .unwrap()
        .id;
    db.upsert_order(&orders.orders[0]).await.unwrap();
    let (flipped_order, flip_hist): (ActiveOrder, OrderHistoryEntry) = {
        let updated = orders
            .flip_buy_to_sell(oid, 1550, 10, 7, "c", 1_100)
            .unwrap()
            .clone();
        let hist = orders.history[0].clone();
        (updated, hist)
    };
    db.flip_order_with_history(&flipped_order, &flip_hist)
        .await
        .unwrap();

    let _removed = orders
        .remove_order_with_outcome(oid, OrderHistoryOutcome::Filled, 1_200)
        .unwrap();
    let rem_hist = orders.history[0].clone();
    db.remove_order_with_history(oid, &rem_hist).await.unwrap();

    let loaded_orders = db
        .load_orders_for(Game::Poe1, Realm::Pc, "Mirage")
        .await
        .unwrap();
    assert_eq!(loaded_orders.orders, Vec::new());
    assert_eq!(loaded_orders.history.len(), 2);

    db.delete_order_history(flip_hist.id).await.unwrap();
    db.clear_order_history_scope(Game::Poe1, Realm::Pc, "Mirage")
        .await
        .unwrap();
    assert_eq!(
        db.load_orders_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap()
            .history,
        Vec::new()
    );

    // Price history: upsert, star, live median, SQL search, batch delete.
    let mut ph = PriceHistoryStore::default();
    let id1 = ph.record(PriceHistoryEntry {
        id: 0,
        checked_at: 1_000,
        game: Game::Poe1,
        league: "Mirage".to_owned(),
        item: sample_parsed_item(Game::Poe1, "Mageblood", "Heavy Belt"),
        instant_base: Some(15_000.0),
        instant_unit: "c".to_owned(),
        icon_file: None,
        market_id: Some(11),
        live_median_base: None,
        top_hook: None,
        starred: false,
    });
    let id2 = ph.record(PriceHistoryEntry {
        id: 0,
        checked_at: 2_000,
        game: Game::Poe1,
        league: "Mirage".to_owned(),
        item: sample_parsed_item(Game::Poe1, "Headhunter", "Leather Belt"),
        instant_base: Some(9_000.0),
        instant_unit: "c".to_owned(),
        icon_file: None,
        market_id: Some(12),
        live_median_base: None,
        top_hook: None,
        starred: false,
    });
    db.upsert_price_history_entries(&ph.entries).await.unwrap();
    db.update_price_history_starred(id1, true).await.unwrap();
    db.update_price_history_live_median(id2, Some(9_400.0))
        .await
        .unwrap();

    let belt_hits = db.search_price_history("belt", 10).await.unwrap();
    assert_eq!(belt_hits.len(), 2);
    assert_eq!(belt_hits[0].id, id2);
    assert_eq!(belt_hits[0].live_median_base, Some(9_400.0));
    assert!(belt_hits[1].starred);

    let mage_hits = db.search_price_history("MAGEBLOOD", 10).await.unwrap();
    assert_eq!(mage_hits.len(), 1);
    assert_eq!(mage_hits[0].id, id1);

    db.delete_price_history_entries(&[id1, id2]).await.unwrap();
    assert_eq!(
        db.load_price_history_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap()
            .entries,
        Vec::new()
    );
}

#[tokio::test]
async fn league_isolation_and_global_monotonic_next_ids_across_all_stores() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();

    // Populate Mirage (PoE 1), Standard (PoE 1), and Fate (PoE 2) across stores.
    let mut merchant = MerchantStore::default();
    merchant
        .add_entry(sample_merchant_input(Game::Poe1, "Mirage", "A"), 1_000)
        .unwrap();
    merchant
        .add_entry(sample_merchant_input(Game::Poe1, "Standard", "B"), 1_001)
        .unwrap();
    merchant
        .add_entry(sample_merchant_input(Game::Poe2, "Fate", "C"), 1_002)
        .unwrap();
    db.upsert_merchant_entries(&merchant.entries).await.unwrap();

    let mirage_m = db
        .load_merchant_for(Game::Poe1, Realm::Pc, "Mirage")
        .await
        .unwrap();
    assert_eq!(mirage_m.entries.len(), 1);
    assert_eq!(mirage_m.entries[0].item_name, "A");
    // Global seq must exceed max ID (3) across ALL leagues so adding in Mirage never collides with Standard/Fate.
    assert!(mirage_m.next_id >= 4);
    assert_eq!(db.load_all_merchant().await.unwrap().entries.len(), 3);

    let mut flips = FlipsStore::default();
    flips
        .add_flip(sample_flip_input(Game::Poe1, "Mirage", "F1"), 1_000)
        .unwrap();
    flips
        .add_flip(sample_flip_input(Game::Poe2, "Fate", "F2"), 1_001)
        .unwrap();
    for f in &flips.entries {
        db.upsert_flip(f, None, None, None).await.unwrap();
    }
    let mirage_f = db
        .load_flips_for(Game::Poe1, Realm::Pc, "Mirage")
        .await
        .unwrap();
    assert_eq!(mirage_f.entries.len(), 1);
    assert!(mirage_f.next_id >= 3);
    assert_eq!(db.load_all_flips().await.unwrap().entries.len(), 2);

    let mut watchlist = WatchlistStore::default();
    watchlist
        .add_rule(sample_watchlist_rule(Game::Poe1, "Mirage", "W1"))
        .unwrap();
    watchlist
        .add_rule(sample_watchlist_rule(Game::Poe2, "Fate", "W2"))
        .unwrap();
    db.upsert_watchlist_rules(&watchlist.rules).await.unwrap();
    let mirage_w = db
        .load_watchlist_for(Game::Poe1, Realm::Pc, "Mirage")
        .await
        .unwrap();
    assert_eq!(mirage_w.rules.len(), 1);
    assert!(mirage_w.next_id >= 3);
    assert_eq!(db.load_all_watchlist().await.unwrap().rules.len(), 2);
}

#[test]
#[allow(clippy::too_many_lines)]
fn legacy_json_migration_is_lossless_idempotent_and_preserves_existing_bak() {
    let tmp = TempDirGuard::new("legacy-all");
    let dir = &tmp.path;

    // Seed all 7 legacy JSON files.
    let mut sessions = SessionsStore::default();
    sessions
        .start_session(
            sample_session(
                0,
                Game::Poe1,
                "Mirage",
                SessionStatus::Completed {
                    ended_at: 1_700_003_600,
                },
            ),
            1_700_000_000,
        )
        .unwrap();
    fs::write(
        dir.join("sessions.json"),
        serde_json::to_string_pretty(&sessions).unwrap(),
    )
    .unwrap();

    let mut merchant = MerchantStore {
        stale_threshold_hours: 36,
        floor_drift_pct: 0.18,
        ..MerchantStore::default()
    };
    merchant
        .add_entry(
            sample_merchant_input(Game::Poe1, "Mirage", "Mageblood"),
            1_700_000_000,
        )
        .unwrap();
    fs::write(
        dir.join("merchant.json"),
        serde_json::to_string_pretty(&merchant).unwrap(),
    )
    .unwrap();

    let mut flips = FlipsStore::default();
    flips
        .add_flip(
            sample_flip_input(Game::Poe1, "Mirage", "Divine Orb"),
            1_700_000_000,
        )
        .unwrap();
    flips.time_by_scope.insert(
        scope_key(Game::Poe1, Realm::Pc, "Mirage"),
        ScopeTimeLedger {
            hideout_secs: 320,
            map_secs: 910,
        },
    );
    fs::write(
        dir.join("flips.json"),
        serde_json::to_string_pretty(&flips).unwrap(),
    )
    .unwrap();

    let mut ph = PriceHistoryStore::default();
    ph.record(PriceHistoryEntry {
        id: 0,
        checked_at: 1_700_000_000,
        game: Game::Poe1,
        league: "Mirage".to_owned(),
        item: sample_parsed_item(Game::Poe1, "Headhunter", "Leather Belt"),
        instant_base: Some(8500.0),
        instant_unit: "c".to_owned(),
        icon_file: None,
        market_id: Some(9),
        live_median_base: Some(8600.0),
        top_hook: None,
        starred: true,
    });
    fs::write(
        dir.join("price_history.json"),
        serde_json::to_string_pretty(&ph).unwrap(),
    )
    .unwrap();

    let mut orders = OrdersStore::default();
    orders
        .add_order(
            sample_order_input(1, Game::Poe1, "Mirage", "Chaos Orb"),
            1_700_000_000,
        )
        .unwrap();
    fs::write(
        dir.join("orders.json"),
        serde_json::to_string_pretty(&orders).unwrap(),
    )
    .unwrap();
    // Pre-existing .bak must NOT be overwritten.
    fs::write(dir.join("orders.json.bak"), "pre-existing-backup").unwrap();

    let mut positions = PositionsStore::default();
    positions
        .add_position(sample_position(Game::Poe1, "Mirage", "Veiled Chaos Orb"))
        .unwrap();
    fs::write(
        dir.join("positions.json"),
        serde_json::to_string_pretty(&positions).unwrap(),
    )
    .unwrap();

    let mut watchlist = WatchlistStore::default();
    watchlist
        .add_rule(sample_watchlist_rule(Game::Poe1, "Mirage", "Divine Alert"))
        .unwrap();
    fs::write(
        dir.join("watchlist.json"),
        serde_json::to_string_pretty(&watchlist).unwrap(),
    )
    .unwrap();

    let db_path = dir.join("desktop.db");
    let (db, report) = DesktopDb::open_sync(&db_path).unwrap();
    assert_eq!(report.imported.len(), 7);
    assert!(report.errors.is_empty());

    // Original JSON files were moved to .bak and existing orders.json.bak was preserved.
    for kind in StoreKind::ALL {
        assert!(!dir.join(kind.legacy_filename()).exists());
    }
    assert!(dir.join("sessions.json.bak").exists());
    assert!(dir.join("flips.json.bak").exists());
    assert_eq!(
        fs::read_to_string(dir.join("orders.json.bak")).unwrap(),
        "pre-existing-backup"
    );

    // Verify all 7 stores loaded losslessly from SQLite.
    let db_verify = db.clone();
    db.block_on(async move {
        let sessions_out = db_verify
            .load_sessions_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(sessions_out.sessions.len(), 1);
        let merchant_out = db_verify
            .load_merchant_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(merchant_out.entries.len(), 1);
        assert_eq!(merchant_out.stale_threshold_hours, 36);
        let flips_out = db_verify
            .load_flips_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(flips_out.entries.len(), 1);
        assert_eq!(
            flips_out
                .time_by_scope
                .get(&scope_key(Game::Poe1, Realm::Pc, "Mirage"))
                .copied(),
            Some(ScopeTimeLedger {
                hideout_secs: 320,
                map_secs: 910,
            })
        );
        let history_out = db_verify
            .load_price_history_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(history_out.entries.len(), 1);
        assert!(history_out.entries[0].starred);
        let orders_out = db_verify
            .load_orders_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(orders_out.orders.len(), 1);
        let positions_out = db_verify
            .load_positions_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(positions_out.positions.len(), 1);
        let watchlist_out = db_verify
            .load_watchlist_for(Game::Poe1, Realm::Pc, "Mirage")
            .await
            .unwrap();
        assert_eq!(watchlist_out.rules.len(), 1);
    })
    .unwrap();
    drop(db);

    // Second startup is strictly idempotent.
    let (_db2, report2) = DesktopDb::open_sync(&db_path).unwrap();
    assert_eq!(report2.imported, Vec::new());
    assert!(report2.errors.is_empty());
}

#[test]
fn legacy_price_history_import_heals_advanced_magic_base_types() {
    let tmp = TempDirGuard::new("legacy-magic-heal");
    let dir = &tmp.path;

    let mut legacy_adv = avarum_core::item_parser::parse_item_text(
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

    let mut ph = PriceHistoryStore::default();
    ph.record(PriceHistoryEntry {
        id: 0,
        checked_at: 1_700_000_000,
        game: Game::Poe2,
        league: "Fate".to_owned(),
        item: legacy_adv,
        instant_base: None,
        instant_unit: "ex".to_owned(),
        icon_file: None,
        market_id: None,
        live_median_base: None,
        top_hook: None,
        starred: false,
    });
    fs::write(
        dir.join("price_history.json"),
        serde_json::to_string_pretty(&ph).unwrap(),
    )
    .unwrap();

    let (db, report) = DesktopDb::open_sync(&dir.join("desktop.db")).unwrap();
    assert_eq!(report.imported, vec![StoreKind::PriceHistory]);
    let db_check = db.clone();
    let loaded = db
        .block_on(async move {
            db_check
                .load_price_history_for(Game::Poe2, Realm::Pc, "Fate")
                .await
        })
        .unwrap()
        .unwrap();
    assert_eq!(loaded.entries.len(), 1);
    assert_eq!(loaded.entries[0].item.base_type, "Stocky Mitts");
}

#[test]
fn corrupt_legacy_json_is_protected_and_recovers_via_retry_or_reset() {
    let tmp = TempDirGuard::new("legacy-corrupt");
    let dir = &tmp.path;

    let mut merchant = MerchantStore::default();
    merchant
        .add_entry(
            sample_merchant_input(Game::Poe1, "Mirage", "Mageblood"),
            1_700_000_000,
        )
        .unwrap();
    fs::write(
        dir.join("merchant.json"),
        serde_json::to_string_pretty(&merchant).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("flips.json"), "{broken json").unwrap();
    fs::write(dir.join("watchlist.json"), "not valid json").unwrap();

    let db_path = dir.join("desktop.db");
    let (db, report) = DesktopDb::open_sync(&db_path).unwrap();

    // Valid store migrated cleanly; corrupt stores surfaced errors and were left untouched on disk.
    assert_eq!(report.imported, vec![StoreKind::Merchant]);
    assert!(report.error_for(StoreKind::Flips).is_some());
    assert!(report.error_for(StoreKind::Watchlist).is_some());
    assert!(dir.join("merchant.json.bak").exists());
    assert!(dir.join("flips.json").exists());
    assert!(dir.join("watchlist.json").exists());

    // Repair flips.json and retry import -> succeeds and renames to flips.json.bak.
    let mut fixed_flips = FlipsStore::default();
    fixed_flips
        .add_flip(
            sample_flip_input(Game::Poe1, "Mirage", "Recovered Flip"),
            1_700_000_000,
        )
        .unwrap();
    fs::write(
        dir.join("flips.json"),
        serde_json::to_string_pretty(&fixed_flips).unwrap(),
    )
    .unwrap();
    db.retry_legacy_import_sync(StoreKind::Flips).unwrap();
    assert!(!dir.join("flips.json").exists());
    assert!(dir.join("flips.json.bak").exists());

    let db_check = db.clone();
    let loaded_flips = db
        .block_on(async move {
            db_check
                .load_flips_for(Game::Poe1, Realm::Pc, "Mirage")
                .await
        })
        .unwrap()
        .unwrap();
    assert_eq!(loaded_flips.entries.len(), 1);
    assert_eq!(loaded_flips.entries[0].item, "Recovered Flip");

    // Abandon corrupt watchlist.json -> preserved as .corrupt.bak, not deleted.
    db.reset_corrupt_legacy_sync(StoreKind::Watchlist).unwrap();
    assert!(!dir.join("watchlist.json").exists());
    assert!(dir.join("watchlist.json.corrupt.bak").exists());
    drop(db);

    // Next startup reports zero errors.
    let (_db2, report2) = DesktopDb::open_sync(&db_path).unwrap();
    assert!(report2.errors.is_empty());
}

#[test]
fn fifo_write_queue_and_flush_sync_persist_durably_across_reopen() {
    let tmp = TempDirGuard::new("fifo-durability");
    let db_path = tmp.path.join("desktop.db");

    {
        let (db, _) = DesktopDb::open_sync(&db_path).unwrap();
        let mut flips = FlipsStore::default();
        let id = flips
            .add_flip(
                sample_flip_input(Game::Poe1, "Mirage", "Divine Orb"),
                1_700_000_000,
            )
            .unwrap();
        let mut updated: FlipEntry = flips.entries[0].clone();
        updated.notes = "Second FIFO write wins".to_owned();

        db.enqueue_write(DbWriteOp::UpsertFlip {
            entry: flips.entries[0].clone(),
            source_merchant_id: None,
            source_order_id: None,
            source_position_id: None,
        });
        db.enqueue_write(DbWriteOp::UpsertFlip {
            entry: updated,
            source_merchant_id: None,
            source_order_id: None,
            source_position_id: None,
        });
        db.enqueue_write(DbWriteOp::UpsertFlipScopeTime {
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            time: ScopeTimeLedger {
                hideout_secs: 45,
                map_secs: 180,
            },
        });
        db.flush_sync();
        assert_eq!(id, 1);
    }

    // Reopen fresh from disk and verify exact WAL-committed state.
    let (db2, _) = DesktopDb::open_sync(&db_path).unwrap();
    let db2_check = db2.clone();
    let loaded = db2
        .block_on(async move {
            db2_check
                .load_flips_for(Game::Poe1, Realm::Pc, "Mirage")
                .await
        })
        .unwrap()
        .unwrap();
    assert_eq!(loaded.entries.len(), 1);
    assert_eq!(loaded.entries[0].notes, "Second FIFO write wins");
    assert_eq!(
        loaded
            .time_by_scope
            .get(&scope_key(Game::Poe1, Realm::Pc, "Mirage"))
            .copied(),
        Some(ScopeTimeLedger {
            hideout_secs: 45,
            map_secs: 180,
        })
    );
}

#[tokio::test]
async fn pending_boss_prompts_persist_order_update_and_delete() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();

    let first = PendingBossPromptRecord {
        prompt_dedupe_key: "boss:poe2:cid-stone-1".to_owned(),
        game: Game::Poe2,
        realm: Realm::Pc,
        league: Some("Dawn".to_owned()),
        primary_encounter_id: "poe2-stone-citadel".to_owned(),
        alternate_encounter_ids: Vec::new(),
        area_level: Some(74),
        instance_id: Some("cid-stone-1".to_owned()),
        instance_seed: Some("MapUberBoss_StoneCitadel_Quest:101".to_owned()),
        instance_key: Some("cid-stone-1".to_owned()),
        entered_at: 1_700_000_000,
        duration_secs: 92,
        created_at: 1_700_000_092,
    };
    let second = PendingBossPromptRecord {
        prompt_dedupe_key: "boss:poe2:cid-monolith-2".to_owned(),
        game: Game::Poe2,
        realm: Realm::Pc,
        league: Some("Dawn".to_owned()),
        primary_encounter_id: "poe2-arbiter".to_owned(),
        alternate_encounter_ids: Vec::new(),
        area_level: Some(82),
        instance_id: Some("cid-monolith-2".to_owned()),
        instance_seed: Some("MapUberBoss_Monolith:202".to_owned()),
        instance_key: Some("cid-monolith-2".to_owned()),
        entered_at: 1_700_000_200,
        duration_secs: 64,
        created_at: 1_700_000_264,
    };

    db.upsert_pending_boss_prompt(&first).await.unwrap();
    db.upsert_pending_boss_prompt(&second).await.unwrap();

    let rows = db.load_all_pending_boss_prompts().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], second);
    assert_eq!(rows[1], first);

    let mut updated_first = first.clone();
    updated_first.duration_secs = 140;
    updated_first.created_at = 1_700_000_340;
    db.upsert_pending_boss_prompt(&updated_first).await.unwrap();

    let rows_after_update = db.load_all_pending_boss_prompts().await.unwrap();
    assert_eq!(rows_after_update.len(), 2);
    assert_eq!(rows_after_update[0], updated_first);
    assert_eq!(rows_after_update[1], second);

    db.delete_pending_boss_prompt(&updated_first.prompt_dedupe_key)
        .await
        .unwrap();
    let rows_after_delete = db.load_all_pending_boss_prompts().await.unwrap();
    assert_eq!(rows_after_delete, vec![second]);

    db.close().await;
}

#[tokio::test]
async fn migration_reconciles_crlf_and_lf_checksums_across_builds() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();

    // Simulate a database previously migrated by a CRLF build, then opened by an LF build.
    for migration in MIGRATOR.iter() {
        let lf_checksum =
            migration_checksum_for_sql(migration, normalize_sql_lf(migration.sql.as_str()));
        let crlf_checksum =
            migration_checksum_for_sql(migration, normalize_sql_crlf(migration.sql.as_str()));
        assert_ne!(
            lf_checksum, crlf_checksum,
            "migration {} must contain newlines so LF and CRLF checksums differ",
            migration.version
        );

        let alternate = if migration.checksum.as_ref() == lf_checksum.as_slice() {
            &crlf_checksum
        } else {
            &lf_checksum
        };
        sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
            .bind(alternate)
            .bind(migration.version)
            .execute(db.writer())
            .await
            .unwrap();
    }

    db.migrate().await.unwrap();

    for migration in MIGRATOR.iter() {
        let (stored,): (Vec<u8>,) =
            sqlx::query_as("SELECT checksum FROM _sqlx_migrations WHERE version = ?")
                .bind(migration.version)
                .fetch_one(db.readers())
                .await
                .unwrap();
        assert_eq!(stored.as_slice(), migration.checksum.as_ref());
    }

    // Explicitly exercise both LF -> CRLF and CRLF -> LF reconciliation regardless of host EOL.
    let make_migrator = |normalize: fn(&str) -> String| {
        let migrations: Vec<Migration> = MIGRATOR
            .iter()
            .map(|m| {
                Migration::new(
                    m.version,
                    m.description.clone(),
                    m.migration_type,
                    AssertSqlSafe(normalize(m.sql.as_str())).into_sql_str(),
                    m.no_tx,
                )
            })
            .collect();
        Migrator {
            migrations: Cow::Owned(migrations),
            ..Migrator::DEFAULT
        }
    };

    let lf_migrator = make_migrator(normalize_sql_lf);
    let crlf_migrator = make_migrator(normalize_sql_crlf);

    for target in [&crlf_migrator, &lf_migrator, &crlf_migrator] {
        reconcile_migration_eol_checksums(db.writer(), target)
            .await
            .unwrap();
        target.run(db.writer()).await.unwrap();
        for migration in target.iter() {
            let (stored,): (Vec<u8>,) =
                sqlx::query_as("SELECT checksum FROM _sqlx_migrations WHERE version = ?")
                    .bind(migration.version)
                    .fetch_one(db.readers())
                    .await
                    .unwrap();
            assert_eq!(stored.as_slice(), migration.checksum.as_ref());
        }
    }

    db.close().await;
}

#[tokio::test]
async fn migration_rejects_non_eol_checksum_mismatch_and_dirty_rows() {
    let db = DesktopDb::connect_in_memory().await.unwrap();
    db.migrate().await.unwrap();

    let first = MIGRATOR.iter().next().unwrap();
    let tampered =
        migration_checksum_for_sql(first, format!("{}\n-- modified", first.sql.as_str()));
    sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
        .bind(&tampered)
        .bind(first.version)
        .execute(db.writer())
        .await
        .unwrap();

    let err = db.migrate().await.unwrap_err();
    assert!(
        matches!(
            err,
            DbError::Migrate(sqlx::migrate::MigrateError::VersionMismatch(v))
                if v == first.version
        ),
        "expected VersionMismatch for tampered SQL, got {err:?}"
    );
    let (stored,): (Vec<u8>,) =
        sqlx::query_as("SELECT checksum FROM _sqlx_migrations WHERE version = ?")
            .bind(first.version)
            .fetch_one(db.readers())
            .await
            .unwrap();
    assert_eq!(stored, tampered);

    // Dirty (failed) rows must never be rewritten even if their checksum matches an EOL variant.
    let lf_checksum = migration_checksum_for_sql(first, normalize_sql_lf(first.sql.as_str()));
    let crlf_checksum = migration_checksum_for_sql(first, normalize_sql_crlf(first.sql.as_str()));
    let alternate_eol = if first.checksum.as_ref() == lf_checksum.as_slice() {
        crlf_checksum
    } else {
        lf_checksum
    };
    sqlx::query("UPDATE _sqlx_migrations SET checksum = ?, success = 0 WHERE version = ?")
        .bind(&alternate_eol)
        .bind(first.version)
        .execute(db.writer())
        .await
        .unwrap();

    let dirty_err = db.migrate().await.unwrap_err();
    assert!(
        matches!(
            dirty_err,
            DbError::Migrate(sqlx::migrate::MigrateError::Dirty(v)) if v == first.version
        ),
        "expected Dirty migration error, got {dirty_err:?}"
    );
    let (dirty_stored,): (Vec<u8>,) =
        sqlx::query_as("SELECT checksum FROM _sqlx_migrations WHERE version = ?")
            .bind(first.version)
            .fetch_one(db.readers())
            .await
            .unwrap();
    assert_eq!(
        dirty_stored, alternate_eol,
        "dirty migration row checksum must remain untouched"
    );

    db.close().await;
}

#[test]
fn user_message_avoids_duplicate_database_phrase_and_distinguishes_migrate_errors() {
    let migrate_err = DbError::Migrate(sqlx::migrate::MigrateError::VersionMismatch(1));
    let migrate_global = migrate_err.user_message(None);
    assert!(!migrate_global.contains("local database in the local database"));
    assert!(!migrate_global.contains("migration 1"));
    assert!(migrate_global.contains("schema"));
    assert!(migrate_global.contains("diagnostic log"));

    let sqlx_global = DbError::InvalidData("raw internal details".to_owned()).user_message(None);
    assert!(!sqlx_global.contains("local database in the local database"));
    assert!(!sqlx_global.contains("raw internal details"));
    assert!(sqlx_global.contains("local database"));

    let io_global = DbError::Io(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "os error 5",
    ))
    .user_message(None);
    assert!(!io_global.contains("os error 5"));
    assert!(io_global.contains("Permission denied"));

    let store_msg =
        DbError::InvalidData("bad row".to_owned()).user_message(Some(StoreKind::Watchlist));
    assert!(store_msg.contains("watchlist"));
    assert!(store_msg.contains("local database"));
}

#[test]
fn startup_store_loaders_suppress_duplicate_toasts_on_db_init_error() {
    let init_err =
        "Could not update the local database schema. Check the diagnostic log for details."
            .to_owned();
    let failed_ctx = DesktopDbContext {
        db: None,
        init_error: Some(init_err.clone()),
        legacy_report: LegacyImportReport::default(),
    };

    let ch = crate::notifications::NotificationChannel::new();
    let sender = ch.sender();

    let (_, sess_err) =
        crate::sessions::load_initial_sessions(&failed_ctx, Game::Poe1, Some("Mirage"), &sender);
    let (_, watch_err) =
        crate::watchlist::load_initial_watchlist(&failed_ctx, Game::Poe1, Some("Mirage"), &sender);
    let (_, pos_err) =
        crate::positions::load_initial_positions(&failed_ctx, Game::Poe1, Some("Mirage"), &sender);
    let (_, ord_err) =
        crate::orders::load_initial_orders(&failed_ctx, Game::Poe1, Some("Mirage"), &sender);

    assert_eq!(sess_err.as_deref(), Some(init_err.as_str()));
    assert_eq!(watch_err.as_deref(), Some(init_err.as_str()));
    assert_eq!(pos_err.as_deref(), Some(init_err.as_str()));
    assert_eq!(ord_err.as_deref(), Some(init_err.as_str()));
    assert!(
        ch.drain_emitted().is_empty(),
        "per-store loaders must not emit redundant startup toasts when init_error is set"
    );

    // Store-specific legacy migration errors still emit their individual startup toast.
    let mut legacy_report = LegacyImportReport::default();
    legacy_report
        .errors
        .insert(StoreKind::Sessions, "sessions legacy error".to_owned());
    legacy_report
        .errors
        .insert(StoreKind::Watchlist, "watchlist legacy error".to_owned());
    legacy_report
        .errors
        .insert(StoreKind::Positions, "positions legacy error".to_owned());
    legacy_report
        .errors
        .insert(StoreKind::Orders, "orders legacy error".to_owned());
    let legacy_ctx = DesktopDbContext {
        db: None,
        init_error: None,
        legacy_report,
    };

    let _ =
        crate::sessions::load_initial_sessions(&legacy_ctx, Game::Poe1, Some("Mirage"), &sender);
    let _ =
        crate::watchlist::load_initial_watchlist(&legacy_ctx, Game::Poe1, Some("Mirage"), &sender);
    let _ =
        crate::positions::load_initial_positions(&legacy_ctx, Game::Poe1, Some("Mirage"), &sender);
    let _ = crate::orders::load_initial_orders(&legacy_ctx, Game::Poe1, Some("Mirage"), &sender);

    let titles: Vec<String> = ch.drain_emitted().into_iter().map(|r| r.title).collect();
    assert_eq!(
        titles,
        vec![
            "Could not load sessions",
            "Could not load watchlist",
            "Could not load positions",
            "Could not load orders",
        ]
    );
}

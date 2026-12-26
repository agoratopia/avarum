//! Typed runtime SQLite (`sqlx`) repositories for all seven desktop stores.

use std::collections::HashMap;
use std::str::FromStr;

use avarum_core::flips::{
    FLIPS_SCHEMA_VERSION, FlipEntry, FlipStatus, FlipStrategy, FlipsStore, ScopeTimeLedger,
    scope_key,
};
use avarum_core::item_parser::ParsedItem;
use avarum_core::merchant::{
    DEFAULT_FLOOR_DRIFT_PCT, DEFAULT_STALE_THRESHOLD_HOURS, MERCHANT_SCHEMA_VERSION,
    MerchantCategory, MerchantEntry, MerchantStatus, MerchantStore,
};
use avarum_core::orders::{
    ActiveOrder, ORDERS_SCHEMA_VERSION, OrderBandState, OrderHistoryEntry, OrderHistoryOutcome,
    OrderOrigin, OrderSide, OrdersStore,
};
use avarum_core::positions::{
    HeldPosition, POSITIONS_SCHEMA_VERSION, PositionOrigin, PositionStatus, PositionsStore,
    SellWindow,
};
use avarum_core::price_check::ProfitHook;
use avarum_core::sessions::{
    FarmingPreset, FarmingSession, LoadoutItem, LootSource, MapModSnapshot, PriceSource,
    SESSIONS_SCHEMA_VERSION, SessionLootItem, SessionRun, SessionStatus, SessionsStore,
};
use avarum_core::watchlist::{
    RearmMode, WATCHLIST_SCHEMA_VERSION, WatchCondition, WatchlistRule, WatchlistStore,
};
use avarum_core::{Game, Realm};
use sqlx::{Row, Sqlite, Transaction};

use crate::db::{DbError, DesktopDb, PendingBossPromptRecord};
use crate::price_history::{PriceHistoryEntry, PriceHistoryStore};

fn u64_to_i64(val: u64) -> i64 {
    i64::try_from(val).unwrap_or(i64::MAX)
}

fn i64_to_u64(val: i64) -> u64 {
    u64::try_from(val).unwrap_or(0)
}

fn u32_to_i64(val: u32) -> i64 {
    i64::from(val)
}

fn i64_to_u32(val: i64) -> u32 {
    u32::try_from(val).unwrap_or(0)
}

fn u8_to_i64(val: u8) -> i64 {
    i64::from(val)
}

fn i64_to_u8(val: i64) -> u8 {
    u8::try_from(val).unwrap_or(0)
}

fn parse_game(raw: &str) -> Result<Game, DbError> {
    Game::from_str(raw).map_err(|_| DbError::InvalidData(format!("unknown game '{raw}'")))
}

fn parse_realm(raw: &str) -> Result<Realm, DbError> {
    Realm::from_str(raw).map_err(|_| DbError::InvalidData(format!("unknown realm '{raw}'")))
}

fn encode_enum_str<T: serde::Serialize>(val: &T) -> Result<String, DbError> {
    let s = serde_json::to_string(val)?;
    Ok(s.trim_matches('"').to_owned())
}

fn decode_enum_str<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, DbError> {
    let quoted = serde_json::to_string(raw)?;
    Ok(serde_json::from_str(&quoted)?)
}

async fn bump_seq_tx(
    tx: &mut Transaction<'_, Sqlite>,
    seq_key: &str,
    observed_id: u64,
) -> Result<(), DbError> {
    let next = observed_id.saturating_add(1);
    let existing: Option<(String,)> =
        sqlx::query_as("SELECT value FROM desktop_meta WHERE key = ?")
            .bind(seq_key)
            .fetch_optional(&mut **tx)
            .await?;
    let current = existing
        .as_ref()
        .and_then(|(v,)| v.parse::<u64>().ok())
        .unwrap_or(1);
    let updated = current.max(next);
    if updated > current || existing.is_none() {
        sqlx::query(
            "INSERT INTO desktop_meta (key, value) VALUES (?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(seq_key)
        .bind(updated.to_string())
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn resolve_next_id(db: &DesktopDb, seq_key: &str, max_table_id: u64) -> Result<u64, DbError> {
    let meta = db
        .get_meta(seq_key)
        .await?
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1);
    Ok(meta.max(max_table_id.saturating_add(1)).max(1))
}

#[derive(Clone, Copy)]
enum IdTable {
    SessionPresets,
    Sessions,
    MerchantEntries,
    Flips,
    PriceHistory,
    Orders,
    OrderHistory,
    Positions,
    WatchlistRules,
}

impl IdTable {
    const fn max_id_sql(self) -> &'static str {
        match self {
            Self::SessionPresets => "SELECT COALESCE(MAX(id), 0) FROM session_presets",
            Self::Sessions => "SELECT COALESCE(MAX(id), 0) FROM sessions",
            Self::MerchantEntries => "SELECT COALESCE(MAX(id), 0) FROM merchant_entries",
            Self::Flips => "SELECT COALESCE(MAX(id), 0) FROM flips",
            Self::PriceHistory => "SELECT COALESCE(MAX(id), 0) FROM price_history",
            Self::Orders => "SELECT COALESCE(MAX(id), 0) FROM orders",
            Self::OrderHistory => "SELECT COALESCE(MAX(id), 0) FROM order_history",
            Self::Positions => "SELECT COALESCE(MAX(id), 0) FROM positions",
            Self::WatchlistRules => "SELECT COALESCE(MAX(id), 0) FROM watchlist_rules",
        }
    }
}

async fn max_id_in_table(db: &DesktopDb, table: IdTable) -> Result<u64, DbError> {
    let (max_id,): (i64,) = sqlx::query_as(table.max_id_sql())
        .fetch_one(db.readers())
        .await?;
    Ok(i64_to_u64(max_id))
}

// Sessions repository

pub(crate) async fn upsert_preset_tx(
    tx: &mut Transaction<'_, Sqlite>,
    preset: &FarmingPreset,
) -> Result<(), DbError> {
    let loadout_json = serde_json::to_string(&preset.loadout)?;
    sqlx::query(
        "INSERT INTO session_presets (
            id, game, realm, league, name, notes, loadout_json,
            extra_cost_per_map_base, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            name = excluded.name,
            notes = excluded.notes,
            loadout_json = excluded.loadout_json,
            extra_cost_per_map_base = excluded.extra_cost_per_map_base,
            created_at = excluded.created_at,
            updated_at = excluded.updated_at",
    )
    .bind(u64_to_i64(preset.id))
    .bind(preset.game.as_str())
    .bind(preset.realm.as_str())
    .bind(&preset.league)
    .bind(&preset.name)
    .bind(&preset.notes)
    .bind(loadout_json)
    .bind(preset.extra_cost_per_map_base)
    .bind(preset.created_at)
    .bind(preset.updated_at)
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:presets", preset.id).await
}

async fn upsert_session_run_tx(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: u64,
    run: &SessionRun,
) -> Result<(), DbError> {
    let snap_json = run
        .map_snapshot
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    sqlx::query(
        "INSERT INTO session_runs (
            session_id, id, area_name, area_level, instance_id, instance_seed,
            started_at, ended_at, active_secs, cost_override_base, map_snapshot_json
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(session_id, id) DO UPDATE SET
            area_name = excluded.area_name,
            area_level = excluded.area_level,
            instance_id = excluded.instance_id,
            instance_seed = excluded.instance_seed,
            started_at = excluded.started_at,
            ended_at = excluded.ended_at,
            active_secs = excluded.active_secs,
            cost_override_base = excluded.cost_override_base,
            map_snapshot_json = excluded.map_snapshot_json",
    )
    .bind(u64_to_i64(session_id))
    .bind(u64_to_i64(run.id))
    .bind(&run.area_name)
    .bind(run.area_level.map(u8_to_i64))
    .bind(&run.instance_id)
    .bind(&run.instance_seed)
    .bind(run.started_at)
    .bind(run.ended_at)
    .bind(u64_to_i64(run.active_secs))
    .bind(run.cost_override_base)
    .bind(snap_json)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn upsert_session_loot_row_tx(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: u64,
    item: &SessionLootItem,
) -> Result<(), DbError> {
    let price_source = encode_enum_str(&item.price_source)?;
    let source = encode_enum_str(&item.source)?;
    sqlx::query(
        "INSERT INTO session_loot (
            session_id, id, name, lookup_key, base_type, variant, icon,
            quantity, unit_price_base, price_source, source, thin, added_at, price_history_id
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(session_id, id) DO UPDATE SET
            name = excluded.name,
            lookup_key = excluded.lookup_key,
            base_type = excluded.base_type,
            variant = excluded.variant,
            icon = excluded.icon,
            quantity = excluded.quantity,
            unit_price_base = excluded.unit_price_base,
            price_source = excluded.price_source,
            source = excluded.source,
            thin = excluded.thin,
            added_at = excluded.added_at,
            price_history_id = excluded.price_history_id",
    )
    .bind(u64_to_i64(session_id))
    .bind(u64_to_i64(item.id))
    .bind(&item.name)
    .bind(&item.lookup_key)
    .bind(&item.base_type)
    .bind(&item.variant)
    .bind(&item.icon)
    .bind(item.quantity)
    .bind(item.unit_price_base)
    .bind(price_source)
    .bind(source)
    .bind(i64::from(item.thin))
    .bind(item.added_at)
    .bind(item.price_history_id.map(u64_to_i64))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn upsert_session_tx(
    tx: &mut Transaction<'_, Sqlite>,
    session: &FarmingSession,
) -> Result<(), DbError> {
    let loadout_json = serde_json::to_string(&session.loadout)?;
    let pending_snap_json = session
        .pending_map_snapshot
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let (status_str, ended_at) = match session.status {
        SessionStatus::Active => ("active", None),
        SessionStatus::Paused => ("paused", None),
        SessionStatus::Completed { ended_at } => ("completed", Some(ended_at)),
    };

    sqlx::query(
        "INSERT INTO sessions (
            id, game, realm, league, name, strategy_name, preset_id, base_unit, divine_rate,
            loadout_json, extra_cost_per_map_base, started_at, status, ended_at,
            active_map_secs, hideout_secs, afk_secs, manual_map_count, notes,
            next_run_id, next_loot_id, last_overflow_instance_id, last_overflow_instance_seed,
            pending_map_snapshot_json
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            name = excluded.name,
            strategy_name = excluded.strategy_name,
            preset_id = excluded.preset_id,
            base_unit = excluded.base_unit,
            divine_rate = excluded.divine_rate,
            loadout_json = excluded.loadout_json,
            extra_cost_per_map_base = excluded.extra_cost_per_map_base,
            started_at = excluded.started_at,
            status = excluded.status,
            ended_at = excluded.ended_at,
            active_map_secs = excluded.active_map_secs,
            hideout_secs = excluded.hideout_secs,
            afk_secs = excluded.afk_secs,
            manual_map_count = excluded.manual_map_count,
            notes = excluded.notes,
            next_run_id = excluded.next_run_id,
            next_loot_id = excluded.next_loot_id,
            last_overflow_instance_id = excluded.last_overflow_instance_id,
            last_overflow_instance_seed = excluded.last_overflow_instance_seed,
            pending_map_snapshot_json = excluded.pending_map_snapshot_json",
    )
    .bind(u64_to_i64(session.id))
    .bind(session.game.as_str())
    .bind(session.realm.as_str())
    .bind(&session.league)
    .bind(&session.name)
    .bind(&session.strategy_name)
    .bind(session.preset_id.map(u64_to_i64))
    .bind(&session.base_unit)
    .bind(session.divine_rate)
    .bind(loadout_json)
    .bind(session.extra_cost_per_map_base)
    .bind(session.started_at)
    .bind(status_str)
    .bind(ended_at)
    .bind(u64_to_i64(session.active_map_secs))
    .bind(u64_to_i64(session.hideout_secs))
    .bind(u64_to_i64(session.afk_secs))
    .bind(u32_to_i64(session.manual_map_count))
    .bind(&session.notes)
    .bind(u64_to_i64(session.next_run_id))
    .bind(u64_to_i64(session.next_loot_id))
    .bind(&session.last_overflow_instance_id)
    .bind(&session.last_overflow_instance_seed)
    .bind(pending_snap_json)
    .execute(&mut **tx)
    .await?;

    sqlx::query("DELETE FROM session_runs WHERE session_id = ?")
        .bind(u64_to_i64(session.id))
        .execute(&mut **tx)
        .await?;
    for run in &session.runs {
        upsert_session_run_tx(tx, session.id, run).await?;
    }

    sqlx::query("DELETE FROM session_loot WHERE session_id = ?")
        .bind(u64_to_i64(session.id))
        .execute(&mut **tx)
        .await?;
    for loot in &session.loot {
        upsert_session_loot_row_tx(tx, session.id, loot).await?;
    }

    bump_seq_tx(tx, "seq:sessions", session.id).await
}

fn decode_preset_row(row: &sqlx::sqlite::SqliteRow) -> Result<FarmingPreset, DbError> {
    let loadout_json: String = row.try_get("loadout_json")?;
    let loadout: Vec<LoadoutItem> = serde_json::from_str(&loadout_json)?;
    Ok(FarmingPreset {
        id: i64_to_u64(row.try_get("id")?),
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        name: row.try_get("name")?,
        notes: row.try_get("notes")?,
        loadout,
        extra_cost_per_map_base: row.try_get("extra_cost_per_map_base")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn decode_session_row(
    row: &sqlx::sqlite::SqliteRow,
    runs: Vec<SessionRun>,
    loot: Vec<SessionLootItem>,
) -> Result<FarmingSession, DbError> {
    let loadout_json: String = row.try_get("loadout_json")?;
    let loadout: Vec<LoadoutItem> = serde_json::from_str(&loadout_json)?;
    let pending_json: Option<String> = row.try_get("pending_map_snapshot_json")?;
    let pending_map_snapshot: Option<MapModSnapshot> = pending_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    let status_str: &str = row.try_get("status")?;
    let ended_at: Option<i64> = row.try_get("ended_at")?;
    let status = match status_str {
        "active" => SessionStatus::Active,
        "paused" => SessionStatus::Paused,
        "completed" => SessionStatus::Completed {
            ended_at: ended_at.unwrap_or(0),
        },
        other => {
            return Err(DbError::InvalidData(format!(
                "unknown session status '{other}'"
            )));
        }
    };
    let preset_id_raw: Option<i64> = row.try_get("preset_id")?;

    Ok(FarmingSession {
        id: i64_to_u64(row.try_get("id")?),
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        name: row.try_get("name")?,
        strategy_name: row.try_get("strategy_name")?,
        preset_id: preset_id_raw.map(i64_to_u64),
        base_unit: row.try_get("base_unit")?,
        divine_rate: row.try_get("divine_rate")?,
        loadout,
        extra_cost_per_map_base: row.try_get("extra_cost_per_map_base")?,
        started_at: row.try_get("started_at")?,
        status,
        active_map_secs: i64_to_u64(row.try_get("active_map_secs")?),
        hideout_secs: i64_to_u64(row.try_get("hideout_secs")?),
        afk_secs: i64_to_u64(row.try_get("afk_secs")?),
        manual_map_count: i64_to_u32(row.try_get("manual_map_count")?),
        runs,
        loot,
        notes: row.try_get("notes")?,
        next_run_id: i64_to_u64(row.try_get("next_run_id")?).max(1),
        next_loot_id: i64_to_u64(row.try_get("next_loot_id")?).max(1),
        last_overflow_instance_id: row.try_get("last_overflow_instance_id")?,
        last_overflow_instance_seed: row.try_get("last_overflow_instance_seed")?,
        pending_map_snapshot,
    })
}

async fn load_session_children(
    db: &DesktopDb,
    session_ids: &[i64],
) -> Result<
    (
        HashMap<u64, Vec<SessionRun>>,
        HashMap<u64, Vec<SessionLootItem>>,
    ),
    DbError,
> {
    const CHUNK_SIZE: usize = 500;
    let mut runs_map: HashMap<u64, Vec<SessionRun>> = HashMap::new();
    let mut loot_map: HashMap<u64, Vec<SessionLootItem>> = HashMap::new();
    if session_ids.is_empty() {
        return Ok((runs_map, loot_map));
    }

    for chunk in session_ids.chunks(CHUNK_SIZE) {
        let mut runs_qb = sqlx::QueryBuilder::<Sqlite>::new(
            "SELECT session_id, id, area_name, area_level, instance_id, instance_seed,
                    started_at, ended_at, active_secs, cost_override_base, map_snapshot_json
             FROM session_runs
             WHERE session_id IN (",
        );
        {
            let mut sep = runs_qb.separated(", ");
            for &sid in chunk {
                sep.push_bind(sid);
            }
        }
        runs_qb.push(") ORDER BY session_id ASC, id ASC");
        for row in runs_qb.build().fetch_all(db.readers()).await? {
            let sid = i64_to_u64(row.try_get("session_id")?);
            let snap_json: Option<String> = row.try_get("map_snapshot_json")?;
            let map_snapshot = snap_json.as_deref().map(serde_json::from_str).transpose()?;
            let area_level_raw: Option<i64> = row.try_get("area_level")?;
            runs_map.entry(sid).or_default().push(SessionRun {
                id: i64_to_u64(row.try_get("id")?),
                area_name: row.try_get("area_name")?,
                area_level: area_level_raw.map(i64_to_u8),
                instance_id: row.try_get("instance_id")?,
                instance_seed: row.try_get("instance_seed")?,
                started_at: row.try_get("started_at")?,
                ended_at: row.try_get("ended_at")?,
                active_secs: i64_to_u64(row.try_get("active_secs")?),
                cost_override_base: row.try_get("cost_override_base")?,
                map_snapshot,
            });
        }

        let mut loot_qb = sqlx::QueryBuilder::<Sqlite>::new(
            "SELECT session_id, id, name, lookup_key, base_type, variant, icon,
                    quantity, unit_price_base, price_source, source, thin, added_at, price_history_id
             FROM session_loot
             WHERE session_id IN (",
        );
        {
            let mut sep = loot_qb.separated(", ");
            for &sid in chunk {
                sep.push_bind(sid);
            }
        }
        loot_qb.push(") ORDER BY session_id ASC, id DESC");
        for row in loot_qb.build().fetch_all(db.readers()).await? {
            let sid = i64_to_u64(row.try_get("session_id")?);
            let price_source: PriceSource = decode_enum_str(row.try_get("price_source")?)?;
            let source: LootSource = decode_enum_str(row.try_get("source")?)?;
            let thin_raw: i64 = row.try_get("thin")?;
            let ph_id_raw: Option<i64> = row.try_get("price_history_id")?;
            loot_map.entry(sid).or_default().push(SessionLootItem {
                id: i64_to_u64(row.try_get("id")?),
                name: row.try_get("name")?,
                lookup_key: row.try_get("lookup_key")?,
                base_type: row.try_get("base_type")?,
                variant: row.try_get("variant")?,
                icon: row.try_get("icon")?,
                quantity: row.try_get("quantity")?,
                unit_price_base: row.try_get("unit_price_base")?,
                price_source,
                source,
                thin: thin_raw != 0,
                added_at: row.try_get("added_at")?,
                price_history_id: ph_id_raw.map(i64_to_u64),
            });
        }
    }

    Ok((runs_map, loot_map))
}

impl DesktopDb {
    /// Loads presets and sessions for `(game, realm, league)` (plus any currently active
    /// session across either game so `Client.txt` map-run tracking stays uninterrupted across switches).
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_sessions_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<SessionsStore, DbError> {
        let preset_rows = sqlx::query(
            "SELECT id, game, realm, league, name, notes, loadout_json,
                    extra_cost_per_map_base, created_at, updated_at
             FROM session_presets
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;

        let presets: Vec<FarmingPreset> = preset_rows
            .iter()
            .map(decode_preset_row)
            .collect::<Result<_, _>>()?;

        let session_rows = sqlx::query(
            "SELECT id, game, realm, league, name, strategy_name, preset_id, base_unit, divine_rate,
                    loadout_json, extra_cost_per_map_base, started_at, status, ended_at,
                    active_map_secs, hideout_secs, afk_secs, manual_map_count, notes,
                    next_run_id, next_loot_id, last_overflow_instance_id, last_overflow_instance_seed,
                    pending_map_snapshot_json
             FROM sessions
             WHERE (game = ? AND realm = ? AND league = ?)
                OR status = 'active'
             ORDER BY started_at DESC, id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;

        let sids: Vec<i64> = session_rows
            .iter()
            .map(|r| r.try_get("id"))
            .collect::<Result<_, _>>()?;
        let (mut runs_map, mut loot_map) = load_session_children(self, &sids).await?;

        let mut sessions = Vec::with_capacity(session_rows.len());
        for row in &session_rows {
            let id = i64_to_u64(row.try_get("id")?);
            let runs = runs_map.remove(&id).unwrap_or_default();
            let loot = loot_map.remove(&id).unwrap_or_default();
            sessions.push(decode_session_row(row, runs, loot)?);
        }

        let max_preset = max_id_in_table(self, IdTable::SessionPresets).await?;
        let max_session = max_id_in_table(self, IdTable::Sessions).await?;
        let mut store = SessionsStore {
            schema_version: SESSIONS_SCHEMA_VERSION,
            next_preset_id: resolve_next_id(self, "seq:presets", max_preset).await?,
            next_session_id: resolve_next_id(self, "seq:sessions", max_session).await?,
            presets,
            sessions,
        };
        store.normalize_counters();
        Ok(store)
    }

    /// Loads all presets and sessions across all leagues.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_sessions(&self) -> Result<SessionsStore, DbError> {
        let preset_rows = sqlx::query(
            "SELECT id, game, realm, league, name, notes, loadout_json,
                    extra_cost_per_map_base, created_at, updated_at
             FROM session_presets
             ORDER BY id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let presets: Vec<FarmingPreset> = preset_rows
            .iter()
            .map(decode_preset_row)
            .collect::<Result<_, _>>()?;

        let session_rows = sqlx::query(
            "SELECT id, game, realm, league, name, strategy_name, preset_id, base_unit, divine_rate,
                    loadout_json, extra_cost_per_map_base, started_at, status, ended_at,
                    active_map_secs, hideout_secs, afk_secs, manual_map_count, notes,
                    next_run_id, next_loot_id, last_overflow_instance_id, last_overflow_instance_seed,
                    pending_map_snapshot_json
             FROM sessions
             ORDER BY started_at DESC, id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let sids: Vec<i64> = session_rows
            .iter()
            .map(|r| r.try_get("id"))
            .collect::<Result<_, _>>()?;
        let (mut runs_map, mut loot_map) = load_session_children(self, &sids).await?;

        let mut sessions = Vec::with_capacity(session_rows.len());
        for row in &session_rows {
            let id = i64_to_u64(row.try_get("id")?);
            let runs = runs_map.remove(&id).unwrap_or_default();
            let loot = loot_map.remove(&id).unwrap_or_default();
            sessions.push(decode_session_row(row, runs, loot)?);
        }

        let max_preset = max_id_in_table(self, IdTable::SessionPresets).await?;
        let max_session = max_id_in_table(self, IdTable::Sessions).await?;
        let mut store = SessionsStore {
            schema_version: SESSIONS_SCHEMA_VERSION,
            next_preset_id: resolve_next_id(self, "seq:presets", max_preset).await?,
            next_session_id: resolve_next_id(self, "seq:sessions", max_session).await?,
            presets,
            sessions,
        };
        store.normalize_counters();
        Ok(store)
    }

    /// Inserts or replaces one farming preset.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_preset(&self, preset: &FarmingPreset) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_preset_tx(&mut tx, preset).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Deletes a farming preset by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_preset(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM session_presets WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Transactionally inserts or replaces a farming session and all its runs/loot.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_session(&self, session: &FarmingSession) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_session_tx(&mut tx, session).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Updates only the timer/counter fields and recently touched runs of `session_id`.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_session_timers(
        &self,
        session_id: u64,
        active_map_secs: u64,
        hideout_secs: u64,
        afk_secs: u64,
        manual_map_count: u32,
        next_run_id: u64,
        last_overflow_instance_id: Option<&str>,
        last_overflow_instance_seed: Option<&str>,
        pending_map_snapshot: Option<&MapModSnapshot>,
        touched_runs: &[SessionRun],
    ) -> Result<(), DbError> {
        let pending_json = pending_map_snapshot
            .map(serde_json::to_string)
            .transpose()?;
        let mut tx = self.writer().begin().await?;
        sqlx::query(
            "UPDATE sessions
             SET active_map_secs = ?,
                 hideout_secs = ?,
                 afk_secs = ?,
                 manual_map_count = ?,
                 next_run_id = ?,
                 last_overflow_instance_id = ?,
                 last_overflow_instance_seed = ?,
                 pending_map_snapshot_json = ?
             WHERE id = ?",
        )
        .bind(u64_to_i64(active_map_secs))
        .bind(u64_to_i64(hideout_secs))
        .bind(u64_to_i64(afk_secs))
        .bind(u32_to_i64(manual_map_count))
        .bind(u64_to_i64(next_run_id))
        .bind(last_overflow_instance_id)
        .bind(last_overflow_instance_seed)
        .bind(pending_json)
        .bind(u64_to_i64(session_id))
        .execute(&mut *tx)
        .await?;
        for run in touched_runs {
            upsert_session_run_tx(&mut tx, session_id, run).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes a farming session (cascading to `session_runs` and `session_loot`).
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_session(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Inserts or replaces one loot item in `session_id` and updates `sessions.next_loot_id`.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_session_loot(
        &self,
        session_id: u64,
        next_loot_id: u64,
        item: &SessionLootItem,
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        sqlx::query("UPDATE sessions SET next_loot_id = MAX(next_loot_id, ?) WHERE id = ?")
            .bind(u64_to_i64(next_loot_id))
            .bind(u64_to_i64(session_id))
            .execute(&mut *tx)
            .await?;
        upsert_session_loot_row_tx(&mut tx, session_id, item).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Batch-inserts or replaces loot items in `session_id` inside one transaction.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_session_loot_batch(
        &self,
        session_id: u64,
        next_loot_id: u64,
        items: &[SessionLootItem],
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        sqlx::query("UPDATE sessions SET next_loot_id = MAX(next_loot_id, ?) WHERE id = ?")
            .bind(u64_to_i64(next_loot_id))
            .bind(u64_to_i64(session_id))
            .execute(&mut *tx)
            .await?;
        for item in items {
            upsert_session_loot_row_tx(&mut tx, session_id, item).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes one loot line from `session_id`.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_session_loot(&self, session_id: u64, loot_id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM session_loot WHERE session_id = ? AND id = ?")
            .bind(u64_to_i64(session_id))
            .bind(u64_to_i64(loot_id))
            .execute(self.writer())
            .await?;
        Ok(())
    }
}

// Merchant repository

pub(crate) async fn upsert_merchant_entry_tx(
    tx: &mut Transaction<'_, Sqlite>,
    entry: &MerchantEntry,
) -> Result<(), DbError> {
    let category = entry.category.as_str();
    let snapshot_json = entry
        .item_snapshot
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let (status_str, sold_at, sold_price, sold_unit, sold_price_div, pulled_at) =
        match &entry.status {
            MerchantStatus::Listed => ("listed", None, None, None, None, None),
            MerchantStatus::Sold {
                sold_at,
                sold_price,
                sold_unit,
                sold_price_div,
            } => (
                "sold",
                Some(*sold_at),
                Some(*sold_price),
                Some(sold_unit.as_str()),
                *sold_price_div,
                None,
            ),
            MerchantStatus::Pulled { pulled_at } => {
                ("pulled", None, None, None, None, Some(*pulled_at))
            }
        };

    sqlx::query(
        "INSERT INTO merchant_entries (
            id, external_id, game, realm, league, item_name, base_type, category, craft_tag,
            quantity, listed_price, listed_unit, listed_price_div, divine_rate, listed_at,
            tab_name, item_snapshot_json, status, sold_at, sold_price, sold_unit, sold_price_div,
            pulled_at, notes
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            external_id = excluded.external_id,
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            item_name = excluded.item_name,
            base_type = excluded.base_type,
            category = excluded.category,
            craft_tag = excluded.craft_tag,
            quantity = excluded.quantity,
            listed_price = excluded.listed_price,
            listed_unit = excluded.listed_unit,
            listed_price_div = excluded.listed_price_div,
            divine_rate = excluded.divine_rate,
            listed_at = excluded.listed_at,
            tab_name = excluded.tab_name,
            item_snapshot_json = excluded.item_snapshot_json,
            status = excluded.status,
            sold_at = excluded.sold_at,
            sold_price = excluded.sold_price,
            sold_unit = excluded.sold_unit,
            sold_price_div = excluded.sold_price_div,
            pulled_at = excluded.pulled_at,
            notes = excluded.notes",
    )
    .bind(u64_to_i64(entry.id))
    .bind(&entry.external_id)
    .bind(entry.game.as_str())
    .bind(entry.realm.as_str())
    .bind(&entry.league)
    .bind(&entry.item_name)
    .bind(&entry.base_type)
    .bind(category)
    .bind(&entry.craft_tag)
    .bind(entry.quantity)
    .bind(entry.listed_price)
    .bind(&entry.listed_unit)
    .bind(entry.listed_price_div)
    .bind(entry.divine_rate)
    .bind(entry.listed_at)
    .bind(&entry.tab_name)
    .bind(snapshot_json)
    .bind(status_str)
    .bind(sold_at)
    .bind(sold_price)
    .bind(sold_unit)
    .bind(sold_price_div)
    .bind(pulled_at)
    .bind(&entry.notes)
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:merchant", entry.id).await
}

fn decode_merchant_row(row: &sqlx::sqlite::SqliteRow) -> Result<MerchantEntry, DbError> {
    let category: MerchantCategory = decode_enum_str(row.try_get("category")?)?;
    let snap_json: Option<String> = row.try_get("item_snapshot_json")?;
    let item_snapshot: Option<ParsedItem> =
        snap_json.as_deref().map(serde_json::from_str).transpose()?;
    let status_str: &str = row.try_get("status")?;
    let status = match status_str {
        "listed" => MerchantStatus::Listed,
        "sold" => MerchantStatus::Sold {
            sold_at: row.try_get::<Option<i64>, _>("sold_at")?.unwrap_or(0),
            sold_price: row.try_get::<Option<f64>, _>("sold_price")?.unwrap_or(0.0),
            sold_unit: row
                .try_get::<Option<String>, _>("sold_unit")?
                .unwrap_or_default(),
            sold_price_div: row.try_get("sold_price_div")?,
        },
        "pulled" => MerchantStatus::Pulled {
            pulled_at: row.try_get::<Option<i64>, _>("pulled_at")?.unwrap_or(0),
        },
        other => {
            return Err(DbError::InvalidData(format!(
                "unknown merchant status '{other}'"
            )));
        }
    };
    Ok(MerchantEntry {
        id: i64_to_u64(row.try_get("id")?),
        external_id: row.try_get("external_id")?,
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        item_name: row.try_get("item_name")?,
        base_type: row.try_get("base_type")?,
        category,
        craft_tag: row.try_get("craft_tag")?,
        quantity: row.try_get("quantity")?,
        listed_price: row.try_get("listed_price")?,
        listed_unit: row.try_get("listed_unit")?,
        listed_price_div: row.try_get("listed_price_div")?,
        divine_rate: row.try_get("divine_rate")?,
        listed_at: row.try_get("listed_at")?,
        tab_name: row.try_get("tab_name")?,
        item_snapshot,
        status,
        notes: row.try_get("notes")?,
    })
}

async fn load_merchant_settings(db: &DesktopDb) -> Result<(u64, f64), DbError> {
    let stale_hours = db
        .get_meta("merchant.stale_threshold_hours")
        .await?
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&h| h > 0)
        .unwrap_or(DEFAULT_STALE_THRESHOLD_HOURS);
    let drift_pct = db
        .get_meta("merchant.floor_drift_pct")
        .await?
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(DEFAULT_FLOOR_DRIFT_PCT);
    Ok((stale_hours, drift_pct))
}

impl DesktopDb {
    /// Loads Merchant Tab entries scoped to `(game, realm, league)` plus repricer settings.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_merchant_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<MerchantStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, external_id, game, realm, league, item_name, base_type, category, craft_tag,
                    quantity, listed_price, listed_unit, listed_price_div, divine_rate, listed_at,
                    tab_name, item_snapshot_json, status, sold_at, sold_price, sold_unit,
                    sold_price_div, pulled_at, notes
             FROM merchant_entries
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY listed_at DESC, id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;
        let entries: Vec<MerchantEntry> = rows
            .iter()
            .map(decode_merchant_row)
            .collect::<Result<_, _>>()?;
        let (stale_threshold_hours, floor_drift_pct) = load_merchant_settings(self).await?;
        let max_id = max_id_in_table(self, IdTable::MerchantEntries).await?;
        let mut store = MerchantStore {
            schema_version: MERCHANT_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:merchant", max_id).await?,
            stale_threshold_hours,
            floor_drift_pct,
            entries,
        };
        store.normalize_counters();
        Ok(store)
    }

    /// Loads all Merchant Tab entries across all leagues.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_merchant(&self) -> Result<MerchantStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, external_id, game, realm, league, item_name, base_type, category, craft_tag,
                    quantity, listed_price, listed_unit, listed_price_div, divine_rate, listed_at,
                    tab_name, item_snapshot_json, status, sold_at, sold_price, sold_unit,
                    sold_price_div, pulled_at, notes
             FROM merchant_entries
             ORDER BY listed_at DESC, id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let entries: Vec<MerchantEntry> = rows
            .iter()
            .map(decode_merchant_row)
            .collect::<Result<_, _>>()?;
        let (stale_threshold_hours, floor_drift_pct) = load_merchant_settings(self).await?;
        let max_id = max_id_in_table(self, IdTable::MerchantEntries).await?;
        let mut store = MerchantStore {
            schema_version: MERCHANT_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:merchant", max_id).await?,
            stale_threshold_hours,
            floor_drift_pct,
            entries,
        };
        store.normalize_counters();
        Ok(store)
    }

    /// Inserts or replaces one Merchant Tab entry.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_merchant_entry(&self, entry: &MerchantEntry) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_merchant_entry_tx(&mut tx, entry).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transactionally inserts or replaces multiple Merchant Tab entries.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_merchant_entries(&self, entries: &[MerchantEntry]) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        for entry in entries {
            upsert_merchant_entry_tx(&mut tx, entry).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes one Merchant Tab entry by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_merchant_entry(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM merchant_entries WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Persists Merchant Tab stale-listing and over-floor drift thresholds.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn set_merchant_settings(
        &self,
        stale_threshold_hours: u64,
        floor_drift_pct: f64,
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        sqlx::query(
            "INSERT INTO desktop_meta (key, value) VALUES ('merchant.stale_threshold_hours', ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(stale_threshold_hours.to_string())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO desktop_meta (key, value) VALUES ('merchant.floor_drift_pct', ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(floor_drift_pct.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

// Flips repository

pub(crate) async fn upsert_flip_tx(
    tx: &mut Transaction<'_, Sqlite>,
    entry: &FlipEntry,
    source_merchant_id: Option<u64>,
    source_order_id: Option<u64>,
    source_position_id: Option<u64>,
) -> Result<(), DbError> {
    let (status_str, closed_at, realized_exit, realized_exit_div) = match entry.status {
        FlipStatus::Open => ("open", None, None, None),
        FlipStatus::Closed {
            closed_at,
            realized_exit,
            realized_exit_div,
        } => (
            "closed",
            Some(closed_at),
            Some(realized_exit),
            realized_exit_div,
        ),
    };
    sqlx::query(
        "INSERT INTO flips (
            id, game, realm, league, strategy, item, quantity, cost_basis, unit,
            cost_basis_div, divine_rate, gold_spent, opened_at, status, closed_at,
            realized_exit, realized_exit_div, notes,
            source_merchant_id, source_order_id, source_position_id
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            strategy = excluded.strategy,
            item = excluded.item,
            quantity = excluded.quantity,
            cost_basis = excluded.cost_basis,
            unit = excluded.unit,
            cost_basis_div = excluded.cost_basis_div,
            divine_rate = excluded.divine_rate,
            gold_spent = excluded.gold_spent,
            opened_at = excluded.opened_at,
            status = excluded.status,
            closed_at = excluded.closed_at,
            realized_exit = excluded.realized_exit,
            realized_exit_div = excluded.realized_exit_div,
            notes = excluded.notes,
            source_merchant_id = COALESCE(excluded.source_merchant_id, flips.source_merchant_id),
            source_order_id = COALESCE(excluded.source_order_id, flips.source_order_id),
            source_position_id = COALESCE(excluded.source_position_id, flips.source_position_id)",
    )
    .bind(u64_to_i64(entry.id))
    .bind(entry.game.as_str())
    .bind(entry.realm.as_str())
    .bind(&entry.league)
    .bind(entry.strategy.as_str())
    .bind(&entry.item)
    .bind(entry.quantity)
    .bind(entry.cost_basis)
    .bind(&entry.unit)
    .bind(entry.cost_basis_div)
    .bind(entry.divine_rate)
    .bind(entry.gold_spent.map(u64_to_i64))
    .bind(entry.opened_at)
    .bind(status_str)
    .bind(closed_at)
    .bind(realized_exit)
    .bind(realized_exit_div)
    .bind(&entry.notes)
    .bind(source_merchant_id.map(u64_to_i64))
    .bind(source_order_id.map(u64_to_i64))
    .bind(source_position_id.map(u64_to_i64))
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:flips", entry.id).await
}

pub(crate) async fn upsert_flip_scope_time_tx(
    tx: &mut Transaction<'_, Sqlite>,
    game: Game,
    realm: Realm,
    league: &str,
    time: ScopeTimeLedger,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO flip_scope_times (game, realm, league, hideout_secs, map_secs)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(game, realm, league) DO UPDATE SET
            hideout_secs = excluded.hideout_secs,
            map_secs = excluded.map_secs",
    )
    .bind(game.as_str())
    .bind(realm.as_str())
    .bind(league)
    .bind(u64_to_i64(time.hideout_secs))
    .bind(u64_to_i64(time.map_secs))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn decode_flip_row(row: &sqlx::sqlite::SqliteRow) -> Result<FlipEntry, DbError> {
    let strategy: FlipStrategy = decode_enum_str(row.try_get("strategy")?)?;
    let status_str: &str = row.try_get("status")?;
    let status = match status_str {
        "open" => FlipStatus::Open,
        "closed" => FlipStatus::Closed {
            closed_at: row.try_get::<Option<i64>, _>("closed_at")?.unwrap_or(0),
            realized_exit: row
                .try_get::<Option<f64>, _>("realized_exit")?
                .unwrap_or(0.0),
            realized_exit_div: row.try_get("realized_exit_div")?,
        },
        other => {
            return Err(DbError::InvalidData(format!(
                "unknown flip status '{other}'"
            )));
        }
    };
    let gold_raw: Option<i64> = row.try_get("gold_spent")?;
    Ok(FlipEntry {
        id: i64_to_u64(row.try_get("id")?),
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        strategy,
        item: row.try_get("item")?,
        quantity: row.try_get("quantity")?,
        cost_basis: row.try_get("cost_basis")?,
        unit: row.try_get("unit")?,
        cost_basis_div: row.try_get("cost_basis_div")?,
        divine_rate: row.try_get("divine_rate")?,
        gold_spent: gold_raw.map(i64_to_u64),
        opened_at: row.try_get("opened_at")?,
        status,
        notes: row.try_get("notes")?,
    })
}

impl DesktopDb {
    /// Loads flips and accumulated hideout/map time scoped to `(game, realm, league)`.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_flips_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<FlipsStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, game, realm, league, strategy, item, quantity, cost_basis, unit,
                    cost_basis_div, divine_rate, gold_spent, opened_at, status, closed_at,
                    realized_exit, realized_exit_div, notes
             FROM flips
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY opened_at DESC, id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;
        let entries: Vec<FlipEntry> = rows.iter().map(decode_flip_row).collect::<Result<_, _>>()?;

        let mut time_by_scope = HashMap::new();
        if let Some((hideout, map_s)) = sqlx::query_as::<_, (i64, i64)>(
            "SELECT hideout_secs, map_secs FROM flip_scope_times
             WHERE game = ? AND realm = ? AND league = ?",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_optional(self.readers())
        .await?
        {
            time_by_scope.insert(
                scope_key(game, realm, league),
                ScopeTimeLedger {
                    hideout_secs: i64_to_u64(hideout),
                    map_secs: i64_to_u64(map_s),
                },
            );
        }

        let max_id = max_id_in_table(self, IdTable::Flips).await?;
        let mut store = FlipsStore {
            schema_version: FLIPS_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:flips", max_id).await?,
            entries,
            time_by_scope,
        };
        store.normalize_counters();
        Ok(store)
    }

    /// Loads all flips and hideout/map scope times across all leagues.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_flips(&self) -> Result<FlipsStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, game, realm, league, strategy, item, quantity, cost_basis, unit,
                    cost_basis_div, divine_rate, gold_spent, opened_at, status, closed_at,
                    realized_exit, realized_exit_div, notes
             FROM flips
             ORDER BY opened_at DESC, id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let entries: Vec<FlipEntry> = rows.iter().map(decode_flip_row).collect::<Result<_, _>>()?;

        let mut time_by_scope = HashMap::new();
        let time_rows =
            sqlx::query("SELECT game, realm, league, hideout_secs, map_secs FROM flip_scope_times")
                .fetch_all(self.readers())
                .await?;
        for row in time_rows {
            let g = parse_game(row.try_get("game")?)?;
            let r = parse_realm(row.try_get("realm")?)?;
            let l: String = row.try_get("league")?;
            time_by_scope.insert(
                scope_key(g, r, &l),
                ScopeTimeLedger {
                    hideout_secs: i64_to_u64(row.try_get("hideout_secs")?),
                    map_secs: i64_to_u64(row.try_get("map_secs")?),
                },
            );
        }

        let max_id = max_id_in_table(self, IdTable::Flips).await?;
        let mut store = FlipsStore {
            schema_version: FLIPS_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:flips", max_id).await?,
            entries,
            time_by_scope,
        };
        store.normalize_counters();
        Ok(store)
    }

    /// Inserts or replaces one flip ledger entry with optional cross-ledger provenance links.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_flip(
        &self,
        entry: &FlipEntry,
        source_merchant_id: Option<u64>,
        source_order_id: Option<u64>,
        source_position_id: Option<u64>,
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_flip_tx(
            &mut tx,
            entry,
            source_merchant_id,
            source_order_id,
            source_position_id,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Deletes one flip ledger entry by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_flip(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM flips WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Upserts active hideout/map time for `(game, realm, league)`.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_flip_scope_time(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
        time: ScopeTimeLedger,
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_flip_scope_time_tx(&mut tx, game, realm, league, time).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Clears active hideout/map time for `(game, realm, league)`.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_flip_scope_time(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<(), DbError> {
        sqlx::query("DELETE FROM flip_scope_times WHERE game = ? AND realm = ? AND league = ?")
            .bind(game.as_str())
            .bind(realm.as_str())
            .bind(league)
            .execute(self.writer())
            .await?;
        Ok(())
    }
}

// Price History repository

pub(crate) async fn upsert_price_history_tx(
    tx: &mut Transaction<'_, Sqlite>,
    entry: &PriceHistoryEntry,
) -> Result<(), DbError> {
    let item_json = serde_json::to_string(&entry.item)?;
    let hook_json = entry
        .top_hook
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    sqlx::query(
        "INSERT INTO price_history (
            id, checked_at, game, realm, league, fingerprint, item_name, base_type,
            item_json, instant_base, instant_unit, icon_file, market_id,
            live_median_base, top_hook_json, starred
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            checked_at = excluded.checked_at,
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            fingerprint = excluded.fingerprint,
            item_name = excluded.item_name,
            base_type = excluded.base_type,
            item_json = excluded.item_json,
            instant_base = excluded.instant_base,
            instant_unit = excluded.instant_unit,
            icon_file = excluded.icon_file,
            market_id = excluded.market_id,
            live_median_base = excluded.live_median_base,
            top_hook_json = excluded.top_hook_json,
            starred = excluded.starred",
    )
    .bind(u64_to_i64(entry.id))
    .bind(entry.checked_at)
    .bind(entry.game.as_str())
    .bind(Realm::Pc.as_str())
    .bind(&entry.league)
    .bind(&entry.item.fingerprint)
    .bind(&entry.item.name)
    .bind(&entry.item.base_type)
    .bind(item_json)
    .bind(entry.instant_base)
    .bind(&entry.instant_unit)
    .bind(&entry.icon_file)
    .bind(entry.market_id)
    .bind(entry.live_median_base)
    .bind(hook_json)
    .bind(i64::from(entry.starred))
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:price_history", entry.id).await
}

fn decode_price_history_row(row: &sqlx::sqlite::SqliteRow) -> Result<PriceHistoryEntry, DbError> {
    let item_json: String = row.try_get("item_json")?;
    let mut item: ParsedItem = serde_json::from_str(&item_json)?;
    avarum_core::item_parser::strip_magic_affixes(&mut item);
    let hook_json: Option<String> = row.try_get("top_hook_json")?;
    let top_hook: Option<ProfitHook> =
        hook_json.as_deref().map(serde_json::from_str).transpose()?;
    let starred_raw: i64 = row.try_get("starred")?;
    Ok(PriceHistoryEntry {
        id: i64_to_u64(row.try_get("id")?),
        checked_at: row.try_get("checked_at")?,
        game: parse_game(row.try_get("game")?)?,
        league: row.try_get("league")?,
        item,
        instant_base: row.try_get("instant_base")?,
        instant_unit: row.try_get("instant_unit")?,
        icon_file: row.try_get("icon_file")?,
        market_id: row.try_get("market_id")?,
        live_median_base: row.try_get("live_median_base")?,
        top_hook,
        starred: starred_raw != 0,
    })
}

impl DesktopDb {
    /// Loads Price Check history entries scoped to `(game, realm, league)` ordered newest first.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_price_history_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<PriceHistoryStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, checked_at, game, league, item_json, instant_base, instant_unit,
                    icon_file, market_id, live_median_base, top_hook_json, starred
             FROM price_history
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY checked_at DESC, id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;
        let entries: Vec<PriceHistoryEntry> = rows
            .iter()
            .map(decode_price_history_row)
            .collect::<Result<_, _>>()?;
        let max_id = max_id_in_table(self, IdTable::PriceHistory).await?;
        Ok(PriceHistoryStore {
            next_id: resolve_next_id(self, "seq:price_history", max_id).await?,
            entries,
        })
    }

    /// Loads all Price Check history entries across all leagues ordered newest first.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_price_history(&self) -> Result<PriceHistoryStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, checked_at, game, league, item_json, instant_base, instant_unit,
                    icon_file, market_id, live_median_base, top_hook_json, starred
             FROM price_history
             ORDER BY checked_at DESC, id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let entries: Vec<PriceHistoryEntry> = rows
            .iter()
            .map(decode_price_history_row)
            .collect::<Result<_, _>>()?;
        let max_id = max_id_in_table(self, IdTable::PriceHistory).await?;
        Ok(PriceHistoryStore {
            next_id: resolve_next_id(self, "seq:price_history", max_id).await?,
            entries,
        })
    }

    /// Searches archived Price Check entries across leagues by case-insensitive name/base substring.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    #[allow(dead_code)]
    pub async fn search_price_history(
        &self,
        query_text: &str,
        limit: u32,
    ) -> Result<Vec<PriceHistoryEntry>, DbError> {
        let pattern = format!("%{}%", query_text.trim());
        let rows = sqlx::query(
            "SELECT id, checked_at, game, league, item_json, instant_base, instant_unit,
                    icon_file, market_id, live_median_base, top_hook_json, starred
             FROM price_history
             WHERE item_name LIKE ? COLLATE NOCASE
                OR base_type LIKE ? COLLATE NOCASE
             ORDER BY checked_at DESC, id DESC
             LIMIT ?",
        )
        .bind(&pattern)
        .bind(&pattern)
        .bind(u32_to_i64(limit.max(1)))
        .fetch_all(self.readers())
        .await?;
        rows.iter().map(decode_price_history_row).collect()
    }

    /// Inserts or replaces one Price Check history entry.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_price_history_entry(
        &self,
        entry: &PriceHistoryEntry,
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_price_history_tx(&mut tx, entry).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transactionally inserts or replaces multiple Price Check history entries.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_price_history_entries(
        &self,
        entries: &[PriceHistoryEntry],
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        for entry in entries {
            upsert_price_history_tx(&mut tx, entry).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Updates `live_median_base` on an existing Price Check entry.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn update_price_history_live_median(
        &self,
        id: u64,
        live_median_base: Option<f64>,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE price_history SET live_median_base = ? WHERE id = ?")
            .bind(live_median_base)
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Updates `starred` on an existing Price Check entry.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn update_price_history_starred(
        &self,
        id: u64,
        starred: bool,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE price_history SET starred = ? WHERE id = ?")
            .bind(i64::from(starred))
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Deletes one Price Check history entry by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_price_history_entry(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM price_history WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Transactionally deletes multiple Price Check history entries by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_price_history_entries(&self, ids: &[u64]) -> Result<(), DbError> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut tx = self.writer().begin().await?;
        for &id in ids {
            sqlx::query("DELETE FROM price_history WHERE id = ?")
                .bind(u64_to_i64(id))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

// Orders repository

pub(crate) async fn upsert_order_tx(
    tx: &mut Transaction<'_, Sqlite>,
    order: &ActiveOrder,
) -> Result<(), DbError> {
    let origin = encode_enum_str(&order.origin)?;
    let side = encode_enum_str(&order.side)?;
    let last_alerted = order
        .last_alerted_status
        .as_ref()
        .map(encode_enum_str)
        .transpose()?;

    sqlx::query(
        "INSERT INTO orders (
            id, revision, slot, game, realm, league, origin, side, item, item_path, icon,
            market_id, unit, want_qty, have_qty, posted_rate, quantity,
            paired_sell_market_id, paired_sell_unit, paired_sell_rate,
            posted_at, alert_enabled, last_status_alert_key, last_alerted_status
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            revision = excluded.revision,
            slot = excluded.slot,
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            origin = excluded.origin,
            side = excluded.side,
            item = excluded.item,
            item_path = excluded.item_path,
            icon = excluded.icon,
            market_id = excluded.market_id,
            unit = excluded.unit,
            want_qty = excluded.want_qty,
            have_qty = excluded.have_qty,
            posted_rate = excluded.posted_rate,
            quantity = excluded.quantity,
            paired_sell_market_id = excluded.paired_sell_market_id,
            paired_sell_unit = excluded.paired_sell_unit,
            paired_sell_rate = excluded.paired_sell_rate,
            posted_at = excluded.posted_at,
            alert_enabled = excluded.alert_enabled,
            last_status_alert_key = excluded.last_status_alert_key,
            last_alerted_status = excluded.last_alerted_status",
    )
    .bind(u64_to_i64(order.id))
    .bind(u64_to_i64(order.revision))
    .bind(u8_to_i64(order.slot))
    .bind(order.game.as_str())
    .bind(order.realm.as_str())
    .bind(&order.league)
    .bind(origin)
    .bind(side)
    .bind(&order.item)
    .bind(&order.item_path)
    .bind(&order.icon)
    .bind(order.market_id)
    .bind(&order.unit)
    .bind(u64_to_i64(order.want_qty))
    .bind(u64_to_i64(order.have_qty))
    .bind(order.posted_rate)
    .bind(order.quantity)
    .bind(order.paired_sell_market_id)
    .bind(&order.paired_sell_unit)
    .bind(order.paired_sell_rate)
    .bind(order.posted_at)
    .bind(i64::from(order.alert_enabled))
    .bind(&order.last_status_alert_key)
    .bind(last_alerted)
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:orders", order.id).await
}

pub(crate) async fn upsert_order_history_tx(
    tx: &mut Transaction<'_, Sqlite>,
    entry: &OrderHistoryEntry,
) -> Result<(), DbError> {
    let origin = encode_enum_str(&entry.origin)?;
    let side = encode_enum_str(&entry.side)?;
    let outcome = encode_enum_str(&entry.outcome)?;
    sqlx::query(
        "INSERT INTO order_history (
            id, source_order_id, slot, game, realm, league, origin, side, item, item_path, icon,
            market_id, unit, want_qty, have_qty, posted_rate, quantity,
            paired_sell_market_id, paired_sell_unit, paired_sell_rate,
            posted_at, closed_at, outcome
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            source_order_id = excluded.source_order_id,
            slot = excluded.slot,
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            origin = excluded.origin,
            side = excluded.side,
            item = excluded.item,
            item_path = excluded.item_path,
            icon = excluded.icon,
            market_id = excluded.market_id,
            unit = excluded.unit,
            want_qty = excluded.want_qty,
            have_qty = excluded.have_qty,
            posted_rate = excluded.posted_rate,
            quantity = excluded.quantity,
            paired_sell_market_id = excluded.paired_sell_market_id,
            paired_sell_unit = excluded.paired_sell_unit,
            paired_sell_rate = excluded.paired_sell_rate,
            posted_at = excluded.posted_at,
            closed_at = excluded.closed_at,
            outcome = excluded.outcome",
    )
    .bind(u64_to_i64(entry.id))
    .bind(u64_to_i64(entry.source_order_id))
    .bind(u8_to_i64(entry.slot))
    .bind(entry.game.as_str())
    .bind(entry.realm.as_str())
    .bind(&entry.league)
    .bind(origin)
    .bind(side)
    .bind(&entry.item)
    .bind(&entry.item_path)
    .bind(&entry.icon)
    .bind(entry.market_id)
    .bind(&entry.unit)
    .bind(u64_to_i64(entry.want_qty))
    .bind(u64_to_i64(entry.have_qty))
    .bind(entry.posted_rate)
    .bind(entry.quantity)
    .bind(entry.paired_sell_market_id)
    .bind(&entry.paired_sell_unit)
    .bind(entry.paired_sell_rate)
    .bind(entry.posted_at)
    .bind(entry.closed_at)
    .bind(outcome)
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:orders", entry.id).await
}

fn decode_order_row(row: &sqlx::sqlite::SqliteRow) -> Result<ActiveOrder, DbError> {
    let origin: OrderOrigin = decode_enum_str(row.try_get("origin")?)?;
    let side: OrderSide = decode_enum_str(row.try_get("side")?)?;
    let last_alerted_raw: Option<String> = row.try_get("last_alerted_status")?;
    let last_alerted_status: Option<OrderBandState> = last_alerted_raw
        .as_deref()
        .map(decode_enum_str)
        .transpose()?;
    let alert_raw: i64 = row.try_get("alert_enabled")?;
    Ok(ActiveOrder {
        id: i64_to_u64(row.try_get("id")?),
        revision: i64_to_u64(row.try_get("revision")?),
        slot: i64_to_u8(row.try_get("slot")?),
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        origin,
        side,
        item: row.try_get("item")?,
        item_path: row.try_get("item_path")?,
        icon: row.try_get("icon")?,
        market_id: row.try_get("market_id")?,
        unit: row.try_get("unit")?,
        want_qty: i64_to_u64(row.try_get("want_qty")?),
        have_qty: i64_to_u64(row.try_get("have_qty")?),
        posted_rate: row.try_get("posted_rate")?,
        quantity: row.try_get("quantity")?,
        paired_sell_market_id: row.try_get("paired_sell_market_id")?,
        paired_sell_unit: row.try_get("paired_sell_unit")?,
        paired_sell_rate: row.try_get("paired_sell_rate")?,
        posted_at: row.try_get("posted_at")?,
        alert_enabled: alert_raw != 0,
        last_status_alert_key: row.try_get("last_status_alert_key")?,
        last_alerted_status,
    })
}

fn decode_order_history_row(row: &sqlx::sqlite::SqliteRow) -> Result<OrderHistoryEntry, DbError> {
    let origin: OrderOrigin = decode_enum_str(row.try_get("origin")?)?;
    let side: OrderSide = decode_enum_str(row.try_get("side")?)?;
    let outcome: OrderHistoryOutcome = decode_enum_str(row.try_get("outcome")?)?;
    Ok(OrderHistoryEntry {
        id: i64_to_u64(row.try_get("id")?),
        source_order_id: i64_to_u64(row.try_get("source_order_id")?),
        slot: i64_to_u8(row.try_get("slot")?),
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        origin,
        side,
        item: row.try_get("item")?,
        item_path: row.try_get("item_path")?,
        icon: row.try_get("icon")?,
        market_id: row.try_get("market_id")?,
        unit: row.try_get("unit")?,
        want_qty: i64_to_u64(row.try_get("want_qty")?),
        have_qty: i64_to_u64(row.try_get("have_qty")?),
        posted_rate: row.try_get("posted_rate")?,
        quantity: row.try_get("quantity")?,
        paired_sell_market_id: row.try_get("paired_sell_market_id")?,
        paired_sell_unit: row.try_get("paired_sell_unit")?,
        paired_sell_rate: row.try_get("paired_sell_rate")?,
        posted_at: row.try_get("posted_at")?,
        closed_at: row.try_get("closed_at")?,
        outcome,
    })
}

impl DesktopDb {
    /// Loads active Faustus orders and order history scoped to `(game, realm, league)`.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_orders_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<OrdersStore, DbError> {
        let order_rows = sqlx::query(
            "SELECT id, revision, slot, game, realm, league, origin, side, item, item_path, icon,
                    market_id, unit, want_qty, have_qty, posted_rate, quantity,
                    paired_sell_market_id, paired_sell_unit, paired_sell_rate,
                    posted_at, alert_enabled, last_status_alert_key, last_alerted_status
             FROM orders
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY slot ASC, id ASC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;
        let orders: Vec<ActiveOrder> = order_rows
            .iter()
            .map(decode_order_row)
            .collect::<Result<_, _>>()?;

        let hist_rows = sqlx::query(
            "SELECT id, source_order_id, slot, game, realm, league, origin, side, item, item_path, icon,
                    market_id, unit, want_qty, have_qty, posted_rate, quantity,
                    paired_sell_market_id, paired_sell_unit, paired_sell_rate,
                    posted_at, closed_at, outcome
             FROM order_history
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY closed_at DESC, id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;
        let history: Vec<OrderHistoryEntry> = hist_rows
            .iter()
            .map(decode_order_history_row)
            .collect::<Result<_, _>>()?;

        let max_id = max_id_in_table(self, IdTable::Orders)
            .await?
            .max(max_id_in_table(self, IdTable::OrderHistory).await?);
        Ok(OrdersStore {
            version: ORDERS_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:orders", max_id).await?,
            orders,
            history,
        })
    }

    /// Loads all active Faustus orders and archived order history across all leagues.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_orders(&self) -> Result<OrdersStore, DbError> {
        let order_rows = sqlx::query(
            "SELECT id, revision, slot, game, realm, league, origin, side, item, item_path, icon,
                    market_id, unit, want_qty, have_qty, posted_rate, quantity,
                    paired_sell_market_id, paired_sell_unit, paired_sell_rate,
                    posted_at, alert_enabled, last_status_alert_key, last_alerted_status
             FROM orders
             ORDER BY slot ASC, id ASC",
        )
        .fetch_all(self.readers())
        .await?;
        let orders: Vec<ActiveOrder> = order_rows
            .iter()
            .map(decode_order_row)
            .collect::<Result<_, _>>()?;

        let hist_rows = sqlx::query(
            "SELECT id, source_order_id, slot, game, realm, league, origin, side, item, item_path, icon,
                    market_id, unit, want_qty, have_qty, posted_rate, quantity,
                    paired_sell_market_id, paired_sell_unit, paired_sell_rate,
                    posted_at, closed_at, outcome
             FROM order_history
             ORDER BY closed_at DESC, id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let history: Vec<OrderHistoryEntry> = hist_rows
            .iter()
            .map(decode_order_history_row)
            .collect::<Result<_, _>>()?;

        let max_id = max_id_in_table(self, IdTable::Orders)
            .await?
            .max(max_id_in_table(self, IdTable::OrderHistory).await?);
        Ok(OrdersStore {
            version: ORDERS_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:orders", max_id).await?,
            orders,
            history,
        })
    }

    /// Inserts or replaces one active Faustus order.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_order(&self, order: &ActiveOrder) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_order_tx(&mut tx, order).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transactionally inserts or replaces multiple active Faustus orders.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_orders(&self, orders: &[ActiveOrder]) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        for order in orders {
            upsert_order_tx(&mut tx, order).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes one active Faustus order by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_order(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM orders WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Transactionally removes an active order and records its archived history snapshot.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn remove_order_with_history(
        &self,
        order_id: u64,
        history: &OrderHistoryEntry,
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        sqlx::query("DELETE FROM orders WHERE id = ?")
            .bind(u64_to_i64(order_id))
            .execute(&mut *tx)
            .await?;
        upsert_order_history_tx(&mut tx, history).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transactionally updates a flipped active order and inserts the archived Buy leg history row.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn flip_order_with_history(
        &self,
        updated_order: &ActiveOrder,
        history: &OrderHistoryEntry,
    ) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_order_tx(&mut tx, updated_order).await?;
        upsert_order_history_tx(&mut tx, history).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Deletes one archived order history row by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_order_history(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM order_history WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Deletes all archived order history rows scoped to `(game, realm, league)`.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn clear_order_history_scope(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<(), DbError> {
        sqlx::query("DELETE FROM order_history WHERE game = ? AND realm = ? AND league = ?")
            .bind(game.as_str())
            .bind(realm.as_str())
            .bind(league)
            .execute(self.writer())
            .await?;
        Ok(())
    }
}

// Positions repository

pub(crate) async fn upsert_position_tx(
    tx: &mut Transaction<'_, Sqlite>,
    pos: &HeldPosition,
) -> Result<(), DbError> {
    let origin = encode_enum_str(&pos.origin)?;
    let sell_window_json = pos
        .sell_window
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let (status_str, closed_at, exit_price, realized_pnl_quote, realized_pnl_div) = match pos.status
    {
        PositionStatus::Open => ("open", None, None, None, None),
        PositionStatus::Closed {
            closed_at,
            exit_price,
            realized_pnl_quote,
            realized_pnl_div,
        } => (
            "closed",
            Some(closed_at),
            Some(exit_price),
            realized_pnl_quote,
            realized_pnl_div,
        ),
    };

    sqlx::query(
        "INSERT INTO positions (
            id, revision, game, realm, league, origin, item, icon,
            buy_market_id, sell_market_id, entry_unit, exit_unit,
            entry_price, entry_div_each, quantity, target_exit_price,
            sell_window_json, opened_at, alert_enabled,
            last_target_alert_key, last_window_alert_key,
            target_was_met, window_was_open,
            status, closed_at, exit_price, realized_pnl_quote, realized_pnl_div
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            revision = excluded.revision,
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            origin = excluded.origin,
            item = excluded.item,
            icon = excluded.icon,
            buy_market_id = excluded.buy_market_id,
            sell_market_id = excluded.sell_market_id,
            entry_unit = excluded.entry_unit,
            exit_unit = excluded.exit_unit,
            entry_price = excluded.entry_price,
            entry_div_each = excluded.entry_div_each,
            quantity = excluded.quantity,
            target_exit_price = excluded.target_exit_price,
            sell_window_json = excluded.sell_window_json,
            opened_at = excluded.opened_at,
            alert_enabled = excluded.alert_enabled,
            last_target_alert_key = excluded.last_target_alert_key,
            last_window_alert_key = excluded.last_window_alert_key,
            target_was_met = excluded.target_was_met,
            window_was_open = excluded.window_was_open,
            status = excluded.status,
            closed_at = excluded.closed_at,
            exit_price = excluded.exit_price,
            realized_pnl_quote = excluded.realized_pnl_quote,
            realized_pnl_div = excluded.realized_pnl_div",
    )
    .bind(u64_to_i64(pos.id))
    .bind(u64_to_i64(pos.revision))
    .bind(pos.game.as_str())
    .bind(pos.realm.as_str())
    .bind(&pos.league)
    .bind(origin)
    .bind(&pos.item)
    .bind(&pos.icon)
    .bind(pos.buy_market_id)
    .bind(pos.sell_market_id)
    .bind(&pos.entry_unit)
    .bind(&pos.exit_unit)
    .bind(pos.entry_price)
    .bind(pos.entry_div_each)
    .bind(pos.quantity)
    .bind(pos.target_exit_price)
    .bind(sell_window_json)
    .bind(pos.opened_at)
    .bind(i64::from(pos.alert_enabled))
    .bind(&pos.last_target_alert_key)
    .bind(&pos.last_window_alert_key)
    .bind(i64::from(pos.target_was_met))
    .bind(i64::from(pos.window_was_open))
    .bind(status_str)
    .bind(closed_at)
    .bind(exit_price)
    .bind(realized_pnl_quote)
    .bind(realized_pnl_div)
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:positions", pos.id).await
}

fn decode_position_row(row: &sqlx::sqlite::SqliteRow) -> Result<HeldPosition, DbError> {
    let origin: PositionOrigin = decode_enum_str(row.try_get("origin")?)?;
    let sw_json: Option<String> = row.try_get("sell_window_json")?;
    let sell_window: Option<SellWindow> =
        sw_json.as_deref().map(serde_json::from_str).transpose()?;
    let status_str: &str = row.try_get("status")?;
    let status = match status_str {
        "open" => PositionStatus::Open,
        "closed" => PositionStatus::Closed {
            closed_at: row.try_get::<Option<i64>, _>("closed_at")?.unwrap_or(0),
            exit_price: row.try_get::<Option<f64>, _>("exit_price")?.unwrap_or(0.0),
            realized_pnl_quote: row.try_get("realized_pnl_quote")?,
            realized_pnl_div: row.try_get("realized_pnl_div")?,
        },
        other => {
            return Err(DbError::InvalidData(format!(
                "unknown position status '{other}'"
            )));
        }
    };
    let alert_raw: i64 = row.try_get("alert_enabled")?;
    let target_raw: i64 = row.try_get("target_was_met")?;
    let window_raw: i64 = row.try_get("window_was_open")?;
    Ok(HeldPosition {
        id: i64_to_u64(row.try_get("id")?),
        revision: i64_to_u64(row.try_get("revision")?),
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        origin,
        item: row.try_get("item")?,
        icon: row.try_get("icon")?,
        buy_market_id: row.try_get("buy_market_id")?,
        sell_market_id: row.try_get("sell_market_id")?,
        entry_unit: row.try_get("entry_unit")?,
        exit_unit: row.try_get("exit_unit")?,
        entry_price: row.try_get("entry_price")?,
        entry_div_each: row.try_get("entry_div_each")?,
        quantity: row.try_get("quantity")?,
        target_exit_price: row.try_get("target_exit_price")?,
        sell_window,
        opened_at: row.try_get("opened_at")?,
        alert_enabled: alert_raw != 0,
        last_target_alert_key: row.try_get("last_target_alert_key")?,
        last_window_alert_key: row.try_get("last_window_alert_key")?,
        target_was_met: target_raw != 0,
        window_was_open: window_raw != 0,
        status,
    })
}

impl DesktopDb {
    /// Loads held investment positions scoped to `(game, realm, league)`.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_positions_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<PositionsStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, revision, game, realm, league, origin, item, icon,
                    buy_market_id, sell_market_id, entry_unit, exit_unit,
                    entry_price, entry_div_each, quantity, target_exit_price,
                    sell_window_json, opened_at, alert_enabled,
                    last_target_alert_key, last_window_alert_key,
                    target_was_met, window_was_open,
                    status, closed_at, exit_price, realized_pnl_quote, realized_pnl_div
             FROM positions
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY opened_at DESC, id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;
        let positions: Vec<HeldPosition> = rows
            .iter()
            .map(decode_position_row)
            .collect::<Result<_, _>>()?;
        let max_id = max_id_in_table(self, IdTable::Positions).await?;
        Ok(PositionsStore {
            version: POSITIONS_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:positions", max_id).await?,
            positions,
        })
    }

    /// Loads all held investment positions across all leagues.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_positions(&self) -> Result<PositionsStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, revision, game, realm, league, origin, item, icon,
                    buy_market_id, sell_market_id, entry_unit, exit_unit,
                    entry_price, entry_div_each, quantity, target_exit_price,
                    sell_window_json, opened_at, alert_enabled,
                    last_target_alert_key, last_window_alert_key,
                    target_was_met, window_was_open,
                    status, closed_at, exit_price, realized_pnl_quote, realized_pnl_div
             FROM positions
             ORDER BY opened_at DESC, id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let positions: Vec<HeldPosition> = rows
            .iter()
            .map(decode_position_row)
            .collect::<Result<_, _>>()?;
        let max_id = max_id_in_table(self, IdTable::Positions).await?;
        Ok(PositionsStore {
            version: POSITIONS_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:positions", max_id).await?,
            positions,
        })
    }

    /// Inserts or replaces one held position.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_position(&self, pos: &HeldPosition) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_position_tx(&mut tx, pos).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transactionally inserts or replaces multiple held positions.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_positions(&self, positions: &[HeldPosition]) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        for pos in positions {
            upsert_position_tx(&mut tx, pos).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes one held position by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_position(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM positions WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Transactionally deletes multiple held positions by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_positions(&self, ids: &[u64]) -> Result<(), DbError> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut tx = self.writer().begin().await?;
        for &id in ids {
            sqlx::query("DELETE FROM positions WHERE id = ?")
                .bind(u64_to_i64(id))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

// Watchlist repository

pub(crate) async fn upsert_watchlist_rule_tx(
    tx: &mut Transaction<'_, Sqlite>,
    rule: &WatchlistRule,
) -> Result<(), DbError> {
    let condition_json = serde_json::to_string(&rule.condition)?;
    let rearm_json = serde_json::to_string(&rule.rearm)?;
    sqlx::query(
        "INSERT INTO watchlist_rules (
            id, game, realm, league, enabled, label, icon,
            condition_json, rearm_json, created_at,
            last_triggered_at, last_triggered_key, condition_was_met, revision
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            game = excluded.game,
            realm = excluded.realm,
            league = excluded.league,
            enabled = excluded.enabled,
            label = excluded.label,
            icon = excluded.icon,
            condition_json = excluded.condition_json,
            rearm_json = excluded.rearm_json,
            created_at = excluded.created_at,
            last_triggered_at = excluded.last_triggered_at,
            last_triggered_key = excluded.last_triggered_key,
            condition_was_met = excluded.condition_was_met,
            revision = excluded.revision",
    )
    .bind(u64_to_i64(rule.id))
    .bind(rule.game.as_str())
    .bind(rule.realm.as_str())
    .bind(&rule.league)
    .bind(i64::from(rule.enabled))
    .bind(&rule.label)
    .bind(&rule.icon)
    .bind(condition_json)
    .bind(rearm_json)
    .bind(rule.created_at)
    .bind(rule.last_triggered_at)
    .bind(&rule.last_triggered_key)
    .bind(i64::from(rule.condition_was_met))
    .bind(u64_to_i64(rule.revision))
    .execute(&mut **tx)
    .await?;
    bump_seq_tx(tx, "seq:watchlist", rule.id).await
}

fn decode_watchlist_row(row: &sqlx::sqlite::SqliteRow) -> Result<WatchlistRule, DbError> {
    let cond_json: String = row.try_get("condition_json")?;
    let condition: WatchCondition = serde_json::from_str(&cond_json)?;
    let rearm_json: String = row.try_get("rearm_json")?;
    let rearm: RearmMode = serde_json::from_str(&rearm_json)?;
    let enabled_raw: i64 = row.try_get("enabled")?;
    let met_raw: i64 = row.try_get("condition_was_met")?;
    Ok(WatchlistRule {
        id: i64_to_u64(row.try_get("id")?),
        game: parse_game(row.try_get("game")?)?,
        realm: parse_realm(row.try_get("realm")?)?,
        league: row.try_get("league")?,
        enabled: enabled_raw != 0,
        label: row.try_get("label")?,
        icon: row.try_get("icon")?,
        condition,
        rearm,
        created_at: row.try_get("created_at")?,
        last_triggered_at: row.try_get("last_triggered_at")?,
        last_triggered_key: row.try_get("last_triggered_key")?,
        condition_was_met: met_raw != 0,
        revision: i64_to_u64(row.try_get("revision")?),
    })
}

impl DesktopDb {
    /// Loads watchlist alert rules scoped to `(game, realm, league)`.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_watchlist_for(
        &self,
        game: Game,
        realm: Realm,
        league: &str,
    ) -> Result<WatchlistStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, game, realm, league, enabled, label, icon,
                    condition_json, rearm_json, created_at,
                    last_triggered_at, last_triggered_key, condition_was_met, revision
             FROM watchlist_rules
             WHERE game = ? AND realm = ? AND league = ?
             ORDER BY id DESC",
        )
        .bind(game.as_str())
        .bind(realm.as_str())
        .bind(league)
        .fetch_all(self.readers())
        .await?;
        let rules: Vec<WatchlistRule> = rows
            .iter()
            .map(decode_watchlist_row)
            .collect::<Result<_, _>>()?;
        let max_id = max_id_in_table(self, IdTable::WatchlistRules).await?;
        Ok(WatchlistStore {
            version: WATCHLIST_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:watchlist", max_id).await?,
            rules,
        })
    }

    /// Loads all watchlist alert rules across all leagues.
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_watchlist(&self) -> Result<WatchlistStore, DbError> {
        let rows = sqlx::query(
            "SELECT id, game, realm, league, enabled, label, icon,
                    condition_json, rearm_json, created_at,
                    last_triggered_at, last_triggered_key, condition_was_met, revision
             FROM watchlist_rules
             ORDER BY id DESC",
        )
        .fetch_all(self.readers())
        .await?;
        let rules: Vec<WatchlistRule> = rows
            .iter()
            .map(decode_watchlist_row)
            .collect::<Result<_, _>>()?;
        let max_id = max_id_in_table(self, IdTable::WatchlistRules).await?;
        Ok(WatchlistStore {
            version: WATCHLIST_SCHEMA_VERSION,
            next_id: resolve_next_id(self, "seq:watchlist", max_id).await?,
            rules,
        })
    }

    /// Inserts or replaces one watchlist alert rule.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_watchlist_rule(&self, rule: &WatchlistRule) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        upsert_watchlist_rule_tx(&mut tx, rule).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transactionally inserts or replaces multiple watchlist alert rules.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn upsert_watchlist_rules(&self, rules: &[WatchlistRule]) -> Result<(), DbError> {
        let mut tx = self.writer().begin().await?;
        for rule in rules {
            upsert_watchlist_rule_tx(&mut tx, rule).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes one watchlist alert rule by ID.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_watchlist_rule(&self, id: u64) -> Result<(), DbError> {
        sqlx::query("DELETE FROM watchlist_rules WHERE id = ?")
            .bind(u64_to_i64(id))
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Loads all persisted pending boss drop prompts ordered newest first (`created_at DESC`).
    ///
    /// # Errors
    /// Returns [`DbError`] on query or decoding failure.
    pub async fn load_all_pending_boss_prompts(
        &self,
    ) -> Result<Vec<PendingBossPromptRecord>, DbError> {
        let rows = sqlx::query(
            "SELECT prompt_dedupe_key, game, realm, league, primary_encounter_id,
                    alternate_encounter_ids_json, area_level, instance_id, instance_seed,
                    instance_key, entered_at, duration_secs, created_at
             FROM pending_boss_prompts
             ORDER BY created_at DESC, entered_at DESC",
        )
        .fetch_all(self.readers())
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let game_str: String = row.try_get("game")?;
            let realm_str: String = row.try_get("realm")?;
            let alts_json: String = row.try_get("alternate_encounter_ids_json")?;
            let area_level_raw: Option<i64> = row.try_get("area_level")?;
            let duration_raw: i64 = row.try_get("duration_secs")?;
            let alternate_encounter_ids: Vec<String> = serde_json::from_str(&alts_json)?;
            out.push(PendingBossPromptRecord {
                prompt_dedupe_key: row.try_get("prompt_dedupe_key")?,
                game: parse_game(&game_str)?,
                realm: parse_realm(&realm_str)?,
                league: row.try_get("league")?,
                primary_encounter_id: row.try_get("primary_encounter_id")?,
                alternate_encounter_ids,
                area_level: area_level_raw.and_then(|v| u8::try_from(v).ok()),
                instance_id: row.try_get("instance_id")?,
                instance_seed: row.try_get("instance_seed")?,
                instance_key: row.try_get("instance_key")?,
                entered_at: row.try_get("entered_at")?,
                duration_secs: u32::try_from(duration_raw.max(0)).unwrap_or(u32::MAX),
                created_at: row.try_get("created_at")?,
            });
        }
        Ok(out)
    }

    /// Inserts or replaces one pending unlogged boss drop prompt.
    ///
    /// # Errors
    /// Returns [`DbError`] on serialization or write failure.
    pub async fn upsert_pending_boss_prompt(
        &self,
        record: &PendingBossPromptRecord,
    ) -> Result<(), DbError> {
        let alts_json = serde_json::to_string(&record.alternate_encounter_ids)?;
        let area_level = record.area_level.map(i64::from);
        sqlx::query(
            "INSERT INTO pending_boss_prompts (
                prompt_dedupe_key, game, realm, league, primary_encounter_id,
                alternate_encounter_ids_json, area_level, instance_id, instance_seed,
                instance_key, entered_at, duration_secs, created_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(prompt_dedupe_key) DO UPDATE SET
                game = excluded.game,
                realm = excluded.realm,
                league = excluded.league,
                primary_encounter_id = excluded.primary_encounter_id,
                alternate_encounter_ids_json = excluded.alternate_encounter_ids_json,
                area_level = excluded.area_level,
                instance_id = excluded.instance_id,
                instance_seed = excluded.instance_seed,
                instance_key = excluded.instance_key,
                entered_at = excluded.entered_at,
                duration_secs = excluded.duration_secs,
                created_at = excluded.created_at",
        )
        .bind(&record.prompt_dedupe_key)
        .bind(record.game.as_str())
        .bind(record.realm.as_str())
        .bind(&record.league)
        .bind(&record.primary_encounter_id)
        .bind(&alts_json)
        .bind(area_level)
        .bind(&record.instance_id)
        .bind(&record.instance_seed)
        .bind(&record.instance_key)
        .bind(record.entered_at)
        .bind(i64::from(record.duration_secs))
        .bind(record.created_at)
        .execute(self.writer())
        .await?;
        Ok(())
    }

    /// Deletes one pending unlogged boss drop prompt by `prompt_dedupe_key`.
    ///
    /// # Errors
    /// Returns [`DbError`] on write failure.
    pub async fn delete_pending_boss_prompt(&self, dedupe_key: &str) -> Result<(), DbError> {
        sqlx::query("DELETE FROM pending_boss_prompts WHERE prompt_dedupe_key = ?")
            .bind(dedupe_key)
            .execute(self.writer())
            .await?;
        Ok(())
    }
}

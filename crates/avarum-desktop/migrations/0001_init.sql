-- Unified local desktop SQLite WAL schema (`desktop.db`).
-- Every league-scoped table is keyed and indexed by `(game, realm, league)`.

CREATE TABLE desktop_meta (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE session_presets (
    id INTEGER PRIMARY KEY NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    name TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    loadout_json TEXT NOT NULL DEFAULT '[]',
    extra_cost_per_map_base REAL NOT NULL DEFAULT 0.0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_session_presets_scope
    ON session_presets (game, realm, league, id DESC);

CREATE TABLE sessions (
    id INTEGER PRIMARY KEY NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    name TEXT NOT NULL,
    strategy_name TEXT NOT NULL,
    preset_id INTEGER,
    base_unit TEXT NOT NULL,
    divine_rate REAL,
    loadout_json TEXT NOT NULL DEFAULT '[]',
    extra_cost_per_map_base REAL NOT NULL DEFAULT 0.0,
    started_at INTEGER NOT NULL,
    status TEXT NOT NULL,
    ended_at INTEGER,
    active_map_secs INTEGER NOT NULL DEFAULT 0,
    hideout_secs INTEGER NOT NULL DEFAULT 0,
    afk_secs INTEGER NOT NULL DEFAULT 0,
    manual_map_count INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    next_run_id INTEGER NOT NULL DEFAULT 1,
    next_loot_id INTEGER NOT NULL DEFAULT 1,
    last_overflow_instance_id TEXT,
    last_overflow_instance_seed TEXT,
    pending_map_snapshot_json TEXT
);

CREATE INDEX idx_sessions_scope
    ON sessions (game, realm, league, started_at DESC, id DESC);

CREATE INDEX idx_sessions_active
    ON sessions (game, status);

CREATE TABLE session_runs (
    session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    id INTEGER NOT NULL,
    area_name TEXT NOT NULL,
    area_level INTEGER,
    instance_id TEXT,
    instance_seed TEXT,
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    active_secs INTEGER NOT NULL DEFAULT 0,
    cost_override_base REAL,
    map_snapshot_json TEXT,
    PRIMARY KEY (session_id, id)
);

CREATE TABLE session_loot (
    session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    id INTEGER NOT NULL,
    name TEXT NOT NULL,
    lookup_key TEXT,
    base_type TEXT,
    variant TEXT,
    icon TEXT,
    quantity REAL NOT NULL,
    unit_price_base REAL NOT NULL,
    price_source TEXT NOT NULL,
    source TEXT NOT NULL,
    thin INTEGER NOT NULL DEFAULT 0,
    added_at INTEGER NOT NULL,
    price_history_id INTEGER,
    PRIMARY KEY (session_id, id)
);

CREATE INDEX idx_session_loot_history
    ON session_loot (session_id, price_history_id);

CREATE TABLE merchant_entries (
    id INTEGER PRIMARY KEY NOT NULL,
    external_id TEXT,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    item_name TEXT NOT NULL,
    base_type TEXT NOT NULL DEFAULT '',
    category TEXT NOT NULL,
    craft_tag TEXT NOT NULL DEFAULT '',
    quantity REAL NOT NULL,
    listed_price REAL NOT NULL,
    listed_unit TEXT NOT NULL,
    listed_price_div REAL,
    divine_rate REAL,
    listed_at INTEGER NOT NULL,
    tab_name TEXT NOT NULL DEFAULT '',
    item_snapshot_json TEXT,
    status TEXT NOT NULL,
    sold_at INTEGER,
    sold_price REAL,
    sold_unit TEXT,
    sold_price_div REAL,
    pulled_at INTEGER,
    notes TEXT NOT NULL DEFAULT ''
);

CREATE INDEX idx_merchant_scope
    ON merchant_entries (game, realm, league, listed_at DESC, id DESC);

CREATE INDEX idx_merchant_external
    ON merchant_entries (game, realm, league, external_id);

CREATE INDEX idx_merchant_item_name
    ON merchant_entries (item_name COLLATE NOCASE, base_type COLLATE NOCASE);

CREATE TABLE orders (
    id INTEGER PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    slot INTEGER NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    origin TEXT NOT NULL,
    side TEXT NOT NULL,
    item TEXT NOT NULL,
    item_path TEXT,
    icon TEXT,
    market_id INTEGER NOT NULL,
    unit TEXT NOT NULL,
    want_qty INTEGER NOT NULL,
    have_qty INTEGER NOT NULL,
    posted_rate REAL NOT NULL,
    quantity REAL NOT NULL,
    paired_sell_market_id INTEGER,
    paired_sell_unit TEXT,
    paired_sell_rate REAL,
    posted_at INTEGER NOT NULL,
    alert_enabled INTEGER NOT NULL DEFAULT 1,
    last_status_alert_key TEXT,
    last_alerted_status TEXT,
    UNIQUE (game, realm, league, slot)
);

CREATE INDEX idx_orders_scope
    ON orders (game, realm, league, slot ASC, id ASC);

CREATE TABLE order_history (
    id INTEGER PRIMARY KEY NOT NULL,
    source_order_id INTEGER NOT NULL,
    slot INTEGER NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    origin TEXT NOT NULL,
    side TEXT NOT NULL,
    item TEXT NOT NULL,
    item_path TEXT,
    icon TEXT,
    market_id INTEGER NOT NULL,
    unit TEXT NOT NULL,
    want_qty INTEGER NOT NULL,
    have_qty INTEGER NOT NULL,
    posted_rate REAL NOT NULL,
    quantity REAL NOT NULL,
    paired_sell_market_id INTEGER,
    paired_sell_unit TEXT,
    paired_sell_rate REAL,
    posted_at INTEGER NOT NULL,
    closed_at INTEGER NOT NULL,
    outcome TEXT NOT NULL
);

CREATE INDEX idx_order_history_scope
    ON order_history (game, realm, league, closed_at DESC, id DESC);

CREATE TABLE positions (
    id INTEGER PRIMARY KEY NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    origin TEXT NOT NULL,
    item TEXT NOT NULL,
    icon TEXT,
    buy_market_id INTEGER NOT NULL,
    sell_market_id INTEGER NOT NULL,
    entry_unit TEXT NOT NULL,
    exit_unit TEXT NOT NULL,
    entry_price REAL NOT NULL,
    entry_div_each REAL,
    quantity REAL NOT NULL,
    target_exit_price REAL,
    sell_window_json TEXT,
    opened_at INTEGER NOT NULL,
    alert_enabled INTEGER NOT NULL DEFAULT 1,
    last_target_alert_key TEXT,
    last_window_alert_key TEXT,
    target_was_met INTEGER NOT NULL DEFAULT 0,
    window_was_open INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    closed_at INTEGER,
    exit_price REAL,
    realized_pnl_quote REAL,
    realized_pnl_div REAL
);

CREATE INDEX idx_positions_scope
    ON positions (game, realm, league, opened_at DESC, id DESC);

CREATE TABLE flips (
    id INTEGER PRIMARY KEY NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    strategy TEXT NOT NULL,
    item TEXT NOT NULL,
    quantity REAL NOT NULL,
    cost_basis REAL NOT NULL,
    unit TEXT NOT NULL,
    cost_basis_div REAL,
    divine_rate REAL,
    gold_spent INTEGER,
    opened_at INTEGER NOT NULL,
    status TEXT NOT NULL,
    closed_at INTEGER,
    realized_exit REAL,
    realized_exit_div REAL,
    notes TEXT NOT NULL DEFAULT '',
    source_merchant_id INTEGER REFERENCES merchant_entries(id) ON DELETE SET NULL,
    source_order_id INTEGER REFERENCES orders(id) ON DELETE SET NULL,
    source_position_id INTEGER REFERENCES positions(id) ON DELETE SET NULL
);

CREATE INDEX idx_flips_scope
    ON flips (game, realm, league, opened_at DESC, id DESC);

CREATE INDEX idx_flips_item
    ON flips (item COLLATE NOCASE);

CREATE TABLE flip_scope_times (
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    hideout_secs INTEGER NOT NULL DEFAULT 0,
    map_secs INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (game, realm, league)
);

CREATE TABLE price_history (
    id INTEGER PRIMARY KEY NOT NULL,
    checked_at INTEGER NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL DEFAULT 'pc',
    league TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    item_name TEXT NOT NULL,
    base_type TEXT NOT NULL DEFAULT '',
    item_json TEXT NOT NULL,
    instant_base REAL,
    instant_unit TEXT NOT NULL,
    icon_file TEXT,
    market_id INTEGER,
    live_median_base REAL,
    top_hook_json TEXT,
    starred INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_price_history_scope
    ON price_history (game, realm, league, checked_at DESC, id DESC);

CREATE INDEX idx_price_history_fp
    ON price_history (game, realm, league, fingerprint, checked_at DESC);

CREATE INDEX idx_price_history_name
    ON price_history (item_name COLLATE NOCASE, base_type COLLATE NOCASE);

CREATE TABLE watchlist_rules (
    id INTEGER PRIMARY KEY NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL,
    league TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    label TEXT NOT NULL,
    icon TEXT,
    condition_json TEXT NOT NULL,
    rearm_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_triggered_at INTEGER,
    last_triggered_key TEXT,
    condition_was_met INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_watchlist_scope
    ON watchlist_rules (game, realm, league, id DESC);

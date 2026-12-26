-- Durable queue of completed boss runs awaiting drop logging.
-- Survives desktop restarts and back-to-back boss runs without losing unlogged prompts.

CREATE TABLE pending_boss_prompts (
    prompt_dedupe_key TEXT PRIMARY KEY NOT NULL,
    game TEXT NOT NULL,
    realm TEXT NOT NULL DEFAULT 'pc',
    league TEXT,
    primary_encounter_id TEXT NOT NULL,
    alternate_encounter_ids_json TEXT NOT NULL DEFAULT '[]',
    area_level INTEGER,
    instance_id TEXT,
    instance_seed TEXT,
    instance_key TEXT,
    entered_at INTEGER NOT NULL,
    duration_secs INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE INDEX idx_pending_boss_prompts_game
    ON pending_boss_prompts (game, created_at DESC);

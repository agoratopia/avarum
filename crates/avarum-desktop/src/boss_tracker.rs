//! Automatic boss encounter entry/exit detector and notification-driven drop logger.
//!
//! Observes live [`ClientLogState`] zone transitions (`Client.txt` / `LatestClient.txt`):
//! - Tracks silently while the player is inside a recognized boss arena (zero mid-fight popups).
//! - On leaving the boss arena, emits an interactive non-focus-stealing HUD / in-app drop picker
//!   card populated with live prices and cached icons.
//! - If the player re-enters the exact same boss instance (same `instance_id` or `instance_seed`),
//!   cancels the pending prompt and resumes tracking the same run without double-logging.
//! - Submits logged drops to the Avarum API server (`POST /api/v1/{game}/leagues/{league}/encounters/submissions`)
//!   and provides 1-click `Undo` retraction via `POST .../submissions/{id}/retract`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use avarum_core::api::LeagueInfo;
use avarum_core::encounters::{
    BossZoneDetection, CreateDropSubmissionRequest, DropSubmissionItem, EncountersBoard,
    detect_boss_zone,
};
use avarum_core::price_check::PriceIndexLookup;
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::prelude::*;
use tokio::sync::{mpsc, watch};

use crate::api::ApiClient;
use crate::client_log::{ClientLogState, PlayerZone};
use crate::config::{AppConfig, NotificationCategory};
use crate::db::{DbWriteOp, DesktopDbContext, PendingBossPromptRecord};
use crate::notifications::{
    BOSS_DROP_LOG_ACTION_ID, BOSS_DROP_UNDO_ACTION_ID, BossDropOption, BossDropPickerPayload,
    BossDropPickerSubmission, BossDropUndoPayload, BossPickerVariant, NotificationAction,
    NotificationActionStyle, NotificationBus, NotificationEvent, NotificationRequest,
    NotificationSeverity,
};
use crate::ui::price_check_parts::format_dual_price_parts;

/// Maximum unlogged completed boss runs retained per game in the durable pending queue.
pub const MAX_PENDING_PROMPTS_PER_GAME: usize = 20;

/// In-flight boss encounter currently being tracked for one game client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveBossRun {
    /// Game running the encounter.
    pub game: Game,
    /// Detected boss encounter (primary + any arena-sharing alternates).
    pub detection: BossZoneDetection,
    /// Optional zone monster level reported by `Client.txt` / `LatestClient.txt`.
    pub area_level: Option<u8>,
    /// Optional `Client-Safe Instance ID` reported by the client log.
    pub instance_id: Option<String>,
    /// Optional `<area_id>:<seed>` identity reported by `Generating level`.
    pub instance_seed: Option<String>,
    /// UTC Unix timestamp (seconds) when the player first entered this boss instance.
    pub entered_at: i64,
    /// Stable notification `dedupe_key` for this boss instance.
    pub prompt_dedupe_key: String,
}

impl ActiveBossRun {
    /// Best available instance deduplication key (`Client-Safe Instance ID` preferred over seed).
    #[must_use]
    pub fn instance_key(&self) -> Option<String> {
        self.instance_id
            .clone()
            .or_else(|| self.instance_seed.clone())
    }
}

/// Completed boss run awaiting drop selection on the HUD, in-app toast, or `Encounters` view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBossPrompt {
    /// Game the completed boss belongs to.
    pub game: Game,
    /// Active league name when the boss finished (if known).
    pub league: Option<String>,
    /// Primary inferred encounter slug.
    pub primary_encounter_id: String,
    /// Alternate encounter slugs sharing the same arena.
    pub alternate_encounter_ids: Vec<String>,
    /// Optional zone monster level reported by `Client.txt` / `LatestClient.txt`.
    pub area_level: Option<u8>,
    /// Optional `Client-Safe Instance ID` reported by the client log.
    pub instance_id: Option<String>,
    /// Optional `<area_id>:<seed>` identity reported by `Generating level`.
    pub instance_seed: Option<String>,
    /// Best available instance deduplication key for server idempotency.
    pub instance_key: Option<String>,
    /// Original entry UTC Unix timestamp (preserved if player re-enters the same instance).
    pub entered_at: i64,
    /// Elapsed encounter duration in seconds when leaving.
    pub duration_secs: u32,
    /// UTC Unix timestamp (seconds) when this pending prompt was recorded.
    pub created_at: i64,
    /// Stable notification `dedupe_key` used to cancel/replace this prompt.
    pub prompt_dedupe_key: String,
    /// Monotonic prompt generation incremented on every `EmitPrompt` so same-instance
    /// re-entry + second exit never confuses stale async fetches or delayed clears.
    pub prompt_gen: u64,
}

impl PendingBossPrompt {
    /// Converts a durable `desktop.db` row back into a live [`PendingBossPrompt`].
    #[must_use]
    pub fn from_record(rec: PendingBossPromptRecord, prompt_gen: u64) -> Self {
        Self {
            game: rec.game,
            league: rec.league,
            primary_encounter_id: rec.primary_encounter_id,
            alternate_encounter_ids: rec.alternate_encounter_ids,
            area_level: rec.area_level,
            instance_id: rec.instance_id,
            instance_seed: rec.instance_seed,
            instance_key: rec.instance_key,
            entered_at: rec.entered_at,
            duration_secs: rec.duration_secs,
            created_at: rec.created_at,
            prompt_dedupe_key: rec.prompt_dedupe_key,
            prompt_gen,
        }
    }

    /// Serializes this pending prompt into a durable `desktop.db` record.
    #[must_use]
    pub fn to_record(&self) -> PendingBossPromptRecord {
        PendingBossPromptRecord {
            prompt_dedupe_key: self.prompt_dedupe_key.clone(),
            game: self.game,
            realm: Realm::Pc,
            league: self.league.clone(),
            primary_encounter_id: self.primary_encounter_id.clone(),
            alternate_encounter_ids: self.alternate_encounter_ids.clone(),
            area_level: self.area_level,
            instance_id: self.instance_id.clone(),
            instance_seed: self.instance_seed.clone(),
            instance_key: self.instance_key.clone(),
            entered_at: self.entered_at,
            duration_secs: self.duration_secs,
            created_at: self.created_at,
        }
    }
}

/// Side effect produced by [`BossTrackerMachine::on_zone_update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BossTrackerAction {
    /// Persist and emit an interactive drop-picker notification for the completed boss run.
    EmitPrompt(PendingBossPrompt),
    /// Persist a completed boss run into `desktop.db` without flashing a HUD toast
    /// (used when a direct boss-to-boss transition finishes a prior run while entering combat).
    PersistPending(PendingBossPrompt),
    /// Hide a HUD toast while keeping the unlogged run queued in `desktop.db` and `EncountersView`
    /// (used when entering a new boss fight or pausing client log watching).
    DismissHud {
        /// Deduplication key of the HUD toast to hide.
        dedupe_key: String,
    },
    /// Dismiss a previously emitted prompt and remove it from `desktop.db` because the player
    /// re-entered the exact same instance (or an oldest entry was pruned).
    CancelPrompt {
        /// Deduplication key of the prompt to cancel and delete.
        dedupe_key: String,
    },
}

/// Pure, deterministic per-game state machine tracking boss entry, exit, and same-instance
/// re-entry without touching UI signals or the network.
#[derive(Debug, Default)]
pub struct BossTrackerMachine {
    last_seq: HashMap<Game, u64>,
    active: HashMap<Game, ActiveBossRun>,
    pending: HashMap<Game, Vec<PendingBossPrompt>>,
    next_prompt_seq: u64,
    next_prompt_gen: u64,
}

impl BossTrackerMachine {
    /// Returns the currently active boss run for `game`, if the player is inside a boss arena.
    #[must_use]
    pub fn active_run(&self, game: Game) -> Option<&ActiveBossRun> {
        self.active.get(&game)
    }

    /// Returns all pending post-boss drop prompts for `game` ordered newest first.
    #[must_use]
    pub fn pending_prompts_for(&self, game: Game) -> &[PendingBossPrompt] {
        self.pending.get(&game).map_or(&[], Vec::as_slice)
    }

    /// Hydrates durable unlogged prompts loaded from `desktop.db` on startup without emitting
    /// noisy HUD notifications.
    pub fn hydrate_pending(&mut self, records: Vec<PendingBossPromptRecord>) {
        for rec in records {
            if let Some(trailing_seq) = rec
                .prompt_dedupe_key
                .rsplit(':')
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            {
                self.next_prompt_seq = self.next_prompt_seq.max(trailing_seq);
            }
            let game = rec.game;
            let list = self.pending.entry(game).or_default();
            if list
                .iter()
                .any(|p| p.prompt_dedupe_key == rec.prompt_dedupe_key)
            {
                continue;
            }
            if list.len() >= MAX_PENDING_PROMPTS_PER_GAME {
                continue;
            }
            self.next_prompt_gen = self.next_prompt_gen.wrapping_add(1);
            list.push(PendingBossPrompt::from_record(rec, self.next_prompt_gen));
        }
        for list in self.pending.values_mut() {
            list.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.entered_at.cmp(&a.entered_at))
            });
        }
    }

    /// Clears a pending prompt matching `(prompt_dedupe_key, prompt_gen)` (or any generation
    /// when `prompt_gen` is `None`, such as a user clicking `X` on the HUD) and returns it.
    pub fn clear_pending(
        &mut self,
        game: Game,
        prompt_dedupe_key: &str,
        prompt_gen: Option<u64>,
    ) -> Option<PendingBossPrompt> {
        let list = self.pending.get_mut(&game)?;
        let idx = list.iter().position(|p| {
            p.prompt_dedupe_key == prompt_dedupe_key && prompt_gen.is_none_or(|g| p.prompt_gen == g)
        })?;
        let removed = list.remove(idx);
        if list.is_empty() {
            self.pending.remove(&game);
        }
        Some(removed)
    }

    /// Seeds initial watcher sequences on startup so stale historical log tail entries
    /// never fire spurious boss prompts when `avarum-desktop` launches.
    pub fn seed_from_state(&mut self, state: &ClientLogState) {
        for game in Game::ALL {
            self.last_seq.insert(game, state.for_game(game).seq);
        }
    }

    /// Applies a live [`ClientLogState`] update and returns any notification actions to execute.
    pub fn on_log_state(
        &mut self,
        state: &ClientLogState,
        active_leagues: &HashMap<Game, String>,
        prompts_enabled: bool,
        now: i64,
    ) -> Vec<BossTrackerAction> {
        if !state.enabled || !prompts_enabled {
            let mut actions = Vec::new();
            for list in self.pending.values() {
                for p in list {
                    actions.push(BossTrackerAction::DismissHud {
                        dedupe_key: p.prompt_dedupe_key.clone(),
                    });
                }
            }
            self.active.clear();
            if state.enabled {
                for game in Game::ALL {
                    self.last_seq.insert(game, state.for_game(game).seq);
                }
            } else {
                self.last_seq.clear();
            }
            return actions;
        }

        let mut actions = Vec::new();
        for game in Game::ALL {
            let gs = state.for_game(game);
            if self.last_seq.get(&game).copied() == Some(gs.seq) {
                continue;
            }
            self.last_seq.insert(game, gs.seq);
            let league = active_leagues.get(&game).cloned();
            self.on_zone_update(game, gs.zone.as_ref(), league, now, &mut actions);
        }
        actions
    }

    fn on_zone_update(
        &mut self,
        game: Game,
        zone: Option<&PlayerZone>,
        league: Option<String>,
        now: i64,
        out: &mut Vec<BossTrackerAction>,
    ) {
        match zone.and_then(match_player_zone_boss) {
            Some(matched) => self.on_enter_boss_zone(game, matched, league, now, out),
            None => self.on_leave_boss_zone(game, league, now, out),
        }
    }

    fn finalize_finished_run(
        &mut self,
        finished: ActiveBossRun,
        league: Option<String>,
        now: i64,
        out: &mut Vec<BossTrackerAction>,
    ) -> PendingBossPrompt {
        let game = finished.game;
        let duration_secs =
            u32::try_from(now.saturating_sub(finished.entered_at).max(0)).unwrap_or(u32::MAX);
        let instance_key = finished.instance_key();
        self.next_prompt_gen = self.next_prompt_gen.wrapping_add(1);
        let prompt = PendingBossPrompt {
            game,
            league,
            primary_encounter_id: finished.detection.primary_encounter_id.to_owned(),
            alternate_encounter_ids: finished
                .detection
                .alternate_encounter_ids
                .iter()
                .map(|&s| s.to_owned())
                .collect(),
            area_level: finished.area_level,
            instance_id: finished.instance_id,
            instance_seed: finished.instance_seed,
            instance_key,
            entered_at: finished.entered_at,
            duration_secs,
            created_at: now,
            prompt_dedupe_key: finished.prompt_dedupe_key,
            prompt_gen: self.next_prompt_gen,
        };
        let list = self.pending.entry(game).or_default();
        list.retain(|p| p.prompt_dedupe_key != prompt.prompt_dedupe_key);
        list.insert(0, prompt.clone());
        while list.len() > MAX_PENDING_PROMPTS_PER_GAME {
            if let Some(evicted) = list.pop() {
                out.push(BossTrackerAction::CancelPrompt {
                    dedupe_key: evicted.prompt_dedupe_key,
                });
            }
        }
        prompt
    }

    fn on_enter_boss_zone(
        &mut self,
        game: Game,
        matched: MatchedBossZone,
        league: Option<String>,
        now: i64,
        out: &mut Vec<BossTrackerAction>,
    ) {
        let MatchedBossZone {
            detection,
            area_level,
            instance_id,
            instance_seed,
        } = matched;

        // Already inside this same boss instance (e.g. AreaGenerated followed by trailing
        // Client-Safe Instance ID or AreaEntered display-name upgrade) -> refine in place.
        if let Some(cur) = self.active.get_mut(&game)
            && same_active_boss_instance(
                cur.detection.primary_encounter_id,
                cur.instance_id.as_deref(),
                cur.instance_seed.as_deref(),
                detection.primary_encounter_id,
                instance_id.as_deref(),
                instance_seed.as_deref(),
            )
        {
            cur.detection = detection;
            if cur.area_level.is_none() {
                cur.area_level = area_level;
            }
            if cur.instance_id.is_none() {
                cur.instance_id = instance_id;
            }
            if cur.instance_seed.is_none() {
                cur.instance_seed = instance_seed;
            }
            return;
        }

        // Direct boss-to-boss transition (or fast Boss A -> Hideout -> Boss B within one poll
        // tick): persist Boss A silently without popping a HUD card during Boss B.
        if let Some(prev_active) = self.active.remove(&game) {
            let prev_prompt = self.finalize_finished_run(prev_active, league, now, out);
            out.push(BossTrackerAction::PersistPending(prev_prompt));
        }

        // Re-entered an exact instance we already prompted for (e.g. died or portaled
        // out to stash) -> cancel the pending prompt and resume the original run timer!
        if let Some(list) = self.pending.get_mut(&game)
            && let Some(idx) = list.iter().position(|prev| {
                same_instance_identity(
                    prev.instance_id.as_deref(),
                    prev.instance_seed.as_deref(),
                    instance_id.as_deref(),
                    instance_seed.as_deref(),
                )
            })
        {
            let prev_pending = list.remove(idx);
            if list.is_empty() {
                self.pending.remove(&game);
            }
            out.push(BossTrackerAction::CancelPrompt {
                dedupe_key: prev_pending.prompt_dedupe_key.clone(),
            });
            // Hide any other queued HUD prompts while re-entering combat.
            if let Some(remaining) = self.pending.get(&game) {
                for other in remaining {
                    out.push(BossTrackerAction::DismissHud {
                        dedupe_key: other.prompt_dedupe_key.clone(),
                    });
                }
            }
            self.active.insert(
                game,
                ActiveBossRun {
                    game,
                    detection,
                    area_level: area_level.or(prev_pending.area_level),
                    instance_id: instance_id.or(prev_pending.instance_id),
                    instance_seed: instance_seed.or(prev_pending.instance_seed),
                    entered_at: prev_pending.entered_at,
                    prompt_dedupe_key: prev_pending.prompt_dedupe_key,
                },
            );
            return;
        }

        // Fresh boss instance: hide every visible HUD prompt during combat while preserving
        // unlogged runs in the durable queue (`desktop.db` + `EncountersView`).
        if let Some(list) = self.pending.get(&game) {
            for pending in list {
                out.push(BossTrackerAction::DismissHud {
                    dedupe_key: pending.prompt_dedupe_key.clone(),
                });
            }
        }

        self.next_prompt_seq = self.next_prompt_seq.wrapping_add(1);
        let seed_or_id = instance_id.as_deref().or(instance_seed.as_deref());
        let dedupe_key = match seed_or_id {
            Some(k) => format!("boss:{}:{k}", game.as_str()),
            None => format!(
                "boss:{}:{}:{now}:{}",
                game.as_str(),
                detection.primary_encounter_id,
                self.next_prompt_seq
            ),
        };
        self.active.insert(
            game,
            ActiveBossRun {
                game,
                detection,
                area_level,
                instance_id,
                instance_seed,
                entered_at: now,
                prompt_dedupe_key: dedupe_key,
            },
        );
    }

    fn on_leave_boss_zone(
        &mut self,
        game: Game,
        league: Option<String>,
        now: i64,
        out: &mut Vec<BossTrackerAction>,
    ) {
        // Player left an active boss arena (e.g. returned to Hideout, Town, or next map).
        let Some(finished) = self.active.remove(&game) else {
            return;
        };
        let prompt = self.finalize_finished_run(finished, league, now, out);
        out.push(BossTrackerAction::EmitPrompt(prompt));
    }
}

struct MatchedBossZone {
    detection: BossZoneDetection,
    area_level: Option<u8>,
    instance_id: Option<String>,
    instance_seed: Option<String>,
}

fn sanitize_area_level(area_level: Option<u8>) -> Option<u8> {
    area_level.filter(|&lvl| (1..=avarum_core::encounters::MAX_AREA_LEVEL).contains(&lvl))
}

fn match_player_zone_boss(zone: &PlayerZone) -> Option<MatchedBossZone> {
    let area_level = sanitize_area_level(zone.area_level);
    let detection = detect_boss_zone(zone.game, &zone.area_name, area_level).or_else(|| {
        zone.area_id
            .as_deref()
            .and_then(|id| detect_boss_zone(zone.game, id, area_level))
    })?;
    Some(MatchedBossZone {
        detection,
        area_level,
        instance_id: zone.instance_id.clone(),
        instance_seed: zone.instance_seed.clone(),
    })
}

fn same_instance_identity(
    a_id: Option<&str>,
    a_seed: Option<&str>,
    b_id: Option<&str>,
    b_seed: Option<&str>,
) -> bool {
    let id_conflict = matches!((a_id, b_id), (Some(a), Some(b)) if a != b);
    let seed_conflict = matches!((a_seed, b_seed), (Some(a), Some(b)) if a != b);
    if id_conflict || seed_conflict {
        return false;
    }
    let id_match = matches!((a_id, b_id), (Some(a), Some(b)) if a == b);
    let seed_match = matches!((a_seed, b_seed), (Some(a), Some(b)) if a == b);
    id_match || seed_match
}

fn same_active_boss_instance(
    cur_enc: &str,
    cur_id: Option<&str>,
    cur_seed: Option<&str>,
    next_enc: &str,
    next_id: Option<&str>,
    next_seed: Option<&str>,
) -> bool {
    if same_instance_identity(cur_id, cur_seed, next_id, next_seed) {
        return true;
    }
    let id_conflict = matches!((cur_id, next_id), (Some(a), Some(b)) if a != b);
    let seed_conflict = matches!((cur_seed, next_seed), (Some(a), Some(b)) if a != b);
    if id_conflict || seed_conflict {
        return false;
    }
    cur_enc == next_enc
}

/// Formats a compact run duration label (`"42s"`, `"2m 15s"`).
#[must_use]
pub fn format_run_duration(secs: u32) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem:02}s")
        }
    }
}

/// Builds a [`NotificationRequest`] carrying an interactive [`BossDropPickerPayload`]
/// populated from `board`. When `include_prices` is `false` (for example, when rendering
/// a cross-league or cached fallback board), drop prices are omitted while preserving
/// boss names, drop options, and cached icons.
#[must_use]
pub fn build_boss_prompt_notification(
    prompt: &PendingBossPrompt,
    league: &str,
    board: Option<&EncountersBoard>,
    price_index: Option<&PriceIndexLookup>,
    include_prices: bool,
) -> Option<NotificationRequest> {
    let board = board?;
    let mut encounter_ids: Vec<&str> = vec![prompt.primary_encounter_id.as_str()];
    for alt in &prompt.alternate_encounter_ids {
        encounter_ids.push(alt.as_str());
    }

    let mut variants = Vec::with_capacity(encounter_ids.len());
    let mut primary_boss_icon: Option<String> = None;
    for enc_id in encounter_ids {
        if let Some(row) = board.bosses.iter().find(|r| r.id == enc_id) {
            if variants.is_empty() {
                primary_boss_icon = row.entry_items.iter().find_map(|e| {
                    e.icon_file
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .or_else(|| price_index.and_then(|idx| idx.lookup_icon_by_name(&e.name)))
                        .map(str::to_owned)
                });
            }
            let base_unit = &board.base_unit;
            let div_rate = board.divine_rate;
            let drops = row
                .drops
                .iter()
                .map(|d| {
                    let price_label = include_prices.then_some(()).and_then(|()| {
                        d.unit_value.map(|v| {
                            let (amt, unit, _) = format_dual_price_parts(v, base_unit, div_rate);
                            format!("{amt}{unit}")
                        })
                    });
                    let icon_file = d
                        .icon_file
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .or_else(|| price_index.and_then(|idx| idx.lookup_icon_by_name(&d.name)))
                        .map(str::to_owned);
                    BossDropOption {
                        item_name: d.name.clone(),
                        price_label,
                        icon_file,
                    }
                })
                .collect();
            variants.push(BossPickerVariant {
                encounter_id: row.id.clone(),
                boss_name: row.name.clone(),
                prompt_mode: row.prompt_mode,
                drops,
            });
        }
    }

    let primary = variants.first()?;
    let title = format!("{} · Log drop", primary.boss_name);
    let mut summary_parts = vec![league.to_owned()];
    if let Some(lvl) = prompt.area_level {
        summary_parts.push(format!("L{lvl}"));
    }
    if prompt.duration_secs > 0 {
        summary_parts.push(format_run_duration(prompt.duration_secs));
    }
    let summary = summary_parts.join(" · ");

    let picker = BossDropPickerPayload {
        game: prompt.game,
        league: league.to_owned(),
        instance_key: prompt.instance_key.clone(),
        prompt_dedupe_key: Some(prompt.prompt_dedupe_key.clone()),
        prompt_gen: prompt.prompt_gen,
        area_level: prompt.area_level,
        duration_secs: (prompt.duration_secs > 0).then_some(prompt.duration_secs),
        variants,
    };

    let mut req = NotificationRequest::interactive(
        NotificationCategory::Bosses,
        NotificationSeverity::Opportunity,
        title,
    )
    .with_tag("Boss")
    .with_summary(summary)
    .with_boss_picker(picker)
    .with_ttl(Duration::ZERO)
    .with_dedupe(prompt.prompt_dedupe_key.clone(), Duration::ZERO)
    .ephemeral();
    if let Some(icon) = primary_boss_icon {
        req = req.with_icon(icon);
    }
    Some(req)
}

/// Shared reactive handle provided via Dioxus context so `EncountersView` can surface
/// quiet live boss-tracking status and pending drop prompts.
#[derive(Clone, Copy, PartialEq)]
pub struct BossTrackerHandle {
    /// Active boss currently being fought per game.
    pub active_runs: Signal<HashMap<Game, ActiveBossRun>>,
    /// Completed bosses awaiting drop selection per game (newest first; persisted in `desktop.db`).
    pub pending_prompts: Signal<HashMap<Game, Vec<PendingBossPrompt>>>,
    /// Mirrors `boss_prompts_active(cfg, api_client)` (Client.txt enabled, boss prompts on, and authenticated).
    prompts_enabled: Signal<bool>,
    /// Prompt deduplication keys currently submitting to the Avarum API server.
    submitting_keys: Signal<HashSet<String>>,
    clear_tx: Signal<mpsc::UnboundedSender<(Game, String, Option<u64>)>>,
}

impl BossTrackerHandle {
    /// Returns the currently active boss run for `game`.
    #[must_use]
    pub fn active_for(&self, game: Game) -> Option<ActiveBossRun> {
        if !*self.prompts_enabled.read() {
            return None;
        }
        self.active_runs.read().get(&game).cloned()
    }

    /// Returns all pending post-boss drop prompts for `game` ordered newest first.
    #[must_use]
    pub fn pending_all_for(&self, game: Game) -> Vec<PendingBossPrompt> {
        if !*self.prompts_enabled.read() {
            return Vec::new();
        }
        self.pending_prompts
            .read()
            .get(&game)
            .cloned()
            .unwrap_or_default()
    }

    /// Returns `true` while a drop submission for `prompt_dedupe_key` is in flight.
    #[must_use]
    pub fn is_submitting(&self, prompt_dedupe_key: &str) -> bool {
        self.submitting_keys.read().contains(prompt_dedupe_key)
    }

    /// Clears a specific pending prompt for `game` (for example after dismissing it) and deletes
    /// it from `desktop.db`.
    pub fn clear_pending_for(&self, game: Game, prompt_dedupe_key: &str, prompt_gen: u64) {
        remove_pending_prompt_from_signal(
            self.pending_prompts,
            game,
            prompt_dedupe_key,
            prompt_gen,
        );
        let _ = self
            .clear_tx
            .peek()
            .send((game, prompt_dedupe_key.to_owned(), Some(prompt_gen)));
    }
}

fn remove_pending_prompt_from_signal(
    mut sig: Signal<HashMap<Game, Vec<PendingBossPrompt>>>,
    game: Game,
    prompt_dedupe_key: &str,
    prompt_gen: u64,
) {
    let has_match = sig.peek().get(&game).is_some_and(|list| {
        list.iter()
            .any(|p| p.prompt_dedupe_key == prompt_dedupe_key && p.prompt_gen == prompt_gen)
    });
    if has_match {
        let mut guard = sig.write();
        if let Some(list) = guard.get_mut(&game) {
            list.retain(|p| {
                !(p.prompt_dedupe_key == prompt_dedupe_key && p.prompt_gen == prompt_gen)
            });
            if list.is_empty() {
                guard.remove(&game);
            }
        }
    }
}

fn sync_tracker_signals(
    machine: &BossTrackerMachine,
    mut active_runs: Signal<HashMap<Game, ActiveBossRun>>,
    mut pending_prompts: Signal<HashMap<Game, Vec<PendingBossPrompt>>>,
) {
    let mut next_active = HashMap::new();
    let mut next_pending = HashMap::new();
    for g in Game::ALL {
        if let Some(a) = machine.active_run(g) {
            next_active.insert(g, a.clone());
        }
        let list = machine.pending_prompts_for(g);
        if !list.is_empty() {
            next_pending.insert(g, list.to_vec());
        }
    }
    if *active_runs.peek() != next_active {
        active_runs.set(next_active);
    }
    if *pending_prompts.peek() != next_pending {
        pending_prompts.set(next_pending);
    }
}

fn boss_prompts_active(cfg: &AppConfig, api_client: Option<&ApiClient>) -> bool {
    cfg.client_log.enabled
        && cfg.client_log.boss_drop_prompts
        && api_client.is_some_and(ApiClient::is_authenticated)
}

/// Starts the background automatic boss entry/exit tracker and notification callback
/// handler, providing [`BossTrackerHandle`] via Dioxus context.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub fn use_boss_tracker(
    cfg: Signal<AppConfig>,
    leagues: Signal<Vec<LeagueInfo>>,
    api_client: Option<ApiClient>,
    client_log_rx: watch::Receiver<ClientLogState>,
    notif_bus: &NotificationBus,
    mut encounters_rev: Signal<u64>,
    db_ctx: DesktopDbContext,
    shutdown_tx: watch::Sender<bool>,
) -> BossTrackerHandle {
    let notif_bus = *notif_bus;
    let sessions_ctx = use_signal(try_use_context::<crate::sessions::SessionsHandle>);
    let mut api_sig = use_signal(|| api_client.clone());
    if *api_sig.peek() != api_client {
        api_sig.set(api_client);
    }
    let active_runs = use_signal(HashMap::<Game, ActiveBossRun>::new);
    let pending_prompts = use_signal(HashMap::<Game, Vec<PendingBossPrompt>>::new);
    let mut prompts_enabled_sig = use_signal(|| {
        let c = cfg.peek();
        boss_prompts_active(&c, api_sig.peek().as_ref())
    });
    let mut submitting_keys = use_signal(HashSet::<String>::new);
    let (clear_tx_raw, clear_rx_slot) = use_hook(|| {
        let (tx, rx) = mpsc::unbounded_channel::<(Game, String, Option<u64>)>();
        (tx, Rc::new(RefCell::new(Some(rx))))
    });
    let clear_tx_sig = use_signal(move || clear_tx_raw);

    // Hide active HUD prompts when Client.txt, Boss Drop Prompts, or API authentication
    // are disabled in Settings (durable rows remain in `desktop.db` if re-enabled).
    let notif_sender_for_toggle = notif_bus.sender();
    use_effect(move || {
        let c = cfg();
        let cur_api = api_sig();
        let enabled = boss_prompts_active(&c, cur_api.as_ref());
        if *prompts_enabled_sig.peek() != enabled {
            prompts_enabled_sig.set(enabled);
        }
        if !enabled {
            let keys: Vec<String> = pending_prompts
                .peek()
                .values()
                .flat_map(|list| list.iter().map(|p| p.prompt_dedupe_key.clone()))
                .collect();
            for dk in keys {
                notif_sender_for_toggle.dismiss_by_dedupe_key(dk);
            }
        }
    });
    // Retain the last successfully fetched `EncountersBoard` per game so transient
    // API blips after a boss kill still emit the HUD picker (without stale prices).
    let mut last_boards = use_signal(HashMap::<Game, EncountersBoard>::new);

    // Resolve active league per game: user's last selected league (if still available) or busiest league.
    let (leagues_tx, leagues_rx) = use_hook(|| watch::channel(HashMap::<Game, String>::new()));
    let leagues_tx_sync = leagues_tx.clone();
    use_effect(move || {
        let cur_cfg = cfg();
        let all_leagues = leagues();
        let mut map = HashMap::<Game, String>::new();
        for game in Game::ALL {
            let game_leagues: Vec<&LeagueInfo> =
                all_leagues.iter().filter(|l| l.game == game).collect();
            let chosen = cur_cfg
                .last_leagues
                .get(&game)
                .filter(|name| {
                    !name.trim().is_empty()
                        && (game_leagues.is_empty()
                            || game_leagues.iter().any(|l| l.name == **name))
                })
                .cloned()
                .or_else(|| game_leagues.first().map(|l| l.name.clone()));
            if let Some(name) = chosen {
                map.insert(game, name);
            }
        }
        if *leagues_tx_sync.borrow() != map {
            let _ = leagues_tx_sync.send(map);
        }
    });

    // Background zone-transition watcher emitting & cancelling boss drop notifications.
    let notif_sender = notif_bus.sender();
    let shutdown_for_watch = shutdown_tx.clone();
    let leagues_rx_watch = leagues_rx.clone();
    let db_for_watch = db_ctx.db;
    use_future(move || {
        let mut log_rx = client_log_rx.clone();
        let mut shutdown_rx = shutdown_for_watch.subscribe();
        let leagues_rx = leagues_rx_watch.clone();
        let sender = notif_sender.clone();
        let clear_rx = clear_rx_slot.borrow_mut().take();
        let db = db_for_watch.clone();
        async move {
            let Some(mut clear_rx) = clear_rx else {
                return;
            };
            let mut machine = BossTrackerMachine::default();
            if let Some(ref db_handle) = db
                && let Ok(saved) = db_handle.load_all_pending_boss_prompts().await
                && !saved.is_empty()
            {
                machine.hydrate_pending(saved);
                sync_tracker_signals(&machine, active_runs, pending_prompts);
            }
            machine.seed_from_state(&log_rx.borrow());

            loop {
                tokio::select! {
                    changed = log_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    cleared = clear_rx.recv() => {
                        let Some((game, dedupe_key, prompt_gen)) = cleared else {
                            return;
                        };
                        if let Some(removed) = machine.clear_pending(game, &dedupe_key, prompt_gen) {
                            sender.dismiss_by_dedupe_key(removed.prompt_dedupe_key.clone());
                            if let Some(ref db_handle) = db {
                                db_handle.enqueue_write(DbWriteOp::DeletePendingBossPrompt(
                                    removed.prompt_dedupe_key,
                                ));
                            }
                            sync_tracker_signals(&machine, active_runs, pending_prompts);
                        }
                        continue;
                    }
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            return;
                        }
                        continue;
                    }
                }

                if *shutdown_rx.borrow() {
                    return;
                }

                // Drain any queued UI/callback clears before advancing the state machine so
                // an already-logged or dismissed prompt cannot resurrect during a log tick.
                while let Ok((game, dedupe_key, prompt_gen)) = clear_rx.try_recv() {
                    if let Some(removed) = machine.clear_pending(game, &dedupe_key, prompt_gen) {
                        sender.dismiss_by_dedupe_key(removed.prompt_dedupe_key.clone());
                        if let Some(ref db_handle) = db {
                            db_handle.enqueue_write(DbWriteOp::DeletePendingBossPrompt(
                                removed.prompt_dedupe_key,
                            ));
                        }
                    }
                }

                let prompts_enabled = {
                    let c = cfg.peek();
                    boss_prompts_active(&c, api_sig.peek().as_ref())
                };

                let log_snap = log_rx.borrow().clone();
                let leagues = leagues_rx.borrow().clone();
                let now = Utc::now().timestamp();
                let actions = machine.on_log_state(&log_snap, &leagues, prompts_enabled, now);

                // Sync reactive UI snapshots for EncountersView.
                sync_tracker_signals(&machine, active_runs, pending_prompts);

                for action in actions {
                    match action {
                        BossTrackerAction::DismissHud { dedupe_key } => {
                            sender.dismiss_by_dedupe_key(dedupe_key);
                        }
                        BossTrackerAction::CancelPrompt { dedupe_key } => {
                            sender.dismiss_by_dedupe_key(dedupe_key.clone());
                            if let Some(ref db_handle) = db {
                                db_handle
                                    .enqueue_write(DbWriteOp::DeletePendingBossPrompt(dedupe_key));
                            }
                        }
                        BossTrackerAction::PersistPending(prompt) => {
                            if let Some(ref db_handle) = db {
                                db_handle.enqueue_write(DbWriteOp::UpsertPendingBossPrompt(
                                    prompt.to_record(),
                                ));
                            }
                        }
                        BossTrackerAction::EmitPrompt(prompt) => {
                            if let Some(ref db_handle) = db {
                                db_handle.enqueue_write(DbWriteOp::UpsertPendingBossPrompt(
                                    prompt.to_record(),
                                ));
                            }
                            let Some(league) = prompt
                                .league
                                .clone()
                                .or_else(|| leagues.get(&prompt.game).cloned())
                                .filter(|s| !s.trim().is_empty())
                            else {
                                continue;
                            };

                            let api_opt = api_sig.peek().clone();
                            let sender_async = sender.clone();
                            spawn(async move {
                                let (board, include_prices) = if let Some(api) = api_opt {
                                    if let Ok(fresh) = api.encounters(prompt.game, &league).await {
                                        last_boards.write().insert(prompt.game, fresh.clone());
                                        (Some(fresh), true)
                                    } else {
                                        (last_boards.peek().get(&prompt.game).cloned(), false)
                                    }
                                } else {
                                    (last_boards.peek().get(&prompt.game).cloned(), false)
                                };
                                // Re-verify prompt is still latest, not in combat, and enabled
                                // after the async board fetch so entering another boss or
                                // disabling prompts mid-flight never pops a stale HUD mid-fight.
                                let still_enabled = {
                                    let c = cfg.peek();
                                    boss_prompts_active(&c, api_sig.peek().as_ref())
                                };
                                let in_combat = active_runs.peek().contains_key(&prompt.game);
                                let still_latest = pending_prompts
                                    .peek()
                                    .get(&prompt.game)
                                    .and_then(|list| list.first())
                                    .is_some_and(|p| {
                                        p.prompt_dedupe_key == prompt.prompt_dedupe_key
                                            && p.prompt_gen == prompt.prompt_gen
                                    });
                                let cached_price_index =
                                    sessions_ctx.peek().as_ref().and_then(|s| {
                                        s.price_index.peek().clone().filter(|c| {
                                            let r = c.response();
                                            r.game == prompt.game && r.league == league
                                        })
                                    });
                                if still_enabled
                                    && !in_combat
                                    && still_latest
                                    && let Some(req) = build_boss_prompt_notification(
                                        &prompt,
                                        &league,
                                        board.as_ref(),
                                        cached_price_index
                                            .as_ref()
                                            .map(crate::sessions::CachedPriceIndex::lookup),
                                        include_prices,
                                    )
                                {
                                    sender_async.emit(req);
                                }
                            });
                        }
                    }
                }
            }
        }
    });

    // Background callback handler for HUD/in-app `boss_drop_log` and `boss_drop_undo` clicks.
    let sender_for_cb = notif_bus.sender();
    let shutdown_for_cb = shutdown_tx;
    use_future(move || {
        let mut rx = notif_bus.subscribe_events();
        let mut shutdown_rx = shutdown_for_cb.subscribe();
        let sender = sender_for_cb.clone();
        async move {
            loop {
                let evt = tokio::select! {
                    res = rx.recv() => match res {
                        Ok(ev) => ev,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    },
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            return;
                        }
                        continue;
                    }
                };

                let (action_id, payload) = match evt {
                    NotificationEvent::ActionInvoked {
                        action_id, payload, ..
                    } => (action_id, payload),
                    NotificationEvent::Dismissed {
                        dedupe_key: Some(dk),
                        ..
                    } => {
                        // User clicked `Skip` or `X` on the HUD or in-app boss picker:
                        // clear matching pending prompt across EncountersView and the state machine.
                        let matching: Vec<(Game, u64)> = pending_prompts
                            .peek()
                            .iter()
                            .flat_map(|(g, list)| {
                                list.iter()
                                    .filter(|p| p.prompt_dedupe_key == dk)
                                    .map(|p| (*g, p.prompt_gen))
                            })
                            .collect();
                        for (g, pgen) in matching {
                            remove_pending_prompt_from_signal(pending_prompts, g, &dk, pgen);
                            let _ = clear_tx_sig.peek().send((g, dk.clone(), Some(pgen)));
                        }
                        continue;
                    }
                    NotificationEvent::Dismissed {
                        dedupe_key: None, ..
                    } => continue,
                };

                if action_id == BOSS_DROP_LOG_ACTION_ID {
                    let Ok(sub) = serde_json::from_str::<BossDropPickerSubmission>(&payload) else {
                        continue;
                    };
                    let flight_key = sub
                        .prompt_dedupe_key
                        .clone()
                        .unwrap_or_else(|| format!("{}:{}", sub.game.as_str(), sub.encounter_id));
                    if submitting_keys.peek().contains(&flight_key) {
                        continue;
                    }
                    let Some(api) = api_sig.peek().clone() else {
                        sender.emit(
                            NotificationRequest::click_through(
                                NotificationCategory::Bosses,
                                NotificationSeverity::Warning,
                                "Server unavailable",
                            )
                            .with_summary("Avarum server is unavailable to record boss drops.")
                            .ephemeral(),
                        );
                        continue;
                    };
                    if !api.is_authenticated() {
                        sender.emit(
                            NotificationRequest::click_through(
                                NotificationCategory::Bosses,
                                NotificationSeverity::Warning,
                                "Unavailable",
                            )
                            .with_summary("Boss drop logging is unavailable on public connections.")
                            .ephemeral(),
                        );
                        continue;
                    }

                    submitting_keys.write().insert(flight_key.clone());
                    let req = CreateDropSubmissionRequest {
                        encounter_id: sub.encounter_id.clone(),
                        drops: sub
                            .drops
                            .iter()
                            .map(|name| DropSubmissionItem {
                                item_name: name.clone(),
                                quantity: 1,
                            })
                            .collect(),
                        instance_key: sub.instance_key.clone(),
                        area_level: sanitize_area_level(sub.area_level),
                        duration_secs: sub.duration_secs,
                        entry_cost_override: None,
                        notes: None,
                    };
                    let sender_done = sender.clone();
                    spawn(async move {
                        let result = api
                            .create_drop_submission(sub.game, &sub.league, &req)
                            .await;
                        submitting_keys.write().remove(&flight_key);
                        match result {
                            Ok(record) => {
                                if let Some(ref dk) = sub.prompt_dedupe_key {
                                    remove_pending_prompt_from_signal(
                                        pending_prompts,
                                        sub.game,
                                        dk,
                                        sub.prompt_gen,
                                    );
                                    let _ = clear_tx_sig.peek().send((
                                        sub.game,
                                        dk.clone(),
                                        Some(sub.prompt_gen),
                                    ));
                                    sender_done.dismiss_by_dedupe_key(dk.clone());
                                }
                                let next_rev = encounters_rev.peek().wrapping_add(1);
                                encounters_rev.set(next_rev);

                                let drop_summary = if sub.drops.is_empty() {
                                    "Nothing".to_owned()
                                } else {
                                    sub.drops.join(", ")
                                };
                                let undo_payload = BossDropUndoPayload {
                                    game: sub.game,
                                    league: sub.league.clone(),
                                    submission_id: record.id,
                                    boss_name: sub.boss_name.clone(),
                                };
                                let mut toast = NotificationRequest::interactive(
                                    NotificationCategory::Bosses,
                                    NotificationSeverity::Info,
                                    format!("Logged · {}", sub.boss_name),
                                )
                                .with_tag("Boss")
                                .with_summary(drop_summary)
                                .with_ttl(Duration::from_secs(7))
                                .with_dedupe(format!("boss-undo:{}", record.id), Duration::ZERO)
                                .ephemeral();
                                if let Ok(json) = serde_json::to_string(&undo_payload) {
                                    toast = toast.with_action(
                                        NotificationAction::callback(
                                            BOSS_DROP_UNDO_ACTION_ID,
                                            "Undo",
                                            json,
                                            NotificationActionStyle::Secondary,
                                        )
                                        .with_dismiss_on_click(false),
                                    );
                                }
                                sender_done.emit(toast);
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "failed to log boss drop from HUD");
                                sender_done.emit(
                                    NotificationRequest::click_through(
                                        NotificationCategory::Bosses,
                                        NotificationSeverity::Warning,
                                        "Could not log boss drop",
                                    )
                                    .with_summary(err.user_message())
                                    .ephemeral(),
                                );
                            }
                        }
                    });
                } else if action_id == BOSS_DROP_UNDO_ACTION_ID {
                    let Ok(undo) = serde_json::from_str::<BossDropUndoPayload>(&payload) else {
                        continue;
                    };
                    let undo_key = format!("boss-undo:{}", undo.submission_id);
                    if submitting_keys.peek().contains(&undo_key) {
                        continue;
                    }
                    let Some(api) = api_sig.peek().clone().filter(ApiClient::is_authenticated)
                    else {
                        continue;
                    };
                    submitting_keys.write().insert(undo_key.clone());
                    let sender_done = sender.clone();
                    spawn(async move {
                        let result = api
                            .retract_drop_submission(
                                undo.game,
                                &undo.league,
                                undo.submission_id,
                                Some("undo"),
                            )
                            .await;
                        submitting_keys.write().remove(&undo_key);
                        match result {
                            Ok(()) => {
                                sender_done.dismiss_by_dedupe_key(undo_key);
                                let next_rev = encounters_rev.peek().wrapping_add(1);
                                encounters_rev.set(next_rev);
                                sender_done.emit(
                                    NotificationRequest::click_through(
                                        NotificationCategory::Bosses,
                                        NotificationSeverity::Info,
                                        format!("Undid · {}", undo.boss_name),
                                    )
                                    .with_tag("Boss")
                                    .with_ttl(Duration::from_secs(4))
                                    .ephemeral(),
                                );
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "failed to undo boss drop");
                                sender_done.emit(
                                    NotificationRequest::click_through(
                                        NotificationCategory::Bosses,
                                        NotificationSeverity::Warning,
                                        "Could not undo boss run",
                                    )
                                    .with_summary(err.user_message())
                                    .ephemeral(),
                                );
                            }
                        }
                    });
                }
            }
        }
    });

    let handle = BossTrackerHandle {
        active_runs,
        pending_prompts,
        prompts_enabled: prompts_enabled_sig,
        submitting_keys,
        clear_tx: clear_tx_sig,
    };
    use_context_provider(|| handle);
    handle
}

#[cfg(test)]
mod tests {
    use crate::client_log::{ClientLogState, LogEvent, apply_log_event};

    use super::*;

    fn leagues_map() -> HashMap<Game, String> {
        HashMap::from([
            (Game::Poe1, "Keepers".to_owned()),
            (Game::Poe2, "Dawn".to_owned()),
        ])
    }

    #[test]
    fn detects_boss_entry_exit_and_cancels_prompt_on_same_instance_reentry() {
        let mut log = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let mut tracker = BossTrackerMachine::default();
        let leagues = leagues_map();

        // Enter Uber Eater (AreaGenerated + AreaEntered in PoE 1).
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaGenerated {
                area_id: "MapWorldsPrimordialBoss1".to_owned(),
                area_level: 85,
                seed: Some(777),
            },
        );
        let actions = tracker.on_log_state(&log, &leagues, true, 1_000);
        assert!(
            actions.is_empty(),
            "entering boss must not pop up mid-fight"
        );
        assert_eq!(
            tracker
                .active_run(Game::Poe1)
                .map(|r| r.detection.primary_encounter_id),
            Some("poe1-uber-eater")
        );

        // Display-name upgrade keeps same run timer.
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaEntered {
                area_name: "Absence of Symmetry and Harmony".to_owned(),
            },
        );
        assert_eq!(
            tracker.on_log_state(&log, &leagues, true, 1_002),
            [],
            "display-name upgrade inside the same boss must not emit actions"
        );
        assert_eq!(tracker.active_run(Game::Poe1).unwrap().entered_at, 1_000);

        // Portal out to Hideout -> emits interactive boss drop prompt!
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaEntered {
                area_name: "Coastal Hideout".to_owned(),
            },
        );
        let leave_actions = tracker.on_log_state(&log, &leagues, true, 1_045);
        assert_eq!(leave_actions.len(), 1);
        let BossTrackerAction::EmitPrompt(prompt) = &leave_actions[0] else {
            panic!("expected EmitPrompt");
        };
        assert_eq!(prompt.primary_encounter_id, "poe1-uber-eater");
        assert_eq!(prompt.area_level, Some(85));
        assert_eq!(prompt.duration_secs, 45);
        assert_eq!(
            prompt.instance_key.as_deref(),
            Some("MapWorldsPrimordialBoss1:777")
        );
        let dedupe_key = prompt.prompt_dedupe_key.clone();

        // Re-enter the EXACT same instance (e.g. died or went back for loot) -> cancels prompt!
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaGenerated {
                area_id: "MapWorldsPrimordialBoss1".to_owned(),
                area_level: 85,
                seed: Some(777),
            },
        );
        let reentry_actions = tracker.on_log_state(&log, &leagues, true, 1_060);
        assert_eq!(
            reentry_actions,
            vec![BossTrackerAction::CancelPrompt {
                dedupe_key: dedupe_key.clone()
            }]
        );
        assert_eq!(tracker.active_run(Game::Poe1).unwrap().entered_at, 1_000);

        // Leave again -> emits prompt again with cumulative duration (80s).
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaEntered {
                area_name: "Coastal Hideout".to_owned(),
            },
        );
        let leave2 = tracker.on_log_state(&log, &leagues, true, 1_080);
        assert_eq!(leave2.len(), 1);
        let BossTrackerAction::EmitPrompt(prompt2) = &leave2[0] else {
            panic!("expected second EmitPrompt");
        };
        assert_eq!(prompt2.duration_secs, 80);
        assert_eq!(prompt2.prompt_dedupe_key, dedupe_key);
    }

    fn sample_shaper_prompt() -> PendingBossPrompt {
        PendingBossPrompt {
            game: Game::Poe1,
            league: Some("Keepers".to_owned()),
            primary_encounter_id: "poe1-shaper".to_owned(),
            alternate_encounter_ids: vec!["poe1-uber-elder".to_owned()],
            area_level: Some(84),
            instance_id: None,
            instance_seed: Some("MapWorldsShapersRealm:12".to_owned()),
            instance_key: Some("MapWorldsShapersRealm:12".to_owned()),
            entered_at: 100,
            duration_secs: 95,
            created_at: 195,
            prompt_dedupe_key: "boss:poe1:MapWorldsShapersRealm:12".to_owned(),
            prompt_gen: 1,
        }
    }

    fn sample_shaper_board() -> EncountersBoard {
        use avarum_core::encounters::{
            BossDropRow, BossEncounterRow, DropPromptMode, EncounterCategory, TrialOfChaosSection,
        };

        EncountersBoard {
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            fetched_at: Some(1_700_000_000),
            bosses: vec![
                BossEncounterRow {
                    id: "poe1-shaper".to_owned(),
                    name: "The Shaper".to_owned(),
                    category: EncounterCategory::Pinnacle,
                    prompt_mode: DropPromptMode::SinglePick,
                    entry_items: Vec::new(),
                    entry_cost: Some(80.0),
                    drops: vec![BossDropRow {
                        name: "Dying Sun".to_owned(),
                        icon_file: None,
                        unit_value: Some(120.0),
                        listings: Some(30),
                        prior_rate: 0.2,
                        logged_hits: 0,
                        logged_qty: 0,
                        logged_rate: None,
                        blended_rate: 0.2,
                        from_exchange: false,
                        market_id: None,
                        thin: false,
                    }],
                    logged_runs: 0,
                    metrics_priors: None,
                    metrics_logged: None,
                    metrics_blended: None,
                    thin: false,
                },
                BossEncounterRow {
                    id: "poe1-uber-elder".to_owned(),
                    name: "Uber Elder".to_owned(),
                    category: EncounterCategory::Pinnacle,
                    prompt_mode: DropPromptMode::SinglePick,
                    entry_items: Vec::new(),
                    entry_cost: Some(160.0),
                    drops: vec![BossDropRow {
                        name: "Watcher's Eye".to_owned(),
                        icon_file: None,
                        unit_value: Some(450.0),
                        listings: Some(25),
                        prior_rate: 0.25,
                        logged_hits: 0,
                        logged_qty: 0,
                        logged_rate: None,
                        blended_rate: 0.25,
                        from_exchange: false,
                        market_id: None,
                        thin: false,
                    }],
                    logged_runs: 0,
                    metrics_priors: None,
                    metrics_logged: None,
                    metrics_blended: None,
                    thin: false,
                },
            ],
            default_barya_cost: None,
            sekhemas: Vec::new(),
            chaos: TrialOfChaosSection::default(),
        }
    }

    #[test]
    fn shaper_realm_prompt_includes_both_shaper_and_uber_elder_variants() {
        let prompt = sample_shaper_prompt();
        let board = sample_shaper_board();
        let req = build_boss_prompt_notification(&prompt, "Keepers", Some(&board), None, true)
            .expect("prompt");
        let picker = req.boss_picker.expect("picker");
        assert_eq!(picker.variants.len(), 2);
        assert_eq!(picker.variants[0].encounter_id, "poe1-shaper");
        assert_eq!(picker.variants[0].boss_name, "The Shaper");
        assert_eq!(picker.variants[0].drops.len(), 1);
        assert!(picker.variants[0].drops[0].price_label.is_some());
        assert_eq!(picker.variants[1].encounter_id, "poe1-uber-elder");
        assert_eq!(picker.variants[1].boss_name, "Uber Elder");
        assert_eq!(picker.variants[1].drops.len(), 1);
        assert!(picker.variants[1].drops[0].price_label.is_some());
        assert_eq!(picker.area_level, Some(84));
        assert_eq!(req.summary.as_deref(), Some("Keepers · L84 · 1m 35s"));
        assert_eq!(
            picker.prompt_dedupe_key.as_deref(),
            Some("boss:poe1:MapWorldsShapersRealm:12")
        );
    }

    #[test]
    fn boss_prompt_notification_without_prices_keeps_drops_and_clears_price_labels() {
        let prompt = sample_shaper_prompt();
        let board = sample_shaper_board();
        let no_prices =
            build_boss_prompt_notification(&prompt, "OtherLeague", Some(&board), None, false)
                .expect("cross-league prompt still renders without prices");
        let no_prices_picker = no_prices.boss_picker.expect("picker");
        assert_eq!(no_prices_picker.variants.len(), 2);
        assert_eq!(no_prices_picker.variants[0].drops[0].item_name, "Dying Sun");
        assert!(no_prices_picker.variants[0].drops[0].price_label.is_none());
        assert!(no_prices_picker.variants[1].drops[0].price_label.is_none());
    }

    #[test]
    fn boss_prompt_notification_returns_none_without_board() {
        let prompt = sample_shaper_prompt();
        assert!(build_boss_prompt_notification(&prompt, "Keepers", None, None, true).is_none());
    }

    #[test]
    fn boss_prompt_notification_falls_back_to_price_index_for_missing_drop_icons() {
        use avarum_core::price_check::{
            PriceIndexEntry, PriceIndexResponse, unique_base_lookup_key,
        };
        let prompt = sample_shaper_prompt();
        let mut board = sample_shaper_board();
        board.bosses[0].drops[0].icon_file = None;
        let idx = PriceIndexLookup::from_response(PriceIndexResponse {
            game: Game::Poe1,
            league: "Keepers".to_owned(),
            base_unit: "c".to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: None,
            exchange_updated_at: None,
            ninja_updated_at: None,
            entries: vec![PriceIndexEntry {
                lookup_key: unique_base_lookup_key("Dying Sun", "Ruby Flask", 0, false),
                display_name: "Dying Sun".to_owned(),
                base_type: Some("Ruby Flask".to_owned()),
                variant: None,
                category: "UniqueFlask".to_owned(),
                links: None,
                corrupted: false,
                gem_level: None,
                gem_quality: None,
                item_level: None,
                icon_file: Some("dying_sun.png".to_owned()),
                base_value: Some(450.0),
                divine_value: Some(3.0),
                exchange_buy: None,
                exchange_sell: None,
                listings: Some(80),
                volume_24h: None,
                change_24h: None,
                sparkline_48h: Vec::new(),
                market_id: None,
                stale: false,
                profit_hooks: Vec::new(),
            }],
        });

        let req =
            build_boss_prompt_notification(&prompt, "Keepers", Some(&board), Some(&idx), true)
                .expect("prompt");
        let picker = req.boss_picker.expect("picker");
        assert_eq!(
            picker.variants[0].drops[0].icon_file.as_deref(),
            Some("dying_sun.png")
        );
    }

    #[test]
    fn trailing_client_safe_instance_id_preserves_active_run_and_reentry_cancel() {
        let mut log = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let mut tracker = BossTrackerMachine::default();
        let leagues = leagues_map();

        // AreaGenerated gives seed, then trailing InstanceId arrives for the same MavenHub fight.
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaGenerated {
                area_id: "MavenHub".to_owned(),
                area_level: 85,
                seed: Some(9001),
            },
        );
        assert_eq!(tracker.on_log_state(&log, &leagues, true, 2_000), []);
        assert_eq!(
            tracker
                .active_run(Game::Poe1)
                .map(|r| r.detection.primary_encounter_id),
            Some("poe1-uber-maven")
        );

        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::InstanceId("cid-maven-9001".to_owned()),
        );
        assert_eq!(tracker.on_log_state(&log, &leagues, true, 2_001), []);
        let active = tracker.active_run(Game::Poe1).expect("active uber maven");
        assert_eq!(active.entered_at, 2_000);
        assert_eq!(active.instance_id.as_deref(), Some("cid-maven-9001"));
        assert_eq!(active.instance_seed.as_deref(), Some("MavenHub:9001"));

        // Portal out -> emits prompt with Client-Safe Instance ID as instance_key.
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaEntered {
                area_name: "Coastal Hideout".to_owned(),
            },
        );
        let leave = tracker.on_log_state(&log, &leagues, true, 2_050);
        assert_eq!(leave.len(), 1);
        let BossTrackerAction::EmitPrompt(prompt) = &leave[0] else {
            panic!("expected EmitPrompt");
        };
        assert_eq!(prompt.instance_key.as_deref(), Some("cid-maven-9001"));
        let dedupe_key = prompt.prompt_dedupe_key.clone();

        // Re-enter via AreaGenerated (seed arrives BEFORE trailing InstanceId) -> still cancels!
        apply_log_event(
            &mut log,
            Game::Poe1,
            &LogEvent::AreaGenerated {
                area_id: "MavenHub".to_owned(),
                area_level: 85,
                seed: Some(9001),
            },
        );
        assert_eq!(
            tracker.on_log_state(&log, &leagues, true, 2_060),
            vec![BossTrackerAction::CancelPrompt { dedupe_key }]
        );
        assert_eq!(tracker.active_run(Game::Poe1).unwrap().entered_at, 2_000);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn poe2_back_to_back_citadel_and_monolith_preserve_area_level_and_queue() {
        let mut log = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let mut tracker = BossTrackerMachine::default();
        let leagues = leagues_map();

        // Enter PoE 2 Stone Citadel (level 74) with Client-Safe Instance ID.
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapUberBoss_StoneCitadel_Quest".to_owned(),
                area_level: 74,
                seed: Some(101),
            },
        );
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::InstanceId("cid-stone-1".to_owned()),
        );
        assert_eq!(tracker.on_log_state(&log, &leagues, true, 5_000), []);
        let active_citadel = tracker.active_run(Game::Poe2).expect("active citadel");
        assert_eq!(
            active_citadel.detection.primary_encounter_id,
            "poe2-stone-citadel"
        );
        assert_eq!(active_citadel.area_level, Some(74));

        // Return to Hideout -> emits Stone Citadel prompt with area_level 74.
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(202),
            },
        );
        let leave1 = tracker.on_log_state(&log, &leagues, true, 5_120);
        assert_eq!(leave1.len(), 1);
        let BossTrackerAction::EmitPrompt(citadel_prompt) = &leave1[0] else {
            panic!("expected citadel EmitPrompt");
        };
        assert_eq!(citadel_prompt.primary_encounter_id, "poe2-stone-citadel");
        assert_eq!(citadel_prompt.area_level, Some(74));
        assert_eq!(citadel_prompt.instance_key.as_deref(), Some("cid-stone-1"));
        let citadel_key = citadel_prompt.prompt_dedupe_key.clone();

        // Enter Burning Monolith (level 82) WITHOUT logging the Citadel first ->
        // hides HUD toast only (DismissHud) while keeping Stone Citadel queued!
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapUberBoss_Monolith".to_owned(),
                area_level: 82,
                seed: Some(303),
            },
        );
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::InstanceId("cid-monolith-1".to_owned()),
        );
        let enter_monolith = tracker.on_log_state(&log, &leagues, true, 5_200);
        assert_eq!(
            enter_monolith,
            vec![BossTrackerAction::DismissHud {
                dedupe_key: citadel_key.clone(),
            }]
        );
        assert_eq!(tracker.pending_prompts_for(Game::Poe2).len(), 1);

        // Exit Monolith -> both Monolith (newest) and Stone Citadel are queued!
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(404),
            },
        );
        let leave2 = tracker.on_log_state(&log, &leagues, true, 5_260);
        assert_eq!(leave2.len(), 1);
        let queue = tracker.pending_prompts_for(Game::Poe2);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].primary_encounter_id, "poe2-arbiter");
        assert_eq!(queue[0].area_level, Some(82));
        assert_eq!(queue[1].primary_encounter_id, "poe2-stone-citadel");
        assert_eq!(queue[1].area_level, Some(74));

        // Hydrating into a fresh machine restores both runs in newest-first order
        // and supports same-instance re-entry cancellation against a restored row.
        let records: Vec<PendingBossPromptRecord> =
            queue.iter().map(PendingBossPrompt::to_record).collect();
        let mut restored = BossTrackerMachine::default();
        restored.hydrate_pending(records);
        assert_eq!(restored.pending_prompts_for(Game::Poe2).len(), 2);
        assert_eq!(
            restored.pending_prompts_for(Game::Poe2)[0].primary_encounter_id,
            "poe2-arbiter"
        );
        // Re-entering the restored Stone Citadel instance cancels its pending row and resumes timer.
        let mut log2 = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        apply_log_event(
            &mut log2,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapUberBoss_StoneCitadel_Quest".to_owned(),
                area_level: 74,
                seed: Some(101),
            },
        );
        let cancel_restored = restored.on_log_state(&log2, &leagues, true, 5_300);
        assert_eq!(
            cancel_restored,
            vec![
                BossTrackerAction::CancelPrompt {
                    dedupe_key: citadel_key,
                },
                BossTrackerAction::DismissHud {
                    dedupe_key: "boss:poe2:cid-monolith-1".to_owned(),
                },
            ]
        );
        assert_eq!(restored.pending_prompts_for(Game::Poe2).len(), 1);
        assert_eq!(restored.active_run(Game::Poe2).unwrap().entered_at, 5_000);
    }

    #[test]
    fn direct_boss_to_boss_transition_persists_prior_run_without_midfight_hud_popup() {
        let mut log = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let mut tracker = BossTrackerMachine::default();
        let leagues = leagues_map();

        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "RitualLeagueBoss".to_owned(),
                area_level: 80,
                seed: Some(11),
            },
        );
        assert_eq!(tracker.on_log_state(&log, &leagues, true, 1_000), []);

        // Directly transition into ExpeditionLeagueBoss within a single poll tick.
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "ExpeditionLeagueBoss".to_owned(),
                area_level: 81,
                seed: Some(22),
            },
        );
        let actions = tracker.on_log_state(&log, &leagues, true, 1_090);
        assert!(actions.iter().any(|a| matches!(
            a,
            BossTrackerAction::PersistPending(p)
                if p.primary_encounter_id == "poe2-king-in-the-mists"
                    && p.area_level == Some(80)
                    && p.duration_secs == 90
        )));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, BossTrackerAction::EmitPrompt(_))),
            "direct transition into Boss B must not pop a HUD card mid-fight"
        );
        assert_eq!(tracker.pending_prompts_for(Game::Poe2).len(), 1);
        assert_eq!(
            tracker
                .active_run(Game::Poe2)
                .map(|r| r.detection.primary_encounter_id),
            Some("poe2-olroth")
        );
    }

    #[test]
    fn disabled_prompts_never_delete_hydrated_rows_and_seedless_keys_do_not_collide() {
        let hydrated = PendingBossPromptRecord {
            prompt_dedupe_key: "boss:poe2:poe2-arbiter:310:1".to_owned(),
            game: Game::Poe2,
            realm: Realm::Pc,
            league: Some("Dawn".to_owned()),
            primary_encounter_id: "poe2-arbiter".to_owned(),
            alternate_encounter_ids: Vec::new(),
            area_level: Some(82),
            instance_id: Some("cid-saved-1".to_owned()),
            instance_seed: None,
            instance_key: Some("cid-saved-1".to_owned()),
            entered_at: 100,
            duration_secs: 50,
            created_at: 150,
        };
        let mut tracker = BossTrackerMachine::default();
        tracker.hydrate_pending(vec![hydrated]);

        let mut log = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let leagues = leagues_map();

        // While prompts_enabled is false, entering even the saved instance only hides HUD
        // and never emits CancelPrompt (which would delete the durable row).
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapUberBoss_Monolith".to_owned(),
                area_level: 82,
                seed: Some(99),
            },
        );
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::InstanceId("cid-saved-1".to_owned()),
        );
        let disabled_actions = tracker.on_log_state(&log, &leagues, false, 200);
        assert_eq!(
            disabled_actions,
            vec![BossTrackerAction::DismissHud {
                dedupe_key: "boss:poe2:poe2-arbiter:310:1".to_owned(),
            }]
        );
        assert_eq!(tracker.pending_prompts_for(Game::Poe2).len(), 1);

        // Clear instance_id/seed by transitioning through Hideout first so scene entry is seedless.
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(500),
            },
        );
        let _ = tracker.on_log_state(&log, &leagues, true, 300);

        // Re-enabling prompts and entering a seedless scene at the exact same timestamp (`310`)
        // advances `next_prompt_seq` past the hydrated suffix (`:1`) to `:2`.
        apply_log_event(
            &mut log,
            Game::Poe2,
            &LogEvent::SceneChanged {
                scene_name: "The Burning Monolith".to_owned(),
            },
        );
        let _ = tracker.on_log_state(&log, &leagues, true, 310);
        let active_key = tracker
            .active_run(Game::Poe2)
            .expect("active seedless arbiter")
            .prompt_dedupe_key
            .clone();
        assert_eq!(active_key, "boss:poe2:poe2-arbiter:310:2");

        // Out-of-range area levels are sanitized to None rather than failing server validation.
        assert_eq!(sanitize_area_level(Some(0)), None);
        assert_eq!(sanitize_area_level(Some(101)), None);
        assert_eq!(sanitize_area_level(Some(82)), Some(82));
    }

    #[test]
    fn boss_prompts_active_stays_disabled_for_public_client() {
        let mut cfg = AppConfig::default();
        cfg.client_log.enabled = true;
        cfg.client_log.boss_drop_prompts = true;

        let public_client = ApiClient::for_test("http://127.0.0.1:4000").unwrap();

        assert!(!boss_prompts_active(&cfg, None));
        assert!(!boss_prompts_active(&cfg, Some(&public_client)));

        cfg.client_log.boss_drop_prompts = false;
        assert!(!boss_prompts_active(&cfg, Some(&public_client)));

        cfg.client_log.boss_drop_prompts = true;
        cfg.client_log.enabled = false;
        assert!(!boss_prompts_active(&cfg, Some(&public_client)));
    }
}

//! Opt-in, read-only Path of Exile client log watcher (`Client.txt` / `LatestClient.txt`).
//!
//! Tails only local zone-transition, area-level, and AFK lines (never modifies game
//! files or performs network I/O) to drive:
//! - Hideout-aware notification batching and AFK suppression in `notifications`.
//! - Quiet area-level filter nudges on `ToolId::Filter`.
//! - Shared player-activity state reusable by future session and boss-run trackers.

use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use avarum_core::Game;
use avarum_core::filter_profile::{
    FilterProfile, FilterStrictness, Poe1CraftingBaseMode, Poe2CraftingBaseMode,
};
use avarum_core::flips::{TradeWhisperEvent, parse_trade_whisper_payload};
use chrono::Utc;
use dioxus::prelude::*;
use tokio::sync::watch;

/// Maximum recent trade whispers buffered per game for 1-click logging in `Ledger`.
const MAX_RECENT_WHISPERS: usize = 30;

use crate::config::{AppConfig, ClientLogConfig};

/// Maximum tail bytes inspected when seeding state from an existing log file
/// (keeps startup bounded even on multi-GB PoE 1 `Client.txt` files).
const INITIAL_TAIL_BYTES: u64 = 256 * 1024;

/// Maximum bytes read per poll tick from a single log file.
const MAX_READ_BYTES_PER_TICK: usize = 512 * 1024;

/// Maximum buffered partial line length before discarding a corrupt/unterminated line.
const MAX_PARTIAL_LINE_BYTES: usize = 16 * 1024;

/// Polling cadence when the opt-in client log watcher is enabled.
const WATCHER_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Minimum interval between repeated filesystem auto-detection scans for an uninstalled game.
const AUTO_DETECT_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// High-level zone classification derived from Path of Exile client logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ZoneKind {
    /// No zone observed yet, or returned to login/character select.
    #[default]
    Unknown,
    /// Personal or guild hideout (safe zone for flushing batched notifications).
    Hideout,
    /// Campaign town or endgame hub (safe zone for flushing batched notifications).
    Town,
    /// Campaign / story combat zone.
    Campaign,
    /// Active endgame map, waystone, boss, or league encounter (holds non-urgent alerts).
    Map,
}

impl ZoneKind {
    /// Returns `true` when this zone is a safe hub where batched alerts should flush.
    pub const fn is_safe_zone(self) -> bool {
        matches!(self, Self::Hideout | Self::Town)
    }

    /// Returns `true` when this zone is an active combat zone whose area level informs filtering.
    pub const fn is_combat(self) -> bool {
        matches!(self, Self::Campaign | Self::Map)
    }

    /// Concise display label for live watcher diagnostics.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Idle",
            Self::Hideout => "Hideout",
            Self::Town => "Town",
            Self::Campaign => "Campaign",
            Self::Map => "Map",
        }
    }
}

/// Active zone snapshot for a single Path of Exile client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerZone {
    /// Game client that emitted this zone transition.
    pub game: Game,
    /// High-level zone category.
    pub kind: ZoneKind,
    /// Raw area ID (from `Generating level`) or display name (from `You have entered`).
    pub area_name: String,
    /// Internal area ID captured from `Generating level <N> area "<id>"`, preserved
    /// when `You have entered` or `[SCENE]` upgrades `area_name` to a display name.
    pub area_id: Option<String>,
    /// Monster / area level when known from `Generating level <N> area`.
    pub area_level: Option<u8>,
    /// Authoritative `Client-Safe Instance ID` when observed on a map zone (PoE 2).
    pub instance_id: Option<String>,
    /// Seed-based deduplication key (`<area_id>:<seed>`) emitted by `Generating level`.
    pub instance_seed: Option<String>,
}

/// Structured event parsed from a single `Client.txt` or `LatestClient.txt` line.
#[derive(Debug, Clone, PartialEq)]
pub enum LogEvent {
    /// `[DEBUG ...] Generating level <area_level> area "<area_id>" with seed <seed>`.
    AreaGenerated {
        /// Internal area identifier (for example `HideoutShoreline`, `MapUberBoss_Arbiter`).
        area_id: String,
        /// Area monster level.
        area_level: u8,
        /// Optional instance seed when present on the line.
        seed: Option<u64>,
    },
    /// `[DEBUG ...] Client-Safe Instance ID = <id>` (authoritative instance dedup key).
    InstanceId(String),
    /// PoE 1 `[INFO ...] : You have entered <area_name>.`.
    AreaEntered {
        /// Localized display name of the entered area.
        area_name: String,
    },
    /// PoE 2 `[INFO ...] [SCENE] Set Source [<scene_name>]`.
    SceneChanged {
        /// Scene name inside brackets (for example `Atlas`, `Login`, `Shoreline Hideout`).
        scene_name: String,
    },
    /// `[INFO ...] : AFK mode is now ON.` / `OFF.`.
    AfkChanged(bool),
    /// Opt-in `@From` / `@To` trade-site whisper captured for `Ledger` 1-click logging.
    TradeWhisper(TradeWhisperEvent),
}

/// Per-game player activity and log-file health tracked by the watcher.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameActivityState {
    /// Current zone snapshot, if observed.
    pub zone: Option<PlayerZone>,
    /// Most recent combat/farming area level observed in this session (preserved in Hideout).
    pub last_combat_area_level: Option<u8>,
    /// Most recent `Client-Safe Instance ID` awaiting a matching `Generating level` line.
    pub pending_instance_id: Option<String>,
    /// Whether the most recently entered zone already consumed a `Client-Safe Instance ID`.
    pub last_zone_has_cid: bool,
    /// Whether the game client currently reports AFK mode ON.
    pub afk: bool,
    /// Recent opt-in trade whispers observed live (newest first, capped at [`MAX_RECENT_WHISPERS`]).
    pub recent_whispers: VecDeque<TradeWhisperEvent>,
    /// Resolved log file path being tailed, if available.
    pub resolved_path: Option<PathBuf>,
    /// Plain-sentence error message if a configured log file could not be opened or read.
    pub error: Option<String>,
    /// Monotonic counter incremented on each applied state change.
    pub seq: u64,
}

/// Shared watcher snapshot across both Path of Exile 1 and Path of Exile 2.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientLogState {
    /// Whether the opt-in client log watcher is enabled.
    pub enabled: bool,
    /// Most recently active game that emitted a log event.
    pub active_game: Option<Game>,
    /// Tracked state for Path of Exile 1 (`Client.txt`).
    pub poe1: GameActivityState,
    /// Tracked state for Path of Exile 2 (`LatestClient.txt`).
    pub poe2: GameActivityState,
}

impl ClientLogState {
    /// Returns the tracked state for `game`.
    #[must_use]
    pub const fn for_game(&self, game: Game) -> &GameActivityState {
        match game {
            Game::Poe1 => &self.poe1,
            Game::Poe2 => &self.poe2,
        }
    }

    /// Returns a mutable reference to the tracked state for `game`.
    pub const fn for_game_mut(&mut self, game: Game) -> &mut GameActivityState {
        match game {
            Game::Poe1 => &mut self.poe1,
            Game::Poe2 => &mut self.poe2,
        }
    }

    /// Returns `true` when the active game is currently in an endgame map or encounter.
    #[must_use]
    pub fn is_in_map(&self) -> bool {
        if !self.enabled {
            return false;
        }
        match self.active_game {
            Some(game) => self
                .for_game(game)
                .zone
                .as_ref()
                .is_some_and(|z| z.kind == ZoneKind::Map),
            None => {
                self.poe1
                    .zone
                    .as_ref()
                    .is_some_and(|z| z.kind == ZoneKind::Map)
                    || self
                        .poe2
                        .zone
                        .as_ref()
                        .is_some_and(|z| z.kind == ZoneKind::Map)
            }
        }
    }

    /// Returns `true` when the active game currently has AFK mode enabled.
    #[must_use]
    pub fn is_afk(&self) -> bool {
        if !self.enabled {
            return false;
        }
        match self.active_game {
            Some(game) => self.for_game(game).afk,
            None => self.poe1.afk || self.poe2.afk,
        }
    }

    /// Returns the most relevant farming area level for `game` (current combat
    /// zone level, or the last farmed combat area level while standing in hideout/town).
    #[must_use]
    pub fn current_farming_level(&self, game: Game) -> Option<u8> {
        if !self.enabled {
            return None;
        }
        let st = self.for_game(game);
        if let Some(zone) = &st.zone
            && zone.kind.is_combat()
            && zone.area_level.is_some()
        {
            return zone.area_level;
        }
        st.last_combat_area_level
    }

    /// Returns a compact status badge string for Settings diagnostics (for example `"PoE 2 · Map Lvl 79"`).
    #[must_use]
    pub fn status_summary(&self) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let game = self.active_game.or_else(|| {
            if self.poe2.zone.is_some() || self.poe2.afk {
                Some(Game::Poe2)
            } else if self.poe1.zone.is_some() || self.poe1.afk {
                Some(Game::Poe1)
            } else {
                None
            }
        })?;
        let st = self.for_game(game);
        let game_tag = match game {
            Game::Poe1 => "PoE 1",
            Game::Poe2 => "PoE 2",
        };
        if st.afk {
            return Some(format!("{game_tag} · AFK"));
        }
        let zone = st.zone.as_ref()?;
        match (zone.kind, zone.area_level) {
            (ZoneKind::Map | ZoneKind::Campaign, Some(lvl)) => {
                Some(format!("{game_tag} · {} Lvl {lvl}", zone.kind.label()))
            }
            _ => Some(format!("{game_tag} · {}", zone.kind.label())),
        }
    }
}

/// Specific filter control targeted by a [`FilterAreaNudge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterNudgeTarget {
    /// Campaign Leveling enable switch.
    Leveling,
    /// Strictness preset segmented control.
    Strictness,
    /// PoE 1 Min Map Tier control.
    MinMapTier,
    /// PoE 1 Crafting Bases control.
    CraftingBases,
    /// PoE 2 Min Waystone Tier control.
    MinWaystoneTier,
    /// PoE 2 Clean Crafting Bases control.
    CleanCraftingBases,
}

/// Quiet state nudge surfaced on `ToolId::Filter` when the player's farmed area
/// level outgrows their configured filter profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterAreaNudge {
    /// Observed combat area level.
    pub area_level: u8,
    /// Concise pill label shown in `FilterHeaderBar`.
    pub label: String,
    /// Terse tooltip detailing each mismatch.
    pub tooltip: String,
    /// Individual human-readable mismatch reasons.
    pub reasons: Vec<String>,
    /// Primary filter control that clicking this nudge navigates to.
    pub target: FilterNudgeTarget,
}

/// Evaluates whether `profile` lags behind `area_level` for `game`.
///
/// Returns `None` when the configured filter profile already fits the observed area level.
#[must_use]
pub fn evaluate_filter_area_nudge(
    game: Game,
    area_level: u8,
    profile: &FilterProfile,
) -> Option<FilterAreaNudge> {
    if area_level == 0 {
        return None;
    }

    let mut short_tags: Vec<String> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();
    let mut targets: Vec<FilterNudgeTarget> = Vec::new();

    match game {
        Game::Poe1 => {
            if profile.leveling.enabled && area_level >= 68 {
                short_tags.push("Leveling on".to_owned());
                reasons.push(format!(
                    "Leveling rules are still enabled while farming area level {area_level} maps."
                ));
                targets.push(FilterNudgeTarget::Leveling);
            }
            if profile.strictness == FilterStrictness::LeagueStart && area_level >= 78 {
                short_tags.push("League Start".to_owned());
                reasons.push(format!(
                    "Strictness is still League Start in area level {area_level} red maps."
                ));
                targets.push(FilterNudgeTarget::Strictness);
            }
            if profile.poe1.crafting_bases == Poe1CraftingBaseMode::Ilvl84Plus && area_level >= 83 {
                short_tags.push("84+ bases".to_owned());
                reasons.push(format!(
                    "Crafting Bases are still set to 84+ in area level {area_level} (consider 86+ Priced)."
                ));
                targets.push(FilterNudgeTarget::CraftingBases);
            }
            if profile.poe1.min_map_tier < 14 && area_level >= 83 {
                let min_tier = profile.poe1.min_map_tier;
                short_tags.push(format!("T{min_tier}+ maps"));
                reasons.push(format!(
                    "Min Map Tier is still T{min_tier}+ while farming area level {area_level} (T16+)."
                ));
                targets.push(FilterNudgeTarget::MinMapTier);
            }
        }
        Game::Poe2 => {
            if profile.leveling.enabled && area_level >= 65 {
                short_tags.push("Leveling on".to_owned());
                reasons.push(format!(
                    "Leveling rules are still enabled while farming area level {area_level} Waystones."
                ));
                targets.push(FilterNudgeTarget::Leveling);
            }
            if profile.strictness == FilterStrictness::LeagueStart && area_level >= 75 {
                short_tags.push("League Start".to_owned());
                reasons.push(format!(
                    "Strictness is still League Start in area level {area_level} high-tier Waystones."
                ));
                targets.push(FilterNudgeTarget::Strictness);
            }
            if profile.poe2.clean_crafting_bases == Poe2CraftingBaseMode::All80Plus
                && area_level >= 80
            {
                short_tags.push("80+ bases".to_owned());
                reasons.push(format!(
                    "Clean Crafting Bases are still set to All 80+ in area level {area_level} (consider Jewellery 81+ or 82+)."
                ));
                targets.push(FilterNudgeTarget::CleanCraftingBases);
            }
            if profile.poe2.min_waystone_tier < 11 && area_level >= 79 {
                let min_tier = profile.poe2.min_waystone_tier;
                short_tags.push(format!("T{min_tier}+ waystones"));
                reasons.push(format!(
                    "Min Waystone Tier is still T{min_tier}+ while farming area level {area_level} (T15+)."
                ));
                targets.push(FilterNudgeTarget::MinWaystoneTier);
            }
        }
    }

    let target = *targets.first()?;

    let label = if short_tags.len() == 1 {
        format!("Area {area_level} · {}", short_tags[0])
    } else {
        format!("Area {area_level} · Check filter")
    };
    let tooltip = reasons.join(" ");

    Some(FilterAreaNudge {
        area_level,
        label,
        tooltip,
        reasons,
        target,
    })
}

/// Extracts the engine log payload after the leading `[INFO ...]` or `[DEBUG ...]` header.
///
/// Returns `None` for non-log lines or lines without a recognized bracketed log header,
/// preventing player chat lines from spoofing system log prefixes.
fn strip_log_header(line: &str) -> Option<&str> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let open = trimmed.find('[')?;
    let rest = &trimmed[open + 1..];
    if !(rest.starts_with("INFO")
        || rest.starts_with("DEBUG")
        || rest.starts_with("WARN")
        || rest.starts_with("CRIT"))
    {
        return None;
    }
    let close = rest.find("] ")?;
    Some(&rest[close + 2..])
}

/// Parses a single `Client.txt` or `LatestClient.txt` line into a [`LogEvent`].
///
/// Only parses zone generation, PoE 1 area entry, PoE 2 scene transitions, and AFK
/// system messages; ignores chat, whispers, and unrelated diagnostics unless
/// [`parse_log_line_with_whispers`] is called with `capture_whispers = true`.
#[cfg(test)]
#[must_use]
pub fn parse_log_line(game: Game, line: &str) -> Option<LogEvent> {
    parse_log_line_with_whispers(game, line, false, 0)
}

/// Parses a single `Client.txt` or `LatestClient.txt` line, optionally capturing
/// standard `@From` / `@To` trade-site whispers when `capture_whispers` is `true`.
#[must_use]
pub fn parse_log_line_with_whispers(
    game: Game,
    line: &str,
    capture_whispers: bool,
    observed_at: i64,
) -> Option<LogEvent> {
    let payload = strip_log_header(line)?;

    // Opt-in trade-site whisper capture (`@From` / `@To` only; ignores all non-trade chat).
    if capture_whispers && let Some(ev) = parse_trade_whisper_payload(payload, observed_at) {
        return Some(LogEvent::TradeWhisper(ev));
    }

    // System AFK notices (both PoE 1 & PoE 2).
    if payload.starts_with(": AFK mode is now ON.") {
        return Some(LogEvent::AfkChanged(true));
    }
    if payload.starts_with(": AFK mode is now OFF.") {
        return Some(LogEvent::AfkChanged(false));
    }

    // Client-Safe Instance ID (PoE 2 authoritative map instance deduplication).
    if let Some(after_id) = payload.strip_prefix("Client-Safe Instance ID = ") {
        let id = after_id.trim();
        if !id.is_empty() && !id.chars().any(char::is_whitespace) {
            return Some(LogEvent::InstanceId(id.to_owned()));
        }
    }

    // Area generation (PoE 2 primary, also emitted in PoE 1 logs).
    if let Some(after_gen) = payload.strip_prefix("Generating level ") {
        let (lvl_str, after_lvl) = after_gen.split_once(" area \"")?;
        let area_level = lvl_str.parse::<u8>().ok()?;
        let (area_id, tail) = after_lvl.split_once('"')?;
        if area_id.is_empty() {
            return None;
        }
        let seed = tail
            .strip_prefix(" with seed ")
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<u64>().ok());
        return Some(LogEvent::AreaGenerated {
            area_id: area_id.to_owned(),
            area_level,
            seed,
        });
    }

    // PoE 1 area entry line (`: You have entered <Area>.`).
    if game == Game::Poe1
        && let Some(after_enter) = payload.strip_prefix(": You have entered ")
    {
        let area_name = after_enter.trim().trim_end_matches('.');
        if !area_name.is_empty() {
            return Some(LogEvent::AreaEntered {
                area_name: area_name.to_owned(),
            });
        }
    }

    // Scene transition line (`[SCENE] Set Source [<DisplayName>]`, emitted by both PoE 1 & PoE 2).
    if let Some(after_scene) = payload.strip_prefix("[SCENE] Set Source [")
        && let Some(scene_name) = after_scene.strip_suffix(']')
    {
        let trimmed = scene_name.trim();
        if !trimmed.is_empty() {
            return Some(LogEvent::SceneChanged {
                scene_name: trimmed.to_owned(),
            });
        }
    }

    None
}

/// Classifies an internal area ID from `Generating level <N> area "<AreaId>"`.
#[must_use]
pub fn classify_area_id(game: Game, area_id: &str, area_level: u8) -> ZoneKind {
    let lower = area_id.to_ascii_lowercase();

    // 1. Hideouts always take precedence.
    if lower.contains("hideout") {
        return ZoneKind::Hideout;
    }

    // 2. Explicit safe hubs / towns that share prefixes with endgame mechanics.
    if lower.ends_with("_town")
        || lower.contains("_town_")
        || lower == "town"
        || lower.contains("encampment")
        || lower.contains("harbour")
        || lower.contains("refuge")
        || lower.contains("menagerie")
        || lower.contains("kingsmarch")
        || lower.contains("karuishores")
        || (lower.ends_with("hub") && lower != "mavenhub")
        || lower.ends_with("foyer")
        || lower == "lioneyeswatch"
        || lower == "labyrinth_airlock"
        || lower == "delve_main"
    {
        return ZoneKind::Town;
    }

    // 3. Explicit endgame maps, pinnacle bosses, and encounters.
    if lower.starts_with("map")
        || lower.starts_with("abyss_")
        || lower.starts_with("pinnacle")
        || lower.starts_with("uber")
        || lower.starts_with("delirium")
        || lower.starts_with("simulacrum")
        || lower.starts_with("breach")
        || lower.starts_with("ritual")
        || lower.starts_with("expedition")
        || lower.starts_with("sanctum")
        || lower.starts_with("sekhema")
        || lower.starts_with("ultimatum")
        || lower.starts_with("chaos_trial")
        || lower.starts_with("trial_")
        || lower.starts_with("heist")
        || lower.starts_with("labyrinth")
        || lower.starts_with("endgame_labyrinth")
        || lower.starts_with("delve_")
        || lower.starts_with("maven")
        || lower.starts_with("shaper")
        || lower.starts_with("elder")
        || lower.starts_with("sirus")
        || lower.starts_with("searingexarch")
        || lower.starts_with("eaterofworlds")
        || lower.starts_with("arbiter")
    {
        return ZoneKind::Map;
    }

    // 4. Campaign act zones (`G1_*`..`G6_*` / `C1_*`..`C6_*` in PoE 2; `1_*`..`10_*` in PoE 1).
    if is_campaign_area_id(&lower) {
        return ZoneKind::Campaign;
    }

    // 5. Fallback by monster level: unknown endgame-level areas default to Map so new
    // league encounters still receive hideout batching.
    let endgame_floor = match game {
        Game::Poe1 => 68,
        Game::Poe2 => 65,
    };
    if area_level >= endgame_floor {
        ZoneKind::Map
    } else {
        ZoneKind::Campaign
    }
}

fn is_campaign_area_id(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    // PoE 2 campaign acts: `g1_...`..`g6_...` or `c1_...`..`c6_...`
    if bytes.len() >= 3
        && matches!(bytes[0], b'g' | b'c')
        && bytes[1].is_ascii_digit()
        && bytes[2] == b'_'
    {
        return true;
    }
    // PoE 1 campaign acts: `1_...`..`10_...` or `2_...`
    if let Some((prefix, _)) = lower.split_once('_')
        && let Ok(act) = prefix.parse::<u8>()
        && (1..=10).contains(&act)
    {
        return true;
    }
    false
}

/// Classifies a PoE 1 localized display name from `: You have entered <Area>.`.
#[must_use]
pub fn classify_poe1_area_name(area_name: &str, last_combat_level: Option<u8>) -> ZoneKind {
    const POE1_TOWNS: &[&str] = &[
        "lioneye's watch",
        "the forest encampment",
        "the sarn encampment",
        "highgate",
        "overseer's tower",
        "the bridge encampment",
        "oriath docks",
        "oriath",
        "karui shores",
        "the rogue harbour",
        "the menagerie",
        "the azurite mine",
        "kingsmarch",
        "aspirants' plaza",
        "epilogue",
    ];
    let lower = area_name.to_ascii_lowercase();
    if lower.contains("hideout") {
        return ZoneKind::Hideout;
    }
    if POE1_TOWNS.iter().any(|t| *t == lower) {
        return ZoneKind::Town;
    }
    if lower.ends_with(" map")
        || lower.contains("simulacrum")
        || lower.contains("labyrinth")
        || lower.contains("sanctum")
        || lower.contains("absence of ")
        || lower.contains("maven's crucible")
        || last_combat_level.is_some_and(|lvl| lvl >= 68)
    {
        return ZoneKind::Map;
    }
    ZoneKind::Campaign
}

/// Applies `event` for `game` into `state`.
///
/// Returns `true` when this event represents leaving an active [`ZoneKind::Map`]
/// into a safe zone (`Hideout` / `Town`) or character select, signaling that held
/// notifications should flush.
#[cfg(test)]
pub fn apply_log_event(state: &mut ClientLogState, game: Game, event: &LogEvent) -> bool {
    apply_log_event_inner(state, game, event, true)
}

#[allow(clippy::too_many_lines)]
fn apply_log_event_inner(
    state: &mut ClientLogState,
    game: Game,
    event: &LogEvent,
    update_active_game: bool,
) -> bool {
    let was_in_map = state
        .for_game(game)
        .zone
        .as_ref()
        .is_some_and(|z| z.kind == ZoneKind::Map);

    let st = state.for_game_mut(game);
    let mut changed = false;

    match event {
        LogEvent::AreaGenerated {
            area_id,
            area_level,
            seed,
        } => {
            let kind = classify_area_id(game, area_id, *area_level);
            let zone_level = kind.is_combat().then_some(*area_level);
            if let Some(lvl) = zone_level {
                st.last_combat_area_level = Some(lvl);
            }
            let pending = st.pending_instance_id.take();
            st.last_zone_has_cid = pending.is_some();
            let (instance_id, instance_seed) = if kind == ZoneKind::Map {
                (pending, seed.map(|s| format!("{area_id}:{s}")))
            } else {
                (None, None)
            };
            // Entering a new zone clears stale AFK state.
            st.afk = false;
            st.zone = Some(PlayerZone {
                game,
                kind,
                area_name: area_id.clone(),
                area_id: Some(area_id.clone()),
                area_level: zone_level,
                instance_id,
                instance_seed,
            });
            changed = true;
        }
        LogEvent::InstanceId(id) => {
            if let Some(zone) = &mut st.zone
                && !st.last_zone_has_cid
            {
                // Trailing `Client-Safe Instance ID` belongs to the just-generated zone
                // (consumed even for Hideout/Town so safe-zone IDs never leak into the next map).
                st.last_zone_has_cid = true;
                st.pending_instance_id = None;
                if zone.kind == ZoneKind::Map {
                    zone.instance_id = Some(id.clone());
                    changed = true;
                }
            } else {
                st.pending_instance_id = Some(id.clone());
            }
        }
        LogEvent::AreaEntered { area_name } => {
            let fallback_kind = classify_poe1_area_name(area_name, st.last_combat_area_level);
            let (kind, area_id, area_level, instance_id, instance_seed) =
                if fallback_kind.is_safe_zone() {
                    st.pending_instance_id = None;
                    st.last_zone_has_cid = false;
                    (fallback_kind, None, None, None, None)
                } else if let Some(prev) = &st.zone
                    && prev.kind.is_combat()
                    && prev.area_level.is_some()
                {
                    // Preserve area ID, area level, combat classification, and instance keys
                    // emitted moments earlier by `Generating level` while upgrading `area_name`
                    // to the human display name.
                    (
                        prev.kind,
                        prev.area_id.clone(),
                        prev.area_level,
                        prev.instance_id.clone(),
                        prev.instance_seed.clone(),
                    )
                } else {
                    (fallback_kind, None, None, None, None)
                };
            st.afk = false;
            st.zone = Some(PlayerZone {
                game,
                kind,
                area_name: area_name.clone(),
                area_id,
                area_level,
                instance_id,
                instance_seed,
            });
            changed = true;
        }
        LogEvent::SceneChanged { scene_name } => {
            let lower = scene_name.to_ascii_lowercase();
            if lower == "login"
                || lower == "characterselect"
                || lower == "selectcharacter"
                || lower == "title"
            {
                st.afk = false;
                st.pending_instance_id = None;
                st.last_zone_has_cid = false;
                st.zone = Some(PlayerZone {
                    game,
                    kind: ZoneKind::Unknown,
                    area_name: scene_name.clone(),
                    area_id: None,
                    area_level: None,
                    instance_id: None,
                    instance_seed: None,
                });
                changed = true;
            } else if game == Game::Poe2
                && avarum_core::encounters::detect_boss_zone(game, scene_name, None).is_some()
            {
                let (area_id, area_level, instance_id, instance_seed) = st
                    .zone
                    .as_ref()
                    .filter(|z| z.kind == ZoneKind::Map)
                    .map_or((None, None, None, None), |prev| {
                        (
                            prev.area_id.clone(),
                            prev.area_level,
                            prev.instance_id.clone(),
                            prev.instance_seed.clone(),
                        )
                    });
                st.afk = false;
                st.zone = Some(PlayerZone {
                    game,
                    kind: ZoneKind::Map,
                    area_name: scene_name.clone(),
                    area_id,
                    area_level,
                    instance_id,
                    instance_seed,
                });
                changed = true;
            }
        }
        LogEvent::AfkChanged(afk) => {
            if st.afk != *afk {
                st.afk = *afk;
                changed = true;
            }
        }
        LogEvent::TradeWhisper(whisper) => {
            // Only record live trade whispers (skip during initial historical seed).
            if update_active_game {
                let duplicate = st.recent_whispers.iter().any(|existing| {
                    existing.direction == whisper.direction
                        && existing.player == whisper.player
                        && existing.item == whisper.item
                        && (existing.quantity - whisper.quantity).abs() < 1e-9
                        && (existing.price - whisper.price).abs() < 1e-9
                        && existing.unit == whisper.unit
                        && whisper
                            .observed_at
                            .saturating_sub(existing.observed_at)
                            .abs()
                            <= 10
                });
                if !duplicate {
                    st.recent_whispers.push_front(whisper.clone());
                    while st.recent_whispers.len() > MAX_RECENT_WHISPERS {
                        st.recent_whispers.pop_back();
                    }
                    changed = true;
                }
            }
        }
    }

    if changed {
        st.seq = st.seq.wrapping_add(1);
        let is_whisper = matches!(event, LogEvent::TradeWhisper(_));
        let other_has_zone = state
            .active_game
            .is_some_and(|other| other != game && state.for_game(other).zone.is_some());
        if update_active_game && !(is_whisper && other_has_zone) {
            state.active_game = Some(game);
        }
    }

    let now_in_map = state
        .for_game(game)
        .zone
        .as_ref()
        .is_some_and(|z| z.kind == ZoneKind::Map);
    was_in_map && !now_in_map
}

/// Extracts Steam library root paths from a `libraryfolders.vdf` file.
#[must_use]
pub fn parse_steam_library_folders(vdf: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for line in vdf.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("\"path\"") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(quoted) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(raw_path) = quoted.strip_suffix('"') else {
            continue;
        };
        if raw_path.is_empty() {
            continue;
        }
        let unescaped = raw_path.replace("\\\\", "\\");
        if seen.insert(unescaped.clone()) {
            out.push(PathBuf::from(unescaped));
        }
    }
    out
}

fn push_steam_vdf_log_paths(
    vdf_paths: &[PathBuf],
    steam_folder: &str,
    filename: &str,
    push_unique: &mut impl FnMut(PathBuf),
) {
    for vdf_path in vdf_paths {
        if let Ok(raw) = std::fs::read_to_string(vdf_path) {
            for root in parse_steam_library_folders(&raw) {
                push_unique(
                    root.join("steamapps")
                        .join("common")
                        .join(steam_folder)
                        .join("logs")
                        .join(filename),
                );
            }
        }
    }
}

/// Returns candidate standard install paths for `game`'s client log file.
#[must_use]
pub fn candidate_log_paths(game: Game) -> Vec<PathBuf> {
    let (steam_folder, ggg_folder, filename) = match game {
        Game::Poe1 => ("Path of Exile", "Path of Exile", "Client.txt"),
        Game::Poe2 => ("Path of Exile 2", "Path of Exile 2", "LatestClient.txt"),
    };

    let mut candidates = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push_unique = |p: PathBuf| {
        if seen.insert(p.clone()) {
            candidates.push(p);
        }
    };

    #[cfg(windows)]
    {
        let vdf_candidates = [
            PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf"),
            PathBuf::from(r"C:\Program Files\Steam\steamapps\libraryfolders.vdf"),
        ];
        push_steam_vdf_log_paths(&vdf_candidates, steam_folder, filename, &mut push_unique);

        for base in [
            PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common").join(steam_folder),
            PathBuf::from(r"C:\Program Files (x86)\Grinding Gear Games").join(ggg_folder),
            PathBuf::from(r"C:\Program Files\Grinding Gear Games").join(ggg_folder),
        ] {
            push_unique(base.join("logs").join(filename));
        }
        for drive in ['D', 'E', 'F', 'G'] {
            for base in [
                PathBuf::from(format!(r"{drive}:\SteamLibrary\steamapps\common"))
                    .join(steam_folder),
                PathBuf::from(format!(r"{drive}:\Steam\steamapps\common")).join(steam_folder),
                PathBuf::from(format!(r"{drive}:\Grinding Gear Games")).join(ggg_folder),
            ] {
                push_unique(base.join("logs").join(filename));
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            let home_dir = PathBuf::from(home);
            let vdf_candidates = [
                home_dir.join(".local/share/Steam/steamapps/libraryfolders.vdf"),
                home_dir.join(".steam/steam/steamapps/libraryfolders.vdf"),
            ];
            push_steam_vdf_log_paths(&vdf_candidates, steam_folder, filename, &mut push_unique);
            for rel in [
                ".local/share/Steam/steamapps/common",
                ".steam/steam/steamapps/common",
            ] {
                push_unique(
                    home_dir
                        .join(rel)
                        .join(steam_folder)
                        .join("logs")
                        .join(filename),
                );
            }
        }
        let _ = ggg_folder;
    }

    candidates
}

/// Auto-detects the first existing standard client log file for `game`.
#[must_use]
pub fn detect_default_log_path(game: Game) -> Option<PathBuf> {
    candidate_log_paths(game).into_iter().find(|p| p.is_file())
}

/// Incremental, read-only file tailer resilient to truncation/recreation and partial lines.
#[derive(Debug)]
pub struct LogFileTailer {
    game: Game,
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    seeded: bool,
    last_modified: Option<SystemTime>,
}

impl LogFileTailer {
    /// Creates a new tailer targeting `path` for `game`.
    #[must_use]
    pub const fn new(game: Game, path: PathBuf) -> Self {
        Self {
            game,
            path,
            offset: 0,
            partial: Vec::new(),
            seeded: false,
            last_modified: None,
        }
    }

    /// Returns the path currently tailed.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the modification timestamp observed on the last successful read.
    #[must_use]
    pub const fn last_modified(&self) -> Option<SystemTime> {
        self.last_modified
    }

    /// Reads newly appended lines (or seeds from the last `256 KiB` on the first call)
    /// and returns parsed [`LogEvent`]s in chronological order.
    ///
    /// # Errors
    /// Returns an [`io::Error`] if the log file cannot be opened or read.
    #[cfg(test)]
    pub fn poll_events(&mut self) -> io::Result<Vec<LogEvent>> {
        self.poll_events_with_options(false)
    }

    /// Reads newly appended lines, optionally capturing live `@From` / `@To` trade whispers.
    ///
    /// # Errors
    /// Returns an [`io::Error`] if the log file cannot be opened or read.
    pub fn poll_events_with_options(
        &mut self,
        capture_whispers: bool,
    ) -> io::Result<Vec<LogEvent>> {
        crate::local_path::verify_local_file_target(&self.path)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
        let mut file = File::open(&self.path)?;
        let metadata = file.metadata()?;
        self.last_modified = metadata.modified().ok();
        let len = metadata.len();
        let was_seeded = self.seeded;

        let (start_offset, skip_first_partial, clear_partial) = if !self.seeded {
            if len > INITIAL_TAIL_BYTES {
                (len - INITIAL_TAIL_BYTES, true, true)
            } else {
                (0, false, true)
            }
        } else if len < self.offset {
            // File truncated or recreated (for example PoE 2 relaunched `LatestClient.txt`).
            (0, false, true)
        } else {
            (self.offset, false, false)
        };

        if len <= start_offset {
            self.seeded = true;
            self.offset = start_offset;
            if clear_partial {
                self.partial.clear();
            }
            return Ok(Vec::new());
        }

        file.seek(SeekFrom::Start(start_offset))?;
        let available = len - start_offset;
        let to_read = usize::try_from(available)
            .unwrap_or(MAX_READ_BYTES_PER_TICK)
            .min(MAX_READ_BYTES_PER_TICK);
        let mut buf = vec![0u8; to_read];
        let n = file.read(&mut buf)?;
        buf.truncate(n);

        // Commit tailer state only after seek and read succeed.
        self.seeded = true;
        self.offset = start_offset.saturating_add(n as u64);
        if clear_partial {
            self.partial.clear();
        }

        self.partial.extend_from_slice(&buf);
        if self.partial.len() > MAX_READ_BYTES_PER_TICK + MAX_PARTIAL_LINE_BYTES {
            let keep_from = self.partial.len().saturating_sub(MAX_PARTIAL_LINE_BYTES);
            self.partial.drain(..keep_from);
        }

        let mut events = Vec::new();
        let mut start = 0usize;
        let mut skipped_initial = !skip_first_partial;

        while let Some(rel_nl) = self.partial[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel_nl;
            let raw_line = &self.partial[start..end];
            start = end + 1;
            if !skipped_initial {
                skipped_initial = true;
                continue;
            }
            let text = String::from_utf8_lossy(raw_line);
            let allow_whispers = capture_whispers && was_seeded;
            if let Some(ev) = parse_log_line_with_whispers(
                self.game,
                &text,
                allow_whispers,
                Utc::now().timestamp(),
            ) {
                events.push(ev);
            }
        }

        if start > 0 {
            self.partial.drain(..start);
        } else if self.partial.len() > MAX_PARTIAL_LINE_BYTES {
            self.partial.clear();
        }

        Ok(events)
    }
}

/// Converts an [`io::Error`] from opening/reading a client log into a plain-sentence UI message.
#[must_use]
pub fn format_log_io_error(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => "Log file not found at the configured path.".to_owned(),
        io::ErrorKind::PermissionDenied => {
            "Permission denied while reading the log file.".to_owned()
        }
        io::ErrorKind::InvalidInput => {
            "Log path must point to a local file without network paths, symlinks, or parent traversal."
                .to_owned()
        }
        _ => "Could not read the client log file.".to_owned(),
    }
}

/// Shared handle exposing the live [`ClientLogState`] to UI views (`Filter`, `Settings`)
/// and background controllers (`use_notification_controller`).
#[derive(Clone)]
pub struct ClientLogHandle {
    /// Reactive UI signal mirroring the latest [`ClientLogState`].
    pub state: Signal<ClientLogState>,
    /// Async watch channel notifying subscribers immediately on state changes.
    pub state_rx: watch::Receiver<ClientLogState>,
}

impl PartialEq for ClientLogHandle {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
    }
}

/// Initializes the opt-in background client log watcher loop.
///
/// Performs zero filesystem polling while `cfg.client_log.enabled` is `false`.
pub fn use_client_log_watcher(
    cfg: Signal<AppConfig>,
    shutdown_tx: watch::Sender<bool>,
) -> ClientLogHandle {
    let mut state_sig = use_signal(ClientLogState::default);
    let (state_tx, state_rx) = use_hook(|| watch::channel(ClientLogState::default()));
    let (cfg_tx, cfg_rx) = use_hook(|| watch::channel(cfg.peek().client_log.clone()));

    let cfg_tx_sync = cfg_tx.clone();
    use_effect(move || {
        let next = cfg().client_log;
        if *cfg_tx_sync.borrow() != next {
            let _ = cfg_tx_sync.send(next);
        }
    });

    let state_tx_loop = state_tx.clone();
    use_future(move || {
        let mut shutdown_rx = shutdown_tx.subscribe();
        let mut cfg_rx = cfg_rx.clone();
        let state_tx = state_tx_loop.clone();
        async move {
            let mut active_cfg: ClientLogConfig = cfg_rx.borrow().clone();
            let mut poe1_slot = GameWatchSlot::default();
            let mut poe2_slot = GameWatchSlot::default();
            let mut cur_state = ClientLogState::default();

            let mut publish = |next: &ClientLogState| {
                if *state_tx.borrow() != *next {
                    let _ = state_tx.send(next.clone());
                    state_sig.set(next.clone());
                }
            };

            loop {
                if *shutdown_rx.borrow() {
                    return;
                }

                if !active_cfg.enabled {
                    poe1_slot = GameWatchSlot::default();
                    poe2_slot = GameWatchSlot::default();
                    cur_state = ClientLogState::default();
                    publish(&cur_state);

                    tokio::select! {
                        changed = cfg_rx.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            active_cfg = cfg_rx.borrow().clone();
                        }
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                return;
                            }
                        }
                    }
                    continue;
                }

                cur_state.enabled = true;
                let poll_cfg = active_cfg.clone();
                let now = Instant::now();
                let (next_state, next_p1, next_p2) = tokio::task::spawn_blocking(move || {
                    poll_both_games(cur_state, poe1_slot, poe2_slot, &poll_cfg, now)
                })
                .await
                .unwrap_or_else(|_| {
                    (
                        ClientLogState::default(),
                        GameWatchSlot::default(),
                        GameWatchSlot::default(),
                    )
                });

                cur_state = next_state;
                poe1_slot = next_p1;
                poe2_slot = next_p2;
                publish(&cur_state);

                tokio::select! {
                    () = tokio::time::sleep(WATCHER_POLL_INTERVAL) => {}
                    changed = cfg_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let updated = cfg_rx.borrow().clone();
                        if apply_client_log_config_diff(
                            &active_cfg,
                            &updated,
                            &mut poe1_slot,
                            &mut poe2_slot,
                            &mut cur_state,
                        ) {
                            publish(&cur_state);
                        }
                        active_cfg = updated;
                    }
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            return;
                        }
                    }
                }
            }
        }
    });

    ClientLogHandle {
        state: state_sig,
        state_rx,
    }
}

#[derive(Debug, Default)]
struct GameWatchSlot {
    tailer: Option<LogFileTailer>,
    last_probe: Option<Instant>,
}

#[derive(Debug, Default)]
struct PollOutcome {
    initial_seed_with_events: bool,
    live_events: bool,
    modified: Option<SystemTime>,
}

fn apply_client_log_config_diff(
    prev: &ClientLogConfig,
    updated: &ClientLogConfig,
    poe1_slot: &mut GameWatchSlot,
    poe2_slot: &mut GameWatchSlot,
    cur_state: &mut ClientLogState,
) -> bool {
    if updated.poe1_log_path != prev.poe1_log_path {
        *poe1_slot = GameWatchSlot::default();
        clear_game_activity(cur_state, Game::Poe1);
    }
    if updated.poe2_log_path != prev.poe2_log_path {
        *poe2_slot = GameWatchSlot::default();
        clear_game_activity(cur_state, Game::Poe2);
    }
    if prev.capture_trade_whispers && !updated.capture_trade_whispers {
        clear_recent_whispers(cur_state);
        return true;
    }
    false
}

fn clear_recent_whispers(state: &mut ClientLogState) {
    state.poe1.recent_whispers.clear();
    state.poe2.recent_whispers.clear();
}

fn clear_game_activity(state: &mut ClientLogState, game: Game) {
    let st = state.for_game_mut(game);
    st.zone = None;
    st.last_combat_area_level = None;
    st.pending_instance_id = None;
    st.last_zone_has_cid = false;
    st.afk = false;
    st.recent_whispers.clear();
    st.resolved_path = None;
    st.error = None;
    if state.active_game == Some(game) {
        let other = match game {
            Game::Poe1 => Game::Poe2,
            Game::Poe2 => Game::Poe1,
        };
        let other_st = state.for_game(other);
        state.active_game = (other_st.zone.is_some() || other_st.afk).then_some(other);
    }
}

fn poll_both_games(
    mut state: ClientLogState,
    mut poe1_slot: GameWatchSlot,
    mut poe2_slot: GameWatchSlot,
    cfg: &ClientLogConfig,
    now: Instant,
) -> (ClientLogState, GameWatchSlot, GameWatchSlot) {
    let p1 = poll_single_game(
        &mut state,
        &mut poe1_slot,
        Game::Poe1,
        cfg.path_override(Game::Poe1),
        cfg.capture_trade_whispers,
        now,
    );
    let p2 = poll_single_game(
        &mut state,
        &mut poe2_slot,
        Game::Poe2,
        cfg.path_override(Game::Poe2),
        cfg.capture_trade_whispers,
        now,
    );

    // On initial seeding (startup or newly discovered file), pick whichever log file
    // was modified most recently so a stale PoE 2 file never hijacks an active PoE 1 session.
    if !p1.live_events && !p2.live_events {
        match (p1.initial_seed_with_events, p2.initial_seed_with_events) {
            (true, true) => {
                state.active_game = match (p1.modified, p2.modified) {
                    (Some(t1), Some(t2)) if t1 > t2 => Some(Game::Poe1),
                    (Some(_), None) => Some(Game::Poe1),
                    _ => Some(Game::Poe2),
                };
            }
            (true, false) => {
                if state.active_game.is_none()
                    || matches!(
                        (p1.modified, state.poe2.resolved_path.as_ref().and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())),
                        (Some(t1), Some(t2)) if t1 >= t2
                    )
                {
                    state.active_game = Some(Game::Poe1);
                }
            }
            (false, true) => {
                if state.active_game.is_none()
                    || matches!(
                        (p2.modified, state.poe1.resolved_path.as_ref().and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())),
                        (Some(t2), Some(t1)) if t2 >= t1
                    )
                {
                    state.active_game = Some(Game::Poe2);
                }
            }
            (false, false) => {}
        }
    }

    (state, poe1_slot, poe2_slot)
}

fn poll_single_game(
    state: &mut ClientLogState,
    slot: &mut GameWatchSlot,
    game: Game,
    override_path: Option<&str>,
    capture_whispers: bool,
    now: Instant,
) -> PollOutcome {
    let resolved = if let Some(raw) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        match crate::local_path::validate_local_path_syntax(raw) {
            Ok(valid_path) => Some(valid_path),
            Err(err) => {
                slot.tailer = None;
                clear_game_activity(state, game);
                let st = state.for_game_mut(game);
                st.resolved_path = None;
                st.error = Some(err.to_string());
                return PollOutcome::default();
            }
        }
    } else if let Some(existing) = slot.tailer.as_ref() {
        Some(existing.path().to_path_buf())
    } else if slot
        .last_probe
        .is_none_or(|prev| now.saturating_duration_since(prev) >= AUTO_DETECT_RETRY_INTERVAL)
    {
        slot.last_probe = Some(now);
        detect_default_log_path(game)
    } else {
        return PollOutcome::default();
    };

    let Some(path) = resolved else {
        slot.tailer = None;
        clear_game_activity(state, game);
        return PollOutcome::default();
    };

    let needs_reset = slot
        .tailer
        .as_ref()
        .is_none_or(|t| t.path() != path.as_path());
    if needs_reset {
        clear_game_activity(state, game);
        slot.tailer = Some(LogFileTailer::new(game, path.clone()));
    }

    let Some(tailer) = slot.tailer.as_mut() else {
        return PollOutcome::default();
    };
    let was_initial_seed = !tailer.seeded;
    match tailer.poll_events_with_options(capture_whispers) {
        Ok(events) => {
            let modified = tailer.last_modified();
            let seq_before = state.for_game(game).seq;
            {
                let st = state.for_game_mut(game);
                st.resolved_path = Some(path);
                st.error = None;
            }
            for ev in &events {
                let _ = apply_log_event_inner(state, game, ev, !was_initial_seed);
            }
            let any_state_change = state.for_game(game).seq != seq_before;
            PollOutcome {
                initial_seed_with_events: was_initial_seed && any_state_change,
                live_events: !was_initial_seed && any_state_change,
                modified,
            }
        }
        Err(err) => {
            if err.kind() == io::ErrorKind::InvalidInput {
                slot.tailer = None;
                clear_game_activity(state, game);
                let st = state.for_game_mut(game);
                st.resolved_path = None;
                st.error = Some(format_log_io_error(&err));
            } else if err.kind() == io::ErrorKind::NotFound {
                slot.tailer = None;
                slot.last_probe = Some(now);
                clear_game_activity(state, game);
                if override_path.is_some() {
                    let st = state.for_game_mut(game);
                    st.resolved_path = Some(path);
                    st.error = Some(format_log_io_error(&err));
                }
            } else {
                let st = state.for_game_mut(game);
                st.resolved_path = Some(path);
                st.error = Some(format_log_io_error(&err));
            }
            PollOutcome::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;

    use super::*;

    fn temp_log_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "avarum-client-log-{tag}-{}.txt",
            std::process::id()
        ))
    }

    #[test]
    fn parses_poe2_area_generation_scene_and_afk_lines() {
        let map_line = r#"2026/12/20 14:22:10 123456 99ab [DEBUG Client 8888] Generating level 79 area "MapSwampTower" with seed 11223344"#;
        assert_eq!(
            parse_log_line(Game::Poe2, map_line),
            Some(LogEvent::AreaGenerated {
                area_id: "MapSwampTower".to_owned(),
                area_level: 79,
                seed: Some(11_223_344),
            })
        );

        let boss_line = r#"[DEBUG] Generating level 82 area "MapUberBoss_Arbiter" with seed 42"#;
        assert_eq!(
            parse_log_line(Game::Poe2, boss_line),
            Some(LogEvent::AreaGenerated {
                area_id: "MapUberBoss_Arbiter".to_owned(),
                area_level: 82,
                seed: Some(42),
            })
        );

        let scene_line = "2026/12/20 14:22:11 123 [INFO Client 8888] [SCENE] Set Source [Atlas]";
        assert_eq!(
            parse_log_line(Game::Poe2, scene_line),
            Some(LogEvent::SceneChanged {
                scene_name: "Atlas".to_owned(),
            })
        );

        let afk_on = r#"2026/12/20 14:30:00 123 [INFO Client 8888] : AFK mode is now ON. Autoreply "I am AFK""#;
        assert_eq!(
            parse_log_line(Game::Poe2, afk_on),
            Some(LogEvent::AfkChanged(true))
        );

        let afk_off = "2026/12/20 14:35:00 123 [INFO Client 8888] : AFK mode is now OFF.";
        assert_eq!(
            parse_log_line(Game::Poe2, afk_off),
            Some(LogEvent::AfkChanged(false))
        );

        let inst_line = "2026/12/20 14:22:10 123456 99ab [DEBUG Client 8888] Client-Safe Instance ID = 8f2a99c1";
        assert_eq!(
            parse_log_line(Game::Poe2, inst_line),
            Some(LogEvent::InstanceId("8f2a99c1".to_owned()))
        );

        assert_eq!(
            classify_area_id(Game::Poe2, "RitualLeagueBoss", 80),
            ZoneKind::Map
        );
        assert_eq!(
            classify_area_id(Game::Poe2, "ExpeditionLeagueBoss", 80),
            ZoneKind::Map
        );
        assert_eq!(
            classify_area_id(Game::Poe2, "MapUberBoss_StoneCitadel_Quest", 74),
            ZoneKind::Map
        );
        assert_eq!(
            classify_area_id(Game::Poe2, "Abyss_Pinnacle", 79),
            ZoneKind::Map
        );
        assert_eq!(
            classify_area_id(Game::Poe2, "HideoutArenaKulemak", 65),
            ZoneKind::Hideout
        );
    }

    #[test]
    fn preserves_instance_key_across_poe1_entered_and_poe2_instance_id() {
        let mut state = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let _ = apply_log_event(
            &mut state,
            Game::Poe1,
            &LogEvent::AreaGenerated {
                area_id: "MapWorldsCrimsonTemple".to_owned(),
                area_level: 83,
                seed: Some(98765),
            },
        );
        let _ = apply_log_event(
            &mut state,
            Game::Poe1,
            &LogEvent::AreaEntered {
                area_name: "Crimson Temple Map".to_owned(),
            },
        );
        let p1_zone = state.poe1.zone.as_ref().unwrap();
        assert_eq!(p1_zone.area_name, "Crimson Temple Map");
        assert_eq!(p1_zone.instance_id, None);
        assert_eq!(
            p1_zone.instance_seed.as_deref(),
            Some("MapWorldsCrimsonTemple:98765")
        );

        // Trailing Hideout InstanceId is consumed by Hideout and never leaks into Map 1.
        let _ = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(1),
            },
        );
        let _ = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::InstanceId("hideout-id".to_owned()),
        );
        assert_eq!(state.poe2.pending_instance_id, None);
        assert!(state.poe2.last_zone_has_cid);

        // PoE 2 Map 1 with InstanceId emitted AFTER AreaGenerated upgrades in place while keeping seed.
        let _ = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapSwampTower".to_owned(),
                area_level: 79,
                seed: Some(11),
            },
        );
        assert_eq!(state.poe2.zone.as_ref().unwrap().instance_id, None);
        assert_eq!(
            state.poe2.zone.as_ref().unwrap().instance_seed.as_deref(),
            Some("MapSwampTower:11")
        );
        let _ = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::InstanceId("map1-cid".to_owned()),
        );
        assert_eq!(
            state.poe2.zone.as_ref().unwrap().instance_id.as_deref(),
            Some("map1-cid")
        );
        assert_eq!(
            state.poe2.zone.as_ref().unwrap().instance_seed.as_deref(),
            Some("MapSwampTower:11")
        );

        // Next map with InstanceId emitted BEFORE AreaGenerated attaches cleanly to Map 2.
        let _ = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::InstanceId("map2-cid".to_owned()),
        );
        let _ = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapSandspit".to_owned(),
                area_level: 80,
                seed: Some(22),
            },
        );
        assert_eq!(
            state.poe2.zone.as_ref().unwrap().instance_id.as_deref(),
            Some("map2-cid")
        );
        assert_eq!(
            state.poe2.zone.as_ref().unwrap().instance_seed.as_deref(),
            Some("MapSandspit:22")
        );
    }

    #[test]
    fn parses_poe1_entered_and_ignores_spoofed_chat_lines() {
        let enter_line =
            "2026/12/20 14:22:10 123 [INFO Client 4242] : You have entered Shoreline Hideout.";
        assert_eq!(
            parse_log_line(Game::Poe1, enter_line),
            Some(LogEvent::AreaEntered {
                area_name: "Shoreline Hideout".to_owned(),
            })
        );

        // Chat / whispers must never spoof AFK or area generation.
        let spoof_afk =
            "2026/12/20 14:22:10 123 [INFO Client 4242] @From Scam: : AFK mode is now ON.";
        assert_eq!(parse_log_line(Game::Poe1, spoof_afk), None);

        let spoof_gen = r#"2026/12/20 14:22:10 123 [INFO Client 4242] #Global: Generating level 84 area "MapFake" with seed 1"#;
        assert_eq!(parse_log_line(Game::Poe2, spoof_gen), None);
    }

    #[test]
    fn classifies_hideouts_towns_campaign_and_maps_accurately() {
        assert_eq!(
            classify_area_id(Game::Poe2, "HideoutShoreline", 65),
            ZoneKind::Hideout
        );
        assert_eq!(
            classify_area_id(Game::Poe1, "GuildHideoutCoastal", 60),
            ZoneKind::Hideout
        );
        assert_eq!(classify_area_id(Game::Poe2, "G1_town", 1), ZoneKind::Town);
        assert_eq!(
            classify_area_id(Game::Poe1, "KaruiShores", 68),
            ZoneKind::Town
        );
        assert_eq!(classify_area_id(Game::Poe2, "G3_2", 38), ZoneKind::Campaign);
        assert_eq!(
            classify_area_id(Game::Poe2, "MapUberBoss_Arbiter", 82),
            ZoneKind::Map
        );
        assert_eq!(
            classify_area_id(Game::Poe2, "Abyss_Depths", 79),
            ZoneKind::Map
        );
        assert_eq!(
            classify_area_id(Game::Poe1, "MapWorldsTownSquare", 83),
            ZoneKind::Map
        );
    }

    #[test]
    fn state_transitions_detect_map_return_and_preserve_combat_level_in_hideout() {
        let mut state = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };

        // Enter T15 Waystone (area level 79).
        let returned = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "MapSwampTower".to_owned(),
                area_level: 79,
                seed: Some(1),
            },
        );
        assert!(!returned);
        assert!(state.is_in_map());
        assert_eq!(state.current_farming_level(Game::Poe2), Some(79));
        assert_eq!(
            state.status_summary().as_deref(),
            Some("PoE 2 · Map Lvl 79")
        );

        // Opening Atlas overlay does not clear Map status.
        let returned_atlas = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::SceneChanged {
                scene_name: "Atlas".to_owned(),
            },
        );
        assert!(!returned_atlas);
        assert!(state.is_in_map());

        // Return to Hideout -> signals flush, clears in_map, keeps last_combat_area_level = 79.
        let returned_ho = apply_log_event(
            &mut state,
            Game::Poe2,
            &LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(2),
            },
        );
        assert!(returned_ho);
        assert!(!state.is_in_map());
        assert_eq!(state.current_farming_level(Game::Poe2), Some(79));
        assert_eq!(state.status_summary().as_deref(), Some("PoE 2 · Hideout"));

        // AFK toggle updates status summary and is_afk().
        let _ = apply_log_event(&mut state, Game::Poe2, &LogEvent::AfkChanged(true));
        assert!(state.is_afk());
        assert_eq!(state.status_summary().as_deref(), Some("PoE 2 · AFK"));
    }

    #[test]
    fn evaluates_area_level_filter_nudges_for_poe1_and_poe2() {
        // PoE 1: LeagueStart + Leveling enabled in T16 (area level 83) triggers quiet non-numeric nudge.
        let mut p1 = FilterProfile::for_preset(Game::Poe1, FilterStrictness::LeagueStart);
        p1.leveling.enabled = true;
        let nudge = evaluate_filter_area_nudge(Game::Poe1, 83, &p1).expect("expected nudge");
        assert_eq!(nudge.area_level, 83);
        assert_eq!(nudge.reasons.len(), 4);
        assert_eq!(nudge.label, "Area 83 · Check filter");
        assert_eq!(nudge.target, FilterNudgeTarget::Leveling);

        // PoE 1: Strict profile with low map tier targets MinMapTier directly.
        let mut p1_maps = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        p1_maps.poe1.min_map_tier = 1;
        let p1_map_nudge =
            evaluate_filter_area_nudge(Game::Poe1, 83, &p1_maps).expect("expected map nudge");
        assert_eq!(p1_map_nudge.target, FilterNudgeTarget::MinMapTier);

        // PoE 1: Strict profile with 84+ crafting bases targets CraftingBases directly.
        let mut p1_bases = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        p1_bases.poe1.crafting_bases = Poe1CraftingBaseMode::Ilvl84Plus;
        let p1_base_nudge =
            evaluate_filter_area_nudge(Game::Poe1, 83, &p1_bases).expect("expected base nudge");
        assert_eq!(p1_base_nudge.target, FilterNudgeTarget::CraftingBases);

        // PoE 1: Strict profile in T16 (area level 83) has zero nudges.
        let p1_strict = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        assert_eq!(evaluate_filter_area_nudge(Game::Poe1, 83, &p1_strict), None);

        // PoE 2: Standard with leveling still on in lvl 70 Waystone triggers single leveling nudge.
        let mut p2 = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        p2.leveling.enabled = true;
        let p2_nudge = evaluate_filter_area_nudge(Game::Poe2, 70, &p2).expect("expected nudge");
        assert_eq!(p2_nudge.label, "Area 70 · Leveling on");
        assert_eq!(p2_nudge.target, FilterNudgeTarget::Leveling);

        // PoE 2: Standard in lvl 80 with All 80+ bases triggers single base nudge.
        let mut p2_bases = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        p2_bases.poe2.clean_crafting_bases = Poe2CraftingBaseMode::All80Plus;
        p2_bases.poe2.min_waystone_tier = 14;
        let p2_base_nudge =
            evaluate_filter_area_nudge(Game::Poe2, 80, &p2_bases).expect("expected base nudge");
        assert_eq!(p2_base_nudge.label, "Area 80 · 80+ bases");
        assert_eq!(p2_base_nudge.target, FilterNudgeTarget::CleanCraftingBases);

        // PoE 2: Standard in lvl 80 with T1+ waystones triggers MinWaystoneTier nudge.
        let mut p2_ws = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        p2_ws.poe2.min_waystone_tier = 1;
        let p2_ws_nudge =
            evaluate_filter_area_nudge(Game::Poe2, 80, &p2_ws).expect("expected waystone nudge");
        assert_eq!(p2_ws_nudge.label, "Area 80 · T1+ waystones");
        assert_eq!(p2_ws_nudge.target, FilterNudgeTarget::MinWaystoneTier);
    }

    #[test]
    fn parses_steam_library_folders_vdf() {
        let sample = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"      "D:\\Games\\SteamLibrary"
    }
}
"#;
        let dirs = parse_steam_library_folders(sample);
        assert_eq!(
            dirs,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\Games\SteamLibrary"),
            ]
        );
    }

    #[test]
    fn tailer_reads_appends_partial_lines_and_handles_truncation() {
        let path = temp_log_path("tailer");
        std::fs::write(
            &path,
            "[DEBUG] Generating level 79 area \"MapSwamp\" with seed 1\n",
        )
        .unwrap();

        let mut tailer = LogFileTailer::new(Game::Poe2, path.clone());
        let initial = tailer.poll_events().unwrap();
        assert_eq!(initial.len(), 1);

        // Append a partial line without newline -> must wait until newline arrives.
        {
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(b"[INFO] : AFK mode is now ").unwrap();
        }
        assert_eq!(tailer.poll_events().unwrap(), Vec::new());

        // Complete the line -> parsed cleanly.
        {
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(b"ON.\n").unwrap();
        }
        assert_eq!(
            tailer.poll_events().unwrap(),
            vec![LogEvent::AfkChanged(true)]
        );

        // Truncate/recreate file (simulating PoE 2 restart) -> offset resets cleanly.
        std::fs::write(
            &path,
            "[DEBUG] Generating level 65 area \"HideoutShoreline\" with seed 9\n",
        )
        .unwrap();
        assert_eq!(
            tailer.poll_events().unwrap(),
            vec![LogEvent::AreaGenerated {
                area_id: "HideoutShoreline".to_owned(),
                area_level: 65,
                seed: Some(9),
            }]
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn poe1_delve_encampment_area_pairing_and_login_scene_exit_work() {
        assert_eq!(
            classify_area_id(Game::Poe1, "Delve_Main", 83),
            ZoneKind::Town
        );

        let mut state = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let generated = parse_log_line(
            Game::Poe1,
            r#"2026/12/20 14:22:10 123 [DEBUG Client 4242] Generating level 83 area "MapWorldsCemetery" with seed 7"#,
        )
        .unwrap();
        assert!(!apply_log_event(&mut state, Game::Poe1, &generated));
        let enter = parse_log_line(
            Game::Poe1,
            "2026/12/20 14:22:11 124 [INFO Client 4242] : You have entered Cemetery.",
        )
        .unwrap();
        assert!(!apply_log_event(&mut state, Game::Poe1, &enter));
        let zone = state.poe1.zone.as_ref().unwrap();
        assert_eq!(zone.kind, ZoneKind::Map);
        assert_eq!(zone.area_name, "Cemetery");
        assert_eq!(zone.area_level, Some(83));

        // Logging out to character select in PoE 1 clears Map state and signals flush.
        let login = parse_log_line(
            Game::Poe1,
            "2026/12/20 14:25:00 125 [INFO Client 4242] [SCENE] Set Source [Login]",
        )
        .unwrap();
        assert!(apply_log_event(&mut state, Game::Poe1, &login));
        assert!(!state.is_in_map());
        assert_eq!(state.current_farming_level(Game::Poe1), Some(83));
    }

    #[test]
    fn tailer_seeds_large_files_from_tail_skipping_partial_first_line() {
        let path = temp_log_path("large");
        let mut content = String::new();
        // Exceed `INITIAL_TAIL_BYTES` (256 KiB) with noise lines before a real map line.
        let filler = "2026/12/20 10:00:00 1 [INFO Client 1] unrelated noise padding line\n";
        while content.len() < 300 * 1024 {
            content.push_str(filler);
        }
        content.push_str(
            "2026/12/20 14:00:00 2 [DEBUG Client 1] Generating level 81 area \"MapSwamp\" with seed 99\n",
        );
        std::fs::write(&path, content).unwrap();

        let mut tailer = LogFileTailer::new(Game::Poe2, path.clone());
        let events = tailer.poll_events().unwrap();
        assert_eq!(
            events,
            vec![LogEvent::AreaGenerated {
                area_id: "MapSwamp".to_owned(),
                area_level: 81,
                seed: Some(99),
            }]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dual_game_seed_prefers_newer_file_and_path_reset_clears_stale_state() {
        let p1_path = temp_log_path("dual-p1");
        let p2_path = temp_log_path("dual-p2");

        // Write PoE 2 first (older mtime) in Map state, then PoE 1 (newer mtime) in Hideout.
        std::fs::write(
            &p2_path,
            "[DEBUG] Generating level 79 area \"MapSwamp\" with seed 1\n",
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(25));
        std::fs::write(
            &p1_path,
            "[DEBUG Client 1] Generating level 60 area \"HideoutShoreline\" with seed 2\n",
        )
        .unwrap();

        let cfg = ClientLogConfig {
            enabled: true,
            batch_in_map: true,
            suppress_when_afk: true,
            capture_trade_whispers: false,
            boss_drop_prompts: true,
            poe1_log_path: Some(p1_path.display().to_string()),
            poe2_log_path: Some(p2_path.display().to_string()),
        };
        let state = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let (state, p1_slot, p2_slot) = poll_both_games(
            state,
            GameWatchSlot::default(),
            GameWatchSlot::default(),
            &cfg,
            Instant::now(),
        );
        assert_eq!(state.active_game, Some(Game::Poe1));
        assert!(!state.is_in_map());

        // Switching PoE 1 path to a new empty file clears prior PoE 1 zone and falls back active_game.
        let p1_alt = temp_log_path("dual-p1-alt");
        std::fs::write(&p1_alt, "").unwrap();
        let cfg2 = ClientLogConfig {
            poe1_log_path: Some(p1_alt.display().to_string()),
            ..cfg
        };
        let (state2, _, _) = poll_both_games(state, p1_slot, p2_slot, &cfg2, Instant::now());
        assert_eq!(state2.poe1.zone, None);
        assert_eq!(state2.active_game, Some(Game::Poe2));
        assert!(state2.is_in_map());

        let _ = std::fs::remove_file(&p1_path);
        let _ = std::fs::remove_file(&p1_alt);
        let _ = std::fs::remove_file(&p2_path);
    }

    #[test]
    fn deleted_override_clears_map_state_and_ignored_scene_does_not_hijack_active_game() {
        let p1_path = temp_log_path("edge-p1");
        let p2_path = temp_log_path("edge-p2");

        // PoE 1 has an active Map, PoE 2 has a newer file containing only an ignored Atlas scene.
        std::fs::write(
            &p1_path,
            "[DEBUG Client 1] Generating level 83 area \"MapWorldsCemetery\" with seed 1\n",
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(25));
        std::fs::write(&p2_path, "[INFO Client 2] [SCENE] Set Source [Atlas]\n").unwrap();

        let cfg = ClientLogConfig {
            enabled: true,
            batch_in_map: true,
            suppress_when_afk: true,
            capture_trade_whispers: false,
            boss_drop_prompts: true,
            poe1_log_path: Some(p1_path.display().to_string()),
            poe2_log_path: Some(p2_path.display().to_string()),
        };
        let state = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        let (state, p1_slot, p2_slot) = poll_both_games(
            state,
            GameWatchSlot::default(),
            GameWatchSlot::default(),
            &cfg,
            Instant::now(),
        );
        assert_eq!(state.active_game, Some(Game::Poe1));
        assert!(state.is_in_map());

        // Deleting the PoE 1 override file while in a Map clears Map state and surfaces a plain error.
        std::fs::remove_file(&p1_path).unwrap();
        let (state_after_delete, p1_slot_after, _) =
            poll_both_games(state, p1_slot, p2_slot, &cfg, Instant::now());
        assert!(!state_after_delete.is_in_map());
        assert_eq!(state_after_delete.poe1.zone, None);
        assert_eq!(state_after_delete.active_game, None);
        assert!(state_after_delete.poe1.error.is_some());
        assert!(p1_slot_after.tailer.is_none());

        let _ = std::fs::remove_file(&p2_path);
    }

    #[test]
    fn trade_whisper_capture_is_opt_in_and_ignores_historical_seed_lines() {
        use std::io::Write as _;

        let p1_path = temp_log_path("whisper-p1");
        let p2_path = temp_log_path("whisper-p2");
        let whisper_line = "2026/05/01 12:00:00 12345 1234 [INFO Client 1] @From BuyerOne: Hi, I would like to buy your Headhunter listed for 85 divine in Covens (stash tab \"Sales\"; position: left 1, top 1)\n";
        let chat_line =
            "2026/05/01 12:00:01 12346 1234 [INFO Client 1] @From Friend: hey wanna run maps?\n";
        std::fs::write(&p1_path, format!("{whisper_line}{chat_line}")).unwrap();
        std::fs::write(&p2_path, "").unwrap();

        let cfg_on = ClientLogConfig {
            enabled: true,
            batch_in_map: true,
            suppress_when_afk: true,
            capture_trade_whispers: true,
            boss_drop_prompts: true,
            poe1_log_path: Some(p1_path.display().to_string()),
            poe2_log_path: Some(p2_path.display().to_string()),
        };
        let state = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };

        // Initial seed must ignore historical whispers even when opt-in is enabled.
        let (state, p1_slot, p2_slot) = poll_both_games(
            state,
            GameWatchSlot::default(),
            GameWatchSlot::default(),
            &cfg_on,
            Instant::now(),
        );
        assert_eq!(state.poe1.recent_whispers.len(), 0);

        // Append a live outgoing buy whisper + non-trade chat line.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&p1_path)
            .unwrap();
        writeln!(
            f,
            "2026/05/01 12:05:00 22345 1234 [INFO Client 1] @To SellerTwo: Hi, I'd like to buy your 10 Divine Orb for my 1500 chaos in Covens."
        )
        .unwrap();
        writeln!(
            f,
            "2026/05/01 12:05:01 22346 1234 [INFO Client 1] @From Friend: gl hf"
        )
        .unwrap();
        drop(f);

        // Disabled capture ignores the live whisper.
        let cfg_off = ClientLogConfig {
            capture_trade_whispers: false,
            ..cfg_on.clone()
        };
        let (state_off, _, _) = poll_both_games(
            state.clone(),
            GameWatchSlot::default(),
            GameWatchSlot::default(),
            &cfg_off,
            Instant::now(),
        );
        assert_eq!(state_off.poe1.recent_whispers.len(), 0);

        // Enabled capture records the live trade whisper and ignores casual chat.
        let (state_live, _, _) = poll_both_games(state, p1_slot, p2_slot, &cfg_on, Instant::now());
        assert_eq!(state_live.poe1.recent_whispers.len(), 1);
        let ev = state_live.poe1.recent_whispers[0].clone();
        assert_eq!(ev.player, "SellerTwo");
        assert_eq!(ev.item, "Divine Orb");
        assert!((ev.quantity - 10.0).abs() < 1e-6);
        assert!((ev.price - 1500.0).abs() < 1e-6);
        assert_eq!(ev.unit, "c");
        assert_eq!(ev.league.as_deref(), Some("Covens"));

        // Rapid second whisper with a different quantity is NOT deduplicated.
        let mut f2 = std::fs::OpenOptions::new()
            .append(true)
            .open(&p1_path)
            .unwrap();
        writeln!(
            f2,
            "2026/05/01 12:05:02 22347 1234 [INFO Client 1] @To SellerTwo: Hi, I'd like to buy your 20 Divine Orb for my 1500 chaos in Covens."
        )
        .unwrap();
        drop(f2);
        let mut state_after = state_live;
        apply_log_event(
            &mut state_after,
            Game::Poe1,
            &LogEvent::TradeWhisper(TradeWhisperEvent {
                quantity: 20.0,
                ..ev.clone()
            }),
        );
        assert_eq!(state_after.poe1.recent_whispers.len(), 2);

        // Opting out of whisper capture clears buffered whispers.
        clear_recent_whispers(&mut state_after);
        assert_eq!(state_after.poe1.recent_whispers.len(), 0);

        let _ = std::fs::remove_file(&p1_path);
        let _ = std::fs::remove_file(&p2_path);
    }

    #[test]
    fn maven_hub_classifies_as_map_and_preserves_level_and_seed() {
        let mut state = ClientLogState {
            enabled: true,
            ..ClientLogState::default()
        };
        apply_log_event(
            &mut state,
            Game::Poe1,
            &LogEvent::AreaGenerated {
                area_id: "MavenHub".to_owned(),
                area_level: 85,
                seed: Some(42),
            },
        );
        let zone = state.poe1.zone.as_ref().expect("MavenHub zone");
        assert_eq!(zone.kind, ZoneKind::Map);
        assert_eq!(zone.area_id.as_deref(), Some("MavenHub"));
        assert_eq!(zone.area_level, Some(85));
        assert_eq!(zone.instance_seed.as_deref(), Some("MavenHub:42"));
    }

    #[test]
    fn unsafe_log_path_override_is_rejected_without_touching_filesystem() {
        for bad in [
            r"\\evil\share\Client.txt",
            r"//evil/share/Client.txt",
            r"\\?\UNC\evil\share\Client.txt",
            r"\\.\pipe\client_log",
            r"C:\Games\..\Windows\win.ini",
        ] {
            let mut state = ClientLogState::default();
            let mut slot = GameWatchSlot::default();
            let outcome = poll_single_game(
                &mut state,
                &mut slot,
                Game::Poe1,
                Some(bad),
                false,
                Instant::now(),
            );
            assert!(!outcome.live_events);
            assert!(slot.tailer.is_none());
            assert!(state.poe1.resolved_path.is_none());
            assert!(
                state.poe1.error.is_some(),
                "expected `{bad}` to report a validation error"
            );

            let mut tailer = LogFileTailer::new(Game::Poe1, PathBuf::from(bad));
            let err = tailer.poll_events_with_options(false).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }

        // Filesystem-level rejection (directory instead of regular file) must also
        // fail closed without populating `resolved_path` or keeping a tailer.
        let dir = std::env::temp_dir().join(format!(
            "avarum-client-log-dir-reject-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = ClientLogState::default();
        let mut slot = GameWatchSlot::default();
        let _ = poll_single_game(
            &mut state,
            &mut slot,
            Game::Poe1,
            dir.to_str(),
            false,
            Instant::now(),
        );
        assert!(slot.tailer.is_none());
        assert!(state.poe1.resolved_path.is_none());
        assert!(state.poe1.error.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

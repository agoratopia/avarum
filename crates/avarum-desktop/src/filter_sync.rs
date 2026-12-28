//! Safe local `.filter` path resolution, pinned league resolution, and atomic
//! validate-before-write disk synchronization for PoE 1 and PoE 2.
//!
//! Resolves Windows `FOLDERID_Documents` natively via `SHGetKnownFolderPath`
//! (honoring `OneDrive` Documents redirection without spawning `reg.exe`),
//! validates compiled `.filter` text before touching disk, writes to a unique
//! sibling `.tmp` file, and atomically renames into `avarum.filter`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use avarum_core::Game;
use avarum_core::api::{BoardEventKind, LeagueInfo};
use avarum_core::filter::{FilterCompileError, compile_filter};
use avarum_core::filter_economy::FilterEconomyBoard;
use avarum_core::filter_profile::FilterProfile;
use chrono::Utc;
use dioxus::core::Task;
use dioxus::prelude::*;
use thiserror::Error;

use crate::api::ApiClient;
use crate::config::AppConfig;
use crate::format::pick_default_league;

/// Fixed output filename written inside each game's Path of Exile filter folder.
pub const FILTER_FILENAME: &str = "avarum.filter";

/// Cached Documents directory resolved once per process.
static DOCUMENTS_DIR_CACHE: OnceLock<PathBuf> = OnceLock::new();

/// Process-wide monotonic counter guaranteeing unique temporary file names.
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Serializes concurrent filter writes within this process so overlapping jobs
/// never race on rename or corrupt a shared output folder.
static FILTER_WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Errors produced when compiling or writing `avarum.filter`.
#[derive(Debug, Error)]
pub enum FilterSyncError {
    /// Filter compilation or cross-game syntax validation failed.
    #[error("Filter validation failed: {0}. Your previous filter file was left untouched.")]
    Compile(#[from] FilterCompileError),
    /// Custom filter folder override failed local-path safety validation.
    #[error("{0}")]
    InvalidPath(String),
    /// Filesystem create/write/rename failure.
    #[error("Could not write filter file: {0}")]
    Io(#[from] io::Error),
}

impl FilterSyncError {
    /// Returns a plain, actionable human-readable sentence suitable for UI
    /// banners without exposing OS or compiler internals.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::Compile(_) => {
                "Filter validation failed. Your previous filter file was left untouched.".to_owned()
            }
            Self::InvalidPath(msg) => msg.clone(),
            Self::Io(err) => match err.kind() {
                io::ErrorKind::PermissionDenied => {
                    "Permission denied while writing avarum.filter. Check your folder permissions."
                        .to_owned()
                }
                io::ErrorKind::NotFound => {
                    "Could not find the Path of Exile filter folder. Check your filter path."
                        .to_owned()
                }
                _ => "Could not write avarum.filter. Check folder permissions and disk space."
                    .to_owned(),
            },
        }
    }
}

/// Reason a filter compile + write was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSyncTrigger {
    /// User edited a filter setting or clicked Sync/Apply (shows quiet reload prompt).
    UserEdit,
    /// Background SSE `FilterEconomy` refresh (writes silently; never shows reload prompt).
    BackgroundSse,
}

/// Result of a successful validated atomic write of `avarum.filter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterSyncOutcome {
    /// Target path written on disk.
    pub path: PathBuf,
    /// Number of rendered rule blocks.
    pub rule_count: usize,
    /// `true` when economy hiding was disabled due to stale/empty market data.
    pub fail_open: bool,
    /// Optional machine-readable reason why fail-open mode engaged.
    pub stale_reason: Option<String>,
    /// Unix timestamp (seconds) when the write completed.
    pub synced_at_unix: i64,
}

/// Reactive per-game filter sync status displayed on the `Filter` view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterSyncStatus {
    /// Unix timestamp of the last successful disk write for this game.
    pub last_synced_at: Option<i64>,
    /// League name used for the last successful disk write.
    pub last_league: Option<String>,
    /// Number of rules written on the last successful write.
    pub last_rule_count: Option<usize>,
    /// Whether the last written filter ran in fail-open mode.
    pub fail_open: bool,
    /// Optional fail-open reason from the last written filter.
    pub stale_reason: Option<String>,
    /// Human-readable error sentence from the most recent failed sync, if any.
    pub last_error: Option<String>,
    /// Quiet reload banner flag (`true` ONLY after user edit or Sync/Apply, never on SSE).
    pub show_reload_prompt: bool,
}

impl FilterSyncStatus {
    /// Applies a successful sync outcome, updating `show_reload_prompt` strictly
    /// according to `trigger`.
    pub fn record_success(
        &mut self,
        league: &str,
        outcome: &FilterSyncOutcome,
        trigger: FilterSyncTrigger,
    ) {
        self.last_synced_at = Some(outcome.synced_at_unix);
        self.last_league = Some(league.to_owned());
        self.last_rule_count = Some(outcome.rule_count);
        self.fail_open = outcome.fail_open;
        self.stale_reason.clone_from(&outcome.stale_reason);
        self.last_error = None;
        if trigger == FilterSyncTrigger::UserEdit {
            self.show_reload_prompt = true;
        }
    }

    /// Records a failed sync while preserving previous sync metadata and existing file.
    pub fn record_error(&mut self, message: String) {
        self.last_error = Some(message);
    }
}

/// Reactive per-game filter sync controller shared between `App` (SSE auto-sync)
/// and `FilterView` (user edits and manual Sync & Apply).
#[derive(Clone, Copy)]
pub struct FilterSyncHandle {
    poe1_board: Signal<Option<Arc<FilterEconomyBoard>>>,
    poe2_board: Signal<Option<Arc<FilterEconomyBoard>>>,
    poe1_status: Signal<FilterSyncStatus>,
    poe2_status: Signal<FilterSyncStatus>,
    poe1_syncing: Signal<bool>,
    poe2_syncing: Signal<bool>,
    poe1_seq: Signal<Arc<AtomicU64>>,
    poe2_seq: Signal<Arc<AtomicU64>>,
    poe1_pending_user_edit: Signal<bool>,
    poe2_pending_user_edit: Signal<bool>,
    poe1_task: Signal<Option<Task>>,
    poe2_task: Signal<Option<Task>>,
}

impl FilterSyncHandle {
    /// Returns the currently cached [`FilterEconomyBoard`] for `game`.
    pub fn board(&self, game: Game) -> Option<Arc<FilterEconomyBoard>> {
        match game {
            Game::Poe1 => (self.poe1_board)(),
            Game::Poe2 => (self.poe2_board)(),
        }
    }

    /// Returns the current [`FilterSyncStatus`] for `game`.
    pub fn status(&self, game: Game) -> FilterSyncStatus {
        match game {
            Game::Poe1 => (self.poe1_status)(),
            Game::Poe2 => (self.poe2_status)(),
        }
    }

    /// Returns `true` when a compile/write or fetch is in flight for `game`.
    pub fn syncing(&self, game: Game) -> bool {
        match game {
            Game::Poe1 => (self.poe1_syncing)(),
            Game::Poe2 => (self.poe2_syncing)(),
        }
    }

    /// Dismisses the quiet reload prompt banner for `game`.
    pub fn dismiss_reload_prompt(&self, game: Game) {
        let mut sig = self.status_sig(game);
        sig.write().show_reload_prompt = false;
    }

    /// Clears the last recorded economy or file-sync error banner for `game`.
    pub fn dismiss_error(&self, game: Game) {
        let mut sig = self.status_sig(game);
        sig.write().last_error = None;
    }

    /// Cancels any in-flight task for `game` and clears the `syncing` flag.
    pub fn cancel_inflight(&self, game: Game) {
        let mut task_sig = self.task_sig(game);
        if let Some(prev) = task_sig.write().take() {
            prev.cancel();
        }
        let seq_atomic = self.seq_sig(game).peek().clone();
        seq_atomic.fetch_add(1, Ordering::AcqRel);
        let mut syncing_sig = self.syncing_sig(game);
        syncing_sig.set(false);
    }

    const fn board_sig(&self, game: Game) -> Signal<Option<Arc<FilterEconomyBoard>>> {
        match game {
            Game::Poe1 => self.poe1_board,
            Game::Poe2 => self.poe2_board,
        }
    }

    const fn status_sig(&self, game: Game) -> Signal<FilterSyncStatus> {
        match game {
            Game::Poe1 => self.poe1_status,
            Game::Poe2 => self.poe2_status,
        }
    }

    const fn syncing_sig(&self, game: Game) -> Signal<bool> {
        match game {
            Game::Poe1 => self.poe1_syncing,
            Game::Poe2 => self.poe2_syncing,
        }
    }

    const fn seq_sig(&self, game: Game) -> Signal<Arc<AtomicU64>> {
        match game {
            Game::Poe1 => self.poe1_seq,
            Game::Poe2 => self.poe2_seq,
        }
    }

    const fn pending_user_edit_sig(&self, game: Game) -> Signal<bool> {
        match game {
            Game::Poe1 => self.poe1_pending_user_edit,
            Game::Poe2 => self.poe2_pending_user_edit,
        }
    }

    const fn task_sig(&self, game: Game) -> Signal<Option<Task>> {
        match game {
            Game::Poe1 => self.poe1_task,
            Game::Poe2 => self.poe2_task,
        }
    }

    /// Runs a validated local compile + atomic disk write for `profile`.
    ///
    /// - When `bypass_local_board` is `false` and the cached board matches
    ///   `(profile.game, effective_league)`, recompiles immediately without an HTTP round-trip.
    /// - When `invalidate_http_cache` is `true` (manual Re-sync Economy), invalidates
    ///   the HTTP `ETag` cache before fetching.
    /// - If a `UserEdit` write was in flight and gets superseded by a `BackgroundSse`
    ///   refresh, `UserEdit` priority is preserved so the reload prompt is never dropped.
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_sync(
        &self,
        client: Option<ApiClient>,
        leagues: &[LeagueInfo],
        profile: FilterProfile,
        active_league: Option<&str>,
        trigger: FilterSyncTrigger,
        bypass_local_board: bool,
        invalidate_http_cache: bool,
    ) {
        let game = profile.game;
        let mut pending_sig = self.pending_user_edit_sig(game);
        if trigger == FilterSyncTrigger::UserEdit {
            pending_sig.set(true);
        }
        let effective_trigger = if *pending_sig.peek() {
            FilterSyncTrigger::UserEdit
        } else {
            trigger
        };

        let mut task_sig = self.task_sig(game);
        if let Some(prev) = task_sig.write().take() {
            prev.cancel();
        }
        let seq_atomic = self.seq_sig(game).peek().clone();
        let seq = seq_atomic.fetch_add(1, Ordering::AcqRel).wrapping_add(1);

        let mut board_sig = self.board_sig(game);
        let mut status_sig = self.status_sig(game);
        let mut syncing_sig = self.syncing_sig(game);

        let Some(pinned_league) = resolve_pinned_filter_league(leagues, &profile, active_league)
        else {
            syncing_sig.set(false);
            return;
        };

        let cached_match = (!bypass_local_board)
            .then(|| board_sig.peek().clone())
            .flatten()
            .filter(|b| b.game == game && b.league == pinned_league);

        syncing_sig.set(true);
        let task = spawn(async move {
            let board = if let Some(existing) = cached_match {
                existing
            } else {
                let Some(api) = client else {
                    if seq_atomic.load(Ordering::Acquire) == seq {
                        syncing_sig.set(false);
                    }
                    return;
                };
                if invalidate_http_cache {
                    api.invalidate_board(BoardEventKind::FilterEconomy);
                }
                match api.filter_economy(game, &pinned_league).await {
                    Ok(fetched) => {
                        if seq_atomic.load(Ordering::Acquire) != seq {
                            return;
                        }
                        board_sig.set(Some(Arc::clone(&fetched)));
                        fetched
                    }
                    Err(err) => {
                        if seq_atomic.load(Ordering::Acquire) == seq {
                            syncing_sig.set(false);
                            tracing::warn!(game = %game, league = %pinned_league, error = %err, "filter economy fetch failed");
                            status_sig.write().record_error(err.user_message());
                        }
                        return;
                    }
                }
            };

            let board_for_write = Arc::clone(&board);
            let profile_for_write = profile.clone();
            let seq_for_write = Arc::clone(&seq_atomic);
            let write_res = tokio::task::spawn_blocking(move || {
                let _guard = FILTER_WRITE_LOCK
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if seq_for_write.load(Ordering::Acquire) != seq {
                    return Ok(None);
                }
                compile_and_write_filter_locked(&board_for_write, &profile_for_write).map(Some)
            })
            .await;

            if seq_atomic.load(Ordering::Acquire) != seq {
                return;
            }
            syncing_sig.set(false);
            match write_res {
                Ok(Ok(Some(outcome))) => {
                    pending_sig.set(false);
                    status_sig
                        .write()
                        .record_success(&pinned_league, &outcome, effective_trigger);
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    tracing::warn!(game = %game, league = %pinned_league, error = %err, "filter compile/write failed");
                    status_sig.write().record_error(err.user_message());
                }
                Err(join_err) => {
                    tracing::warn!(game = %game, league = %pinned_league, error = %join_err, "filter write worker panicked or cancelled");
                    status_sig.write().record_error(
                        "Could not finish writing avarum.filter. Try syncing again.".to_owned(),
                    );
                }
            }
        });
        task_sig.set(Some(task));
    }
}

/// Returns `true` when silent startup/SSE background filter writes are allowed.
#[must_use]
pub const fn should_run_background_filter_sync(
    auto_sync_enabled: bool,
    first_run_onboarding: bool,
) -> bool {
    auto_sync_enabled && !first_run_onboarding
}

/// Initializes the app-wide per-game filter sync controller and wires silent
/// background SSE auto-sync for both PoE 1 and PoE 2 pinned leagues.
pub fn use_filter_sync_controller(
    cfg: Signal<AppConfig>,
    leagues: Signal<Vec<LeagueInfo>>,
    api_client: Option<&ApiClient>,
    poe1_rev: Signal<u64>,
    poe2_rev: Signal<u64>,
    first_run_onboarding: bool,
) -> FilterSyncHandle {
    let handle = FilterSyncHandle {
        poe1_board: use_signal(|| Option::<Arc<FilterEconomyBoard>>::None),
        poe2_board: use_signal(|| Option::<Arc<FilterEconomyBoard>>::None),
        poe1_status: use_signal(FilterSyncStatus::default),
        poe2_status: use_signal(FilterSyncStatus::default),
        poe1_syncing: use_signal(|| false),
        poe2_syncing: use_signal(|| false),
        poe1_seq: use_signal(|| Arc::new(AtomicU64::new(0))),
        poe2_seq: use_signal(|| Arc::new(AtomicU64::new(0))),
        poe1_pending_user_edit: use_signal(|| false),
        poe2_pending_user_edit: use_signal(|| false),
        poe1_task: use_signal(|| Option::<Task>::None),
        poe2_task: use_signal(|| Option::<Task>::None),
    };

    let auto_sync_enabled = cfg().loot_filter_auto_sync;
    for (game, rev_sig) in [(Game::Poe1, poe1_rev), (Game::Poe2, poe2_rev)] {
        let client_clone = api_client.cloned();
        let remembered_league = cfg().remembered_league(game).map(str::to_owned);
        let mut last_rev = use_signal(|| 0u64);
        let mut prev_auto_sync = use_signal(|| auto_sync_enabled);
        use_effect(use_reactive(
            &(
                client_clone,
                leagues(),
                remembered_league,
                rev_sig(),
                auto_sync_enabled,
                first_run_onboarding,
            ),
            move |(
                cur_client,
                cur_leagues,
                cur_remembered_league,
                rev,
                auto_sync,
                in_first_run,
            )| {
                let was_auto_sync = *prev_auto_sync.peek();
                if was_auto_sync != auto_sync {
                    prev_auto_sync.set(auto_sync);
                }
                let Some(client) = cur_client else {
                    handle.cancel_inflight(game);
                    return;
                };
                if !auto_sync {
                    if was_auto_sync && !*handle.pending_user_edit_sig(game).peek() {
                        handle.cancel_inflight(game);
                    }
                    return;
                }
                if !should_run_background_filter_sync(auto_sync, in_first_run) {
                    return;
                }
                if cur_leagues.is_empty() {
                    return;
                }
                let rev_changed = rev != *last_rev.peek();
                if rev_changed {
                    last_rev.set(rev);
                }
                let profile = cfg.peek().filter_profile(game);
                let target_league = resolve_pinned_filter_league(
                    &cur_leagues,
                    &profile,
                    cur_remembered_league.as_deref(),
                );
                let has_matching_board = handle.board_sig(game).peek().as_ref().is_some_and(|b| {
                    b.game == game && Some(b.league.as_str()) == target_league.as_deref()
                });
                if rev_changed || !has_matching_board {
                    // SSE handler in `api.rs` already invalidated `BoardEventKind::FilterEconomy`;
                    // bypass the local board cache without re-invalidating the shared ETag generation.
                    handle.trigger_sync(
                        Some(client),
                        &cur_leagues,
                        profile,
                        cur_remembered_league.as_deref(),
                        FilterSyncTrigger::BackgroundSse,
                        rev_changed,
                        false,
                    );
                }
            },
        ));
    }

    handle
}

/// Resolves the user's Documents folder, honoring Windows `FOLDERID_Documents`
/// redirection (including `OneDrive` Documents) with `%USERPROFILE%\Documents` fallback.
#[must_use]
pub fn resolve_documents_dir() -> PathBuf {
    DOCUMENTS_DIR_CACHE
        .get_or_init(detect_documents_dir)
        .clone()
}

/// Resolves the default Path of Exile filter directory for `game`.
///
/// - PoE 1: `<Documents>\My Games\Path of Exile`
/// - PoE 2: `<Documents>\My Games\Path of Exile 2`
#[must_use]
pub fn default_filter_dir(game: Game) -> PathBuf {
    let subdir = match game {
        Game::Poe1 => "Path of Exile",
        Game::Poe2 => "Path of Exile 2",
    };
    resolve_documents_dir().join("My Games").join(subdir)
}

/// Resolves the full `avarum.filter` target path for `profile`, honoring
/// `profile.output_dir_override` only when it passes local-path safety validation.
#[must_use]
pub fn resolve_filter_path(profile: &FilterProfile) -> PathBuf {
    if let Some(custom) = profile
        .output_dir_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Ok(valid_dir) = crate::local_path::validate_local_path_syntax(custom)
    {
        return valid_dir.join(FILTER_FILENAME);
    }
    default_filter_dir(profile.game).join(FILTER_FILENAME)
}

/// Resolves and validates the full `avarum.filter` target path for `profile`.
///
/// Unlike [`resolve_filter_path`], fails closed with [`FilterSyncError::InvalidPath`]
/// when `profile.output_dir_override` is non-empty and unsafe.
///
/// # Errors
/// Returns [`FilterSyncError::InvalidPath`] when `output_dir_override` is rejected.
pub fn resolve_validated_filter_path(profile: &FilterProfile) -> Result<PathBuf, FilterSyncError> {
    if let Some(custom) = profile
        .output_dir_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let valid_dir = crate::local_path::validate_local_path_syntax(custom)
            .map_err(|err| FilterSyncError::InvalidPath(err.to_string()))?;
        return Ok(valid_dir.join(FILTER_FILENAME));
    }
    Ok(default_filter_dir(profile.game).join(FILTER_FILENAME))
}

/// Returns the active pinned league name for `profile` only when
/// `profile.pinned_league` is non-empty and either no leagues for `profile.game`
/// are loaded yet or `(profile.game, name)` is present in `leagues`.
#[must_use]
pub fn active_pinned_league<'a>(
    leagues: &[LeagueInfo],
    profile: &'a FilterProfile,
) -> Option<&'a str> {
    let name = profile
        .pinned_league
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let has_game_leagues = leagues.iter().any(|l| l.game == profile.game);
    if !has_game_leagues
        || leagues
            .iter()
            .any(|l| l.game == profile.game && l.name == name)
    {
        Some(name)
    } else {
        None
    }
}

/// Resolves the effective filter league for `profile`.
///
/// - When `profile.pinned_league` is configured and available (or when no
///   leagues for `profile.game` are loaded), uses the explicit pinned league
///   regardless of `active_league`.
/// - When `profile.pinned_league` is unset (`None`, blank, or ended), follows the
///   active `TitleBar` league (`active_league`) when available, falling back to
///   the game's default softcore challenge league via [`pick_default_league`]
///   only if no active league is set.
#[must_use]
pub fn resolve_pinned_filter_league(
    leagues: &[LeagueInfo],
    profile: &FilterProfile,
    active_league: Option<&str>,
) -> Option<String> {
    if let Some(name) = active_pinned_league(leagues, profile) {
        return Some(name.to_owned());
    }

    let pinned = profile
        .pinned_league
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let has_game_leagues = leagues.iter().any(|l| l.game == profile.game);
    let active = active_league.map(str::trim).filter(|s| !s.is_empty());
    if let Some(name) = active
        && !has_game_leagues
    {
        return Some(name.to_owned());
    }

    pick_default_league(leagues, profile.game, active).or_else(|| pinned.map(str::to_owned))
}

/// Returns `true` when `profile` has an active pinned league (in `leagues`, or
/// while offline) whose resolved league differs from the active `TitleBar`
/// league.
#[must_use]
pub fn is_pinned_league_mismatch(
    leagues: &[LeagueInfo],
    profile: &FilterProfile,
    resolved_league: Option<&str>,
    active_league: Option<&str>,
) -> bool {
    if active_pinned_league(leagues, profile).is_none() {
        return false;
    }
    match (
        resolved_league.map(str::trim).filter(|s| !s.is_empty()),
        active_league.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(resolved), Some(active)) => resolved != active,
        _ => false,
    }
}

#[cfg(test)]
fn compile_and_write_filter_to(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    target_path: &Path,
) -> Result<FilterSyncOutcome, FilterSyncError> {
    let _guard = FILTER_WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    compile_and_write_filter_to_unlocked(board, profile, target_path)
}

fn compile_and_write_filter_locked(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
) -> Result<FilterSyncOutcome, FilterSyncError> {
    let target = resolve_validated_filter_path(profile)?;
    compile_and_write_filter_to_unlocked(board, profile, &target)
}

fn compile_and_write_filter_to_unlocked(
    board: &FilterEconomyBoard,
    profile: &FilterProfile,
    target_path: &Path,
) -> Result<FilterSyncOutcome, FilterSyncError> {
    let compiled = compile_filter(board, profile)?;

    crate::local_path::verify_local_filter_output_file(target_path)
        .map_err(|err| FilterSyncError::InvalidPath(err.to_string()))?;

    if let Some(parent) = target_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }

    let tmp_path = crate::local_path::create_and_write_unique_temp(
        target_path,
        FILTER_FILENAME,
        &TMP_FILE_SEQ,
        compiled.text.as_bytes(),
        false,
    )?;
    if let Err(err) = crate::local_path::rename_replacing_with_retry(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(FilterSyncError::Io(err));
    }

    Ok(FilterSyncOutcome {
        path: target_path.to_path_buf(),
        rule_count: compiled.rule_count,
        fail_open: compiled.fail_open,
        stale_reason: compiled.stale_reason,
        synced_at_unix: Utc::now().timestamp(),
    })
}

fn detect_documents_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(path) = query_windows_known_documents_dir() {
            return path;
        }
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(profile).join("Documents");
        }
    }

    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
    {
        return PathBuf::from(home).join("Documents");
    }

    std::env::temp_dir()
}

/// Queries Windows `SHGetKnownFolderPath(&FOLDERID_Documents, ...)` directly
/// without spawning any external process (preventing relative-path `reg.exe`
/// binary hijacking and supporting OneDrive-redirected Unicode paths natively).
#[cfg(target_os = "windows")]
fn query_windows_known_documents_dir() -> Option<PathBuf> {
    win_known_folder::documents_dir()
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod win_known_folder {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt as _;
    use std::path::PathBuf;
    use std::ptr::null_mut;

    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, SHGetKnownFolderPath};

    struct CoTaskMemGuard(*mut u16);

    impl Drop for CoTaskMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `SHGetKnownFolderPath` and
                // must be freed with `CoTaskMemFree` even on error paths.
                unsafe {
                    CoTaskMemFree(self.0.cast::<c_void>());
                }
            }
        }
    }

    pub(super) fn documents_dir() -> Option<PathBuf> {
        let folder_id = FOLDERID_Documents;
        let mut raw_path: *mut u16 = null_mut();
        // SAFETY: `folder_id` is a valid GUID on the stack for the duration of
        // the call, `dwFlags = 0` requests the current user's Documents folder,
        // and `raw_path` is freed unconditionally by `CoTaskMemGuard`.
        let hr =
            unsafe { SHGetKnownFolderPath(&raw const folder_id, 0, null_mut(), &raw mut raw_path) };
        let _guard = CoTaskMemGuard(raw_path);
        if hr < 0 || raw_path.is_null() {
            return None;
        }
        // SAFETY: On `SUCCEEDED(hr)`, `SHGetKnownFolderPath` returns a valid
        // NUL-terminated UTF-16 string pointer.
        let mut len = 0usize;
        while unsafe { *raw_path.add(len) } != 0 {
            len += 1;
        }
        let wide = unsafe { std::slice::from_raw_parts(raw_path, len) };
        let candidate = PathBuf::from(OsString::from_wide(wide));
        candidate.is_dir().then_some(candidate)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use avarum_core::Realm;
    use avarum_core::filter_profile::FilterStrictness;

    use super::*;

    fn temp_dir_path(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "avarum-desktop-filter-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn minimal_board(game: Game, league: &str) -> FilterEconomyBoard {
        FilterEconomyBoard {
            game,
            realm: Realm::Pc,
            league: league.to_owned(),
            base_unit: if game == Game::Poe1 { "c" } else { "ex" }.to_owned(),
            divine_rate: Some(150.0),
            exalted_rate: Some(1.0),
            chaos_rate: Some(1.0),
            fetched_at: Some(1_700_000_000),
            exchange_updated_at: Some(1_700_000_000),
            ninja_updated_at: Some(1_700_000_000),
            is_fresh: true,
            stale_reason: None,
            items: Vec::new(),
            unique_bases: Vec::new(),
            chancing_bases: Vec::new(),
            crafting_bases: Vec::new(),
            cluster_jewels: Vec::new(),
            item_classes: BTreeMap::new(),
            base_catalog: Vec::new(),
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_known_documents_dir_resolves_via_native_shell_api() {
        let docs = query_windows_known_documents_dir();
        if let Some(path) = docs {
            assert!(path.is_dir());
            assert!(path.is_absolute());
        }
    }

    #[test]
    fn resolve_filter_path_handles_defaults_and_overrides() {
        let mut p1 = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        let default_p1 = resolve_filter_path(&p1);
        assert!(
            default_p1.ends_with(
                Path::new("My Games")
                    .join("Path of Exile")
                    .join(FILTER_FILENAME)
            )
        );

        let p2 = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Standard);
        let default_p2 = resolve_filter_path(&p2);
        assert!(
            default_p2.ends_with(
                Path::new("My Games")
                    .join("Path of Exile 2")
                    .join(FILTER_FILENAME)
            )
        );

        p1.output_dir_override = Some("   ".to_owned());
        assert_eq!(resolve_filter_path(&p1), default_p1);

        p1.output_dir_override = Some("D:\\CustomFilters".to_owned());
        assert_eq!(
            resolve_filter_path(&p1),
            PathBuf::from("D:\\CustomFilters").join(FILTER_FILENAME)
        );

        // Unsafe UNC, device, and traversal overrides fail closed on validation
        // and never surface in display resolution.
        for unsafe_override in [
            r"\\evil\share\filters",
            r"//evil/share/filters",
            r"\\?\UNC\evil\share",
            r"\\.\pipe\filter",
            r"C:\Filters\..\Windows",
        ] {
            p1.output_dir_override = Some(unsafe_override.to_owned());
            assert!(
                matches!(
                    resolve_validated_filter_path(&p1),
                    Err(FilterSyncError::InvalidPath(_))
                ),
                "expected `{unsafe_override}` to fail validation"
            );
            assert_eq!(resolve_filter_path(&p1), default_p1);
        }
    }

    fn sample_poe1_leagues() -> Vec<LeagueInfo> {
        vec![
            LeagueInfo {
                id: 1,
                game: Game::Poe1,
                realm: Realm::Pc,
                name: "Standard".to_owned(),
                started_at: None,
                last_seen_at: Some(1_700_000_000),
                ended_at: None,
                rated_markets: 100,
            },
            LeagueInfo {
                id: 2,
                game: Game::Poe1,
                realm: Realm::Pc,
                name: "Settlers".to_owned(),
                started_at: None,
                last_seen_at: Some(1_700_000_000),
                ended_at: None,
                rated_markets: 500,
            },
            LeagueInfo {
                id: 3,
                game: Game::Poe1,
                realm: Realm::Pc,
                name: "Hardcore Settlers".to_owned(),
                started_at: None,
                last_seen_at: Some(1_700_000_000),
                ended_at: None,
                rated_markets: 50,
            },
        ]
    }

    #[test]
    fn resolve_pinned_league_handles_challenge_default_offline_and_unknown_pins() {
        let leagues = sample_poe1_leagues();

        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        // Unpinned profile without an active league falls back to the challenge default.
        assert_eq!(
            resolve_pinned_filter_league(&leagues, &profile, None).as_deref(),
            Some("Settlers")
        );
        // Unpinned profile follows the active TitleBar league when present.
        assert_eq!(
            resolve_pinned_filter_league(&leagues, &profile, Some("Standard")).as_deref(),
            Some("Standard")
        );
        assert_eq!(
            resolve_pinned_filter_league(&leagues, &profile, Some("Hardcore Settlers")).as_deref(),
            Some("Hardcore Settlers")
        );
        // Unpinned offline preserves the active TitleBar league.
        assert_eq!(
            resolve_pinned_filter_league(&[], &profile, Some("Standard")).as_deref(),
            Some("Standard")
        );

        // Explicit pin overrides the active TitleBar league online and offline.
        profile.pinned_league = Some("Hardcore Settlers".to_owned());
        assert_eq!(
            resolve_pinned_filter_league(&leagues, &profile, Some("Settlers")).as_deref(),
            Some("Hardcore Settlers")
        );
        assert_eq!(
            resolve_pinned_filter_league(&[], &profile, Some("Settlers")).as_deref(),
            Some("Hardcore Settlers")
        );

        // Ended/unknown or blank pins fall back to active TitleBar league, then challenge default.
        for pin in ["OldEndedLeague", "   "] {
            profile.pinned_league = Some(pin.to_owned());
            assert_eq!(
                resolve_pinned_filter_league(&leagues, &profile, Some("Standard")).as_deref(),
                Some("Standard")
            );
            assert_eq!(
                resolve_pinned_filter_league(&leagues, &profile, None).as_deref(),
                Some("Settlers")
            );
        }
    }

    #[test]
    fn active_pinned_league_and_mismatch_handle_active_ended_and_offline_pins() {
        let leagues = sample_poe1_leagues();
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);

        assert_eq!(active_pinned_league(&leagues, &profile), None);
        assert!(!is_pinned_league_mismatch(
            &leagues,
            &profile,
            Some("Standard"),
            Some("Settlers")
        ));

        profile.pinned_league = Some("Hardcore Settlers".to_owned());
        assert_eq!(
            active_pinned_league(&leagues, &profile),
            Some("Hardcore Settlers")
        );
        assert_eq!(
            active_pinned_league(&[], &profile),
            Some("Hardcore Settlers")
        );
        assert!(is_pinned_league_mismatch(
            &leagues,
            &profile,
            Some("Hardcore Settlers"),
            Some("Settlers")
        ));
        assert!(!is_pinned_league_mismatch(
            &leagues,
            &profile,
            Some("Hardcore Settlers"),
            Some("Hardcore Settlers")
        ));

        // Ended pin is not actively pinned and never triggers a mismatch badge.
        profile.pinned_league = Some("OldEndedLeague".to_owned());
        assert_eq!(active_pinned_league(&leagues, &profile), None);
        assert!(!is_pinned_league_mismatch(
            &leagues,
            &profile,
            Some("Settlers"),
            Some("Standard")
        ));

        profile.pinned_league = Some("   ".to_owned());
        assert_eq!(active_pinned_league(&leagues, &profile), None);

        // A leagues slice containing only the other game behaves like no leagues loaded for this game.
        let poe2_only = vec![LeagueInfo {
            id: 10,
            game: Game::Poe2,
            realm: Realm::Pc,
            name: "Dawn of the Hunt".to_owned(),
            started_at: None,
            last_seen_at: Some(1_700_000_000),
            ended_at: None,
            rated_markets: 300,
        }];
        profile.pinned_league = None;
        assert_eq!(
            resolve_pinned_filter_league(&poe2_only, &profile, Some("Standard")).as_deref(),
            Some("Standard")
        );
        profile.pinned_league = Some("Hardcore Settlers".to_owned());
        assert_eq!(
            active_pinned_league(&poe2_only, &profile),
            Some("Hardcore Settlers")
        );
        assert_eq!(
            resolve_pinned_filter_league(&poe2_only, &profile, Some("Standard")).as_deref(),
            Some("Hardcore Settlers")
        );
        assert!(is_pinned_league_mismatch(
            &poe2_only,
            &profile,
            Some("Hardcore Settlers"),
            Some("Standard")
        ));
    }

    #[test]
    fn atomic_write_preserves_last_good_file_and_handles_concurrent_writes() {
        let dir = temp_dir_path("atomic");
        let target = dir.join(FILTER_FILENAME);
        let poe1_board = minimal_board(Game::Poe1, "Settlers");
        let poe1_profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);

        let outcome = compile_and_write_filter_to(&poe1_board, &poe1_profile, &target).unwrap();
        assert!(outcome.rule_count > 5);
        assert!(!outcome.fail_open);
        let good_contents = fs::read_to_string(&target).unwrap();
        assert!(good_contents.contains("11. Safety Catch-All"));

        // Concurrent writes to the same path must never fail or leave temp files behind.
        let mut handles = Vec::new();
        for strictness in FilterStrictness::ALL {
            let b = poe1_board.clone();
            let p = FilterProfile::for_preset(Game::Poe1, strictness);
            let t = target.clone();
            handles.push(std::thread::spawn(move || {
                compile_and_write_filter_to(&b, &p, &t).unwrap()
            }));
        }
        for h in handles {
            assert!(h.join().unwrap().rule_count > 5);
        }
        let leftover_tmps: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert_eq!(leftover_tmps.len(), 0);

        // Trigger a validation/compile error (PoE 2 board against PoE 1 profile):
        // existing `avarum.filter` must remain byte-for-byte intact.
        let before_err = fs::read_to_string(&target).unwrap();
        let poe2_board = minimal_board(Game::Poe2, "Dawn of the Hunt");
        let err = compile_and_write_filter_to(&poe2_board, &poe1_profile, &target).unwrap_err();
        assert!(matches!(err, FilterSyncError::Compile(_)));
        assert_eq!(fs::read_to_string(&target).unwrap(), before_err);

        // Filesystem-level rejection: target path pointing at an existing directory fails closed.
        let dir_as_target = dir.join("subdir_target");
        fs::create_dir_all(&dir_as_target).unwrap();
        let dir_err =
            compile_and_write_filter_to(&poe1_board, &poe1_profile, &dir_as_target).unwrap_err();
        assert!(matches!(dir_err, FilterSyncError::InvalidPath(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_status_handles_prompt_policy_and_preserves_metadata_on_error() {
        let outcome = FilterSyncOutcome {
            path: PathBuf::from("avarum.filter"),
            rule_count: 24,
            fail_open: false,
            stale_reason: None,
            synced_at_unix: 1_700_000_123,
        };
        let mut status = FilterSyncStatus::default();
        status.record_success("Settlers", &outcome, FilterSyncTrigger::BackgroundSse);
        assert!(!status.show_reload_prompt);
        assert_eq!(status.last_synced_at, Some(1_700_000_123));
        assert_eq!(status.last_league.as_deref(), Some("Settlers"));

        status.record_success("Settlers", &outcome, FilterSyncTrigger::UserEdit);
        assert!(status.show_reload_prompt);

        // Subsequent background SSE must NOT clear an unacknowledged reload prompt.
        status.record_success("Settlers", &outcome, FilterSyncTrigger::BackgroundSse);
        assert!(status.show_reload_prompt);

        // Recording an error preserves previous synced metadata.
        status.record_error("Disk full.".to_owned());
        assert_eq!(status.last_error.as_deref(), Some("Disk full."));
        assert_eq!(status.last_synced_at, Some(1_700_000_123));
        assert_eq!(status.last_rule_count, Some(24));
    }

    #[test]
    fn filter_sync_error_user_message_hides_os_internals() {
        let perm = FilterSyncError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Access is denied. (os error 5)",
        ));
        let msg = perm.user_message();
        assert!(msg.contains("Permission denied"));
        assert!(!msg.contains("os error 5"));

        let missing = FilterSyncError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "The system cannot find the path specified. (os error 3)",
        ));
        let m_msg = missing.user_message();
        assert!(m_msg.contains("filter folder"));
        assert!(!m_msg.contains("os error 3"));
    }

    #[test]
    fn background_filter_sync_requires_opt_in_and_completed_first_run() {
        assert!(should_run_background_filter_sync(true, false));
        assert!(!should_run_background_filter_sync(true, true));
        assert!(!should_run_background_filter_sync(false, false));
        assert!(!should_run_background_filter_sync(false, true));
    }
}

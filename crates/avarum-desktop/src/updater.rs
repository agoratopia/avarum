//! Background auto-updater, verified installer staging, and post-exit handoff.
//!
//! Security model:
//! - Manifest (`latest.json`) and detached Ed25519 signature (`latest.json.sig`)
//!   are fetched over HTTPS with strict host/redirect allowlisting and zero auth headers.
//! - Signature verification executes strictly before JSON parsing against embedded
//!   [`TRUSTED_UPDATE_KEYS`].
//! - Anti-downgrade and stable-only semver checks reject equal, older, or
//!   unrequested prerelease versions.
//! - Installer downloads stream into unique `create_new` `.part` files under
//!   `%LOCALAPPDATA%\avarum\updates`, verifying exact byte count and SHA-256
//!   incrementally before atomic rename.
//! - Right before launching the installer (after the app exits and drops its
//!   single-instance mutex), the staged file is re-verified against its expected
//!   path, size, and SHA-256 to prevent TOCTOU tampering.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use avarum_core::compare_semver;
use avarum_core::update::{
    LATEST_MANIFEST_URL, LATEST_SIGNATURE_URL, MAX_RELEASE_MANIFEST_BYTES,
    MAX_RELEASE_SIGNATURE_BYTES, ReleaseManifest, TRUSTED_UPDATE_KEYS, TrustedUpdateKey,
    UpdateCheckOutcome, UpdateManifestError, evaluate_manifest_update,
    expected_windows_installer_filename, is_allowed_release_notes_url, verify_and_parse_manifest,
};
use dioxus::core::Task;
use dioxus::prelude::*;
use reqwest::redirect::{Attempt as RedirectAttempt, Policy};
use sha2::{Digest as _, Sha256};
use thiserror::Error;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::{mpsc, watch};

use crate::api::ApiClient;
use crate::config::AppConfig;
use crate::local_path::{
    create_unique_temp_file, rename_replacing_with_retry, updates_staging_dir,
    verify_local_dir_target, verify_local_file_target,
};
use crate::notifications::NotificationSender;
use crate::notifications::system::update_ready_alert;

/// Periodic background update check interval (6 hours).
const PERIODIC_CHECK_INTERVAL: Duration = Duration::from_hours(6);
/// Minimum startup check delay so cold launch stays responsive.
const STARTUP_CHECK_MIN_DELAY: Duration = Duration::from_secs(20);
/// Maximum startup check delay (jittered uniformly between min and max).
const STARTUP_CHECK_MAX_DELAY: Duration = Duration::from_secs(40);
/// Minimum spacing between automatic header-hint or 426-triggered checks.
const HINT_CHECK_COOLDOWN: Duration = Duration::from_mins(15);
/// HTTP connection timeout for GitHub Releases fetches.
const UPDATE_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// HTTP request timeout for `latest.json` and `latest.json.sig`.
const MANIFEST_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// HTTP request timeout for streaming the Windows installer binary.
const INSTALLER_DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(10);
/// Maximum HTTPS redirect hops allowed when fetching GitHub Release assets.
const MAX_UPDATE_REDIRECTS: usize = 3;
/// Minimum interval between progress UI snapshots while streaming an installer.
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(150);
/// Minimum byte delta between progress UI snapshots while streaming an installer.
const PROGRESS_EMIT_BYTES: u64 = 128 * 1024;

/// Strictly allowlisted HTTPS hosts for GitHub Releases manifest and asset redirects.
const ALLOWED_UPDATE_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);
static PENDING_UPDATE_HANDOFF: OnceLock<Mutex<Option<StagedUpdate>>> = OnceLock::new();

fn handoff_slot() -> &'static Mutex<Option<StagedUpdate>> {
    PENDING_UPDATE_HANDOFF.get_or_init(|| Mutex::new(None))
}

/// Records a verified staged installer to launch immediately after the desktop
/// runtime exits and releases the single-instance mutex.
pub fn set_pending_update_handoff(staged: StagedUpdate) {
    if let Ok(mut guard) = handoff_slot().lock() {
        *guard = Some(staged);
    }
}

/// Takes any pending staged installer scheduled for post-exit handoff.
#[must_use]
pub fn take_pending_update_handoff() -> Option<StagedUpdate> {
    handoff_slot()
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
}

/// A cryptographically verified Windows installer staged locally and ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    /// Canonical semver of the staged update (without leading `v`).
    pub version: String,
    /// Official GitHub Release tag URL for this version.
    pub release_notes_url: String,
    /// Verified local path to the staged Inno Setup executable.
    pub installer_path: PathBuf,
    /// Expected 64-character lowercase hexadecimal SHA-256 digest.
    pub sha256: String,
    /// Expected exact file size in bytes.
    pub size: u64,
    /// `true` when triggered by `426 Upgrade Required` or `x-avarum-min-client-version`.
    pub forced_by_server: bool,
}

/// Live desktop auto-updater state displayed in Settings and the sidebar footer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    /// No check has run in this session yet.
    #[default]
    Idle,
    /// Checking GitHub Releases for a newer signed manifest.
    Checking,
    /// Running version is up to date (or latest release was a skipped prerelease).
    UpToDate {
        /// UTC epoch milliseconds of the last completed check.
        checked_at_epoch_ms: i64,
    },
    /// Streaming and verifying a newer installer binary.
    Downloading {
        /// Target semver being downloaded.
        version: String,
        /// Bytes written so far.
        downloaded_bytes: u64,
        /// Declared exact installer size in bytes.
        total_bytes: u64,
    },
    /// A verified installer is staged locally and awaiting user restart.
    Ready(StagedUpdate),
    /// Latest update check or download failed with a plain-sentence message.
    Error {
        /// Human-readable error message.
        message: String,
        /// Optional official release notes URL if a valid manifest was verified before failure.
        release_notes_url: Option<String>,
    },
}

impl UpdateStatus {
    /// Returns the staged update when [`Self::Ready`].
    #[must_use]
    pub const fn ready_update(&self) -> Option<&StagedUpdate> {
        match self {
            Self::Ready(staged) => Some(staged),
            _ => None,
        }
    }

    /// Returns `true` while an update check or download is actively running.
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading { .. })
    }

    /// Returns the known release notes URL if one is associated with the current state.
    #[must_use]
    pub fn release_notes_url(&self) -> Option<&str> {
        match self {
            Self::Ready(staged) => Some(staged.release_notes_url.as_str()),
            Self::Error {
                release_notes_url: Some(url),
                ..
            } => Some(url.as_str()),
            _ => None,
        }
    }
}

/// Triggers accepted by the serialized background updater worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCommand {
    /// Initial check shortly after startup.
    StartupCheck,
    /// Scheduled 6-hour background check.
    PeriodicCheck,
    /// Soft version hint received via `x-avarum-latest-client-version`.
    HeaderHint(String),
    /// Hard version gate triggered by `426 Upgrade Required` or `x-avarum-min-client-version`.
    UpgradeRequired {
        /// Minimum client version advertised by the server, if present.
        min_version: Option<String>,
    },
    /// User clicked "Check for updates" in Settings.
    ManualCheck,
    /// Reports a pre-flight handoff failure back into updater status.
    ReportError {
        /// Plain-sentence user-facing message.
        message: String,
        /// Optional official release notes URL for manual download recovery.
        release_notes_url: Option<String>,
    },
}

/// Errors produced by update checks, downloads, or installer handoff.
#[derive(Debug, Error)]
pub enum UpdaterError {
    /// HTTP client construction or network request failed.
    #[error("Could not reach GitHub Releases to check for updates.")]
    Network(String),
    /// Remote server returned an unexpected HTTP status.
    #[error("Update download failed with HTTP {0}.")]
    HttpStatus(u16),
    /// Response payload exceeded the allowed byte cap.
    #[error("Update response exceeded the maximum allowed size.")]
    ResponseTooLarge,
    /// Signed manifest verification or validation failed.
    #[error("Update signature or manifest verification failed.")]
    Manifest(#[from] UpdateManifestError),
    /// Downloaded or staged installer byte size did not match the signed manifest.
    #[error("Downloaded installer size did not match the signed release manifest.")]
    SizeMismatch,
    /// Downloaded or staged installer SHA-256 digest did not match the signed manifest.
    #[error("Downloaded installer checksum did not match the signed release manifest.")]
    Sha256Mismatch,
    /// Local staging directory or file failed local path safety validation.
    #[error("Local update folder failed safety validation.")]
    UnsafePath(String),
    /// Filesystem read/write/rename failed.
    #[error("Could not save or read the update installer on disk.")]
    Io(#[from] io::Error),
    /// Automatic installer launch is only supported on Windows.
    #[cfg(not(target_os = "windows"))]
    #[error("Automatic installer handoff is only supported on Windows.")]
    UnsupportedPlatform,
}

impl UpdaterError {
    /// Returns a concise plain-sentence user-facing error message.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::Network(_) => "Could not reach GitHub Releases to check for updates.".to_owned(),
            Self::HttpStatus(404) => {
                "No signed release manifest was found on GitHub Releases.".to_owned()
            }
            Self::HttpStatus(429) => {
                "GitHub Releases rate-limited update checks. Try again later.".to_owned()
            }
            Self::HttpStatus(_) => {
                "GitHub Releases returned an unexpected error while checking for updates."
                    .to_owned()
            }
            Self::ResponseTooLarge => {
                "Update download exceeded the maximum allowed size.".to_owned()
            }
            Self::Manifest(UpdateManifestError::InvalidSignature) => {
                "Update signature verification failed. Installation was blocked.".to_owned()
            }
            Self::Manifest(_) => {
                "Update metadata was invalid and could not be verified.".to_owned()
            }
            Self::SizeMismatch => {
                "Downloaded installer size did not match the signed release manifest.".to_owned()
            }
            Self::Sha256Mismatch => {
                "Downloaded installer checksum did not match the signed release manifest."
                    .to_owned()
            }
            Self::UnsafePath(_) => {
                "Local update folder failed safety checks. Update was cancelled.".to_owned()
            }
            Self::Io(_) => "Could not write or verify the staged installer on disk.".to_owned(),
            #[cfg(not(target_os = "windows"))]
            Self::UnsupportedPlatform => {
                "Automatic installer relaunch is only available on Windows.".to_owned()
            }
        }
    }
}

/// Endpoint, trust anchor, and storage settings for an updater run.
#[derive(Debug, Clone)]
pub(crate) struct UpdaterRuntimeConfig {
    pub manifest_url: String,
    pub signature_url: String,
    pub trusted_keys: &'static [TrustedUpdateKey],
    pub current_version: String,
    pub staging_dir: PathBuf,
    pub enforce_https_allowlist: bool,
    pub skip_background_in_debug: bool,
}

impl UpdaterRuntimeConfig {
    /// Production configuration targeting official GitHub Releases and `%LOCALAPPDATA%\avarum\updates`.
    #[must_use]
    pub fn production() -> Self {
        Self {
            manifest_url: LATEST_MANIFEST_URL.to_owned(),
            signature_url: LATEST_SIGNATURE_URL.to_owned(),
            trusted_keys: TRUSTED_UPDATE_KEYS,
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            staging_dir: updates_staging_dir(),
            enforce_https_allowlist: true,
            skip_background_in_debug: cfg!(debug_assertions),
        }
    }
}

/// Handle returned by [`use_updater_controller`] for Settings and sidebar UI controls.
#[derive(Clone, Copy)]
pub struct UpdaterController {
    /// Reactive current [`UpdateStatus`].
    pub status: Signal<UpdateStatus>,
    cmd_tx: Signal<mpsc::UnboundedSender<UpdateCommand>>,
}

impl UpdaterController {
    /// Triggers an immediate manual update check regardless of `auto_update` or debug mode.
    pub fn check_now(&self) {
        let _ = self.cmd_tx.peek().send(UpdateCommand::ManualCheck);
    }

    /// Surfaces a handoff pre-flight error in the Settings update status row.
    pub fn report_error(&self, message: String, release_notes_url: Option<String>) {
        let _ = self.cmd_tx.peek().send(UpdateCommand::ReportError {
            message,
            release_notes_url,
        });
    }

    /// Opens an official GitHub Release notes URL in the default browser after
    /// verifying it matches the canonical repository release tag format.
    pub fn open_release_notes(url: &str) {
        if !is_allowed_release_notes_url(url) {
            tracing::warn!(url, "blocked non-canonical release notes URL");
            return;
        }
        if let Err(err) = webbrowser::open(url) {
            tracing::warn!(url, error = %err, "failed to open release notes URL");
        }
    }
}

/// Spawns the serialized background auto-updater worker tied to `App` lifecycle.
pub fn use_updater_controller(
    cfg: Signal<AppConfig>,
    api_client: Option<&ApiClient>,
    notif_sender: &NotificationSender,
    shutdown_tx: watch::Sender<bool>,
) -> UpdaterController {
    let mut status_sig = use_signal(UpdateStatus::default);
    let runtime_cfg = use_hook(UpdaterRuntimeConfig::production);

    let (auto_tx, auto_rx) = use_hook(|| watch::channel(cfg.peek().updater.auto_update));
    let auto_enabled = cfg().updater.auto_update;
    if *auto_tx.borrow() != auto_enabled {
        let _ = auto_tx.send(auto_enabled);
    }

    let (cmd_tx_init, status_rx_slot) = use_hook(|| {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<UpdateCommand>();
        let (status_tx, status_rx) = watch::channel(UpdateStatus::Idle);

        let worker_cfg = runtime_cfg.clone();
        let worker_notif = notif_sender.clone();
        let worker_shutdown = shutdown_tx.subscribe();
        let worker_auto_rx = auto_rx.clone();
        let worker_cmd_tx = cmd_tx.clone();
        tokio::spawn(async move {
            run_updater_worker(
                worker_cfg,
                cmd_rx,
                worker_cmd_tx,
                worker_auto_rx,
                worker_shutdown,
                status_tx,
                worker_notif,
            )
            .await;
        });

        (
            cmd_tx,
            std::rc::Rc::new(std::cell::RefCell::new(Some(status_rx))),
        )
    });

    let cmd_tx = use_signal(move || cmd_tx_init);

    let shutdown_for_status = shutdown_tx.clone();
    use_future(move || {
        let maybe_rx = status_rx_slot.borrow_mut().take();
        let mut shutdown_rx = shutdown_for_status.subscribe();
        async move {
            let Some(mut rx) = maybe_rx else {
                return;
            };
            status_sig.set(rx.borrow().clone());
            if *shutdown_rx.borrow() {
                return;
            }
            loop {
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        status_sig.set(rx.borrow().clone());
                    }
                    res = shutdown_rx.changed() => {
                        if res.is_err() || *shutdown_rx.borrow() {
                            return;
                        }
                    }
                }
            }
        }
    });

    let mut api_watcher_task = use_signal(|| Option::<Task>::None);
    let api_client_owned = api_client.cloned();
    use_effect(use_reactive(&api_client_owned, move |client_opt| {
        if let Some(prev) = api_watcher_task.write().take() {
            prev.cancel();
        }
        if let Some(client) = client_opt {
            let task =
                spawn_api_update_watcher(&client, cmd_tx.peek().clone(), shutdown_tx.subscribe());
            api_watcher_task.set(Some(task));
        }
    }));

    UpdaterController {
        status: status_sig,
        cmd_tx,
    }
}

fn spawn_api_update_watcher(
    client: &ApiClient,
    tx: mpsc::UnboundedSender<UpdateCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Task {
    let mut latest_rx = client.subscribe_latest_client_version();
    let mut upgrade_rx = client.subscribe_upgrade_required();
    spawn(async move {
        if *shutdown_rx.borrow() {
            return;
        }
        if let Some(ver) = latest_rx.borrow().clone() {
            let _ = tx.send(UpdateCommand::HeaderHint(ver));
        }
        {
            let (seq, min_version) = upgrade_rx.borrow().clone();
            if seq > 0 {
                let _ = tx.send(UpdateCommand::UpgradeRequired { min_version });
            }
        }
        loop {
            tokio::select! {
                res = latest_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                    if let Some(ver) = latest_rx.borrow().clone() {
                        let _ = tx.send(UpdateCommand::HeaderHint(ver));
                    }
                }
                res = upgrade_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                    let (seq, min_version) = upgrade_rx.borrow().clone();
                    if seq > 0 {
                        let _ = tx.send(UpdateCommand::UpgradeRequired { min_version });
                    }
                }
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        return;
                    }
                }
            }
        }
    })
}

fn build_updater_http_client(
    timeout: Duration,
    enforce_https_allowlist: bool,
) -> Result<reqwest::Client, UpdaterError> {
    let policy = Policy::custom(move |attempt: RedirectAttempt| {
        if attempt.previous().len() > MAX_UPDATE_REDIRECTS {
            return attempt.error("update redirect limit exceeded");
        }
        if !is_allowed_redirect_url(attempt.url(), enforce_https_allowlist) {
            return attempt.error("update redirect target host or scheme is not allowed");
        }
        attempt.follow()
    });

    let mut builder = reqwest::Client::builder()
        .user_agent(format!("avarum-desktop/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(UPDATE_CONNECT_TIMEOUT)
        .timeout(timeout)
        .redirect(policy);
    if enforce_https_allowlist {
        builder = builder.https_only(true);
    }
    builder
        .build()
        .map_err(|err| UpdaterError::Network(err.to_string()))
}

fn is_allowed_redirect_url(url: &url::Url, enforce_https_allowlist: bool) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if !enforce_https_allowlist {
        return matches!(url.scheme(), "http" | "https");
    }
    if url.scheme() != "https" || url.port().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    ALLOWED_UPDATE_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

fn spawn_update_scheduler(
    scheduler_tx: mpsc::UnboundedSender<UpdateCommand>,
    mut scheduler_shutdown: watch::Receiver<bool>,
) {
    let startup_delay = startup_check_jitter();
    tokio::spawn(async move {
        tokio::select! {
            () = tokio::time::sleep(startup_delay) => {
                let _ = scheduler_tx.send(UpdateCommand::StartupCheck);
            }
            res = scheduler_shutdown.changed() => {
                if res.is_err() || *scheduler_shutdown.borrow() {
                    return;
                }
            }
        }
        let mut interval = tokio::time::interval(PERIODIC_CHECK_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let _ = interval.tick().await;
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    let _ = scheduler_tx.send(UpdateCommand::PeriodicCheck);
                }
                res = scheduler_shutdown.changed() => {
                    if res.is_err() || *scheduler_shutdown.borrow() {
                        return;
                    }
                }
            }
        }
    });
}

async fn run_updater_worker(
    cfg: UpdaterRuntimeConfig,
    mut cmd_rx: mpsc::UnboundedReceiver<UpdateCommand>,
    cmd_tx: mpsc::UnboundedSender<UpdateCommand>,
    auto_update_rx: watch::Receiver<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
    status_tx: watch::Sender<UpdateStatus>,
    notif_sender: NotificationSender,
) {
    cleanup_obsolete_staged_files_async(&cfg.staging_dir, &cfg.current_version, None).await;
    spawn_update_scheduler(cmd_tx, shutdown_rx.clone());

    let mut last_hint_check: Option<Instant> = None;
    let mut last_upgrade_check: Option<Instant> = None;

    if *shutdown_rx.borrow() {
        return;
    }

    loop {
        let cmd = tokio::select! {
            maybe_cmd = cmd_rx.recv() => match maybe_cmd {
                Some(c) => c,
                None => return,
            },
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    return;
                }
                continue;
            }
        };

        let auto_enabled = *auto_update_rx.borrow();
        let forced = matches!(cmd, UpdateCommand::UpgradeRequired { .. });
        let manual = matches!(cmd, UpdateCommand::ManualCheck);
        let prev_ready = status_tx.borrow().ready_update().cloned();

        match cmd {
            UpdateCommand::ReportError {
                message,
                release_notes_url,
            } => {
                let _ = status_tx.send(UpdateStatus::Error {
                    message,
                    release_notes_url,
                });
                continue;
            }
            UpdateCommand::StartupCheck | UpdateCommand::PeriodicCheck => {
                if cfg.skip_background_in_debug || !auto_enabled {
                    continue;
                }
            }
            UpdateCommand::HeaderHint(hint_version) => {
                if cfg.skip_background_in_debug || !auto_enabled {
                    continue;
                }
                if let Some(ref ready) = prev_ready
                    && compare_semver(&ready.version, &hint_version)
                        .is_some_and(std::cmp::Ordering::is_ge)
                {
                    continue;
                }
                if last_hint_check.is_some_and(|at| at.elapsed() < HINT_CHECK_COOLDOWN) {
                    continue;
                }
                last_hint_check = Some(Instant::now());
            }
            UpdateCommand::UpgradeRequired { min_version } => {
                if let Some(mut ready) = prev_ready.clone()
                    && let Some(ref min_ver) = min_version
                    && compare_semver(&ready.version, min_ver)
                        .is_some_and(std::cmp::Ordering::is_ge)
                {
                    if !ready.forced_by_server {
                        ready.forced_by_server = true;
                        let alert =
                            update_ready_alert(&ready.version, &ready.release_notes_url, true);
                        let _ = status_tx.send(UpdateStatus::Ready(ready));
                        notif_sender.emit(alert);
                    }
                    continue;
                }
                if last_upgrade_check.is_some_and(|at| at.elapsed() < HINT_CHECK_COOLDOWN) {
                    continue;
                }
                last_upgrade_check = Some(Instant::now());
            }
            UpdateCommand::ManualCheck => {}
        }

        if prev_ready.is_none() {
            let _ = status_tx.send(UpdateStatus::Checking);
        }

        let progress_tx = status_tx.clone();
        let result = check_and_stage_update(&cfg, forced, move |progress| {
            let _ = progress_tx.send(progress);
        })
        .await;

        apply_worker_check_result(
            result,
            prev_ready,
            forced,
            manual,
            &status_tx,
            &notif_sender,
        );
    }
}

fn apply_worker_check_result(
    result: Result<UpdateStatus, (UpdaterError, Option<String>)>,
    prev_ready: Option<StagedUpdate>,
    forced: bool,
    manual: bool,
    status_tx: &watch::Sender<UpdateStatus>,
    notif_sender: &NotificationSender,
) {
    match result {
        Ok(UpdateStatus::Ready(mut staged)) => {
            if let Some(ref prev) = prev_ready {
                staged.forced_by_server |= prev.forced_by_server;
            }
            let should_notify = prev_ready.as_ref().is_none_or(|prev| {
                prev.version != staged.version
                    || (!prev.forced_by_server && staged.forced_by_server)
            });
            let alert = should_notify.then(|| {
                update_ready_alert(
                    &staged.version,
                    &staged.release_notes_url,
                    staged.forced_by_server,
                )
            });
            let _ = status_tx.send(UpdateStatus::Ready(staged));
            if let Some(alert) = alert {
                notif_sender.emit(alert);
            }
        }
        Ok(other) => {
            let _ = status_tx.send(other);
        }
        Err((err, notes_url)) => {
            tracing::warn!(error = %err, manual, forced, "update check failed");
            if let Some(prev) = prev_ready
                && !manual
                && !forced
            {
                let _ = status_tx.send(UpdateStatus::Ready(prev));
            } else {
                let _ = status_tx.send(UpdateStatus::Error {
                    message: err.user_message(),
                    release_notes_url: notes_url,
                });
            }
        }
    }
}

/// Checks GitHub Releases, verifies the Ed25519 signature before parsing JSON,
/// enforces anti-downgrade rules, and stages the SHA-256-verified installer.
pub(crate) async fn check_and_stage_update<F>(
    cfg: &UpdaterRuntimeConfig,
    forced_by_server: bool,
    mut on_progress: F,
) -> Result<UpdateStatus, (UpdaterError, Option<String>)>
where
    F: FnMut(UpdateStatus),
{
    let manifest_client =
        build_updater_http_client(MANIFEST_REQUEST_TIMEOUT, cfg.enforce_https_allowlist)
            .map_err(|e| (e, None))?;

    let manifest_bytes = fetch_bounded_bytes(
        &manifest_client,
        &cfg.manifest_url,
        MAX_RELEASE_MANIFEST_BYTES,
    )
    .await
    .map_err(|e| (e, None))?;
    let sig_bytes = fetch_bounded_bytes(
        &manifest_client,
        &cfg.signature_url,
        MAX_RELEASE_SIGNATURE_BYTES,
    )
    .await
    .map_err(|e| (e, None))?;
    let sig_text = String::from_utf8(sig_bytes).map_err(|_| {
        (
            UpdaterError::Manifest(UpdateManifestError::InvalidSignatureEncoding),
            None,
        )
    })?;

    let manifest = verify_and_parse_manifest(&manifest_bytes, &sig_text, cfg.trusted_keys)
        .map_err(|e| (UpdaterError::Manifest(e), None))?;

    let outcome = evaluate_manifest_update(&cfg.current_version, &manifest).map_err(|e| {
        (
            UpdaterError::Manifest(e),
            Some(manifest.release_notes_url.clone()),
        )
    })?;

    let manifest = match outcome {
        UpdateCheckOutcome::UpToDate | UpdateCheckOutcome::PrereleaseSkipped { .. } => {
            cleanup_obsolete_staged_files_async(&cfg.staging_dir, &cfg.current_version, None).await;
            return Ok(UpdateStatus::UpToDate {
                checked_at_epoch_ms: now_epoch_ms(),
            });
        }
        UpdateCheckOutcome::UpdateAvailable(m) => m,
    };

    let notes_url = manifest.release_notes_url.clone();
    let staged = stage_verified_installer(cfg, &manifest, forced_by_server, &mut on_progress)
        .await
        .map_err(|e| (e, Some(notes_url)))?;
    Ok(UpdateStatus::Ready(staged))
}

async fn stage_verified_installer<F>(
    cfg: &UpdaterRuntimeConfig,
    manifest: &ReleaseManifest,
    forced_by_server: bool,
    on_progress: &mut F,
) -> Result<StagedUpdate, UpdaterError>
where
    F: FnMut(UpdateStatus),
{
    let filename = expected_windows_installer_filename(&manifest.version);
    let target_path = cfg.staging_dir.join(&filename);
    let reused = prepare_staging_and_check_existing(
        cfg.staging_dir.clone(),
        target_path.clone(),
        manifest.windows_x64.sha256.clone(),
        manifest.windows_x64.size,
        cfg.current_version.clone(),
        filename.clone(),
    )
    .await?;
    if reused {
        return Ok(StagedUpdate {
            version: manifest.version.clone(),
            release_notes_url: manifest.release_notes_url.clone(),
            installer_path: target_path,
            sha256: manifest.windows_x64.sha256.clone(),
            size: manifest.windows_x64.size,
            forced_by_server,
        });
    }

    let download_url = resolve_download_url(cfg, manifest);
    let download_client =
        build_updater_http_client(INSTALLER_DOWNLOAD_TIMEOUT, cfg.enforce_https_allowlist)?;
    let resp = download_client
        .get(&download_url)
        .send()
        .await
        .map_err(|err| UpdaterError::Network(err.to_string()))?;
    if !resp.status().is_success() {
        return Err(UpdaterError::HttpStatus(resp.status().as_u16()));
    }
    if let Some(content_len) = resp.content_length()
        && content_len != manifest.windows_x64.size
    {
        return Err(UpdaterError::SizeMismatch);
    }

    let staging_dir_for_part = cfg.staging_dir.clone();
    let prefix = format!("avarum-v{}", manifest.version);
    let (part_path, std_part_file) = tokio::task::spawn_blocking(move || {
        create_unique_temp_file(&staging_dir_for_part, &prefix, ".exe.part", &TEMP_FILE_SEQ)
    })
    .await
    .map_err(|err| UpdaterError::Io(io::Error::other(err.to_string())))??;

    let part_file = tokio::fs::File::from_std(std_part_file);
    let stream_res = stream_download_verified_part(resp, part_file, manifest, on_progress).await;
    if let Err(err) = stream_res {
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(err);
    }

    let rename_src = part_path.clone();
    let rename_dst = target_path.clone();
    let rename_res =
        tokio::task::spawn_blocking(move || rename_replacing_with_retry(&rename_src, &rename_dst))
            .await
            .map_err(|err| UpdaterError::Io(io::Error::other(err.to_string())))?;
    if let Err(err) = rename_res {
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(UpdaterError::Io(err));
    }

    cleanup_obsolete_staged_files_async(&cfg.staging_dir, &cfg.current_version, Some(&filename))
        .await;

    Ok(StagedUpdate {
        version: manifest.version.clone(),
        release_notes_url: manifest.release_notes_url.clone(),
        installer_path: target_path,
        sha256: manifest.windows_x64.sha256.clone(),
        size: manifest.windows_x64.size,
        forced_by_server,
    })
}

async fn prepare_staging_and_check_existing(
    staging_dir: PathBuf,
    target_path: PathBuf,
    expected_sha256: String,
    expected_size: u64,
    current_version: String,
    filename: String,
) -> Result<bool, UpdaterError> {
    tokio::task::spawn_blocking(move || {
        verify_local_dir_target(&staging_dir)
            .map_err(|err| UpdaterError::UnsafePath(err.to_string()))?;
        fs::create_dir_all(&staging_dir)?;
        verify_local_file_target(&target_path)
            .map_err(|err| UpdaterError::UnsafePath(err.to_string()))?;

        if target_path.exists() {
            match verify_file_sha256_and_size(&target_path, &expected_sha256, expected_size) {
                Ok(()) => {
                    cleanup_obsolete_staged_files(&staging_dir, &current_version, Some(&filename));
                    return Ok(true);
                }
                Err(_) => {
                    let _ = fs::remove_file(&target_path);
                }
            }
        }
        Ok(false)
    })
    .await
    .map_err(|err| UpdaterError::Io(io::Error::other(err.to_string())))?
}

async fn cleanup_obsolete_staged_files_async(
    staging_dir: &Path,
    current_version: &str,
    keep_filename: Option<&str>,
) {
    let dir = staging_dir.to_path_buf();
    let cur = current_version.to_owned();
    let keep = keep_filename.map(str::to_owned);
    let _ = tokio::task::spawn_blocking(move || {
        cleanup_obsolete_staged_files(&dir, &cur, keep.as_deref());
    })
    .await;
}

async fn stream_download_verified_part<F>(
    mut resp: reqwest::Response,
    mut part_file: tokio::fs::File,
    manifest: &ReleaseManifest,
    on_progress: &mut F,
) -> Result<(), UpdaterError>
where
    F: FnMut(UpdateStatus),
{
    let total_bytes = manifest.windows_x64.size;
    on_progress(UpdateStatus::Downloading {
        version: manifest.version.clone(),
        downloaded_bytes: 0,
        total_bytes,
    });

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit_bytes: u64 = 0;
    let mut last_emit_at = Instant::now();

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| UpdaterError::Network(err.to_string()))?
    {
        let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        downloaded = downloaded
            .checked_add(chunk_len)
            .ok_or(UpdaterError::SizeMismatch)?;
        if downloaded > total_bytes {
            return Err(UpdaterError::SizeMismatch);
        }
        part_file.write_all(&chunk).await?;
        hasher.update(&chunk);

        if downloaded.saturating_sub(last_emit_bytes) >= PROGRESS_EMIT_BYTES
            || last_emit_at.elapsed() >= PROGRESS_EMIT_INTERVAL
        {
            last_emit_bytes = downloaded;
            last_emit_at = Instant::now();
            on_progress(UpdateStatus::Downloading {
                version: manifest.version.clone(),
                downloaded_bytes: downloaded,
                total_bytes,
            });
        }
    }
    if downloaded != total_bytes {
        return Err(UpdaterError::SizeMismatch);
    }
    let actual_hex = digest_to_lower_hex(&hasher.finalize());
    if actual_hex != manifest.windows_x64.sha256 {
        return Err(UpdaterError::Sha256Mismatch);
    }
    part_file.sync_all().await?;
    Ok(())
}

fn resolve_download_url(cfg: &UpdaterRuntimeConfig, manifest: &ReleaseManifest) -> String {
    if cfg.enforce_https_allowlist {
        return manifest.windows_x64.url.clone();
    }
    // In local loopback tests, remap the canonical GitHub installer URL to the mock server origin
    // while preserving the verified filename from the signed manifest.
    if let (Ok(manifest_origin), Ok(asset_url)) = (
        url::Url::parse(&cfg.manifest_url),
        url::Url::parse(&manifest.windows_x64.url),
    ) && let Some(filename) = asset_url.path_segments().and_then(Iterator::last)
    {
        let mut local = manifest_origin;
        local.set_path(&format!("/download/{filename}"));
        local.set_query(None);
        local.set_fragment(None);
        return local.into();
    }
    manifest.windows_x64.url.clone()
}

async fn fetch_bounded_bytes(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, UpdaterError> {
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|err| UpdaterError::Network(err.to_string()))?;
    if !resp.status().is_success() {
        return Err(UpdaterError::HttpStatus(resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length()
        && len > u64::try_from(max_bytes).unwrap_or(u64::MAX)
    {
        return Err(UpdaterError::ResponseTooLarge);
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| UpdaterError::Network(err.to_string()))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(UpdaterError::ResponseTooLarge);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Re-verifies path safety, filename, exact byte size, and SHA-256 of a staged
/// installer right before execution (defending against post-stage TOCTOU tampering).
///
/// # Errors
/// Returns [`UpdaterError`] if the file is missing, outside `expected_dir`,
/// fails local path safety checks, or fails size/SHA-256 verification.
pub(crate) fn verify_staged_installer_before_launch(
    staged: &StagedUpdate,
    expected_dir: &Path,
) -> Result<(), UpdaterError> {
    verify_local_dir_target(expected_dir)
        .map_err(|err| UpdaterError::UnsafePath(err.to_string()))?;
    verify_local_file_target(&staged.installer_path)
        .map_err(|err| UpdaterError::UnsafePath(err.to_string()))?;

    let expected_name = expected_windows_installer_filename(&staged.version);
    let expected_path = expected_dir.join(&expected_name);
    if staged.installer_path != expected_path {
        return Err(UpdaterError::UnsafePath(
            "staged installer path does not match expected update location".to_owned(),
        ));
    }

    verify_file_sha256_and_size(&staged.installer_path, &staged.sha256, staged.size)
}

/// Builds the Inno Setup command-line arguments used for silent in-app upgrades.
#[must_use]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn installer_launch_args(parent_pid: u32) -> [String; 5] {
    [
        "/SILENT".to_owned(),
        "/SUPPRESSMSGBOXES".to_owned(),
        "/NORESTART".to_owned(),
        "/RELAUNCH".to_owned(),
        format!("/WAITPID={parent_pid}"),
    ]
}

/// Performs an async non-blocking pre-flight check before closing the UI for
/// installer handoff so missing, quarantined, or unsupported platforms report
/// an in-app error instead of silently exiting.
///
/// # Errors
/// Returns [`UpdaterError`] if running on a non-Windows platform or if the
/// staged installer fails path, size, or SHA-256 verification.
#[cfg_attr(not(target_os = "windows"), allow(clippy::unused_async))]
pub async fn preflight_staged_installer(staged: &StagedUpdate) -> Result<(), UpdaterError> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = staged;
        Err(UpdaterError::UnsupportedPlatform)
    }
    #[cfg(target_os = "windows")]
    {
        let staged_clone = staged.clone();
        let expected_dir = updates_staging_dir();
        tokio::task::spawn_blocking(move || {
            verify_staged_installer_before_launch(&staged_clone, &expected_dir)
        })
        .await
        .map_err(|err| UpdaterError::Io(io::Error::other(err.to_string())))?
    }
}

/// Re-verifies and spawns the staged Windows Inno Setup installer with `/SILENT`,
/// `/SUPPRESSMSGBOXES`, `/NORESTART`, `/RELAUNCH`, and `/WAITPID=<pid>`.
///
/// Call only after the Dioxus runtime has exited and `SingleInstanceGuard` has
/// been dropped.
///
/// # Errors
/// Returns [`UpdaterError`] if re-verification fails or the process cannot be spawned.
pub fn launch_verified_installer(staged: &StagedUpdate) -> Result<(), UpdaterError> {
    verify_staged_installer_before_launch(staged, &updates_staging_dir())?;

    #[cfg(target_os = "windows")]
    {
        let args = installer_launch_args(std::process::id());
        std::process::Command::new(&staged.installer_path)
            .args(&args)
            .spawn()?;
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err(UpdaterError::UnsupportedPlatform)
    }
}

/// Removes stale `.part`/`.tmp` files and obsolete staged installers from `staging_dir`.
pub(crate) fn cleanup_obsolete_staged_files(
    staging_dir: &Path,
    current_version: &str,
    keep_filename: Option<&str>,
) {
    if !staging_dir.exists() || verify_local_dir_target(staging_dir).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(staging_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if keep_filename == Some(name) {
            continue;
        }
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("part") || ext.eq_ignore_ascii_case("tmp"))
        {
            let _ = fs::remove_file(&path);
            continue;
        }
        if let Some(version) = parse_staged_installer_version(name) {
            let is_obsolete = keep_filename.is_some()
                || compare_semver(version, current_version).is_some_and(std::cmp::Ordering::is_le);
            if is_obsolete {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn parse_staged_installer_version(filename: &str) -> Option<&str> {
    let rest = filename.strip_prefix("avarum-v")?;
    rest.strip_suffix("-windows-x64-setup.exe")
}

fn verify_file_sha256_and_size(
    path: &Path,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<(), UpdaterError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let read_u64 = u64::try_from(read).unwrap_or(u64::MAX);
        total = total
            .checked_add(read_u64)
            .ok_or(UpdaterError::SizeMismatch)?;
        if total > expected_size {
            return Err(UpdaterError::SizeMismatch);
        }
        hasher.update(&buf[..read]);
    }
    if total != expected_size {
        return Err(UpdaterError::SizeMismatch);
    }
    let actual = digest_to_lower_hex(&hasher.finalize());
    if actual != expected_sha256 {
        return Err(UpdaterError::Sha256Mismatch);
    }
    Ok(())
}

fn digest_to_lower_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn startup_check_jitter() -> Duration {
    let mut raw = [0u8; 8];
    let sample = if getrandom::fill(&mut raw).is_ok() {
        u64::from_le_bytes(raw)
    } else {
        0
    };
    let span_ms = u64::try_from(
        STARTUP_CHECK_MAX_DELAY
            .saturating_sub(STARTUP_CHECK_MIN_DELAY)
            .as_millis(),
    )
    .unwrap_or(0);
    if span_ms == 0 {
        return STARTUP_CHECK_MIN_DELAY;
    }
    STARTUP_CHECK_MIN_DELAY + Duration::from_millis(sample % (span_ms + 1))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    use avarum_core::update::{
        RELEASE_MANIFEST_SCHEMA_VERSION, ReleaseAsset, expected_installer_url_prefix,
        expected_release_notes_url,
    };
    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    fn test_signing_key_and_trusted() -> (SigningKey, &'static [TrustedUpdateKey]) {
        let sk = SigningKey::from_bytes(&[0x7b; 32]);
        let pk_bytes = sk.verifying_key().to_bytes();
        let leaked: &'static [TrustedUpdateKey] = Box::leak(Box::new([TrustedUpdateKey {
            id: "test-updater",
            public_key_bytes: pk_bytes,
        }]));
        (sk, leaked)
    }

    fn unique_test_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "avarum-updater-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create test dir");
        dir
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        digest_to_lower_hex(&h.finalize())
    }

    #[derive(Clone)]
    struct MockReleaseState {
        manifest_bytes: Vec<u8>,
        sig_text: String,
        installer_bytes: Vec<u8>,
        download_hits: Arc<AtomicUsize>,
    }

    async fn spawn_mock_release_server(state: MockReleaseState) -> String {
        let app = Router::new()
            .route(
                "/latest.json",
                get(|State(st): State<MockReleaseState>| async move {
                    (StatusCode::OK, st.manifest_bytes.clone())
                }),
            )
            .route(
                "/latest.json.sig",
                get(|State(st): State<MockReleaseState>| async move {
                    (StatusCode::OK, st.sig_text.clone())
                }),
            )
            .route(
                "/download/{name}",
                get(|State(st): State<MockReleaseState>| async move {
                    st.download_hits.fetch_add(1, AtomicOrdering::SeqCst);
                    (StatusCode::OK, st.installer_bytes.clone())
                }),
            )
            .route(
                "/redirect-evil",
                get(|| async {
                    let mut headers = HeaderMap::new();
                    headers.insert(
                        axum::http::header::LOCATION,
                        "https://evil.example/latest.json".parse().unwrap(),
                    );
                    (StatusCode::FOUND, headers).into_response()
                }),
            )
            .route(
                "/hop/{n}",
                get(
                    |axum::extract::Path(n): axum::extract::Path<u32>| async move {
                        let mut headers = HeaderMap::new();
                        let next = if n <= 1 {
                            "/latest.json".to_owned()
                        } else {
                            format!("/hop/{}", n - 1)
                        };
                        headers.insert(axum::http::header::LOCATION, next.parse().unwrap());
                        (StatusCode::FOUND, headers).into_response()
                    },
                ),
            )
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    fn signed_fixture(
        sk: &SigningKey,
        version: &str,
        installer_bytes: &[u8],
        declared_size_override: Option<u64>,
        declared_hash_override: Option<String>,
    ) -> (Vec<u8>, String) {
        let filename = expected_windows_installer_filename(version);
        let manifest = ReleaseManifest {
            schema_version: RELEASE_MANIFEST_SCHEMA_VERSION,
            version: version.to_owned(),
            published_at: "2026-12-27T12:00:00Z".to_owned(),
            release_notes_url: expected_release_notes_url(version),
            windows_x64: ReleaseAsset {
                url: format!("{}{filename}", expected_installer_url_prefix(version)),
                sha256: declared_hash_override.unwrap_or_else(|| sha256_hex(installer_bytes)),
                size: declared_size_override
                    .unwrap_or_else(|| u64::try_from(installer_bytes.len()).expect("len")),
            },
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("serialize");
        let sig = sk.sign(&manifest_bytes);
        let sig_text = format!("{}\n", BASE64_STANDARD.encode(sig.to_bytes()));
        (manifest_bytes, sig_text)
    }

    #[tokio::test]
    async fn check_and_stage_update_verifies_downloads_reuses_and_checks_toctou() {
        let (sk, trusted) = test_signing_key_and_trusted();
        let payload = b"verified-windows-installer-payload-bytes".to_vec();
        let (manifest_bytes, sig_text) = signed_fixture(&sk, "0.3.0", &payload, None, None);
        let download_hits = Arc::new(AtomicUsize::new(0));
        let origin = spawn_mock_release_server(MockReleaseState {
            manifest_bytes,
            sig_text,
            installer_bytes: payload.clone(),
            download_hits: Arc::clone(&download_hits),
        })
        .await;

        let dir = unique_test_dir("stage-ok");
        fs::write(dir.join("stale.part"), b"junk").expect("write stale part");
        fs::write(dir.join("avarum-v0.1.0-windows-x64-setup.exe"), b"old")
            .expect("write old installer");

        let cfg = UpdaterRuntimeConfig {
            manifest_url: format!("{origin}/latest.json"),
            signature_url: format!("{origin}/latest.json.sig"),
            trusted_keys: trusted,
            current_version: "0.2.0".to_owned(),
            staging_dir: dir.clone(),
            enforce_https_allowlist: false,
            skip_background_in_debug: false,
        };

        let mut saw_downloading = false;
        let status = check_and_stage_update(&cfg, false, |st| {
            if matches!(st, UpdateStatus::Downloading { .. }) {
                saw_downloading = true;
            }
        })
        .await
        .expect("stage update");

        assert!(saw_downloading);
        assert_eq!(download_hits.load(AtomicOrdering::SeqCst), 1);
        let UpdateStatus::Ready(staged) = status else {
            panic!("expected Ready status, got {status:?}");
        };
        assert_eq!(staged.version, "0.3.0");
        assert_eq!(
            fs::read(&staged.installer_path).expect("read staged"),
            payload
        );
        assert!(!dir.join("stale.part").exists());
        assert!(!dir.join("avarum-v0.1.0-windows-x64-setup.exe").exists());

        verify_staged_installer_before_launch(&staged, &dir).expect("pre-launch check passes");

        // Repeat check reuses the already-staged verified installer without re-downloading.
        let repeat = check_and_stage_update(&cfg, true, |_| {})
            .await
            .expect("reuse staged");
        assert!(matches!(
            repeat,
            UpdateStatus::Ready(StagedUpdate {
                forced_by_server: true,
                ..
            })
        ));
        assert_eq!(download_hits.load(AtomicOrdering::SeqCst), 1);

        // Post-stage tampering on disk is caught by TOCTOU verification.
        let mut tampered = payload.clone();
        tampered[0] ^= 0xff;
        fs::write(&staged.installer_path, tampered).expect("tamper staged");
        assert!(matches!(
            verify_staged_installer_before_launch(&staged, &dir),
            Err(UpdaterError::Sha256Mismatch)
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn check_and_stage_update_rejects_bad_sig_hash_and_size_mismatch() {
        let (sk, trusted) = test_signing_key_and_trusted();
        let payload = b"installer-bytes-for-rejection-test".to_vec();
        let dir = unique_test_dir("reject");

        // Bad signature
        let (manifest_bytes, _) = signed_fixture(&sk, "0.3.0", &payload, None, None);
        let origin = spawn_mock_release_server(MockReleaseState {
            manifest_bytes,
            sig_text: format!("{}\n", BASE64_STANDARD.encode([0u8; 64])),
            installer_bytes: payload.clone(),
            download_hits: Arc::new(AtomicUsize::new(0)),
        })
        .await;
        let cfg = UpdaterRuntimeConfig {
            manifest_url: format!("{origin}/latest.json"),
            signature_url: format!("{origin}/latest.json.sig"),
            trusted_keys: trusted,
            current_version: "0.2.0".to_owned(),
            staging_dir: dir.clone(),
            enforce_https_allowlist: false,
            skip_background_in_debug: false,
        };
        let (err, _) = check_and_stage_update(&cfg, false, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            UpdaterError::Manifest(UpdateManifestError::InvalidSignature)
        ));

        // SHA-256 mismatch
        let (manifest_bytes, sig_text) =
            signed_fixture(&sk, "0.3.0", &payload, None, Some("0".repeat(64)));
        let origin = spawn_mock_release_server(MockReleaseState {
            manifest_bytes,
            sig_text,
            installer_bytes: payload.clone(),
            download_hits: Arc::new(AtomicUsize::new(0)),
        })
        .await;
        let cfg = UpdaterRuntimeConfig {
            manifest_url: format!("{origin}/latest.json"),
            signature_url: format!("{origin}/latest.json.sig"),
            ..cfg
        };
        let (err, _) = check_and_stage_update(&cfg, false, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, UpdaterError::Sha256Mismatch));

        // Oversized download aborted early
        let (manifest_bytes, sig_text) = signed_fixture(&sk, "0.3.0", &payload, Some(4), None);
        let origin = spawn_mock_release_server(MockReleaseState {
            manifest_bytes,
            sig_text,
            installer_bytes: payload,
            download_hits: Arc::new(AtomicUsize::new(0)),
        })
        .await;
        let cfg = UpdaterRuntimeConfig {
            manifest_url: format!("{origin}/latest.json"),
            signature_url: format!("{origin}/latest.json.sig"),
            ..cfg
        };
        let (err, _) = check_and_stage_update(&cfg, false, |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, UpdaterError::SizeMismatch));

        // No leftover .part files or staged .exe should exist after failures.
        let entries: Vec<_> = fs::read_dir(&dir).expect("read dir").flatten().collect();
        assert!(entries.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redirect_allowlist_and_launch_args_enforce_security_invariants() {
        let allowed = [
            "https://github.com/agoratopia/avarum/releases/latest/download/latest.json",
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/file",
            "https://release-assets.githubusercontent.com/some/asset.exe",
        ];
        for raw in allowed {
            let url = url::Url::parse(raw).expect("parse");
            assert!(
                is_allowed_redirect_url(&url, true),
                "expected allowed: {raw}"
            );
        }

        let blocked = [
            "http://github.com/agoratopia/avarum/releases/latest/download/latest.json",
            "https://evil.example/asset.exe",
            "https://github.com.evil.example/asset.exe",
            "https://github.com:8443/asset.exe",
            "https://user:pass@github.com/asset.exe",
        ];
        for raw in blocked {
            let url = url::Url::parse(raw).expect("parse");
            assert!(
                !is_allowed_redirect_url(&url, true),
                "expected blocked: {raw}"
            );
        }

        let args = installer_launch_args(4242);
        assert_eq!(
            args,
            [
                "/SILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/RELAUNCH",
                "/WAITPID=4242",
            ]
        );

        let err_msg = UpdaterError::HttpStatus(503).user_message();
        assert!(!err_msg.contains("HTTP"));
        assert!(!err_msg.contains("503"));
    }

    #[tokio::test]
    async fn updater_worker_respects_auto_update_toggle_and_runs_426_even_when_off() {
        let (sk, trusted) = test_signing_key_and_trusted();
        let payload = b"worker-verified-installer-payload".to_vec();
        let (manifest_bytes, sig_text) = signed_fixture(&sk, "0.3.0", &payload, None, None);
        let download_hits = Arc::new(AtomicUsize::new(0));
        let origin = spawn_mock_release_server(MockReleaseState {
            manifest_bytes,
            sig_text,
            installer_bytes: payload,
            download_hits: Arc::clone(&download_hits),
        })
        .await;

        let dir = unique_test_dir("worker-426");
        let cfg = UpdaterRuntimeConfig {
            manifest_url: format!("{origin}/latest.json"),
            signature_url: format!("{origin}/latest.json.sig"),
            trusted_keys: trusted,
            current_version: "0.2.0".to_owned(),
            staging_dir: dir.clone(),
            enforce_https_allowlist: false,
            skip_background_in_debug: false,
        };

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (_auto_tx, auto_rx) = watch::channel(false);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (status_tx, mut status_rx) = watch::channel(UpdateStatus::Idle);
        let notif_channel = crate::notifications::NotificationChannel::new();
        let notif_sender = notif_channel.sender();

        let worker_tx = cmd_tx.clone();
        let worker = tokio::spawn(async move {
            run_updater_worker(
                cfg,
                cmd_rx,
                worker_tx,
                auto_rx,
                shutdown_rx,
                status_tx,
                notif_sender,
            )
            .await;
        });

        // With auto_update = false, StartupCheck and HeaderHint do nothing.
        let _ = cmd_tx.send(UpdateCommand::StartupCheck);
        let _ = cmd_tx.send(UpdateCommand::HeaderHint("0.3.0".to_owned()));
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(*status_rx.borrow(), UpdateStatus::Idle);
        assert_eq!(download_hits.load(AtomicOrdering::SeqCst), 0);

        // 426 Upgrade Required runs even when auto_update is off and marks forced_by_server.
        let _ = cmd_tx.send(UpdateCommand::UpgradeRequired {
            min_version: Some("0.3.0".to_owned()),
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(*status_rx.borrow(), UpdateStatus::Ready(_)) {
                    break;
                }
                status_rx.changed().await.expect("status channel open");
            }
        })
        .await
        .expect("timed out waiting for Ready status");

        let ready = status_rx
            .borrow()
            .ready_update()
            .cloned()
            .expect("ready update");
        assert_eq!(ready.version, "0.3.0");
        assert!(ready.forced_by_server);
        assert_eq!(download_hits.load(AtomicOrdering::SeqCst), 1);

        // Subsequent manual check on the same version preserves forced_by_server = true.
        let _ = cmd_tx.send(UpdateCommand::ManualCheck);
        tokio::time::sleep(Duration::from_millis(80)).await;
        let still_ready = status_rx
            .borrow()
            .ready_update()
            .cloned()
            .expect("still ready");
        assert!(still_ready.forced_by_server);

        let _ = shutdown_tx.send(true);
        let _ = worker.await;
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn redirect_policy_enforces_exact_hop_limit_and_blocks_disallowed_targets() {
        let (sk, _) = test_signing_key_and_trusted();
        let payload = b"redirect-test-payload".to_vec();
        let (manifest_bytes, sig_text) = signed_fixture(&sk, "0.3.0", &payload, None, None);
        let origin = spawn_mock_release_server(MockReleaseState {
            manifest_bytes: manifest_bytes.clone(),
            sig_text,
            installer_bytes: payload,
            download_hits: Arc::new(AtomicUsize::new(0)),
        })
        .await;

        let local_client = build_updater_http_client(MANIFEST_REQUEST_TIMEOUT, false).unwrap();
        let ok_three_hops = fetch_bounded_bytes(
            &local_client,
            &format!("{origin}/hop/3"),
            MAX_RELEASE_MANIFEST_BYTES,
        )
        .await
        .expect("3 redirects should succeed");
        assert_eq!(ok_three_hops, manifest_bytes);

        let too_many_hops = fetch_bounded_bytes(
            &local_client,
            &format!("{origin}/hop/4"),
            MAX_RELEASE_MANIFEST_BYTES,
        )
        .await;
        assert!(matches!(too_many_hops, Err(UpdaterError::Network(_))));

        // Redirect from mock server to disallowed external host is blocked by strict allowlist.
        let strict_redirect_client = reqwest::Client::builder()
            .redirect(Policy::custom(|attempt: RedirectAttempt| {
                if attempt.previous().len() > MAX_UPDATE_REDIRECTS {
                    return attempt.error("too many redirects");
                }
                if !is_allowed_redirect_url(attempt.url(), true) {
                    return attempt.error("disallowed redirect host");
                }
                attempt.follow()
            }))
            .build()
            .unwrap();
        let evil_res = fetch_bounded_bytes(
            &strict_redirect_client,
            &format!("{origin}/redirect-evil"),
            MAX_RELEASE_MANIFEST_BYTES,
        )
        .await;
        assert!(matches!(evil_res, Err(UpdaterError::Network(_))));
    }
}

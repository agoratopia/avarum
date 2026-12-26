//! User-local desktop configuration persisted in `%APPDATA%\avarum\config.json`
//! (or `$XDG_CONFIG_HOME/avarum/config.json` on Unix).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

use avarum_core::Game;
use avarum_core::filter_profile::{FilterProfile, FilterStrictness};
use avarum_core::map_danger::DangerModConfig;
use avarum_core::push::{
    DEFAULT_NTFY_BASE_URL, PushProviderKind, PushSeverity, normalize_ntfy_base_url,
    normalize_ntfy_token, normalize_ntfy_topic,
};
use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

use crate::remnant_ocr::ScanRegionFraction;
use crate::routes::ToolCategory;

/// Errors produced when validating or persisting [`AppConfig`].
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Server URL could not be parsed or uses a disallowed scheme.
    #[error("{0}")]
    InvalidServerUrl(String),
    /// Bearer token contains characters invalid in an HTTP `Authorization` header.
    #[error("{0}")]
    InvalidApiToken(String),
    /// GGG `POESESSID` cookie value contains characters invalid in an HTTP `Cookie` header.
    #[error("{0}")]
    InvalidSessionId(String),
    /// User-supplied local path override failed safety validation.
    #[error("{0}")]
    InvalidPath(String),
    /// Saved credentials could not be encrypted via OS key protection before saving.
    #[error("Failed to encrypt saved credentials: {0}")]
    CredentialEncrypt(String),
    /// Filesystem read/write failure.
    #[error("Failed to access configuration file: {0}")]
    Io(#[from] io::Error),
    /// Configuration JSON serialization or parsing failure.
    #[error("Configuration file is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

impl ConfigError {
    /// Returns a plain, actionable human-readable sentence suitable for UI
    /// banners and notifications without exposing OS or serde internals.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::InvalidServerUrl(msg)
            | Self::InvalidApiToken(msg)
            | Self::InvalidSessionId(msg)
            | Self::InvalidPath(msg) => msg.clone(),
            Self::CredentialEncrypt(_) => {
                "Could not encrypt credentials for this user account. Check Windows account protection settings."
                    .to_owned()
            }
            Self::Io(err) => match err.kind() {
                io::ErrorKind::PermissionDenied => {
                    "Permission denied while accessing the settings file.".to_owned()
                }
                io::ErrorKind::NotFound => "Could not find the settings folder.".to_owned(),
                _ => "Could not read or save the settings file. Check folder permissions and disk space.".to_owned(),
            },
            Self::Json(_) => {
                "The settings file could not be read because it contains invalid data.".to_owned()
            }
        }
    }
}

/// Default global hotkey chord for triggering the floating price-check overlay.
pub const DEFAULT_PRICE_CHECK_HOTKEY: &str = "Ctrl+D";

/// Default global hotkey chord for sending `/hideout` in Path of Exile.
pub const DEFAULT_HIDEOUT_HOTKEY: &str = "F5";

/// Default global hotkey chord for triggering the PoE 2 Remnant OCR pricer overlay.
pub const DEFAULT_REMNANT_HOTKEY: &str = "Alt+R";

/// Default roll tolerance percentage applied to numeric mod minimums.
pub const DEFAULT_ROLL_TOLERANCE_PCT: u8 = avarum_core::trade_query::DEFAULT_ROLL_TOLERANCE_PCT;

/// Default maximum simultaneous notifications visible on the floating HUD or in-app stack.
pub const DEFAULT_NOTIFICATION_MAX_VISIBLE: u8 = 3;

/// Default synthesized notification audio volume percentage (`0..=100`).
pub const DEFAULT_NOTIFICATION_VOLUME_PCT: u8 = 55;

/// Default minimum base-currency total value (`c`) for PoE 1 Workbench triage.
pub const DEFAULT_TRIAGE_FLOOR_POE1: f64 = 5.0;

/// Default minimum base-currency total value (`ex`) for PoE 2 Workbench triage.
pub const DEFAULT_TRIAGE_FLOOR_POE2: f64 = 5.0;

const fn default_triage_floor_poe1() -> f64 {
    DEFAULT_TRIAGE_FLOOR_POE1
}

const fn default_triage_floor_poe2() -> f64 {
    DEFAULT_TRIAGE_FLOOR_POE2
}

/// Returns the default below-floor triage threshold for `game`.
pub const fn default_triage_floor(game: Game) -> f64 {
    match game {
        Game::Poe1 => DEFAULT_TRIAGE_FLOOR_POE1,
        Game::Poe2 => DEFAULT_TRIAGE_FLOOR_POE2,
    }
}

/// Sanitizes a configured triage floor threshold, substituting `fallback` for
/// non-finite or negative values.
pub const fn sanitize_triage_floor(raw: f64, fallback: f64) -> f64 {
    if raw.is_finite() && raw >= 0.0 {
        raw
    } else {
        fallback
    }
}

/// High-level source category for filtering, muting, and per-category routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCategory {
    /// Watchlist thresholds and live SSE triggers.
    Watchlist,
    /// Faustus active order drift, undercut, or shock status.
    Orders,
    /// Trade whispers and realized flip ledger prompts.
    Trade,
    /// Boss encounter completion drop-logging prompts.
    Bosses,
    /// Loot filter disk sync and reload notices.
    Filter,
    /// General market events such as shocks and swings.
    Market,
    /// Desktop app, hotkey, connection, and diagnostic notices.
    System,
}

impl NotificationCategory {
    /// All notification categories in Settings and History display order.
    pub const ALL: [Self; 7] = [
        Self::Watchlist,
        Self::Orders,
        Self::Trade,
        Self::Bosses,
        Self::Filter,
        Self::Market,
        Self::System,
    ];

    /// Short display label shown in cards, History filter chips, and Settings.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Watchlist => "Watchlist",
            Self::Orders => "Orders",
            Self::Trade => "Trade",
            Self::Bosses => "Bosses",
            Self::Filter => "Filter",
            Self::Market => "Market",
            Self::System => "System",
        }
    }
}

/// Screen anchor position for the pre-warmed floating notification HUD.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudCorner {
    /// Middle-left edge of the target monitor, clear of buffs, chat, and minimap (default).
    #[default]
    MidLeft,
    /// Middle-right edge of the target monitor, below the corner minimap.
    MidRight,
    /// Top-center edge of the target monitor, between top-left buffs and top-right minimap.
    TopCenter,
    /// Top-right corner of the target monitor.
    TopRight,
    /// Top-left corner of the target monitor.
    TopLeft,
    /// Bottom-right corner of the target monitor.
    BottomRight,
    /// Bottom-left corner of the target monitor.
    BottomLeft,
}

impl HudCorner {
    /// Spatial 3x3 monitor grid layout for the Settings position picker (`None` = center playfield spacer).
    pub const GRID_SLOTS: [Option<Self>; 9] = [
        Some(Self::TopLeft),
        Some(Self::TopCenter),
        Some(Self::TopRight),
        Some(Self::MidLeft),
        None,
        Some(Self::MidRight),
        Some(Self::BottomLeft),
        None,
        Some(Self::BottomRight),
    ];

    /// All supported HUD anchor positions.
    #[cfg(test)]
    pub const ALL: [Self; 7] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::MidLeft,
        Self::MidRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    /// Short display label for Settings controls.
    pub const fn label(self) -> &'static str {
        match self {
            Self::MidLeft => "Mid Left",
            Self::MidRight => "Mid Right",
            Self::TopCenter => "Top Center",
            Self::TopRight => "Top Right",
            Self::TopLeft => "Top Left",
            Self::BottomRight => "Bottom Right",
            Self::BottomLeft => "Bottom Left",
        }
    }

    /// Returns `true` when this position anchors against the bottom edge of the monitor.
    pub const fn is_bottom(self) -> bool {
        matches!(self, Self::BottomRight | Self::BottomLeft)
    }

    /// Returns `true` when this position anchors against the right edge of the monitor.
    pub const fn is_right(self) -> bool {
        matches!(self, Self::TopRight | Self::MidRight | Self::BottomRight)
    }

    /// Returns `true` when this position centers horizontally along the monitor.
    pub const fn is_center_x(self) -> bool {
        matches!(self, Self::TopCenter)
    }

    /// Returns `true` when this position anchors in the middle vertical band below top HUD chrome.
    pub const fn is_mid_y(self) -> bool {
        matches!(self, Self::MidLeft | Self::MidRight)
    }
}

/// Saved custom anchor position for the floating notification HUD.
///
/// Coordinates are stored as normalized fractions (`0.0..=1.0`) of the target
/// monitor's usable span so placement adapts cleanly across DPI and resolution
/// changes. When `grow_upward` is `true`, `y` anchors the HUD's bottom edge so
/// stacked cards expand upward; otherwise `y` anchors the top edge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HudCustomPosition {
    /// Horizontal fraction (`0.0` = left margin .. `1.0` = right margin).
    pub x: f64,
    /// Vertical fraction (`0.0` = top margin .. `1.0` = bottom margin).
    pub y: f64,
    /// Whether stacked cards anchor to the saved bottom edge and grow upward.
    #[serde(default)]
    pub grow_upward: bool,
    /// Optional OS monitor identifier (for example `\\.\DISPLAY1`) recorded on drag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_name: Option<String>,
    /// Optional physical monitor origin `(x, y)` fallback when OS monitor names are unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_origin: Option<(i32, i32)>,
}

impl Eq for HudCustomPosition {}

impl HudCustomPosition {
    /// Clamps normalized coordinates to `[0.0, 1.0]`, snaps to 4 decimal places
    /// (avoiding `-0.0` and float jitter), and trims empty monitor names.
    #[must_use]
    pub fn normalized(self) -> Self {
        let clamp_round = |v: f64| -> f64 {
            if !v.is_finite() {
                return 0.0;
            }
            let rounded = (v.clamp(0.0, 1.0) * 10_000.0).round() / 10_000.0;
            if rounded == 0.0 { 0.0 } else { rounded }
        };
        let monitor_name = self.monitor_name.and_then(|name| {
            let trimmed = name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        Self {
            x: clamp_round(self.x),
            y: clamp_round(self.y),
            grow_upward: self.grow_upward,
            monitor_name,
            monitor_origin: self.monitor_origin,
        }
    }

    /// Returns the horizontal anchor rounded to an integer percentage (`0..=100`).
    pub fn x_pct(&self) -> u8 {
        Self::frac_to_pct(self.x)
    }

    /// Returns the vertical anchor rounded to an integer percentage (`0..=100`).
    pub fn y_pct(&self) -> u8 {
        Self::frac_to_pct(self.y)
    }

    fn frac_to_pct(v: f64) -> u8 {
        let clamped = if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pct = (clamped * 100.0).round() as u8;
        pct.min(100)
    }

    /// Returns the slide-in/slide-out animation edge (`"right"`, `"left"`, or `"top"`)
    /// matching where this custom anchor sits horizontally.
    pub fn slide_edge(&self) -> &'static str {
        let x = if self.x.is_finite() {
            self.x.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if x >= 0.65 {
            "right"
        } else if x <= 0.35 {
            "left"
        } else {
            "top"
        }
    }
}

/// Policy controlling when the floating HUD displays while `avarum-desktop` is unfocused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudDisplayPolicy {
    /// Show whenever `avarum-desktop` is unfocused (anchored to PoE's monitor when PoE is active).
    #[default]
    AlwaysWhenAppUnfocused,
    /// Show only while Path of Exile 1 or 2 is the active foreground window.
    OnlyWhenPoeForeground,
    /// Never show the floating HUD (in-app toasts and History only).
    Never,
}

impl HudDisplayPolicy {
    /// Short display label for Settings segmented controls.
    pub const fn label(self) -> &'static str {
        match self {
            Self::AlwaysWhenAppUnfocused => "Out of app",
            Self::OnlyWhenPoeForeground => "In PoE Only",
            Self::Never => "Off",
        }
    }

    /// Terse tooltip explaining when the floating HUD displays for this policy.
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::AlwaysWhenAppUnfocused => {
                "Show floating HUD whenever Avarum is not the active window"
            }
            Self::OnlyWhenPoeForeground => {
                "Show floating HUD only while Path of Exile is the active window"
            }
            Self::Never => "Disable the floating HUD (keep in-app toasts and History)",
        }
    }
}

/// Policy controlling when `avarum-desktop` forwards alerts to mobile push.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushDeliveryPolicy {
    /// Forward to mobile push whenever the main `avarum-desktop` window is unfocused (default).
    #[default]
    WhenUnfocused,
    /// Forward to mobile push only while Path of Exile AFK mode is active (requires Client Log Watcher).
    WhenAfk,
    /// Always forward matching alerts to mobile push, even while `avarum-desktop` is focused.
    Always,
}

impl PushDeliveryPolicy {
    /// All selectable push delivery policies in Settings display order.
    pub const ALL: [Self; 3] = [Self::WhenUnfocused, Self::WhenAfk, Self::Always];

    /// Short display label for Settings segmented controls.
    pub const fn label(self) -> &'static str {
        match self {
            Self::WhenUnfocused => "Unfocused",
            Self::WhenAfk => "AFK Only",
            Self::Always => "Always",
        }
    }

    /// Terse tooltip explaining when mobile push fires for this policy.
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::WhenUnfocused => {
                "Send mobile push notifications whenever Avarum is not the active window"
            }
            Self::WhenAfk => {
                "Send mobile push notifications only while Path of Exile AFK mode is ON (requires Client Log Watcher)"
            }
            Self::Always => {
                "Always send matching alerts to mobile push, even when Avarum is focused"
            }
        }
    }
}

fn default_ntfy_base_url() -> String {
    DEFAULT_NTFY_BASE_URL.to_owned()
}

fn default_push_games() -> Vec<Game> {
    vec![Game::Poe1, Game::Poe2]
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(v: &bool) -> bool {
    !*v
}

/// Persistent mobile push notification settings (`ntfy` bridge until the mobile app ships).
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PushNotificationConfig {
    /// Master switch enabling outbound mobile push notifications from `avarum-desktop`.
    pub enabled: bool,
    /// Active outbound push provider (`ntfy`).
    pub provider: PushProviderKind,
    /// `ntfy` server base URL (defaults to hosted `https://ntfy.sh`).
    #[serde(default = "default_ntfy_base_url")]
    pub ntfy_base_url: String,
    /// Private `ntfy` topic slug subscribed on the user's phone.
    pub ntfy_topic: String,
    /// Optional `ntfy` Bearer access token (for self-hosted `ntfy` or paid `ntfy.sh` topics).
    pub ntfy_token: String,
    /// Pending explicit token removal to forward to the Avarum server on the next successful sync.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ntfy_token_clear_pending: bool,
    /// Focus/AFK policy governing when `avarum-desktop` sends mobile push alerts.
    pub delivery_policy: PushDeliveryPolicy,
    /// Minimum alert severity eligible for mobile push (`Opportunity`, `Warning`, or `Critical`).
    pub min_severity: PushSeverity,
    /// Whether this `ntfy` channel is synced to the Avarum server for 24/7 market push while PC is off.
    pub server_24x7_enabled: bool,
    /// Whether the Avarum server pushes high-conviction squeezes and abrupt supply dumps.
    #[serde(default = "default_true")]
    pub server_notify_shocks: bool,
    /// Whether the Avarum server pushes newly detected public challenge leagues.
    #[serde(default = "default_true")]
    pub server_notify_new_leagues: bool,
    /// Games monitored by the Avarum server when `server_24x7_enabled` is `true`.
    #[serde(default = "default_push_games")]
    pub server_games: Vec<Game>,
}

impl Default for PushNotificationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: PushProviderKind::Ntfy,
            ntfy_base_url: default_ntfy_base_url(),
            ntfy_topic: String::new(),
            ntfy_token: String::new(),
            ntfy_token_clear_pending: false,
            delivery_policy: PushDeliveryPolicy::WhenUnfocused,
            min_severity: PushSeverity::Opportunity,
            server_24x7_enabled: false,
            server_notify_shocks: true,
            server_notify_new_leagues: true,
            server_games: default_push_games(),
        }
    }
}

impl fmt::Debug for PushNotificationConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushNotificationConfig")
            .field("enabled", &self.enabled)
            .field("provider", &self.provider)
            .field("ntfy_base_url", &self.ntfy_base_url)
            .field(
                "ntfy_topic",
                &if self.ntfy_topic.is_empty() {
                    "<empty>"
                } else {
                    "[REDACTED]"
                },
            )
            .field(
                "ntfy_token",
                &if self.ntfy_token.is_empty() {
                    "<empty>"
                } else {
                    "[REDACTED]"
                },
            )
            .field("ntfy_token_clear_pending", &self.ntfy_token_clear_pending)
            .field("delivery_policy", &self.delivery_policy)
            .field("min_severity", &self.min_severity)
            .field("server_24x7_enabled", &self.server_24x7_enabled)
            .field("server_notify_shocks", &self.server_notify_shocks)
            .field("server_notify_new_leagues", &self.server_notify_new_leagues)
            .field("server_games", &self.server_games)
            .finish()
    }
}

impl PushNotificationConfig {
    /// Returns a normalized copy with trimmed URL/topic/token and canonicalized games list.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if self.provider == PushProviderKind::Unknown {
            self.provider = PushProviderKind::Ntfy;
        }
        if self.min_severity == PushSeverity::Unknown {
            self.min_severity = PushSeverity::Opportunity;
        }
        if let Ok(norm) = normalize_ntfy_base_url(&self.ntfy_base_url) {
            self.ntfy_base_url = norm;
        } else if self.ntfy_base_url.trim().is_empty() {
            self.ntfy_base_url = default_ntfy_base_url();
        }
        if let Ok(topic) = normalize_ntfy_topic(&self.ntfy_topic) {
            self.ntfy_topic = topic;
        } else {
            self.ntfy_topic = self.ntfy_topic.trim().to_owned();
        }
        self.ntfy_token = self.ntfy_token.trim().to_owned();
        if !self.ntfy_token.is_empty() {
            self.ntfy_token_clear_pending = false;
        }
        if self.server_games.is_empty() {
            self.server_games = default_push_games();
        } else {
            let unique: BTreeSet<Game> = self.server_games.iter().copied().collect();
            self.server_games = unique.into_iter().collect();
        }
        self
    }

    /// Returns `true` when `ntfy_base_url`, `ntfy_topic`, and optional `ntfy_token`
    /// are all valid and ready to send.
    pub fn is_endpoint_configured(&self) -> bool {
        normalize_ntfy_base_url(&self.ntfy_base_url).is_ok()
            && normalize_ntfy_topic(&self.ntfy_topic).is_ok()
            && normalize_ntfy_token(Some(&self.ntfy_token)).is_ok()
    }
}

/// Per-category notification enablement and delivery preferences.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CategoryNotificationPrefs {
    /// Whether notifications in this category are accepted at all.
    pub enabled: bool,
    /// Whether notifications in this category may appear on the floating HUD.
    pub hud: bool,
    /// Whether notifications in this category may play synthesized audio cues.
    pub sound: bool,
    /// Whether notifications in this category may be forwarded to mobile push.
    #[serde(default = "default_true")]
    pub push: bool,
}

impl CategoryNotificationPrefs {
    /// Canonical default delivery preferences for `category`.
    ///
    /// High-signal trading/market categories (`Watchlist`, `Orders`, `Trade`, `Market`)
    /// opt into mobile push by default, while routine `Filter` and `System` notices stay
    /// desktop-only unless explicitly checked in Settings.
    pub const fn default_for(category: NotificationCategory) -> Self {
        let push = matches!(
            category,
            NotificationCategory::Watchlist
                | NotificationCategory::Orders
                | NotificationCategory::Trade
                | NotificationCategory::Market
        );
        Self {
            enabled: true,
            hud: true,
            sound: true,
            push,
        }
    }
}

impl Default for CategoryNotificationPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            hud: true,
            sound: true,
            push: true,
        }
    }
}

/// Persistent notification HUD, audio, mobile push, and per-category preferences.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationConfig {
    /// Master switch enabling notification delivery.
    pub enabled: bool,
    /// Do Not Disturb mode suppressing HUD popups, audio cues, and mobile push while keeping History.
    pub dnd: bool,
    /// Policy governing when the floating HUD appears while the main app is unfocused.
    pub hud_policy: HudDisplayPolicy,
    /// Screen corner where the floating HUD anchors.
    pub hud_corner: HudCorner,
    /// Optional user-dragged custom HUD position (overrides `hud_corner` when `Some`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_custom_position: Option<HudCustomPosition>,
    /// Maximum simultaneous cards shown on the HUD or in-app stack (`1..=5`).
    pub max_visible: u8,
    /// Safety toggle forcing all in-game HUD cards to be click-through.
    pub force_click_through: bool,
    /// Whether synthesized audio cues are enabled.
    pub sound_enabled: bool,
    /// Master synthesized tone volume percentage (`0..=100`).
    pub volume_pct: u8,
    /// Outbound mobile push (`ntfy`) delivery and 24/7 server sync settings.
    #[serde(default)]
    pub push: PushNotificationConfig,
    /// Optional per-category overrides (absent categories use [`CategoryNotificationPrefs::default_for`]).
    #[serde(default, deserialize_with = "deserialize_notification_categories")]
    pub categories: BTreeMap<NotificationCategory, CategoryNotificationPrefs>,
}

fn deserialize_notification_categories<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<NotificationCategory, CategoryNotificationPrefs>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    struct RawCategoryPrefs {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_true")]
        hud: bool,
        #[serde(default = "default_true")]
        sound: bool,
        #[serde(default)]
        push: Option<bool>,
    }

    let raw = BTreeMap::<NotificationCategory, RawCategoryPrefs>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .map(|(cat, prefs)| {
            let push = prefs
                .push
                .unwrap_or_else(|| CategoryNotificationPrefs::default_for(cat).push);
            (
                cat,
                CategoryNotificationPrefs {
                    enabled: prefs.enabled,
                    hud: prefs.hud,
                    sound: prefs.sound,
                    push,
                },
            )
        })
        .collect())
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dnd: false,
            hud_policy: HudDisplayPolicy::AlwaysWhenAppUnfocused,
            hud_corner: HudCorner::default(),
            hud_custom_position: None,
            max_visible: DEFAULT_NOTIFICATION_MAX_VISIBLE,
            force_click_through: false,
            sound_enabled: true,
            volume_pct: DEFAULT_NOTIFICATION_VOLUME_PCT,
            push: PushNotificationConfig::default(),
            categories: BTreeMap::new(),
        }
    }
}

impl NotificationConfig {
    /// Returns the effective preferences for `category`, falling back to category defaults.
    pub fn category_prefs(&self, category: NotificationCategory) -> CategoryNotificationPrefs {
        self.categories
            .get(&category)
            .copied()
            .unwrap_or_else(|| CategoryNotificationPrefs::default_for(category))
    }

    /// Updates the preferences stored for `category`.
    pub fn set_category_prefs(
        &mut self,
        category: NotificationCategory,
        prefs: CategoryNotificationPrefs,
    ) {
        if prefs == CategoryNotificationPrefs::default_for(category) {
            self.categories.remove(&category);
        } else {
            self.categories.insert(category, prefs);
        }
    }

    /// Returns `true` when the HUD placement differs from the default (`MidLeft` preset).
    pub fn has_custom_or_non_default_hud_position(&self) -> bool {
        self.hud_custom_position.is_some() || self.hud_corner != HudCorner::default()
    }

    /// Resets the HUD anchor back to the default `MidLeft` preset and clears any custom position.
    pub fn reset_hud_position(&mut self) {
        self.hud_corner = HudCorner::default();
        self.hud_custom_position = None;
    }

    /// Returns `max_visible` clamped to the valid `1..=5` range.
    pub fn clamped_max_visible(&self) -> usize {
        usize::from(self.max_visible.clamp(1, 5))
    }

    /// Returns `volume_pct` clamped to `0..=100`.
    pub fn clamped_volume_pct(&self) -> u8 {
        self.volume_pct.min(100)
    }
}

/// Screen placement mode for the floating price-check overlay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayPlacement {
    /// Content-fitted window centered in the open Stash-to-Inventory corridor
    /// for every item type (leaves both Stash and Inventory unobstructed).
    #[default]
    SidePanel,
    /// Compact floating card positioned directly beside the cursor.
    NearCursor,
}

/// Price checker overlay and live trade search preferences.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PriceCheckConfig {
    /// Whether the global hotkey and floating overlay are enabled.
    pub enabled: bool,
    /// Global hotkey chord (for example `"Ctrl+D"`).
    pub hotkey: String,
    /// Global hotkey chord for sending `/hideout` in Path of Exile (empty disables the shortcut).
    pub hideout_hotkey: String,
    /// Screen placement strategy for the floating overlay.
    pub placement: OverlayPlacement,
    /// Percentage (`50..=100`) of each rolled mod value used as default `min` filter.
    pub roll_tolerance_pct: u8,
    /// Whether non-exchange items automatically trigger a live GGG trade search on open.
    pub auto_search_rares: bool,
    /// Whether identified PoE 1 rare items also query `poeprices.info` for an instant ML estimate.
    #[serde(default = "default_true")]
    pub poeprices_enabled: bool,
    /// Whether closing the main window minimizes to the system tray while overlay is enabled.
    pub close_to_tray: bool,
    /// Whether the unpinned overlay automatically dismisses when the cursor moves away from the hovered item.
    pub auto_dismiss_on_leave: bool,
    /// Whether the global hotkey also triggers when Path of Exile is not the foreground window.
    pub allow_outside_poe: bool,
    /// Optional local-only GGG `POESESSID` cookie sent solely to `www.pathofexile.com`.
    pub poe_session_id: String,
    /// Map & Waystone danger-modifier highlight presets and custom phrases.
    pub danger_mods: DangerModConfig,
    /// Minimum base-currency total value (`c`) for PoE 1 Workbench dump-tab triage.
    #[serde(default = "default_triage_floor_poe1")]
    pub triage_floor_poe1: f64,
    /// Minimum base-currency total value (`ex`) for PoE 2 Workbench dump-tab triage.
    #[serde(default = "default_triage_floor_poe2")]
    pub triage_floor_poe2: f64,
}

impl PriceCheckConfig {
    /// Returns the sanitized below-floor triage threshold for `game`.
    pub const fn triage_floor(&self, game: Game) -> f64 {
        match game {
            Game::Poe1 => sanitize_triage_floor(self.triage_floor_poe1, DEFAULT_TRIAGE_FLOOR_POE1),
            Game::Poe2 => sanitize_triage_floor(self.triage_floor_poe2, DEFAULT_TRIAGE_FLOOR_POE2),
        }
    }

    /// Updates the below-floor triage threshold for `game`, sanitizing invalid values.
    pub fn set_triage_floor(&mut self, game: Game, value: f64) {
        let clean = sanitize_triage_floor(value, default_triage_floor(game));
        match game {
            Game::Poe1 => self.triage_floor_poe1 = clean,
            Game::Poe2 => self.triage_floor_poe2 = clean,
        }
    }
}

const fn default_true() -> bool {
    true
}

impl Default for PriceCheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: DEFAULT_PRICE_CHECK_HOTKEY.to_owned(),
            hideout_hotkey: DEFAULT_HIDEOUT_HOTKEY.to_owned(),
            placement: OverlayPlacement::SidePanel,
            roll_tolerance_pct: DEFAULT_ROLL_TOLERANCE_PCT,
            auto_search_rares: false,
            poeprices_enabled: true,
            close_to_tray: true,
            auto_dismiss_on_leave: true,
            allow_outside_poe: false,
            poe_session_id: String::new(),
            danger_mods: DangerModConfig::default(),
            triage_floor_poe1: DEFAULT_TRIAGE_FLOOR_POE1,
            triage_floor_poe2: DEFAULT_TRIAGE_FLOOR_POE2,
        }
    }
}

impl fmt::Debug for PriceCheckConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PriceCheckConfig")
            .field("enabled", &self.enabled)
            .field("hotkey", &self.hotkey)
            .field("hideout_hotkey", &self.hideout_hotkey)
            .field("placement", &self.placement)
            .field("roll_tolerance_pct", &self.roll_tolerance_pct)
            .field("auto_search_rares", &self.auto_search_rares)
            .field("poeprices_enabled", &self.poeprices_enabled)
            .field("close_to_tray", &self.close_to_tray)
            .field("auto_dismiss_on_leave", &self.auto_dismiss_on_leave)
            .field("allow_outside_poe", &self.allow_outside_poe)
            .field(
                "poe_session_id",
                &if self.poe_session_id.is_empty() {
                    "<empty>"
                } else {
                    "<redacted>"
                },
            )
            .field("danger_mods", &self.danger_mods)
            .field("triage_floor_poe1", &self.triage_floor_poe1)
            .field("triage_floor_poe2", &self.triage_floor_poe2)
            .finish()
    }
}

/// PoE 2 Remnant / Runeshape OCR pricer overlay preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemnantPricerConfig {
    /// Whether the PoE 2 Remnant OCR hotkey overlay is enabled.
    pub enabled: bool,
    /// Global hotkey chord (for example `"Alt+R"`).
    pub hotkey: String,
    /// Optional custom normalized scan region override (`None` auto-crops the PoE 2 window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_region: Option<ScanRegionFraction>,
}

impl Default for RemnantPricerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: DEFAULT_REMNANT_HOTKEY.to_owned(),
            custom_region: None,
        }
    }
}

/// Opt-in, read-only Path of Exile client log watcher preferences.
///
/// When enabled, `avarum-desktop` reads only local zone-transition, area-level, and
/// AFK lines from `Client.txt` (PoE 1) and `LatestClient.txt` (PoE 2) to batch
/// non-urgent notifications during maps and surface quiet area-level filter nudges.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientLogConfig {
    /// Explicit opt-in toggle enabling read-only client log watching (default `false`).
    pub enabled: bool,
    /// Hold non-urgent HUD/audio alerts during active maps/bosses and flush on hideout/town return.
    pub batch_in_map: bool,
    /// Suppress HUD popups and audio cues while Path of Exile AFK mode is ON (still recorded in History).
    pub suppress_when_afk: bool,
    /// Opt-in capture of `@From` / `@To` trade-site whispers for 1-click logging in `Ledger` (default `false`).
    #[serde(default)]
    pub capture_trade_whispers: bool,
    /// Prompt via the interactive HUD notification when leaving a tracked boss arena (default `true`).
    #[serde(default = "default_true")]
    pub boss_drop_prompts: bool,
    /// Optional custom path override for PoE 1 `Client.txt` (`None` auto-detects standard installs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poe1_log_path: Option<String>,
    /// Optional custom path override for PoE 2 `LatestClient.txt` (`None` auto-detects standard installs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poe2_log_path: Option<String>,
}

impl Default for ClientLogConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            batch_in_map: true,
            suppress_when_afk: true,
            capture_trade_whispers: false,
            boss_drop_prompts: true,
            poe1_log_path: None,
            poe2_log_path: None,
        }
    }
}

impl ClientLogConfig {
    /// Returns the trimmed optional path override for `game`.
    #[must_use]
    pub fn path_override(&self, game: Game) -> Option<&str> {
        let raw = match game {
            Game::Poe1 => self.poe1_log_path.as_deref(),
            Game::Poe2 => self.poe2_log_path.as_deref(),
        };
        raw.map(str::trim).filter(|s| !s.is_empty())
    }

    /// Updates or clears the path override for `game`.
    pub fn set_path_override(&mut self, game: Game, raw: &str) {
        let trimmed = raw.trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        match game {
            Game::Poe1 => self.poe1_log_path = next,
            Game::Poe2 => self.poe2_log_path = next,
        }
    }

    /// Trims path overrides and drops empty entries.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.poe1_log_path = self.path_override(Game::Poe1).map(str::to_owned);
        self.poe2_log_path = self.path_override(Game::Poe2).map(str::to_owned);
        self
    }
}

/// Persistent desktop preferences and server connection settings.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Base HTTP(S) URL of the Avarum API server (without trailing slash).
    pub server_url: String,
    /// Bearer token matching `API_TOKEN` on the Avarum API server.
    pub api_token: String,
    /// Last active game selected in the sidebar.
    pub last_game: Game,
    /// Last selected league name per game.
    pub last_leagues: BTreeMap<Game, String>,
    /// Optional remembered capital budget strings per game in base currency (`Best Crafts`).
    pub budgets: BTreeMap<Game, String>,
    /// Optional remembered capital budget strings per game in Divine Orbs
    /// (`Invest`, `Spreads`, `Loops`, `Cards`, `Conversions`, `Reforge`).
    pub budgets_div: BTreeMap<Game, String>,
    /// Optional remembered gold budget strings per game (`Invest`).
    #[serde(default)]
    pub budgets_gold: BTreeMap<Game, String>,
    /// Legacy single-game base-currency budget migrated into [`Self::budgets`] on load.
    #[serde(default, skip_serializing, rename = "budget")]
    legacy_budget: Option<String>,
    /// Legacy single-game Divine budget migrated into [`Self::budgets_div`] on load.
    #[serde(default, skip_serializing, rename = "budget_div")]
    legacy_budget_div: Option<String>,
    /// Whether the left sidebar is collapsed to compact mode.
    pub sidebar_collapsed: bool,
    /// Collapsible sidebar domain category keys currently folded (`"crafting"`, `"market"`, `"tools"`).
    #[serde(default)]
    pub collapsed_categories: BTreeSet<String>,
    /// Price checker overlay, hotkey, and live trade search settings.
    pub price_check: PriceCheckConfig,
    /// PoE 2 Remnant OCR pricer overlay settings.
    pub remnant_pricer: RemnantPricerConfig,
    /// In-game HUD, audio cue, and notification routing settings.
    pub notifications: NotificationConfig,
    /// Opt-in read-only PoE 1 / PoE 2 client log watcher preferences.
    pub client_log: ClientLogConfig,
    /// Per-game standalone loot filter profile (`Game::Poe1`, `Game::Poe2`).
    #[serde(default, deserialize_with = "deserialize_filter_profiles")]
    pub filter_profiles: BTreeMap<Game, FilterProfile>,
}

/// Deserializes `filter_profiles` so partial per-game JSON objects (for example a
/// `poe2` entry specifying only `theme` or `pinned_league`) inherit that game's
/// canonical preset defaults instead of `FilterProfile::default()` (`Game::Poe1`).
fn deserialize_filter_profiles<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<Game, FilterProfile>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: BTreeMap<Game, serde_json::Value> = BTreeMap::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (game, value) in raw {
        let strictness = value
            .get("strictness")
            .and_then(|v| serde_json::from_value::<FilterStrictness>(v.clone()).ok())
            .unwrap_or(FilterStrictness::Standard);
        let mut base = serde_json::to_value(FilterProfile::for_preset(game, strictness))
            .map_err(serde::de::Error::custom)?;
        if let (Some(base_obj), Some(patch_obj)) = (base.as_object_mut(), value.as_object()) {
            for (k, v) in patch_obj {
                base_obj.insert(k.clone(), v.clone());
            }
            base_obj.insert(
                "game".to_owned(),
                serde_json::to_value(game).map_err(serde::de::Error::custom)?,
            );
        }
        let mut profile: FilterProfile =
            serde_json::from_value(base).map_err(serde::de::Error::custom)?;
        profile.game = game;
        out.insert(game, profile);
    }
    Ok(out)
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("server_url", &self.server_url)
            .field(
                "api_token",
                &if self.api_token.is_empty() {
                    "<empty>"
                } else {
                    "<redacted>"
                },
            )
            .field("last_game", &self.last_game)
            .field("last_leagues", &self.last_leagues)
            .field("budgets", &self.budgets)
            .field("budgets_div", &self.budgets_div)
            .field("budgets_gold", &self.budgets_gold)
            .field("sidebar_collapsed", &self.sidebar_collapsed)
            .field("collapsed_categories", &self.collapsed_categories)
            .field("price_check", &self.price_check)
            .field("remnant_pricer", &self.remnant_pricer)
            .field("notifications", &self.notifications)
            .field("client_log", &self.client_log)
            .field("filter_profiles", &self.filter_profiles)
            .finish_non_exhaustive()
    }
}

/// Default public Avarum API server origin used on first launch.
pub const DEFAULT_SERVER_URL: &str = "https://api.avarum.io";

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server_url: DEFAULT_SERVER_URL.to_owned(),
            api_token: String::new(),
            last_game: Game::Poe1,
            last_leagues: BTreeMap::new(),
            budgets: BTreeMap::new(),
            budgets_div: BTreeMap::new(),
            budgets_gold: BTreeMap::new(),
            legacy_budget: None,
            legacy_budget_div: None,
            sidebar_collapsed: false,
            collapsed_categories: BTreeSet::new(),
            price_check: PriceCheckConfig::default(),
            remnant_pricer: RemnantPricerConfig::default(),
            notifications: NotificationConfig::default(),
            client_log: ClientLogConfig::default(),
            filter_profiles: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    /// Returns `true` when the server URL is valid and the optional API token is header-safe.
    pub fn is_configured(&self) -> bool {
        normalize_server_url(&self.server_url).is_ok()
            && validate_api_token(&self.api_token).is_ok()
    }

    /// Returns `true` when connection fields satisfy [`save_config_to`] validation
    /// (allowing an intentionally empty `server_url` alongside valid optional credentials).
    pub fn has_persistable_connection_fields(&self) -> bool {
        (self.server_url.trim().is_empty() || normalize_server_url(&self.server_url).is_ok())
            && validate_api_token(&self.api_token).is_ok()
            && validate_poe_session_id(&self.price_check.poe_session_id).is_ok()
    }

    /// Returns the remembered league for `game`, if any.
    pub fn remembered_league(&self, game: Game) -> Option<&str> {
        self.last_leagues.get(&game).map(String::as_str)
    }

    /// Remembers `league` as the last selected league for `game`.
    pub fn set_remembered_league(&mut self, game: Game, league: String) {
        self.last_leagues.insert(game, league);
    }

    /// Returns the remembered base-currency capital budget (`Best Crafts`) for `game`, if any.
    pub fn remembered_budget(&self, game: Game) -> Option<&str> {
        self.budgets.get(&game).map(String::as_str)
    }

    /// Remembers or clears the base-currency capital budget (`Best Crafts`) for `game`.
    pub fn set_remembered_budget(&mut self, game: Game, budget: Option<&str>) {
        match budget.map(str::trim).filter(|s| !s.is_empty()) {
            Some(val) => {
                self.budgets.insert(game, val.to_owned());
            }
            None => {
                self.budgets.remove(&game);
            }
        }
    }

    /// Returns the remembered Divine Orb capital budget for `game`, if any.
    pub fn remembered_budget_div(&self, game: Game) -> Option<&str> {
        self.budgets_div.get(&game).map(String::as_str)
    }

    /// Remembers or clears the Divine Orb capital budget for `game`.
    pub fn set_remembered_budget_div(&mut self, game: Game, budget: Option<&str>) {
        match budget.map(str::trim).filter(|s| !s.is_empty()) {
            Some(val) => {
                self.budgets_div.insert(game, val.to_owned());
            }
            None => {
                self.budgets_div.remove(&game);
            }
        }
    }

    /// Returns the remembered Currency Exchange gold budget for `game`, if any.
    pub fn remembered_budget_gold(&self, game: Game) -> Option<&str> {
        self.budgets_gold.get(&game).map(String::as_str)
    }

    /// Remembers or clears the Currency Exchange gold budget for `game`.
    pub fn set_remembered_budget_gold(&mut self, game: Game, budget: Option<&str>) {
        match budget.map(str::trim).filter(|s| !s.is_empty()) {
            Some(val) => {
                self.budgets_gold.insert(game, val.to_owned());
            }
            None => {
                self.budgets_gold.remove(&game);
            }
        }
    }

    /// Returns the persisted loot filter profile for `game`, defaulting to `Standard`.
    pub fn filter_profile(&self, game: Game) -> FilterProfile {
        if let Some(existing) = self.filter_profiles.get(&game) {
            let mut profile = existing.clone();
            profile.game = game;
            profile
        } else {
            FilterProfile::for_preset(game, FilterStrictness::Standard)
        }
    }

    /// Saves `profile` under `profile.game` in [`Self::filter_profiles`].
    pub fn set_filter_profile(&mut self, profile: FilterProfile) {
        self.filter_profiles.insert(profile.game, profile);
    }

    /// Returns `true` when `category` is collapsible and currently folded in the sidebar.
    pub fn is_category_collapsed(&self, category: ToolCategory) -> bool {
        category.is_collapsible() && self.collapsed_categories.contains(category.key())
    }

    /// Persists the folded state for a collapsible sidebar `category`.
    ///
    /// Non-collapsible pinned categories (`Play`) are always kept open.
    pub fn set_category_collapsed(&mut self, category: ToolCategory, collapsed: bool) {
        if !category.is_collapsible() {
            self.collapsed_categories.remove(category.key());
            return;
        }
        if collapsed {
            self.collapsed_categories.insert(category.key().to_owned());
        } else {
            self.collapsed_categories.remove(category.key());
        }
    }

    /// Migrates legacy single-value `budget` / `budget_div` fields from older
    /// config files into the per-game maps under [`Self::last_game`].
    fn migrate_legacy_budgets(&mut self) {
        if let Some(raw) = self.legacy_budget.take() {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !self.budgets.contains_key(&self.last_game) {
                self.budgets.insert(self.last_game, trimmed.to_owned());
            }
        }
        if let Some(raw) = self.legacy_budget_div.take() {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !self.budgets_div.contains_key(&self.last_game) {
                self.budgets_div.insert(self.last_game, trimmed.to_owned());
            }
        }
    }
}

/// Validates an optional bearer API token for HTTP header safety.
///
/// An empty or whitespace-only string is accepted and normalized to empty so `avarum-desktop`
/// can connect to public read-only servers without a token.
///
/// # Errors
/// Returns [`ConfigError::InvalidApiToken`] if the non-empty token contains
/// characters invalid in an HTTP `Authorization` header.
pub fn validate_api_token(raw: &str) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if HeaderValue::from_str(&format!("Bearer {trimmed}")).is_err() {
        return Err(ConfigError::InvalidApiToken(
            "API token contains characters that cannot be sent in an HTTP header.".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validates an optional GGG `POESESSID` cookie value for HTTP header safety.
///
/// An empty or whitespace-only string is accepted and normalized to empty.
///
/// # Errors
/// Returns [`ConfigError::InvalidSessionId`] if the value contains whitespace,
/// semicolons, or characters invalid in an HTTP `Cookie` header.
pub fn validate_poe_session_id(raw: &str) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c == ';')
        || HeaderValue::from_str(&format!("POESESSID={trimmed}")).is_err()
    {
        return Err(ConfigError::InvalidSessionId(
            "POESESSID must be a single cookie token without spaces or semicolons.".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validates and normalizes an Avarum API server base URL.
///
/// # Errors
/// Returns [`ConfigError::InvalidServerUrl`] if the input is empty, unparseable,
/// uses a scheme other than `http` or `https`, lacks a host, or includes a
/// non-empty path, query string, or fragment.
pub fn normalize_server_url(raw: &str) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::InvalidServerUrl(
            "Server URL must not be empty.".to_owned(),
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        ConfigError::InvalidServerUrl(
            "Server URL must start with http:// or https:// and include a host.".to_owned(),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ConfigError::InvalidServerUrl(
            "Server URL must use http:// or https:// with a valid host.".to_owned(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ConfigError::InvalidServerUrl(
            "Server URL must not include embedded credentials.".to_owned(),
        ));
    }
    if parsed.scheme() == "http" && !is_loopback_host(&parsed) {
        return Err(ConfigError::InvalidServerUrl(
            "Remote server URLs must use https:// (http:// is allowed only for localhost, 127.0.0.1, or [::1])."
                .to_owned(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ConfigError::InvalidServerUrl(
            "Server URL must not contain a query string or fragment.".to_owned(),
        ));
    }
    if parsed.path().chars().any(|c| c != '/') {
        return Err(ConfigError::InvalidServerUrl(
            "Server URL must be a base origin without a path (for example, https://api.avarum.io)."
                .to_owned(),
        ));
    }
    let normalized = parsed.as_str().trim_end_matches('/').to_owned();
    Ok(normalized)
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Resolves the platform-standard path for `config.json`.
pub fn default_config_path() -> PathBuf {
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(appdata).join("avarum").join("config.json");
    }

    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("avarum").join("config.json");
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
    {
        return PathBuf::from(home)
            .join(".config")
            .join("avarum")
            .join("config.json");
    }
    PathBuf::from("avarum-config.json")
}

/// Secret credential field persisted in `config.json` using OS key protection on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialField {
    /// Avarum server bearer token (`api_token`).
    ApiToken,
    /// Path of Exile trade session cookie (`price_check.poe_session_id`).
    PoeSessionId,
    /// Outbound `ntfy` mobile push topic (`notifications.push.ntfy_topic`).
    NtfyTopic,
    /// Outbound `ntfy` mobile push bearer token (`notifications.push.ntfy_token`).
    NtfyToken,
}

impl CredentialField {
    /// Short user-facing label shown in Settings recovery notices.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ApiToken => "API token",
            Self::PoeSessionId => "POESESSID",
            Self::NtfyTopic => "ntfy topic",
            Self::NtfyToken => "ntfy token",
        }
    }

    /// Stable machine-readable field key used in diagnostic warning logs.
    const fn log_key(self) -> &'static str {
        match self {
            Self::ApiToken => "api_token",
            Self::PoeSessionId => "price_check.poe_session_id",
            Self::NtfyTopic => "notifications.push.ntfy_topic",
            Self::NtfyToken => "notifications.push.ntfy_token",
        }
    }
}

/// Result of loading `config.json`, including any per-field DPAPI recovery warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    /// Loaded and normalized configuration with any undecryptable secret fields cleared.
    pub config: AppConfig,
    /// Secret fields whose DPAPI envelopes failed to decrypt and were cleared individually.
    pub cleared_credentials: Vec<CredentialField>,
}

/// Formats a plain-sentence warning listing the credential fields cleared during
/// per-field DPAPI recovery so the user can re-enter only those fields in Settings.
#[must_use]
pub fn format_cleared_credentials_warning(fields: &[CredentialField]) -> String {
    let labels: Vec<&str> = fields.iter().map(|f| f.label()).collect();
    let list = labels.join(", ");
    if fields.len() == 1 {
        format!(
            "Could not decrypt saved {list} for this user account, so it was cleared. Your other settings were preserved; re-enter it in Settings."
        )
    } else {
        format!(
            "Could not decrypt saved credentials ({list}) for this user account, so they were cleared. Your other settings were preserved; re-enter them in Settings."
        )
    }
}

fn decrypt_credential_field_with_recovery(
    field: CredentialField,
    value: &mut String,
    migrated_plaintext: &mut bool,
    cleared: &mut Vec<CredentialField>,
) {
    match crate::dpapi::decrypt_secret(value) {
        Ok((plaintext, is_legacy)) => {
            *value = plaintext;
            *migrated_plaintext |= is_legacy;
        }
        Err(err) => {
            tracing::warn!(
                field = field.log_key(),
                error = %err,
                "failed to decrypt saved credential; clearing only that field and preserving remaining settings"
            );
            value.clear();
            cleared.push(field);
        }
    }
}

/// Loads [`AppConfig`] from `path` with per-field DPAPI recovery, returning
/// [`AppConfig::default`] when the file does not exist.
///
/// If an individual DPAPI-encrypted secret field fails to decrypt (for example
/// after a Windows profile move or machine change), only that secret field is
/// cleared and recorded in [`LoadedConfig::cleared_credentials`]; all non-secret
/// settings and other decryptable credentials are preserved intact.
///
/// # Errors
/// Returns [`ConfigError`] if the file exists but cannot be read or parsed as JSON.
pub fn load_config_with_recovery(path: &Path) -> Result<LoadedConfig, ConfigError> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let mut cfg: AppConfig = serde_json::from_str(&raw)?;
            let mut migrated_plaintext = false;
            let mut cleared_credentials = Vec::new();

            decrypt_credential_field_with_recovery(
                CredentialField::ApiToken,
                &mut cfg.api_token,
                &mut migrated_plaintext,
                &mut cleared_credentials,
            );
            decrypt_credential_field_with_recovery(
                CredentialField::PoeSessionId,
                &mut cfg.price_check.poe_session_id,
                &mut migrated_plaintext,
                &mut cleared_credentials,
            );
            decrypt_credential_field_with_recovery(
                CredentialField::NtfyTopic,
                &mut cfg.notifications.push.ntfy_topic,
                &mut migrated_plaintext,
                &mut cleared_credentials,
            );
            decrypt_credential_field_with_recovery(
                CredentialField::NtfyToken,
                &mut cfg.notifications.push.ntfy_token,
                &mut migrated_plaintext,
                &mut cleared_credentials,
            );

            cfg.migrate_legacy_budgets();
            if cfg.server_url.trim().is_empty() {
                cfg.server_url.clear();
            } else if let Ok(norm) = normalize_server_url(&cfg.server_url) {
                cfg.server_url = norm;
            }
            if let Some(region) = cfg.remnant_pricer.custom_region {
                cfg.remnant_pricer.custom_region = Some(region.normalized());
            }
            if let Some(pos) = cfg.notifications.hud_custom_position.take() {
                cfg.notifications.hud_custom_position = Some(pos.normalized());
            }
            cfg.notifications.push = cfg.notifications.push.normalized();
            cfg.client_log = cfg.client_log.normalized();
            cfg.collapsed_categories.remove(ToolCategory::Play.key());
            cfg.price_check.triage_floor_poe1 = cfg.price_check.triage_floor(Game::Poe1);
            cfg.price_check.triage_floor_poe2 = cfg.price_check.triage_floor(Game::Poe2);

            // Only auto-migrate plaintext secrets to DPAPI when every stored
            // secret decrypted cleanly so recovery loads never overwrite the
            // on-disk file silently.
            if cfg!(target_os = "windows")
                && migrated_plaintext
                && cleared_credentials.is_empty()
                && let Err(err) = save_config_to(path, &cfg)
            {
                tracing::warn!(
                    error = %err,
                    "failed to migrate plaintext credentials in desktop config to Windows DPAPI"
                );
            }
            Ok(LoadedConfig {
                config: cfg,
                cleared_credentials,
            })
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(LoadedConfig {
            config: AppConfig::default(),
            cleared_credentials: Vec::new(),
        }),
        Err(err) => Err(ConfigError::Io(err)),
    }
}

/// Loads [`AppConfig`] from `path`, returning [`AppConfig::default`] when the file does not exist.
///
/// Undecryptable DPAPI secret fields are cleared individually with warnings while
/// preserving all remaining user settings.
///
/// # Errors
/// Returns [`ConfigError`] if the file exists but cannot be read or parsed.
#[cfg_attr(not(test), allow(dead_code))]
pub fn load_config_from(path: &Path) -> Result<AppConfig, ConfigError> {
    load_config_with_recovery(path).map(|loaded| loaded.config)
}

/// Saves `config` atomically to `path`, creating parent directories when needed.
///
/// On Unix, the temporary file is created with mode `0o600` before any bytes are
/// written so the bearer token is never world-readable.
///
/// # Errors
/// Returns [`ConfigError`] if `config.server_url` is non-empty and invalid,
/// credentials are invalid, or writing fails.
pub fn save_config_to(path: &Path, config: &AppConfig) -> Result<(), ConfigError> {
    let mut normalized = config.clone();
    normalized.migrate_legacy_budgets();
    normalized.server_url = if config.server_url.trim().is_empty() {
        String::new()
    } else {
        normalize_server_url(&config.server_url)?
    };
    config
        .api_token
        .trim()
        .clone_into(&mut normalized.api_token);
    if !normalized.api_token.is_empty() {
        let _ = validate_api_token(&normalized.api_token)?;
    }
    normalized.price_check.poe_session_id =
        validate_poe_session_id(&config.price_check.poe_session_id)?;
    normalized.price_check.roll_tolerance_pct =
        config.price_check.roll_tolerance_pct.clamp(50, 100);
    normalized.price_check.triage_floor_poe1 = config.price_check.triage_floor(Game::Poe1);
    normalized.price_check.triage_floor_poe2 = config.price_check.triage_floor(Game::Poe2);
    let trimmed_hotkey = config.price_check.hotkey.trim();
    normalized.price_check.hotkey = if trimmed_hotkey.is_empty() {
        DEFAULT_PRICE_CHECK_HOTKEY.to_owned()
    } else {
        trimmed_hotkey.to_owned()
    };
    config
        .price_check
        .hideout_hotkey
        .trim()
        .clone_into(&mut normalized.price_check.hideout_hotkey);
    let trimmed_remnant_hk = config.remnant_pricer.hotkey.trim();
    normalized.remnant_pricer.hotkey = if trimmed_remnant_hk.is_empty() {
        DEFAULT_REMNANT_HOTKEY.to_owned()
    } else {
        trimmed_remnant_hk.to_owned()
    };
    normalized.remnant_pricer.custom_region = config
        .remnant_pricer
        .custom_region
        .map(ScanRegionFraction::normalized);
    normalized.notifications.max_visible = config.notifications.max_visible.clamp(1, 5);
    normalized.notifications.volume_pct = config.notifications.volume_pct.min(100);
    normalized.notifications.push = config.notifications.push.clone().normalized();
    normalized.notifications.hud_custom_position = config
        .notifications
        .hud_custom_position
        .clone()
        .map(HudCustomPosition::normalized);
    normalized.client_log = config.client_log.clone().normalized();
    validate_config_path_overrides(&normalized)?;
    normalized
        .collapsed_categories
        .remove(ToolCategory::Play.key());

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }

    let mut persisted = normalized;
    encrypt_config_secrets(&mut persisted)?;

    let bytes = serde_json::to_vec_pretty(&persisted)?;
    let tmp = crate::local_path::create_and_write_unique_temp(
        path,
        "config.json",
        &CONFIG_TMP_SEQ,
        &bytes,
        true,
    )?;
    if let Err(err) = crate::local_path::rename_replacing_with_retry(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(ConfigError::Io(err));
    }
    Ok(())
}

fn validate_config_path_overrides(cfg: &AppConfig) -> Result<(), ConfigError> {
    for raw in [
        cfg.client_log.poe1_log_path.as_deref(),
        cfg.client_log.poe2_log_path.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let _ = crate::local_path::validate_local_path_syntax(raw)
            .map_err(|err| ConfigError::InvalidPath(err.to_string()))?;
    }
    for profile in cfg.filter_profiles.values() {
        if let Some(raw) = profile
            .output_dir_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let _ = crate::local_path::validate_local_path_syntax(raw)
                .map_err(|err| ConfigError::InvalidPath(err.to_string()))?;
        }
    }
    Ok(())
}

fn encrypt_config_secrets(persisted: &mut AppConfig) -> Result<(), ConfigError> {
    persisted.api_token = crate::dpapi::encrypt_secret(&persisted.api_token)
        .map_err(|e| ConfigError::CredentialEncrypt(e.to_string()))?;
    persisted.price_check.poe_session_id =
        crate::dpapi::encrypt_secret(&persisted.price_check.poe_session_id)
            .map_err(|e| ConfigError::CredentialEncrypt(e.to_string()))?;
    persisted.notifications.push.ntfy_topic =
        crate::dpapi::encrypt_secret(&persisted.notifications.push.ntfy_topic)
            .map_err(|e| ConfigError::CredentialEncrypt(e.to_string()))?;
    persisted.notifications.push.ntfy_token =
        crate::dpapi::encrypt_secret(&persisted.notifications.push.ntfy_token)
            .map_err(|e| ConfigError::CredentialEncrypt(e.to_string()))?;
    Ok(())
}

static CONFIG_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
fn temp_config_path(target: &Path) -> PathBuf {
    use std::sync::atomic::Ordering;

    let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let rand_hex = crate::local_path::random_temp_suffix_hex()
        .unwrap_or_else(|_| "0000000000000000".to_owned());
    crate::local_path::build_temp_sibling_path(target, "config.json", seq, &rand_hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "avarum-desktop-cfg-{name}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn normalize_server_url_trims_and_rejects_bad_schemes() {
        assert_eq!(
            normalize_server_url("  https://avarum.invalid/  ").unwrap(),
            "https://avarum.invalid"
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:4000///").unwrap(),
            "http://127.0.0.1:4000"
        );
        assert_eq!(
            normalize_server_url("http://localhost:4000/").unwrap(),
            "http://localhost:4000"
        );
        assert_eq!(
            normalize_server_url("http://[::1]:4000/").unwrap(),
            "http://[::1]:4000"
        );
        assert!(normalize_server_url("").is_err());
        assert!(normalize_server_url("ftp://avarum.invalid").is_err());
        assert!(normalize_server_url("http://avarum.invalid").is_err());
        assert!(normalize_server_url("http://192.168.1.50:4000").is_err());
        assert!(normalize_server_url("https://user:pass@avarum.invalid").is_err());
        assert!(normalize_server_url("http://user@127.0.0.1:4000").is_err());
        assert!(normalize_server_url("https://avarum.invalid?x=1").is_err());
        assert!(normalize_server_url("https//avarum.invalid").is_err());
        assert!(normalize_server_url("http://https//avarum.invalid:4000").is_err());
        assert!(normalize_server_url("https://avarum.invalid/api").is_err());
    }

    #[test]
    fn validate_api_token_allows_empty_and_rejects_control_chars() {
        assert_eq!(validate_api_token("  tok_123  ").unwrap(), "tok_123");
        assert_eq!(validate_api_token("   ").unwrap(), "");
        assert!(validate_api_token("bad\ntoken").is_err());
        assert!(validate_api_token("bad\x07token").is_err());
    }

    #[test]
    fn debug_redacts_api_token() {
        let cfg = AppConfig {
            api_token: "super-secret-value".to_owned(),
            price_check: PriceCheckConfig {
                poe_session_id: "my-secret-poesessid".to_owned(),
                ..PriceCheckConfig::default()
            },
            ..AppConfig::default()
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-value"));
        assert!(!rendered.contains("my-secret-poesessid"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn validate_poe_session_id_allows_empty_and_rejects_header_injection() {
        assert_eq!(validate_poe_session_id("   ").unwrap(), "");
        assert_eq!(
            validate_poe_session_id("  0123456789abcdef  ").unwrap(),
            "0123456789abcdef"
        );
        assert!(validate_poe_session_id("abc; other=1").is_err());
        assert!(validate_poe_session_id("abc def").is_err());
        assert!(validate_poe_session_id("abc\r\ndef").is_err());
    }

    #[test]
    fn empty_server_url_allows_saving_non_connection_preferences() {
        let path = temp_path("empty-server-url");
        fs::write(&path, r#"{"server_url":""}"#).unwrap();

        let mut loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded.server_url, "");
        assert!(!loaded.is_configured());
        assert!(loaded.has_persistable_connection_fields());

        let mut bad_token = loaded.clone();
        bad_token.api_token = "bad\ntoken".to_owned();
        assert!(!bad_token.has_persistable_connection_fields());

        loaded.sidebar_collapsed = true;
        loaded.notifications.dnd = true;
        loaded.price_check.close_to_tray = true;
        save_config_to(&path, &loaded).unwrap();

        let reloaded = load_config_from(&path).unwrap();
        assert_eq!(reloaded.server_url, "");
        assert!(!reloaded.is_configured());
        assert!(reloaded.sidebar_collapsed);
        assert!(reloaded.notifications.dnd);
        assert!(reloaded.price_check.close_to_tray);

        // Whitespace-only server_url normalizes to empty on save.
        let mut ws_cfg = reloaded;
        ws_cfg.server_url = "   ".to_owned();
        save_config_to(&path, &ws_cfg).unwrap();
        assert_eq!(load_config_from(&path).unwrap().server_url, "");

        // Non-empty invalid server_url is still rejected on save.
        let bad_cfg = AppConfig {
            server_url: "not-a-url".to_owned(),
            ..AppConfig::default()
        };
        assert!(matches!(
            save_config_to(&path, &bad_cfg),
            Err(ConfigError::InvalidServerUrl(_))
        ));
        let _ = fs::remove_file(&path);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn missing_config_loads_defaults_and_round_trips() {
        let path = temp_path("roundtrip");
        let missing = load_config_from(&path).unwrap();
        assert_eq!(missing, AppConfig::default());
        assert_eq!(missing.server_url, DEFAULT_SERVER_URL);
        assert!(missing.is_configured());
        let unconfigured = AppConfig {
            server_url: String::new(),
            ..AppConfig::default()
        };
        assert!(!unconfigured.is_configured());
        let tokenless = AppConfig {
            server_url: "https://poe.invalid:4000".to_owned(),
            ..AppConfig::default()
        };
        assert!(tokenless.is_configured());

        let mut cfg = AppConfig {
            server_url: "https://poe.invalid:4000/".to_owned(),
            api_token: "  secret-token  ".to_owned(),
            last_game: Game::Poe2,
            sidebar_collapsed: true,
            price_check: PriceCheckConfig {
                placement: OverlayPlacement::NearCursor,
                danger_mods: DangerModConfig {
                    custom_phrases: vec!["hexproof".to_owned()],
                    ..DangerModConfig::default()
                },
                ..PriceCheckConfig::default()
            },
            ..AppConfig::default()
        };
        cfg.set_remembered_league(Game::Poe2, "Dawn of the Hunt".to_owned());
        cfg.set_remembered_budget(Game::Poe1, Some("500"));
        cfg.set_remembered_budget(Game::Poe2, Some("1200"));
        cfg.set_remembered_budget_div(Game::Poe1, Some("15"));
        cfg.set_remembered_budget_div(Game::Poe2, Some("8,5"));

        save_config_to(&path, &cfg).unwrap();
        let loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded.server_url, "https://poe.invalid:4000");
        assert_eq!(loaded.api_token, "secret-token");
        assert!(loaded.is_configured());
        assert_eq!(loaded.last_game, Game::Poe2);
        assert_eq!(
            loaded.remembered_league(Game::Poe2),
            Some("Dawn of the Hunt")
        );
        assert_eq!(loaded.remembered_budget(Game::Poe1), Some("500"));
        assert_eq!(loaded.remembered_budget(Game::Poe2), Some("1200"));
        assert_eq!(loaded.remembered_budget_div(Game::Poe1), Some("15"));
        assert_eq!(loaded.remembered_budget_div(Game::Poe2), Some("8,5"));
        assert!(loaded.sidebar_collapsed);
        assert_eq!(loaded.price_check.placement, OverlayPlacement::NearCursor);
        assert_eq!(
            loaded.price_check.danger_mods.custom_phrases,
            vec!["hexproof"]
        );

        let mut cleared = loaded.clone();
        cleared.set_remembered_budget(Game::Poe1, None);
        cleared.set_remembered_budget_div(Game::Poe2, Some("   "));
        assert_eq!(cleared.remembered_budget(Game::Poe1), None);
        assert_eq!(cleared.remembered_budget(Game::Poe2), Some("1200"));
        assert_eq!(cleared.remembered_budget_div(Game::Poe1), Some("15"));
        assert_eq!(cleared.remembered_budget_div(Game::Poe2), None);

        // Legacy single-value `budget` / `budget_div` migrate into `last_game` and drop on save.
        let legacy_path = temp_path("legacy-budgets");
        fs::write(
            &legacy_path,
            r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok","last_game":"poe1","budget":"450","budget_div":"20"}"#,
        )
        .unwrap();
        let migrated = load_config_from(&legacy_path).unwrap();
        assert_eq!(migrated.remembered_budget(Game::Poe1), Some("450"));
        assert_eq!(migrated.remembered_budget(Game::Poe2), None);
        assert_eq!(migrated.remembered_budget_div(Game::Poe1), Some("20"));
        assert_eq!(migrated.remembered_budget_div(Game::Poe2), None);
        save_config_to(&legacy_path, &migrated).unwrap();
        let saved_raw = fs::read_to_string(&legacy_path).unwrap();
        assert!(!saved_raw.contains("\"budget\""));
        assert!(!saved_raw.contains("\"budget_div\""));
        assert!(saved_raw.contains("\"budgets\""));
        assert!(saved_raw.contains("\"budgets_div\""));
        let _ = fs::remove_file(&legacy_path);

        // Explicit per-game maps take precedence over legacy fields.
        let precedence_path = temp_path("legacy-precedence");
        fs::write(
            &precedence_path,
            r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok","last_game":"poe1","budget":"100","budgets":{"poe1":"750"},"budget_div":"5","budgets_div":{"poe1":"40"}}"#,
        )
        .unwrap();
        let prec = load_config_from(&precedence_path).unwrap();
        assert_eq!(prec.remembered_budget(Game::Poe1), Some("750"));
        assert_eq!(prec.remembered_budget_div(Game::Poe1), Some("40"));
        let _ = fs::remove_file(&precedence_path);

        // Legacy config payloads omitting `auto_dismiss_on_leave`, `danger_mods`,
        // `poeprices_enabled`, and `hideout_hotkey` fall back to defaults (`F5` for hideout).
        let legacy: PriceCheckConfig = serde_json::from_str(
            r#"{"enabled":true,"hotkey":"Ctrl+D","placement":"side_panel","roll_tolerance_pct":80,"auto_search_rares":true,"close_to_tray":true,"allow_outside_poe":false,"poe_session_id":""}"#,
        )
        .unwrap();
        assert!(legacy.auto_dismiss_on_leave);
        assert!(legacy.poeprices_enabled);
        assert_eq!(legacy.danger_mods, DangerModConfig::default());
        assert_eq!(legacy.hideout_hotkey, DEFAULT_HIDEOUT_HOTKEY);
        assert!(!PriceCheckConfig::default().auto_search_rares);
        assert!(PriceCheckConfig::default().poeprices_enabled);

        // Explicitly disabling `poeprices_enabled` round-trips cleanly.
        let disabled_pp_path = temp_path("disabled-poeprices");
        let mut disabled_pp_cfg = cfg.clone();
        disabled_pp_cfg.price_check.poeprices_enabled = false;
        save_config_to(&disabled_pp_path, &disabled_pp_cfg).unwrap();
        let reloaded_pp = load_config_from(&disabled_pp_path).unwrap();
        assert!(!reloaded_pp.price_check.poeprices_enabled);
        let _ = fs::remove_file(&disabled_pp_path);

        // Explicitly clearing `hideout_hotkey` persists as empty (disabled) without snapping back to `F5`.
        let disabled_hideout_path = temp_path("disabled-hideout");
        let mut disabled_cfg = cfg.clone();
        disabled_cfg.price_check.hideout_hotkey = "   ".to_owned();
        save_config_to(&disabled_hideout_path, &disabled_cfg).unwrap();
        let reloaded_disabled = load_config_from(&disabled_hideout_path).unwrap();
        assert_eq!(reloaded_disabled.price_check.hideout_hotkey, "");
        let _ = fs::remove_file(&disabled_hideout_path);

        // Remnant pricer config defaults and custom scan region round-trip cleanly.
        let mut rem_cfg = cfg;
        rem_cfg.remnant_pricer = RemnantPricerConfig {
            enabled: true,
            hotkey: "  Alt+Shift+R  ".to_owned(),
            custom_region: Some(ScanRegionFraction::from_percentages(15, 12, 70, 75).unwrap()),
        };
        save_config_to(&path, &rem_cfg).unwrap();
        let rem_loaded = load_config_from(&path).unwrap();
        assert_eq!(rem_loaded.remnant_pricer.hotkey, "Alt+Shift+R");
        assert_eq!(
            rem_loaded
                .remnant_pricer
                .custom_region
                .unwrap()
                .to_percentages(),
            (15, 12, 70, 75)
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn notification_config_defaults_clamps_and_round_trips() {
        // Legacy configs omitting `notifications` fall back to defaults.
        let legacy: AppConfig = serde_json::from_str(
            r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok","last_game":"poe1"}"#,
        )
        .unwrap();
        assert_eq!(legacy.notifications, NotificationConfig::default());
        assert!(legacy.notifications.enabled);
        assert!(!legacy.notifications.dnd);
        assert_eq!(legacy.notifications.hud_corner, HudCorner::MidLeft);

        // Existing saved corners and new edge presets round-trip cleanly, and the
        // Settings 3x3 spatial grid exposes every preset exactly once.
        let grid_presets: Vec<HudCorner> = HudCorner::GRID_SLOTS.into_iter().flatten().collect();
        assert_eq!(grid_presets, HudCorner::ALL);
        for (raw, expected) in [
            (r#""top_left""#, HudCorner::TopLeft),
            (r#""top_center""#, HudCorner::TopCenter),
            (r#""top_right""#, HudCorner::TopRight),
            (r#""mid_left""#, HudCorner::MidLeft),
            (r#""mid_right""#, HudCorner::MidRight),
            (r#""bottom_left""#, HudCorner::BottomLeft),
            (r#""bottom_right""#, HudCorner::BottomRight),
        ] {
            let parsed: HudCorner = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
        }
        assert_eq!(
            legacy.notifications.hud_policy,
            HudDisplayPolicy::AlwaysWhenAppUnfocused
        );
        assert_eq!(
            legacy.notifications.max_visible,
            DEFAULT_NOTIFICATION_MAX_VISIBLE
        );
        assert_eq!(
            legacy.notifications.volume_pct,
            DEFAULT_NOTIFICATION_VOLUME_PCT
        );

        let path = temp_path("notifications");
        let mut cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            notifications: NotificationConfig {
                enabled: true,
                dnd: true,
                hud_policy: HudDisplayPolicy::OnlyWhenPoeForeground,
                hud_corner: HudCorner::BottomLeft,
                hud_custom_position: None,
                max_visible: 99,
                force_click_through: true,
                sound_enabled: true,
                volume_pct: 150,
                push: PushNotificationConfig::default(),
                categories: BTreeMap::new(),
            },
            ..AppConfig::default()
        };
        cfg.notifications.set_category_prefs(
            NotificationCategory::Filter,
            CategoryNotificationPrefs {
                enabled: true,
                hud: false,
                sound: false,
                push: false,
            },
        );
        save_config_to(&path, &cfg).unwrap();

        let loaded = load_config_from(&path).unwrap();
        assert!(loaded.notifications.dnd);
        assert_eq!(
            loaded.notifications.hud_policy,
            HudDisplayPolicy::OnlyWhenPoeForeground
        );
        assert_eq!(loaded.notifications.hud_corner, HudCorner::BottomLeft);
        assert_eq!(loaded.notifications.max_visible, 5);
        assert_eq!(loaded.notifications.volume_pct, 100);
        assert!(loaded.notifications.force_click_through);
        assert_eq!(
            loaded
                .notifications
                .category_prefs(NotificationCategory::Filter),
            CategoryNotificationPrefs {
                enabled: true,
                hud: false,
                sound: false,
                push: false,
            }
        );
        assert_eq!(
            loaded
                .notifications
                .category_prefs(NotificationCategory::Watchlist),
            CategoryNotificationPrefs::default_for(NotificationCategory::Watchlist)
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn push_notification_config_round_trips_normalizes_and_redacts_token_in_debug() {
        // Legacy configs with Filter/System category overrides omitting `push` keep push = false.
        let legacy: AppConfig = serde_json::from_str(
            r#"{
                "server_url": "http://127.0.0.1:4000",
                "api_token": "tok",
                "notifications": {
                    "categories": {
                        "filter": { "enabled": true, "hud": false, "sound": false },
                        "watchlist": { "enabled": true, "hud": true, "sound": false }
                    }
                }
            }"#,
        )
        .unwrap();
        assert!(
            !legacy
                .notifications
                .category_prefs(NotificationCategory::Filter)
                .push
        );
        assert!(
            legacy
                .notifications
                .category_prefs(NotificationCategory::Watchlist)
                .push
        );

        let path = temp_path("push-config");
        let cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            notifications: NotificationConfig {
                push: PushNotificationConfig {
                    enabled: true,
                    provider: PushProviderKind::Ntfy,
                    ntfy_base_url: " https://ntfy.test.invalid/ ".to_owned(),
                    ntfy_topic: " avarum-abc123 ".to_owned(),
                    ntfy_token: " tk_secret_push ".to_owned(),
                    ntfy_token_clear_pending: false,
                    delivery_policy: PushDeliveryPolicy::WhenAfk,
                    min_severity: PushSeverity::Warning,
                    server_24x7_enabled: true,
                    server_notify_shocks: true,
                    server_notify_new_leagues: false,
                    server_games: vec![Game::Poe2, Game::Poe1, Game::Poe2],
                },
                ..NotificationConfig::default()
            },
            ..AppConfig::default()
        };
        let push_debug = format!("{:?}", cfg.notifications.push);
        assert!(!push_debug.contains("tk_secret_push"));
        assert!(!push_debug.contains("avarum-abc123"));
        save_config_to(&path, &cfg).unwrap();

        // Raw saved JSON on disk must already be normalized (trimmed URL/topic, deduped games)
        // and protect `ntfy_topic` and `ntfy_token` with Windows DPAPI on Windows.
        let raw_saved = fs::read_to_string(&path).unwrap();
        assert!(raw_saved.contains("\"https://ntfy.test.invalid\""));
        #[cfg(target_os = "windows")]
        {
            assert!(!raw_saved.contains("avarum-abc123"));
            assert!(!raw_saved.contains("tk_secret_push"));
            assert!(raw_saved.contains(crate::dpapi::DPAPI_V1_PREFIX));
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert!(raw_saved.contains("\"avarum-abc123\""));
            assert!(raw_saved.contains("\"tk_secret_push\""));
        }
        assert!(!raw_saved.contains(" https://ntfy.test.invalid/ "));

        let loaded = load_config_from(&path).unwrap();
        assert!(loaded.notifications.push.enabled);
        assert_eq!(
            loaded.notifications.push.ntfy_base_url,
            "https://ntfy.test.invalid"
        );
        assert_eq!(loaded.notifications.push.ntfy_topic, "avarum-abc123");
        assert_eq!(loaded.notifications.push.ntfy_token, "tk_secret_push");
        assert_eq!(
            loaded.notifications.push.delivery_policy,
            PushDeliveryPolicy::WhenAfk
        );
        assert_eq!(
            loaded.notifications.push.min_severity,
            PushSeverity::Warning
        );
        assert!(loaded.notifications.push.server_24x7_enabled);
        assert!(!loaded.notifications.push.server_notify_new_leagues);
        assert_eq!(
            loaded.notifications.push.server_games,
            vec![Game::Poe1, Game::Poe2]
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn filter_profiles_round_trip_and_seed_game_specific_defaults_for_partial_json() {
        // Legacy configs omitting `filter_profiles` return canonical per-game defaults.
        let legacy: AppConfig =
            serde_json::from_str(r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok"}"#)
                .unwrap();
        let p1_def = legacy.filter_profile(Game::Poe1);
        let p2_def = legacy.filter_profile(Game::Poe2);
        assert_eq!(p1_def.game, Game::Poe1);
        assert!((p1_def.thresholds.a_value - 25.0).abs() < f64::EPSILON);
        assert_eq!(p2_def.game, Game::Poe2);
        assert!((p2_def.thresholds.a_value - 0.2).abs() < f64::EPSILON);
        assert_eq!(p2_def.min_gold, 150);

        // Partial PoE 2 JSON entry must inherit PoE 2 defaults (NOT PoE 1's 25.0 A-cutoff).
        let partial: AppConfig = serde_json::from_str(
            r#"{"filter_profiles":{"poe2":{"theme":"kalandra_twilight","pinned_league":"Dawn of the Hunt"}}}"#,
        )
        .unwrap();
        let p2_partial = partial.filter_profile(Game::Poe2);
        assert_eq!(p2_partial.game, Game::Poe2);
        assert_eq!(
            p2_partial.theme,
            avarum_core::filter_profile::FilterTheme::KalguurRunes
        );
        assert_eq!(
            p2_partial.pinned_league.as_deref(),
            Some("Dawn of the Hunt")
        );
        assert!((p2_partial.thresholds.a_value - 0.2).abs() < f64::EPSILON);
        assert!((p2_partial.thresholds.b_base - 5.0).abs() < f64::EPSILON);
        assert_eq!(p2_partial.min_gold, 150);

        // Save/load round-trip preserves independent PoE 1 & PoE 2 profiles.
        let path = temp_path("filter-profiles");
        let mut cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            ..AppConfig::default()
        };
        let mut p1 = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Strict);
        p1.pinned_league = Some("Settlers".to_owned());
        let mut p2 = FilterProfile::for_preset(Game::Poe2, FilterStrictness::Uber);
        p2.pinned_league = Some("Dawn of the Hunt".to_owned());
        cfg.set_filter_profile(p1.clone());
        cfg.set_filter_profile(p2.clone());
        save_config_to(&path, &cfg).unwrap();

        let reloaded = load_config_from(&path).unwrap();
        assert_eq!(reloaded.filter_profile(Game::Poe1), p1);
        assert_eq!(reloaded.filter_profile(Game::Poe2), p2);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn collapsed_categories_round_trip_and_keep_play_pinned_open() {
        let legacy: AppConfig =
            serde_json::from_str(r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok"}"#)
                .unwrap();
        assert!(!legacy.is_category_collapsed(ToolCategory::Play));
        assert!(!legacy.is_category_collapsed(ToolCategory::Crafting));
        assert!(!legacy.is_category_collapsed(ToolCategory::Market));
        assert!(!legacy.is_category_collapsed(ToolCategory::Tools));

        let path = temp_path("collapsed-categories");
        let mut cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            ..AppConfig::default()
        };
        cfg.set_category_collapsed(ToolCategory::Play, true);
        cfg.set_category_collapsed(ToolCategory::Market, true);
        cfg.set_category_collapsed(ToolCategory::Tools, true);
        assert!(!cfg.is_category_collapsed(ToolCategory::Play));
        assert!(cfg.is_category_collapsed(ToolCategory::Market));
        assert!(cfg.is_category_collapsed(ToolCategory::Tools));

        // Direct insertion of `"play"` is also stripped during `save_config_to`.
        cfg.collapsed_categories
            .insert(ToolCategory::Play.key().to_owned());
        save_config_to(&path, &cfg).unwrap();
        let saved_raw = fs::read_to_string(&path).unwrap();
        assert!(!saved_raw.contains("\"play\""));
        let mut reloaded = load_config_from(&path).unwrap();
        assert!(!reloaded.is_category_collapsed(ToolCategory::Play));
        assert!(!reloaded.is_category_collapsed(ToolCategory::Crafting));
        assert!(reloaded.is_category_collapsed(ToolCategory::Market));
        assert!(reloaded.is_category_collapsed(ToolCategory::Tools));

        reloaded.set_category_collapsed(ToolCategory::Market, false);
        assert!(!reloaded.is_category_collapsed(ToolCategory::Market));

        // Hand-edited `"play"` entry is pruned on load so Play stays pinned open.
        fs::write(
            &path,
            r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok","collapsed_categories":["play","crafting"]}"#,
        )
        .unwrap();
        let pruned = load_config_from(&path).unwrap();
        assert!(!pruned.is_category_collapsed(ToolCategory::Play));
        assert!(pruned.is_category_collapsed(ToolCategory::Crafting));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn triage_floor_defaults_sanitize_and_round_trip() {
        // Legacy PriceCheckConfig without triage floor fields inherits 5.0 defaults for both games.
        let legacy: PriceCheckConfig = serde_json::from_str(
            r#"{"enabled":true,"hotkey":"Ctrl+D","placement":"side_panel","roll_tolerance_pct":80,"auto_search_rares":false,"close_to_tray":true,"allow_outside_poe":false,"poe_session_id":""}"#,
        )
        .unwrap();
        assert!((legacy.triage_floor_poe1 - DEFAULT_TRIAGE_FLOOR_POE1).abs() < f64::EPSILON);
        assert!((legacy.triage_floor_poe2 - DEFAULT_TRIAGE_FLOOR_POE2).abs() < f64::EPSILON);
        assert!((legacy.triage_floor(Game::Poe1) - 5.0).abs() < f64::EPSILON);
        assert!((legacy.triage_floor(Game::Poe2) - 5.0).abs() < f64::EPSILON);

        // Save/load round-trip preserves independent PoE 1 & PoE 2 floors, including zero.
        let path = temp_path("triage-floors");
        let mut cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            ..AppConfig::default()
        };
        cfg.price_check.set_triage_floor(Game::Poe1, 12.5);
        cfg.price_check.set_triage_floor(Game::Poe2, 0.0);
        save_config_to(&path, &cfg).unwrap();

        let reloaded = load_config_from(&path).unwrap();
        assert!((reloaded.price_check.triage_floor(Game::Poe1) - 12.5).abs() < f64::EPSILON);
        assert!((reloaded.price_check.triage_floor(Game::Poe2) - 0.0).abs() < f64::EPSILON);

        // Negative values from hand-edited JSON sanitize back to game defaults on load.
        fs::write(
            &path,
            r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok","price_check":{"triage_floor_poe1":-3.0,"triage_floor_poe2":-1.0}}"#,
        )
        .unwrap();
        let sanitized = load_config_from(&path).unwrap();
        assert!((sanitized.price_check.triage_floor(Game::Poe1) - 5.0).abs() < f64::EPSILON);
        assert!((sanitized.price_check.triage_floor(Game::Poe2) - 5.0).abs() < f64::EPSILON);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn hud_display_policy_labels_and_tooltips_are_clear() {
        assert_eq!(
            HudDisplayPolicy::AlwaysWhenAppUnfocused.label(),
            "Out of app"
        );
        assert_eq!(
            HudDisplayPolicy::OnlyWhenPoeForeground.label(),
            "In PoE Only"
        );
        assert_eq!(HudDisplayPolicy::Never.label(), "Off");
        let tips = [
            HudDisplayPolicy::AlwaysWhenAppUnfocused.tooltip(),
            HudDisplayPolicy::OnlyWhenPoeForeground.tooltip(),
            HudDisplayPolicy::Never.tooltip(),
        ];
        assert!(tips.iter().all(|t| !t.is_empty()));
        assert_ne!(tips[0], tips[1]);
        assert_ne!(tips[1], tips[2]);
    }

    #[test]
    fn client_log_config_defaults_opt_in_and_round_trips() {
        // Legacy configs omitting `client_log` stay opted out with safe defaults.
        let legacy: AppConfig = serde_json::from_str(
            r#"{"server_url":"http://127.0.0.1:4000","api_token":"tok","last_game":"poe2"}"#,
        )
        .unwrap();
        assert!(!legacy.client_log.enabled);
        assert!(legacy.client_log.batch_in_map);
        assert!(legacy.client_log.suppress_when_afk);
        assert_eq!(legacy.client_log.poe1_log_path, None);
        assert!(!legacy.client_log.capture_trade_whispers);
        assert_eq!(legacy.client_log.poe2_log_path, None);

        let path = temp_path("client-log");
        let mut cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            client_log: ClientLogConfig {
                enabled: true,
                batch_in_map: true,
                suppress_when_afk: false,
                capture_trade_whispers: true,
                boss_drop_prompts: true,
                poe1_log_path: Some("  C:\\Games\\PoE\\logs\\Client.txt  ".to_owned()),
                poe2_log_path: Some("   ".to_owned()),
            },
            ..AppConfig::default()
        };
        save_config_to(&path, &cfg).unwrap();
        let loaded = load_config_from(&path).unwrap();
        assert!(loaded.client_log.enabled);
        assert!(loaded.client_log.batch_in_map);
        assert!(!loaded.client_log.suppress_when_afk);
        assert!(loaded.client_log.capture_trade_whispers);
        assert_eq!(
            loaded.client_log.path_override(Game::Poe1),
            Some(r"C:\Games\PoE\logs\Client.txt")
        );
        assert_eq!(loaded.client_log.path_override(Game::Poe2), None);

        cfg.client_log.set_path_override(Game::Poe1, "");
        assert_eq!(cfg.client_log.poe1_log_path, None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn config_error_user_message_hides_os_and_serde_internals() {
        let io_err = ConfigError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Access is denied. (os error 5)",
        ));
        let io_msg = io_err.user_message();
        assert!(io_msg.contains("Permission denied"));
        assert!(!io_msg.contains("os error 5"));

        let json_err = ConfigError::Json(serde_json::from_str::<AppConfig>("{broken").unwrap_err());
        let json_msg = json_err.user_message();
        assert!(!json_msg.contains("line 1"));
        assert!(json_msg.contains("invalid data"));
    }

    #[test]
    fn remembered_budget_gold_round_trips_per_game_and_clears() {
        let path = temp_path("budgets-gold");
        let mut cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            ..AppConfig::default()
        };
        assert_eq!(cfg.remembered_budget_gold(Game::Poe1), None);
        cfg.set_remembered_budget_gold(Game::Poe1, Some(" 250k "));
        cfg.set_remembered_budget_gold(Game::Poe2, Some("1.5m"));
        assert_eq!(cfg.remembered_budget_gold(Game::Poe1), Some("250k"));
        assert_eq!(cfg.remembered_budget_gold(Game::Poe2), Some("1.5m"));

        save_config_to(&path, &cfg).unwrap();
        let mut reloaded = load_config_from(&path).unwrap();
        assert_eq!(reloaded.remembered_budget_gold(Game::Poe1), Some("250k"));
        assert_eq!(reloaded.remembered_budget_gold(Game::Poe2), Some("1.5m"));

        reloaded.set_remembered_budget_gold(Game::Poe1, Some("   "));
        assert_eq!(reloaded.remembered_budget_gold(Game::Poe1), None);
        assert_eq!(reloaded.remembered_budget_gold(Game::Poe2), Some("1.5m"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn hud_custom_position_normalizes_bounds_non_finite_and_edges() {
        let dirty = HudCustomPosition {
            x: f64::NAN,
            y: f64::INFINITY,
            grow_upward: false,
            monitor_name: Some("   ".to_owned()),
            monitor_origin: None,
        }
        .normalized();
        assert_eq!(dirty.x, 0.0);
        assert_eq!(dirty.y, 0.0);
        assert_eq!(dirty.monitor_name, None);
        assert_eq!(dirty.x_pct(), 0);
        assert_eq!(dirty.y_pct(), 0);
        assert_eq!(dirty.slide_edge(), "left");

        let mid = HudCustomPosition {
            x: 0.500_04,
            y: -0.0,
            grow_upward: false,
            monitor_name: Some("\\\\.\\DISPLAY1".to_owned()),
            monitor_origin: Some((0, 0)),
        }
        .normalized();
        assert_eq!(mid.x, 0.5);
        assert_eq!(mid.y.to_bits(), 0.0f64.to_bits());
        assert_eq!(mid.x_pct(), 50);
        assert_eq!(mid.slide_edge(), "top");

        let right = HudCustomPosition {
            x: 0.876_54,
            y: 0.912_36,
            grow_upward: true,
            monitor_name: None,
            monitor_origin: None,
        }
        .normalized();
        assert_eq!(right.x, 0.8765);
        assert_eq!(right.y, 0.9124);
        assert_eq!(right.x_pct(), 88);
        assert_eq!(right.y_pct(), 91);
        assert_eq!(right.slide_edge(), "right");
    }

    #[test]
    fn notification_custom_hud_position_round_trips_and_resets() {
        let path = temp_path("hud-custom-pos");
        let cfg = AppConfig {
            server_url: "http://127.0.0.1:4000".to_owned(),
            api_token: "tok".to_owned(),
            notifications: NotificationConfig {
                hud_corner: HudCorner::BottomLeft,
                hud_custom_position: Some(HudCustomPosition {
                    x: 1.4,
                    y: -0.25,
                    grow_upward: true,
                    monitor_name: Some("  \\\\.\\DISPLAY2  ".to_owned()),
                    monitor_origin: Some((-1920, 0)),
                }),
                ..NotificationConfig::default()
            },
            ..AppConfig::default()
        };
        save_config_to(&path, &cfg).unwrap();

        let mut loaded = load_config_from(&path).unwrap();
        assert_eq!(
            loaded.notifications.hud_custom_position,
            Some(HudCustomPosition {
                x: 1.0,
                y: 0.0,
                grow_upward: true,
                monitor_name: Some("\\\\.\\DISPLAY2".to_owned()),
                monitor_origin: Some((-1920, 0)),
            })
        );
        assert!(
            loaded
                .notifications
                .has_custom_or_non_default_hud_position()
        );

        loaded.notifications.reset_hud_position();
        assert_eq!(loaded.notifications.hud_corner, HudCorner::MidLeft);
        assert_eq!(loaded.notifications.hud_custom_position, None);
        assert!(
            !loaded
                .notifications
                .has_custom_or_non_default_hud_position()
        );

        save_config_to(&path, &loaded).unwrap();
        let reloaded = load_config_from(&path).unwrap();
        assert_eq!(reloaded.notifications.hud_corner, HudCorner::MidLeft);
        assert_eq!(reloaded.notifications.hud_custom_position, None);

        // Raw hand-edited JSON with out-of-range coordinates and whitespace monitor name
        // is normalized immediately on load without waiting for a save.
        fs::write(
            &path,
            r#"{
                "server_url": "http://127.0.0.1:4000",
                "api_token": "tok",
                "notifications": {
                    "hud_custom_position": {
                        "x": 1.75,
                        "y": -0.5,
                        "grow_upward": true,
                        "monitor_name": "   ",
                        "monitor_origin": [0, 0]
                    }
                }
            }"#,
        )
        .unwrap();
        let raw_loaded = load_config_from(&path).unwrap();
        assert_eq!(
            raw_loaded.notifications.hud_custom_position,
            Some(HudCustomPosition {
                x: 1.0,
                y: 0.0,
                grow_upward: true,
                monitor_name: None,
                monitor_origin: Some((0, 0)),
            })
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn temp_config_path_uses_unique_pid_and_sequence() {
        let base = Path::new("/tmp/config.json");
        let first = temp_config_path(base);
        let second = temp_config_path(base);
        assert_ne!(first, second);
        let pid_marker = format!(".{}.", std::process::id());
        assert!(
            first
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("config.json") && n.contains(&pid_marker))
        );
        assert!(
            first
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn per_field_dpapi_recovery_clears_only_failed_secrets_and_preserves_settings() {
        let path = temp_path("bad-dpapi-recovery");
        let raw_json = r#"{
                "server_url": "https://api.avarum.io",
                "api_token": "dpapi:v1:!!!not-base64!!!",
                "last_game": "poe2",
                "last_leagues": { "poe2": "Dawn of the Hunt" },
                "budgets_div": { "poe2": "42" },
                "sidebar_collapsed": true,
                "collapsed_categories": ["market"],
                "price_check": {
                    "hotkey": "Alt+D",
                    "hideout_hotkey": "F6",
                    "poe_session_id": "valid-legacy-session-token",
                    "triage_floor_poe2": 15.0
                },
                "notifications": {
                    "hud_corner": "top_right",
                    "hud_custom_position": {
                        "x": 0.25,
                        "y": 0.75,
                        "grow_upward": true
                    },
                    "push": {
                        "enabled": true,
                        "ntfy_topic": "avarum-kept-topic-1234",
                        "ntfy_token": "dpapi:v1:QUFBQQ=="
                    }
                },
                "client_log": {
                    "enabled": true,
                    "poe1_log_path": "C:\\Games\\PoE\\logs\\Client.txt",
                    "poe2_log_path": "D:\\Games\\PoE2\\logs\\LatestClient.txt"
                },
                "filter_profiles": {
                    "poe2": {
                        "theme": "kalguur_runes",
                        "strictness": "strict",
                        "pinned_league": "Dawn of the Hunt"
                    }
                }
            }"#;
        fs::write(&path, raw_json).unwrap();

        let loaded = load_config_with_recovery(&path).unwrap();
        assert_eq!(
            loaded.cleared_credentials,
            vec![CredentialField::ApiToken, CredentialField::NtfyToken]
        );
        // Failed secret fields are cleared individually.
        assert_eq!(loaded.config.api_token, "");
        assert_eq!(loaded.config.notifications.push.ntfy_token, "");
        // Other decryptable secrets remain intact.
        assert_eq!(
            loaded.config.price_check.poe_session_id,
            "valid-legacy-session-token"
        );
        assert_eq!(
            loaded.config.notifications.push.ntfy_topic,
            "avarum-kept-topic-1234"
        );
        // All non-secret user settings (hotkeys, filter themes, HUD layout, log paths, budgets) survive.
        assert_eq!(loaded.config.server_url, "https://api.avarum.io");
        assert_eq!(loaded.config.last_game, Game::Poe2);
        assert_eq!(
            loaded.config.remembered_league(Game::Poe2),
            Some("Dawn of the Hunt")
        );
        assert_eq!(loaded.config.remembered_budget_div(Game::Poe2), Some("42"));
        assert!(loaded.config.sidebar_collapsed);
        assert!(loaded.config.is_category_collapsed(ToolCategory::Market));
        assert_eq!(loaded.config.price_check.hotkey, "Alt+D");
        assert_eq!(loaded.config.price_check.hideout_hotkey, "F6");
        assert!((loaded.config.price_check.triage_floor(Game::Poe2) - 15.0).abs() < f64::EPSILON);
        assert_eq!(loaded.config.notifications.hud_corner, HudCorner::TopRight);
        assert_eq!(
            loaded.config.notifications.hud_custom_position,
            Some(HudCustomPosition {
                x: 0.25,
                y: 0.75,
                grow_upward: true,
                monitor_name: None,
                monitor_origin: None,
            })
        );
        assert!(loaded.config.client_log.enabled);
        assert_eq!(
            loaded.config.client_log.path_override(Game::Poe1),
            Some(r"C:\Games\PoE\logs\Client.txt")
        );
        assert_eq!(
            loaded.config.client_log.path_override(Game::Poe2),
            Some(r"D:\Games\PoE2\logs\LatestClient.txt")
        );
        let poe2_profile = loaded.config.filter_profile(Game::Poe2);
        assert_eq!(
            poe2_profile.theme,
            avarum_core::filter_profile::FilterTheme::KalguurRunes
        );
        assert_eq!(poe2_profile.strictness, FilterStrictness::Strict);
        assert_eq!(
            poe2_profile.pinned_league.as_deref(),
            Some("Dawn of the Hunt")
        );

        // Recovery load must not silently overwrite the file on disk.
        assert_eq!(fs::read_to_string(&path).unwrap(), raw_json);

        // `load_config_from` exposes the same recovered config directly.
        let direct = load_config_from(&path).unwrap();
        assert_eq!(direct, loaded.config);

        // User-facing warning formatting names each cleared field clearly.
        let single_msg = format_cleared_credentials_warning(&[CredentialField::PoeSessionId]);
        assert!(single_msg.contains("POESESSID"));
        assert!(single_msg.contains("preserved"));
        let multi_msg = format_cleared_credentials_warning(&loaded.cleared_credentials);
        assert!(multi_msg.contains("API token"));
        assert!(multi_msg.contains("ntfy token"));
        assert!(multi_msg.contains("preserved"));

        assert!(
            ConfigError::CredentialEncrypt("dpapi error".to_owned())
                .user_message()
                .contains("encrypt")
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn per_field_dpapi_recovery_handles_each_credential_field_independently() {
        let path = temp_path("bad-dpapi-single-fields");
        fs::write(
            &path,
            r#"{
                "server_url": "https://api.avarum.io",
                "api_token": "kept-api-token",
                "price_check": {
                    "hotkey": "Ctrl+Shift+D",
                    "poe_session_id": "dpapi:v1:"
                },
                "notifications": {
                    "push": {
                        "ntfy_topic": "dpapi:v1:invalid@@@",
                        "ntfy_token": "tk_kept_token"
                    }
                }
            }"#,
        )
        .unwrap();

        let loaded = load_config_with_recovery(&path).unwrap();
        assert_eq!(
            loaded.cleared_credentials,
            vec![CredentialField::PoeSessionId, CredentialField::NtfyTopic]
        );
        assert_eq!(loaded.config.api_token, "kept-api-token");
        assert_eq!(loaded.config.price_check.poe_session_id, "");
        assert_eq!(loaded.config.notifications.push.ntfy_topic, "");
        assert_eq!(loaded.config.notifications.push.ntfy_token, "tk_kept_token");
        assert_eq!(loaded.config.price_check.hotkey, "Ctrl+Shift+D");

        let _ = fs::remove_file(&path);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_config_encrypts_credentials_and_migrates_legacy_plaintext() {
        let path = temp_path("dpapi-migrate");

        // Write a legacy plaintext config directly to disk.
        fs::write(
            &path,
            r#"{
                "server_url": "https://avarum.invalid",
                "api_token": "legacy-bearer-token",
                "price_check": {
                    "poe_session_id": "legacy-poesessid-value"
                },
                "notifications": {
                    "push": {
                        "ntfy_topic": "avarum-legacytopic1234567890",
                        "ntfy_token": "tk_legacy_ntfy_secret"
                    }
                }
            }"#,
        )
        .unwrap();

        // Loading transparently returns decrypted plaintext and re-saves encrypted.
        let loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded.api_token, "legacy-bearer-token");
        assert_eq!(loaded.price_check.poe_session_id, "legacy-poesessid-value");
        assert_eq!(
            loaded.notifications.push.ntfy_topic,
            "avarum-legacytopic1234567890"
        );
        assert_eq!(
            loaded.notifications.push.ntfy_token,
            "tk_legacy_ntfy_secret"
        );

        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("legacy-bearer-token"));
        assert!(!on_disk.contains("legacy-poesessid-value"));
        assert!(!on_disk.contains("avarum-legacytopic1234567890"));
        assert!(!on_disk.contains("tk_legacy_ntfy_secret"));

        let parsed_raw: serde_json::Value = serde_json::from_str(&on_disk).unwrap();
        assert!(crate::dpapi::is_encrypted_secret(
            parsed_raw["api_token"].as_str().unwrap()
        ));
        assert!(crate::dpapi::is_encrypted_secret(
            parsed_raw["price_check"]["poe_session_id"]
                .as_str()
                .unwrap()
        ));
        assert!(crate::dpapi::is_encrypted_secret(
            parsed_raw["notifications"]["push"]["ntfy_topic"]
                .as_str()
                .unwrap()
        ));
        assert!(crate::dpapi::is_encrypted_secret(
            parsed_raw["notifications"]["push"]["ntfy_token"]
                .as_str()
                .unwrap()
        ));

        // Subsequent load decrypts all four envelopes cleanly.
        let reloaded = load_config_from(&path).unwrap();
        assert_eq!(reloaded.api_token, "legacy-bearer-token");
        assert_eq!(
            reloaded.price_check.poe_session_id,
            "legacy-poesessid-value"
        );
        assert_eq!(
            reloaded.notifications.push.ntfy_topic,
            "avarum-legacytopic1234567890"
        );
        assert_eq!(
            reloaded.notifications.push.ntfy_token,
            "tk_legacy_ntfy_secret"
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_config_rejects_unsafe_path_overrides() {
        let path = temp_path("unsafe-paths");
        let mut cfg = AppConfig::default();
        cfg.client_log.poe1_log_path = Some(r"\\evil\share\Client.txt".to_owned());
        assert!(matches!(
            save_config_to(&path, &cfg),
            Err(ConfigError::InvalidPath(_))
        ));

        let mut cfg2 = AppConfig::default();
        let mut profile = FilterProfile::for_preset(Game::Poe1, FilterStrictness::Standard);
        profile.output_dir_override = Some(r"C:\Games\..\Windows".to_owned());
        cfg2.set_filter_profile(profile);
        assert!(matches!(
            save_config_to(&path, &cfg2),
            Err(ConfigError::InvalidPath(_))
        ));
        let _ = fs::remove_file(&path);
    }
}

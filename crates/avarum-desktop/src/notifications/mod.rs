//! Standalone multi-surface notification subsystem for `avarum-desktop`.
//!
//! Provides:
//! - A typed [`NotificationBus`] (plus `Send + Sync + Clone` [`NotificationSender`])
//!   usable from any UI component or background `tokio` task.
//! - Keyed cooldown deduplication ([`NotificationDeduplicator`]) and a bounded
//!   in-memory session history store (`MAX_HISTORY = 100`).
//! - Per-alert interaction configuration ([`NotificationInteraction::ClickThrough`]
//!   vs. [`NotificationInteraction::Interactive`] with clickable action buttons).
//! - Delivery routing ([`decide_delivery`]) across the pre-warmed in-game HUD
//!   overlay ([`hud`]), in-app toast stack & quiet History Drawer ([`ui`]), and
//!   Web Audio API tone synthesizer ([`audio`]).

pub mod audio;
pub mod hud;
pub mod market_radar;
pub mod push;
pub mod system;
pub mod ui;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use avarum_core::Game;
use avarum_core::encounters::DropPromptMode;
use avarum_core::push::{
    UpsertPushChannelRequest, normalize_ntfy_base_url, normalize_ntfy_token, normalize_ntfy_topic,
};
use chrono::{DateTime, Utc};
use dioxus::desktop::{DesktopContext, use_window};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, watch};
use url::Url;

use crate::api::{ApiClient, ConnectionState};
use crate::client_log::ClientLogState;
use crate::config::{
    AppConfig, ClientLogConfig, HudCustomPosition, HudDisplayPolicy, NotificationCategory,
    NotificationConfig, PushNotificationConfig,
};
use crate::notifications::audio::{TonePreset, play_tone};
use crate::notifications::hud::{
    HudBossDropOption, HudBossDropPicker, HudBossPickerVariant, HudNotificationItem,
    NotificationHudAction, NotificationHudApp, NotificationHudAppProps, NotificationHudBridge,
    NotificationHudState, build_hud_config, close_hud_window,
};
use crate::notifications::push::{DesktopPushWorker, should_send_mobile_push};
use crate::routes::ToolId;
use crate::ui::glyphs::GlyphKind;
use crate::ui::price_check_parts::copy_to_clipboard;

/// Maximum notifications retained in the bounded session history log.
pub const MAX_HISTORY: usize = 100;

/// Maximum action buttons rendered on a single notification card.
pub const MAX_ACTIONS_PER_NOTIFICATION: usize = 2;

/// Callback action ID emitted when a user logs a boss drop from the interactive HUD/toast picker.
pub const BOSS_DROP_LOG_ACTION_ID: &str = "boss_drop_log";

/// Callback action ID emitted when a user clicks `Undo` on a post-log boss drop confirmation toast.
pub const BOSS_DROP_UNDO_ACTION_ID: &str = "boss_drop_undo";

/// One clickable drop chip inside a [`BossPickerVariant`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BossDropOption {
    /// Canonical drop item display name.
    pub item_name: String,
    /// Optional compact formatted live price hint (for example `"42 div"` or `"180 c"`).
    pub price_label: Option<String>,
    /// Optional cached server icon filename served via `/icons/<file>`.
    pub icon_file: Option<String>,
}

/// One selectable boss encounter variant inside a [`BossDropPickerPayload`]
/// (multiple variants appear when one arena hosts two bosses, such as Shaper vs. Uber Elder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BossPickerVariant {
    /// Stable encounter identifier slug (for example `"poe1-shaper"`).
    pub encounter_id: String,
    /// Concise boss display name.
    pub boss_name: String,
    /// Single-click instant log (`SinglePick`) vs. multi-toggle + `Log` (`MultiToggle`).
    pub prompt_mode: DropPromptMode,
    /// Ordered clickable drop chips for this encounter.
    pub drops: Vec<BossDropOption>,
}

/// Interactive post-boss drop-picker payload attached to a [`NotificationRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BossDropPickerPayload {
    /// Game this encounter belongs to.
    pub game: Game,
    /// Active league name at completion time.
    pub league: String,
    /// Optional instance deduplication key (`Client-Safe Instance ID` or `<area>:<seed>`).
    pub instance_key: Option<String>,
    /// Stable prompt deduplication key used to clear only the exact prompt being logged.
    pub prompt_dedupe_key: Option<String>,
    /// Monotonic prompt generation incremented on every emit (distinguishes re-emits of the same key).
    pub prompt_gen: u64,
    /// Optional zone monster level reported by `Client.txt` / `LatestClient.txt`.
    pub area_level: Option<u8>,
    /// Optional elapsed boss encounter duration in seconds.
    pub duration_secs: Option<u32>,
    /// Primary (index 0) and any alternate encounter variants sharing this boss arena.
    pub variants: Vec<BossPickerVariant>,
}

impl BossDropPickerPayload {
    /// Resolves cached icon filenames into ready-to-render HUD URLs.
    pub fn to_hud<F>(&self, resolve_icon: F) -> HudBossDropPicker
    where
        F: Fn(&str) -> Option<String>,
    {
        HudBossDropPicker {
            game: self.game,
            league: self.league.clone(),
            instance_key: self.instance_key.clone(),
            prompt_dedupe_key: self.prompt_dedupe_key.clone(),
            prompt_gen: self.prompt_gen,
            area_level: self.area_level,
            duration_secs: self.duration_secs,
            variants: self
                .variants
                .iter()
                .map(|v| HudBossPickerVariant {
                    encounter_id: v.encounter_id.clone(),
                    boss_name: v.boss_name.clone(),
                    prompt_mode: v.prompt_mode,
                    drops: v
                        .drops
                        .iter()
                        .map(|d| HudBossDropOption {
                            item_name: d.item_name.clone(),
                            price_label: d.price_label.clone(),
                            icon_url: d
                                .icon_file
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .and_then(&resolve_icon),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

/// JSON callback payload serialized by the HUD/in-app boss drop picker on submit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BossDropPickerSubmission {
    /// Game this run belongs to.
    pub game: Game,
    /// League name this run belongs to.
    pub league: String,
    /// Selected encounter slug.
    pub encounter_id: String,
    /// Display name of the selected encounter (for confirmation toast copy).
    pub boss_name: String,
    /// Selected dropped item names (empty = `"Nothing"` confirmed run).
    pub drops: Vec<String>,
    /// Optional deduplication instance key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_key: Option<String>,
    /// Stable prompt deduplication key used to clear only the exact prompt being logged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_dedupe_key: Option<String>,
    /// Monotonic prompt generation matching the active prompt instance.
    #[serde(default)]
    pub prompt_gen: u64,
    /// Optional zone monster level reported by `Client.txt` / `LatestClient.txt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_level: Option<u8>,
    /// Optional elapsed duration in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u32>,
}

/// JSON callback payload serialized by the `Undo` button on a boss-log confirmation toast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BossDropUndoPayload {
    /// Game the submission belongs to.
    pub game: Game,
    /// League name the submission belongs to.
    pub league: String,
    /// Server-assigned submission ID to retract.
    pub submission_id: i64,
    /// Boss encounter display name for undo confirmation copy.
    pub boss_name: String,
}

/// Maximum entries tracked in [`NotificationDeduplicator`] before pruning expired keys.
const MAX_DEDUPE_ENTRIES: usize = 512;

/// Maximum non-urgent notifications buffered while the player is inside an active map/encounter.
const MAX_HELD_MAP_BATCH: usize = 20;

/// Fallback auto-dismiss duration when a sticky notification is forced click-through.
const FORCED_CLICK_THROUGH_FALLBACK_TTL: Duration = Duration::from_secs(8);

static NEXT_NOTIFICATION_ID: AtomicU64 = AtomicU64::new(1);

fn next_notification_id() -> u64 {
    NEXT_NOTIFICATION_ID.fetch_add(1, Ordering::Relaxed)
}

/// Visual and behavioral severity tier for a notification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationSeverity {
    /// Routine status or confirmation notice.
    #[default]
    Info,
    /// Positive profit, watchlist hit, or actionable opportunity.
    Opportunity,
    /// Caution, order drift, or degraded state.
    Warning,
    /// Urgent shock, failure, or high-priority error.
    Critical,
}

impl NotificationSeverity {
    /// Default auto-dismiss duration when the caller does not override TTL.
    pub const fn default_ttl(self) -> Duration {
        match self {
            Self::Info => Duration::from_secs(5),
            Self::Opportunity => Duration::from_secs(7),
            Self::Warning => Duration::from_secs(8),
            Self::Critical => Duration::from_secs(10),
        }
    }

    /// Default synthesized audio cue preset for this severity.
    pub const fn default_tone(self) -> TonePreset {
        match self {
            Self::Info => TonePreset::Subtle,
            Self::Opportunity => TonePreset::Chime,
            Self::Warning => TonePreset::DoubleLow,
            Self::Critical => TonePreset::Alert,
        }
    }

    /// Semantic SVG glyph paired with this severity (`The Never Alone Rule`).
    pub const fn glyph(self) -> GlyphKind {
        match self {
            Self::Info => GlyphKind::Info,
            Self::Opportunity => GlyphKind::ArrowUp,
            Self::Warning => GlyphKind::Warn,
            Self::Critical => GlyphKind::Shock,
        }
    }

    /// Short accessible severity label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Opportunity => "Opportunity",
            Self::Warning => "Warning",
            Self::Critical => "Critical",
        }
    }

    /// Stable CSS `data-severity` slug.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Opportunity => "opportunity",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    /// Tailwind icon color class matching the semantic palette steps.
    pub const fn icon_class(self) -> &'static str {
        match self {
            Self::Info => "text-bronze-hi",
            Self::Opportunity => "text-profit",
            Self::Warning => "text-warn",
            Self::Critical => "text-danger-text",
        }
    }

    /// Tailwind full-border class (full border, zero left-edge bars).
    pub const fn border_class(self) -> &'static str {
        match self {
            Self::Info => "border-bronze-edge",
            Self::Opportunity => "border-profit-edge",
            Self::Warning => "border-warn-edge",
            Self::Critical => "border-danger-edge",
        }
    }
}

/// Mouse interaction behavior for an alert when rendered on the floating HUD over PoE.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationInteraction {
    /// Mouse clicks pass directly through the card to Path of Exile (`WS_EX_TRANSPARENT`).
    #[default]
    ClickThrough,
    /// Card accepts hover (pauses auto-dismiss) and button/dismiss clicks without
    /// stealing foreground keyboard focus (`WS_EX_NOACTIVATE`).
    Interactive,
}

/// Explicit surface override used by Settings live previews or special callers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeliveryOverride {
    /// Route automatically based on app focus, PoE foreground status, and user config.
    #[default]
    Auto,
    /// Force display on the floating HUD (used by Settings HUD test buttons).
    ForceHud,
    /// Force display on the in-app toast stack (used by Settings in-app test button).
    ForceInApp,
}

/// Semantic color tone for a structured tabular [`NotificationMetric`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MetricTone {
    /// Default primary value tone (`--text-value`).
    #[default]
    Neutral,
    /// Profit / positive delta (`--profit`).
    Profit,
    /// Loss / negative delta (`--loss`).
    Loss,
    /// Warning / drift highlight (`--warn`).
    Warn,
    /// Buy side pewter (`--buy`).
    Buy,
    /// Sell side copper (`--sell`).
    Sell,
}

impl MetricTone {
    /// Tailwind text color class for tabular metric figures.
    pub const fn text_class(self) -> &'static str {
        match self {
            Self::Neutral => "text-value",
            Self::Profit => "text-profit",
            Self::Loss => "text-loss",
            Self::Warn => "text-warn",
            Self::Buy => "text-buy",
            Self::Sell => "text-sell",
        }
    }
}

/// Optional right-aligned tabular figure attached to a notification (for example `"+14.2%"` or `"165 c"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationMetric {
    /// Formatted tabular figure text.
    pub value: String,
    /// Semantic color tone.
    pub tone: MetricTone,
}

impl NotificationMetric {
    /// Creates a new structured tabular metric.
    pub fn new(value: impl Into<String>, tone: MetricTone) -> Self {
        Self {
            value: value.into(),
            tone,
        }
    }
}

/// Navigation target invoked by [`NotificationActionKind::Navigate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationNavTarget {
    /// Optional game to switch to before opening `tool`.
    pub game: Option<Game>,
    /// Optional league name to remember/select before opening `tool`.
    pub league: Option<String>,
    /// Destination desktop tool view.
    pub tool: ToolId,
    /// Optional exchange market ID to pre-focus on arrival.
    pub focus_market_id: Option<i64>,
    /// Optional held position ID to focus inside `Invest -> Positions`.
    pub focus_position_id: Option<u64>,
    /// Optional active Faustus order ID to focus inside `Invest -> Orders`.
    pub focus_order_id: Option<u64>,
}

/// Visual button emphasis for a [`NotificationAction`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationActionStyle {
    /// Primary bronze action button (`btn-bronze`).
    #[default]
    Primary,
    /// Quiet ghost action button (`btn-ghost`).
    Secondary,
}

/// Action executed when a user clicks a button on an interactive notification or History entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationActionKind {
    /// Restore/focus `Avarum` and jump straight to a tool/market.
    Navigate(NotificationNavTarget),
    /// Copy text to the clipboard without stealing focus from Path of Exile.
    CopyText(String),
    /// Open an `http://` or `https://` URL in the user's default browser.
    #[allow(dead_code)]
    OpenUrl(String),
    /// Emit a [`NotificationEvent::ActionInvoked`] payload for producer modules to handle.
    Callback(String),
}

/// One clickable action button attached to an interactive notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    /// Stable action identifier (for example `"open"` or `"copy"`).
    pub id: String,
    /// Concise 1-2 word button label.
    pub label: String,
    /// Button visual emphasis.
    pub style: NotificationActionStyle,
    /// Operation executed on click.
    pub kind: NotificationActionKind,
    /// Whether clicking this action dismisses the active toast/HUD card.
    pub dismiss_on_click: bool,
}

impl NotificationAction {
    /// Builds a primary navigation action that jumps to a tool/market.
    pub fn navigate(
        id: impl Into<String>,
        label: impl Into<String>,
        target: NotificationNavTarget,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            style: NotificationActionStyle::Primary,
            kind: NotificationActionKind::Navigate(target),
            dismiss_on_click: true,
        }
    }

    /// Builds a secondary clipboard-copy action.
    pub fn copy_text(
        id: impl Into<String>,
        label: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            style: NotificationActionStyle::Secondary,
            kind: NotificationActionKind::CopyText(text.into()),
            dismiss_on_click: true,
        }
    }

    /// Builds a secondary browser-open action.
    #[allow(dead_code)]
    pub fn open_url(
        id: impl Into<String>,
        label: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            style: NotificationActionStyle::Secondary,
            kind: NotificationActionKind::OpenUrl(url.into()),
            dismiss_on_click: true,
        }
    }

    /// Builds a callback action broadcasting a [`NotificationEvent::ActionInvoked`] payload.
    pub fn callback(
        id: impl Into<String>,
        label: impl Into<String>,
        payload: impl Into<String>,
        style: NotificationActionStyle,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            style,
            kind: NotificationActionKind::Callback(payload.into()),
            dismiss_on_click: true,
        }
    }

    /// Overrides whether clicking this action immediately dismisses the notification card.
    #[must_use]
    pub const fn with_dismiss_on_click(mut self, dismiss: bool) -> Self {
        self.dismiss_on_click = dismiss;
        self
    }
}

/// Optional unsaved Settings overrides applied during live preview tests without
/// mutating persisted configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPreviewOverrides {
    /// Corner override from unsaved Settings draft.
    pub hud_corner: crate::config::HudCorner,
    /// Optional custom HUD position override from Settings state.
    pub hud_custom_position: Option<HudCustomPosition>,
    /// Max visible cards override from unsaved Settings draft.
    pub max_visible: u8,
    /// Global click-through safety override from unsaved Settings draft.
    pub force_click_through: bool,
    /// Sound enabled override from unsaved Settings draft.
    pub sound_enabled: bool,
    /// Master volume override from unsaved Settings draft.
    pub volume_pct: u8,
}

/// HUD placement mutation emitted from the floating HUD window back to the main `App`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HudPositionUpdate {
    /// Persist a new user-dragged custom position.
    Custom(HudCustomPosition),
    /// Reset HUD anchor back to default `MidLeft` and clear custom coordinates.
    Reset,
}

/// Input payload submitted to [`NotificationBus::emit`] or [`NotificationSender::emit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    /// Logical source category used for filtering and per-category routing.
    pub category: NotificationCategory,
    /// Optional concise right-hand tag displayed on notification cards in place of the
    /// generic category label (for example `"Squeeze"` or `"Dump"`).
    pub tag: Option<String>,
    /// Severity tier controlling icon, border edge, default TTL, and default tone.
    pub severity: NotificationSeverity,
    /// Concise primary title line.
    pub title: String,
    /// Optional single-line secondary metadata (for example item pair or slot info).
    pub summary: Option<String>,
    /// Optional right-aligned tabular figure (for example `"+14.2%"` or `"165 c"`).
    pub metric: Option<NotificationMetric>,
    /// Optional cached server icon filename served via `/icons/<file>`.
    pub icon: Option<String>,
    /// Whether the HUD card is click-through or interactive while over PoE.
    pub interaction: NotificationInteraction,
    /// Optional clickable buttons (at most [`MAX_ACTIONS_PER_NOTIFICATION`] displayed on HUD).
    pub actions: Vec<NotificationAction>,
    /// Optional interactive post-boss drop-picker payload rendered directly on HUD & in-app cards.
    pub boss_picker: Option<BossDropPickerPayload>,
    /// Optional auto-dismiss override (`None` uses severity default; `Some(Duration::ZERO)` = sticky).
    pub ttl: Option<Duration>,
    /// Optional audio cue override (`None` uses severity default).
    pub tone: Option<TonePreset>,
    /// Optional deduplication key suppressing repeats within `cooldown`.
    pub dedupe_key: Option<String>,
    /// Cooldown window applied when `dedupe_key` is set.
    pub cooldown: Duration,
    /// Whether this alert bypasses Do Not Disturb (reserved for critical system alerts or tests).
    pub bypass_dnd: bool,
    /// Surface routing override (defaults to [`DeliveryOverride::Auto`]).
    pub delivery: DeliveryOverride,
    /// Whether this notification is appended to the session History Drawer and
    /// contributes to the `TitleBar` unread tint (defaults to `true`).
    pub record_in_history: bool,
    /// Optional unsaved Settings preview overrides.
    pub preview_overrides: Option<NotificationPreviewOverrides>,
}

impl NotificationRequest {
    /// Creates a passive click-through notification request.
    pub fn click_through(
        category: NotificationCategory,
        severity: NotificationSeverity,
        title: impl Into<String>,
    ) -> Self {
        Self {
            category,
            tag: None,
            severity,
            title: title.into(),
            summary: None,
            metric: None,
            icon: None,
            interaction: NotificationInteraction::ClickThrough,
            actions: Vec::new(),
            boss_picker: None,
            ttl: None,
            tone: None,
            dedupe_key: None,
            cooldown: Duration::ZERO,
            bypass_dnd: false,
            delivery: DeliveryOverride::Auto,
            record_in_history: true,
            preview_overrides: None,
        }
    }

    /// Creates an interactive notification request whose HUD card accepts clicks and hover.
    pub fn interactive(
        category: NotificationCategory,
        severity: NotificationSeverity,
        title: impl Into<String>,
    ) -> Self {
        Self {
            interaction: NotificationInteraction::Interactive,
            ..Self::click_through(category, severity, title)
        }
    }

    /// Attaches a concise single-line summary.
    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        let s = summary.into();
        self.summary = (!s.trim().is_empty()).then_some(s);
        self
    }

    /// Overrides the right-hand card tag label (defaults to `category.label()`).
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        let s = tag.into();
        let trimmed = s.trim();
        self.tag = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self
    }

    /// Attaches a right-aligned tabular metric readout.
    pub fn with_metric(mut self, metric: NotificationMetric) -> Self {
        self.metric = Some(metric);
        self
    }

    /// Attaches a cached item icon filename.
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        let s = icon.into();
        self.icon = (!s.trim().is_empty()).then_some(s);
        self
    }

    /// Appends a clickable action button (capped to [`MAX_ACTIONS_PER_NOTIFICATION`] on HUD cards).
    pub fn with_action(mut self, action: NotificationAction) -> Self {
        self.actions.push(action);
        self
    }

    /// Attaches an interactive post-boss drop picker to this notification card.
    pub fn with_boss_picker(mut self, picker: BossDropPickerPayload) -> Self {
        self.boss_picker = Some(picker);
        self
    }

    /// Sets an explicit auto-dismiss TTL (`Duration::ZERO` requests a sticky card).
    pub const fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = Some(ttl);
        self
    }

    /// Overrides the synthesized audio cue preset.
    pub const fn with_tone(mut self, tone: TonePreset) -> Self {
        self.tone = Some(tone);
        self
    }

    /// Configures keyed cooldown deduplication.
    pub fn with_dedupe(mut self, key: impl Into<String>, cooldown: Duration) -> Self {
        self.dedupe_key = Some(key.into());
        self.cooldown = cooldown;
        self
    }

    /// Marks whether this notification bypasses Do Not Disturb.
    pub const fn with_bypass_dnd(mut self, bypass: bool) -> Self {
        self.bypass_dnd = bypass;
        self
    }

    /// Overrides surface delivery routing.
    pub const fn with_delivery(mut self, delivery: DeliveryOverride) -> Self {
        self.delivery = delivery;
        self
    }

    /// Marks this notification as ephemeral so it renders as a transient toast/HUD
    /// card without recording in the History Drawer or lighting up the unread tint.
    pub const fn ephemeral(mut self) -> Self {
        self.record_in_history = false;
        self
    }

    /// Applies unsaved Settings draft overrides for live preview testing.
    pub fn with_preview_overrides(mut self, overrides: NotificationPreviewOverrides) -> Self {
        self.preview_overrides = Some(overrides);
        self
    }

    /// Resolves the effective audio tone preset (explicit override or severity default).
    pub fn effective_tone(&self) -> TonePreset {
        self.tone.unwrap_or_else(|| self.severity.default_tone())
    }

    /// Resolves the effective auto-dismiss TTL (`None` means sticky until dismissed).
    ///
    /// A sticky (`Duration::ZERO`) alert forced into `ClickThrough` receives a safe
    /// fallback TTL so a non-clickable card can never stay permanently stuck on screen.
    pub fn effective_ttl(
        &self,
        effective_interaction: NotificationInteraction,
    ) -> Option<Duration> {
        match self.ttl {
            Some(d) if d.is_zero() => match effective_interaction {
                NotificationInteraction::Interactive => None,
                NotificationInteraction::ClickThrough => Some(FORCED_CLICK_THROUGH_FALLBACK_TTL),
            },
            Some(d) => Some(d),
            None => Some(self.severity.default_ttl()),
        }
    }
}

/// Recorded notification stored in the bounded session history log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRecord {
    /// Process-unique monotonic notification ID.
    pub id: u64,
    /// UTC timestamp when the notification was emitted.
    pub created_at: DateTime<Utc>,
    /// Whether the user has read this record (cleared when opening History).
    pub read: bool,
    /// Original request payload.
    pub request: NotificationRequest,
    /// Resolved HUD interaction mode applied at delivery time.
    pub effective_interaction: NotificationInteraction,
}

/// Active notification currently displayed in the in-app toast stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveInAppNotification {
    /// Process-unique notification ID matching its [`NotificationRecord`].
    pub id: u64,
    /// UTC timestamp when emitted.
    pub created_at: DateTime<Utc>,
    /// Request payload.
    pub request: NotificationRequest,
    /// Effective auto-dismiss duration (`None` = sticky).
    pub ttl: Option<Duration>,
}

/// Events broadcast back to producers when a user interacts with a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationEvent {
    /// A [`NotificationActionKind::Callback`] button was clicked.
    ActionInvoked {
        /// ID of the notification containing the clicked button.
        notification_id: u64,
        /// Action button identifier.
        action_id: String,
        /// Producer-supplied callback payload string.
        payload: String,
    },
    /// User dismissed an active notification card from the HUD or in-app toast stack.
    Dismissed {
        /// ID of the dismissed notification.
        notification_id: u64,
        /// Optional deduplication key of the dismissed notification.
        dedupe_key: Option<String>,
    },
}

/// Live player activity context derived from the opt-in client log watcher.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayerDeliveryContext {
    /// Player is currently in an active map, waystone, boss, or league encounter.
    pub in_map: bool,
    /// Player has Path of Exile AFK mode enabled.
    pub afk: bool,
    /// Whether non-urgent alerts should wait until hideout/town return.
    pub batch_in_map: bool,
    /// Whether HUD popups and audio cues should be suppressed while AFK.
    pub suppress_when_afk: bool,
}

impl PlayerDeliveryContext {
    /// Builds delivery context from the live [`ClientLogState`] and persisted [`ClientLogConfig`].
    #[must_use]
    pub fn from_state(state: &ClientLogState, cfg: &ClientLogConfig) -> Self {
        Self {
            in_map: state.is_in_map(),
            afk: state.is_afk(),
            batch_in_map: cfg.enabled && cfg.batch_in_map,
            suppress_when_afk: cfg.enabled && cfg.suppress_when_afk,
        }
    }
}

/// Returns `true` when `req` should break through immediately during an active map
/// or boss encounter instead of waiting for hideout/town return.
///
/// `Critical` severity plus `Watchlist`, `Orders`, and `Trade` alerts break through;
/// non-critical `Market`, `Filter`, and `System` alerts wait for hideout/town return.
#[must_use]
pub const fn breaks_through_in_map(req: &NotificationRequest) -> bool {
    req.bypass_dnd
        || matches!(req.severity, NotificationSeverity::Critical)
        || matches!(
            req.category,
            NotificationCategory::Watchlist
                | NotificationCategory::Orders
                | NotificationCategory::Trade
                | NotificationCategory::Bosses
        )
}

/// Output of evaluating routing policy for an incoming [`NotificationRequest`].
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryDecision {
    /// Whether the notification should be accepted and appended to History.
    pub accept: bool,
    /// Whether to display on the pre-warmed floating HUD overlay.
    pub show_hud: bool,
    /// Whether to display on the in-app toast stack.
    pub show_in_app_toast: bool,
    /// Whether to synthesize and play an audio cue.
    pub play_sound: bool,
    /// Whether this alert should be held until the player returns to hideout or town.
    pub defer_until_hideout: bool,
    /// Resolved HUD interaction mode (`ClickThrough` vs. `Interactive`).
    pub effective_interaction: NotificationInteraction,
    /// Resolved sound volume (`0..=100`).
    pub volume_pct: u8,
}

/// Pure routing decision function evaluating user config, focus state, DND,
/// preview overrides, and per-alert interaction mode (without log-watcher gating).
#[cfg(test)]
pub fn decide_delivery(
    req: &NotificationRequest,
    cfg: &NotificationConfig,
    main_focused: bool,
    poe_foreground: bool,
) -> DeliveryDecision {
    decide_delivery_with_activity(
        req,
        cfg,
        main_focused,
        poe_foreground,
        PlayerDeliveryContext::default(),
    )
}

/// Pure routing decision function incorporating opt-in client log watcher state
/// (`in_map` hideout batching and `afk` suppression).
pub fn decide_delivery_with_activity(
    req: &NotificationRequest,
    cfg: &NotificationConfig,
    main_focused: bool,
    poe_foreground: bool,
    activity: PlayerDeliveryContext,
) -> DeliveryDecision {
    let is_preview = req.preview_overrides.is_some();
    let force_surface = req.delivery != DeliveryOverride::Auto;
    let bypass_gates = is_preview || force_surface;
    let cat = cfg.category_prefs(req.category);

    if !bypass_gates && (!cfg.enabled || !cat.enabled) {
        return DeliveryDecision {
            accept: false,
            show_hud: false,
            show_in_app_toast: false,
            play_sound: false,
            defer_until_hideout: false,
            effective_interaction: req.interaction,
            volume_pct: 0,
        };
    }

    let force_click_through = req
        .preview_overrides
        .as_ref()
        .map_or(cfg.force_click_through, |p| p.force_click_through);
    let sound_enabled = req
        .preview_overrides
        .as_ref()
        .map_or(cfg.sound_enabled, |p| p.sound_enabled);
    let volume_pct = req
        .preview_overrides
        .as_ref()
        .map_or_else(|| cfg.clamped_volume_pct(), |p| p.volume_pct.min(100));

    let effective_interaction = if force_click_through {
        NotificationInteraction::ClickThrough
    } else if req.ttl.is_some_and(|d| d.is_zero()) {
        // Sticky alerts must remain dismissible unless force-click-through is enabled.
        NotificationInteraction::Interactive
    } else {
        req.interaction
    };

    let dnd_blocks = cfg.dnd && !req.bypass_dnd && !bypass_gates;
    let afk_blocks = activity.suppress_when_afk
        && activity.afk
        && !req.bypass_dnd
        && !bypass_gates
        && req.record_in_history;
    let suppressed = dnd_blocks || afk_blocks;

    let (show_hud, show_in_app_toast, defer_until_hideout) = match req.delivery {
        DeliveryOverride::ForceHud => (true, false, false),
        DeliveryOverride::ForceInApp => (false, true, false),
        DeliveryOverride::Auto => {
            if main_focused {
                (false, !suppressed, false)
            } else if suppressed || !cat.hud {
                (false, false, false)
            } else {
                let hud_ok = match cfg.hud_policy {
                    HudDisplayPolicy::AlwaysWhenAppUnfocused => true,
                    HudDisplayPolicy::OnlyWhenPoeForeground => poe_foreground,
                    HudDisplayPolicy::Never => false,
                };
                if hud_ok && activity.batch_in_map && activity.in_map && !breaks_through_in_map(req)
                {
                    (false, false, true)
                } else {
                    (hud_ok, false, false)
                }
            }
        }
    };

    let cat_sound_ok = is_preview || cat.sound;
    let play_sound = !suppressed
        && sound_enabled
        && cat_sound_ok
        && volume_pct > 0
        && req.effective_tone() != TonePreset::Silent
        && (show_hud || show_in_app_toast);

    DeliveryDecision {
        accept: true,
        show_hud,
        show_in_app_toast,
        play_sound,
        defer_until_hideout,
        effective_interaction,
        volume_pct,
    }
}

/// Notification held during an active map/encounter to be flushed on hideout/town return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldNotification {
    /// Process-unique notification ID matching its History record.
    pub id: u64,
    /// Original notification request.
    pub request: NotificationRequest,
    /// Resolved HUD interaction mode.
    pub effective_interaction: NotificationInteraction,
    /// Resolved auto-dismiss duration (`None` = sticky).
    pub ttl: Option<Duration>,
    /// Optional audio cue to play when the hideout batch flushes.
    pub tone_on_flush: Option<TonePreset>,
}

/// Appends `item` to `queue` while replacing any older held entry sharing the same
/// non-empty `dedupe_key` and keeping length `<= cap`.
pub fn push_held_bounded(
    queue: &mut VecDeque<HeldNotification>,
    item: HeldNotification,
    cap: usize,
) {
    if cap == 0 {
        return;
    }
    if let Some(key) = item.request.dedupe_key.as_deref().filter(|k| !k.is_empty()) {
        queue.retain(|existing| existing.request.dedupe_key.as_deref() != Some(key));
    }
    while queue.len() >= cap {
        queue.pop_front();
    }
    queue.push_back(item);
}

const fn severity_rank(severity: NotificationSeverity) -> u8 {
    match severity {
        NotificationSeverity::Info => 0,
        NotificationSeverity::Opportunity => 1,
        NotificationSeverity::Warning => 2,
        NotificationSeverity::Critical => 3,
    }
}

/// Converts held mid-map notifications into HUD items (bounded to `max_visible`, with
/// a compact overflow summary card when more than `max_visible` alerts accumulated)
/// plus a single highest-severity tone to play once for the batch.
pub fn build_hideout_flush_items<F>(
    held: Vec<HeldNotification>,
    max_visible: usize,
    resolve_icon: F,
) -> (Vec<HudNotificationItem>, Option<TonePreset>)
where
    F: Fn(&str) -> Option<String>,
{
    if held.is_empty() || max_visible == 0 {
        return (Vec::new(), None);
    }

    let highest_severity = held
        .iter()
        .map(|h| h.request.severity)
        .max_by_key(|s| severity_rank(*s))
        .unwrap_or(NotificationSeverity::Info);

    let batch_tone = held
        .iter()
        .filter_map(|h| {
            h.tone_on_flush
                .map(|t| (severity_rank(h.request.severity), t))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, tone)| tone);

    let to_hud_item = |h: HeldNotification| -> HudNotificationItem {
        let icon_url = h
            .request
            .icon
            .as_deref()
            .filter(|s| !s.is_empty())
            .and_then(&resolve_icon);
        let boss_picker = h.request.boss_picker.map(|p| p.to_hud(&resolve_icon));
        HudNotificationItem {
            id: h.id,
            dedupe_key: h.request.dedupe_key,
            category: h.request.category,
            tag: h.request.tag,
            severity: h.request.severity,
            title: h.request.title,
            summary: h.request.summary,
            metric: h.request.metric,
            icon_url,
            interaction: h.effective_interaction,
            actions: h
                .request
                .actions
                .into_iter()
                .take(MAX_ACTIONS_PER_NOTIFICATION)
                .collect(),
            boss_picker,
            ttl: h.ttl,
        }
    };

    if held.len() <= max_visible {
        let items = held.into_iter().map(to_hud_item).collect();
        return (items, batch_tone);
    }

    if max_visible == 1 {
        let count = held.len();
        let summary_card = HudNotificationItem {
            id: next_notification_id(),
            dedupe_key: None,
            category: NotificationCategory::System,
            tag: Some("Hideout".to_owned()),
            severity: highest_severity,
            title: format!("{count} alerts while in map"),
            summary: Some("Recorded in notification History".to_owned()),
            metric: None,
            icon_url: None,
            interaction: NotificationInteraction::ClickThrough,
            actions: Vec::new(),
            boss_picker: None,
            ttl: Some(Duration::from_secs(8)),
        };
        return (vec![summary_card], batch_tone);
    }

    let keep_individual = max_visible - 1;
    let overflow = held.len() - keep_individual;
    let mut items: Vec<HudNotificationItem> =
        held.into_iter().skip(overflow).map(to_hud_item).collect();
    items.push(HudNotificationItem {
        id: next_notification_id(),
        dedupe_key: None,
        category: NotificationCategory::System,
        tag: Some("Hideout".to_owned()),
        severity: NotificationSeverity::Info,
        title: if overflow == 1 {
            "+1 earlier alert while in map".to_owned()
        } else {
            format!("+{overflow} earlier alerts while in map")
        },
        summary: Some("Recorded in notification History".to_owned()),
        metric: None,
        icon_url: None,
        interaction: NotificationInteraction::ClickThrough,
        actions: Vec::new(),
        boss_picker: None,
        ttl: Some(Duration::from_secs(8)),
    });
    (items, batch_tone)
}

/// Converts held mid-map notifications into in-app toast cards when the main
/// `avarum-desktop` window is focused at hideout-return flush time.
pub fn build_in_app_flush_toasts(
    held: Vec<HeldNotification>,
    max_visible: usize,
    now: DateTime<Utc>,
) -> (Vec<ActiveInAppNotification>, Option<TonePreset>) {
    if held.is_empty() || max_visible == 0 {
        return (Vec::new(), None);
    }

    let highest_severity = held
        .iter()
        .map(|h| h.request.severity)
        .max_by_key(|s| severity_rank(*s))
        .unwrap_or(NotificationSeverity::Info);

    let batch_tone = held
        .iter()
        .filter_map(|h| {
            h.tone_on_flush
                .map(|t| (severity_rank(h.request.severity), t))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, tone)| tone);

    let to_toast = |h: HeldNotification| ActiveInAppNotification {
        id: h.id,
        created_at: now,
        request: h.request,
        ttl: h.ttl,
    };

    if held.len() <= max_visible {
        return (held.into_iter().map(to_toast).collect(), batch_tone);
    }

    if max_visible == 1 {
        let count = held.len();
        let req = NotificationRequest::click_through(
            NotificationCategory::System,
            highest_severity,
            format!("{count} alerts while in map"),
        )
        .with_tag("Hideout")
        .with_summary("Recorded in notification History")
        .with_ttl(Duration::from_secs(8));
        return (
            vec![ActiveInAppNotification {
                id: next_notification_id(),
                created_at: now,
                request: req,
                ttl: Some(Duration::from_secs(8)),
            }],
            batch_tone,
        );
    }

    let keep_individual = max_visible - 1;
    let overflow = held.len() - keep_individual;
    let mut toasts: Vec<ActiveInAppNotification> =
        held.into_iter().skip(overflow).map(to_toast).collect();
    let title = if overflow == 1 {
        "+1 earlier alert while in map".to_owned()
    } else {
        format!("+{overflow} earlier alerts while in map")
    };
    let summary_req = NotificationRequest::click_through(
        NotificationCategory::System,
        NotificationSeverity::Info,
        title,
    )
    .with_tag("Hideout")
    .with_summary("Recorded in notification History")
    .with_ttl(Duration::from_secs(8));
    toasts.push(ActiveInAppNotification {
        id: next_notification_id(),
        created_at: now,
        request: summary_req,
        ttl: Some(Duration::from_secs(8)),
    });
    (toasts, batch_tone)
}

const ALLOWED_ACTION_URL_HOSTS: &[&str] = &[
    "www.pathofexile.com",
    "pathofexile.com",
    "poe.ninja",
    "poedb.tw",
    "poe2db.tw",
    "www.poewiki.net",
    "www.poe2wiki.net",
];

/// Validates an action URL before handing it to the OS browser launcher,
/// permitting only `https://` URLs on allowlisted Path of Exile domains without
/// embedded credentials or custom ports.
///
/// # Errors
/// Returns a plain-sentence error string if the URL is invalid, does not use
/// `https://`, includes credentials or a custom port, or targets a disallowed host.
pub fn validate_action_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).map_err(|_| "Action URL is not a valid web address.")?;
    if parsed.scheme() != "https" {
        return Err("Action URL must use https://.");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Action URL must not include embedded credentials.");
    }
    if parsed.port().is_some() {
        return Err("Action URL must not specify a custom port.");
    }
    let Some(host) = parsed.host_str() else {
        return Err("Action URL must include a valid host.");
    };
    if !ALLOWED_ACTION_URL_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
    {
        return Err("Action URL host is not on the allowed Path of Exile domains list.");
    }
    Ok(parsed.to_string())
}

/// Keyed cooldown deduplicator preventing bursty SSE or watcher events from
/// spamming duplicate notifications within a cooldown window.
#[derive(Debug, Default)]
pub struct NotificationDeduplicator {
    last_seen: HashMap<String, (Instant, Duration)>,
}

impl NotificationDeduplicator {
    /// Returns `true` and records `now` if `key` has not fired within `cooldown`,
    /// or `false` when the alert should be suppressed.
    pub fn should_allow(&mut self, key: &str, cooldown: Duration, now: Instant) -> bool {
        if key.is_empty() || cooldown.is_zero() {
            return true;
        }
        if let Some((prev, _)) = self.last_seen.get(key)
            && now.saturating_duration_since(*prev) < cooldown
        {
            return false;
        }
        if self.last_seen.len() >= MAX_DEDUPE_ENTRIES {
            self.last_seen
                .retain(|_, (ts, cd)| now.saturating_duration_since(*ts) < *cd);
            if self.last_seen.len() >= MAX_DEDUPE_ENTRIES {
                self.last_seen.clear();
            }
        }
        self.last_seen.insert(key.to_owned(), (now, cooldown));
        true
    }
}

/// Removes `id` from `prev.items`, bumps `seq`, and clears `audio_cue` so
/// dismissing or expiring a HUD card never replays the prior notification's chime.
///
/// Returns `None` when `id` was not present in `prev.items`.
pub fn build_hud_dismiss_state(
    prev: &NotificationHudState,
    id: u64,
) -> Option<NotificationHudState> {
    if !prev.items.iter().any(|item| item.id == id) {
        return None;
    }
    let mut next = prev.clone();
    next.items.retain(|item| item.id != id);
    next.seq = next.seq.wrapping_add(1);
    next.audio_cue = None;
    Some(next)
}

fn dismiss_active_notification(
    mut in_app_toasts: Signal<Vec<ActiveInAppNotification>>,
    mut hud_items: Signal<Vec<HudNotificationItem>>,
    bridge: &NotificationHudBridge,
    id: u64,
) -> Option<String> {
    let dedupe_key = in_app_toasts
        .peek()
        .iter()
        .find(|item| item.id == id)
        .and_then(|item| item.request.dedupe_key.clone())
        .or_else(|| {
            hud_items
                .peek()
                .iter()
                .find(|item| item.id == id)
                .and_then(|item| item.dedupe_key.clone())
        });
    in_app_toasts.write().retain(|item| item.id != id);
    let prev_len = hud_items.peek().len();
    hud_items.write().retain(|item| item.id != id);
    if hud_items.peek().len() != prev_len {
        let prev_state = bridge.state_tx.borrow().clone();
        if let Some(next) = build_hud_dismiss_state(&prev_state, id) {
            let _ = bridge.state_tx.send(next);
        }
    }
    dedupe_key
}

/// Returns `true` when `req` should be recorded in the session History Drawer
/// (and thus contribute to the `TitleBar` unread tint).
pub const fn should_record_history(req: &NotificationRequest, decision: DeliveryDecision) -> bool {
    decision.accept && req.record_in_history
}

/// Appends `record` to the front of `history` (newest first) while keeping length `<= cap`.
pub fn push_history_bounded(
    history: &mut VecDeque<NotificationRecord>,
    record: NotificationRecord,
    cap: usize,
) {
    if cap == 0 {
        return;
    }
    history.push_front(record);
    while history.len() > cap {
        history.pop_back();
    }
}

/// Marks a single notification entry in `history` as read, returning `true`
/// when an unread matching entry was updated.
pub fn mark_history_entry_read(history: &mut VecDeque<NotificationRecord>, id: u64) -> bool {
    if let Some(entry) = history.iter_mut().find(|r| r.id == id && !r.read) {
        entry.read = true;
        true
    } else {
        false
    }
}

/// Restores previously cleared `records` back into `history` while preserving any
/// newer entries that arrived since clearing and keeping length `<= cap`.
pub fn restore_history_entries(
    history: &mut VecDeque<NotificationRecord>,
    records: Vec<NotificationRecord>,
    cap: usize,
) {
    if cap == 0 || records.is_empty() {
        return;
    }
    let existing: Vec<NotificationRecord> = history.drain(..).collect();
    for rec in existing {
        if history.len() >= cap {
            break;
        }
        history.push_back(rec);
    }
    for rec in records {
        if history.len() >= cap {
            break;
        }
        if !history.iter().any(|cur| cur.id == rec.id) {
            history.push_back(rec);
        }
    }
}

fn dismiss_by_dedupe_key_active(
    mut in_app_toasts: Signal<Vec<ActiveInAppNotification>>,
    mut hud_items: Signal<Vec<HudNotificationItem>>,
    bridge: &NotificationHudBridge,
    key: &str,
) {
    if key.is_empty() {
        return;
    }
    in_app_toasts
        .write()
        .retain(|item| item.request.dedupe_key.as_deref() != Some(key));
    let prev_len = hud_items.peek().len();
    hud_items
        .write()
        .retain(|item| item.dedupe_key.as_deref() != Some(key));
    if hud_items.peek().len() != prev_len {
        let prev_state = bridge.state_tx.borrow().clone();
        let mut next = prev_state;
        next.items
            .retain(|item| item.dedupe_key.as_deref() != Some(key));
        next.seq = next.seq.wrapping_add(1);
        next.audio_cue = None;
        let _ = bridge.state_tx.send(next);
    }
}

/// Internal command submitted into the notification controller loop.
enum NotificationCommand {
    Emit(Box<NotificationRequest>),
    DismissByDedupeKey(String),
}

/// Thread-safe, clonable handle for emitting notifications from background `tokio` tasks
/// (SSE subscribers, `Client.txt` watchers, filter sync workers) without touching UI signals.
#[derive(Clone)]
pub struct NotificationSender {
    tx: mpsc::UnboundedSender<NotificationCommand>,
}

impl NotificationSender {
    /// Enqueues `request` for routing, deduplication, history recording, and delivery.
    pub fn emit(&self, request: NotificationRequest) {
        let _ = self.tx.send(NotificationCommand::Emit(Box::new(request)));
    }

    /// Dismisses any active HUD or in-app notification matching `dedupe_key`
    /// (for example cancelling a boss drop prompt when the player re-enters the same instance).
    pub fn dismiss_by_dedupe_key(&self, key: impl Into<String>) {
        let _ = self
            .tx
            .send(NotificationCommand::DismissByDedupeKey(key.into()));
    }
}

/// State mutation emitted back to the root `App` after a background Avarum server
/// push channel sync completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushSyncCommit {
    /// Persist `server_24x7_enabled = true` once the server `PUT` succeeded.
    pub enable_server_24x7: bool,
    /// Clear `ntfy_token_clear_pending` once the server acknowledged the `PUT`/`DELETE`.
    pub ack_token_clear: bool,
}

#[derive(Clone)]
struct ServerPushSyncJob {
    api: ApiClient,
    push_cfg: PushNotificationConfig,
    commit_enable_on_ok: bool,
}

/// App-wide notification controller & context handle provided via `use_context_provider`.
#[derive(Clone, Copy, PartialEq)]
pub struct NotificationBus {
    emit_tx: Signal<mpsc::UnboundedSender<NotificationCommand>>,
    event_tx: Signal<broadcast::Sender<NotificationEvent>>,
    history: Signal<VecDeque<NotificationRecord>>,
    in_app_toasts: Signal<Vec<ActiveInAppNotification>>,
    hud_items: Signal<Vec<HudNotificationItem>>,
    hud_reposition_mode: Signal<bool>,
    hud_bridge: Signal<NotificationHudBridge>,
    _hud_win: Signal<Option<DesktopContext>>,
    api_client: Signal<Option<ApiClient>>,
    on_action_invoke: EventHandler<(u64, NotificationAction)>,
    push_sync_tx: Signal<mpsc::UnboundedSender<ServerPushSyncJob>>,
    push_sync_busy: Signal<bool>,
    push_sync_status: Signal<Option<(bool, String)>>,
}

impl NotificationBus {
    /// Emits a notification request into the bus.
    pub fn emit(&self, request: NotificationRequest) {
        let _ = self
            .emit_tx
            .peek()
            .send(NotificationCommand::Emit(Box::new(request)));
    }

    /// Dismisses any active HUD or in-app notification matching `dedupe_key`.
    pub fn dismiss_by_dedupe_key(&self, key: impl Into<String>) {
        let _ = self
            .emit_tx
            .peek()
            .send(NotificationCommand::DismissByDedupeKey(key.into()));
    }

    /// Returns a `Send + Sync + Clone` sender suitable for background `tokio` tasks.
    pub fn sender(&self) -> NotificationSender {
        NotificationSender {
            tx: self.emit_tx.peek().clone(),
        }
    }

    /// Subscribes to custom [`NotificationEvent`] broadcasts (for `Callback` actions).
    pub fn subscribe_events(&self) -> broadcast::Receiver<NotificationEvent> {
        self.event_tx.peek().subscribe()
    }

    /// Returns a snapshot of the bounded session history (newest first).
    pub fn history(&self) -> VecDeque<NotificationRecord> {
        (self.history)()
    }

    /// Returns the currently visible in-app notification toasts.
    pub fn in_app_toasts(&self) -> Vec<ActiveInAppNotification> {
        (self.in_app_toasts)()
    }

    /// Returns `true` when at least one recorded notification is unread.
    pub fn has_unread(&self) -> bool {
        self.history.read().iter().any(|r| !r.read)
    }

    /// Dismisses an active notification from both the in-app toast stack and HUD overlay.
    pub fn dismiss(&self, id: u64) {
        let bridge = self.hud_bridge.peek();
        let dedupe_key =
            dismiss_active_notification(self.in_app_toasts, self.hud_items, &bridge, id);
        let _ = self.event_tx.peek().send(NotificationEvent::Dismissed {
            notification_id: id,
            dedupe_key,
        });
    }

    /// Invokes a [`NotificationAction`] from an in-app toast or History Drawer entry.
    pub fn invoke_action(&self, notification_id: u64, action: NotificationAction) {
        self.mark_read(notification_id);
        let dismiss = action.dismiss_on_click;
        self.on_action_invoke.call((notification_id, action));
        if dismiss {
            let bridge = self.hud_bridge.peek();
            let _ = dismiss_active_notification(
                self.in_app_toasts,
                self.hud_items,
                &bridge,
                notification_id,
            );
        }
    }

    /// Marks a single notification in History as read.
    pub fn mark_read(&self, id: u64) {
        let mut hist = self.history;
        if hist.peek().iter().any(|r| r.id == id && !r.read) {
            mark_history_entry_read(&mut hist.write(), id);
        }
    }

    /// Marks every recorded notification in History as read.
    pub fn mark_all_read(&self) {
        let mut hist = self.history;
        if hist.peek().iter().any(|r| !r.read) {
            for entry in hist.write().iter_mut() {
                entry.read = true;
            }
        }
    }

    /// Clears all entries from the session History log, returning the cleared
    /// records (newest first) so the drawer can offer an Undo action.
    pub fn clear_history(&self) -> Vec<NotificationRecord> {
        let mut hist = self.history;
        if hist.peek().is_empty() {
            Vec::new()
        } else {
            hist.write().drain(..).collect()
        }
    }

    /// Restores previously cleared records back into session History without
    /// discarding any notifications that arrived after clearing.
    pub fn restore_history(&self, records: Vec<NotificationRecord>) {
        if records.is_empty() {
            return;
        }
        let mut hist = self.history;
        restore_history_entries(&mut hist.write(), records, MAX_HISTORY);
    }

    /// Plays a sample audio tone at `volume_pct` in the main app WebView2 document.
    pub fn preview_tone(preset: TonePreset, volume_pct: u8) {
        play_tone(preset, volume_pct);
    }

    /// Returns the optional current [`ApiClient`] for resolving cached item icons.
    pub fn api_client(&self) -> Option<ApiClient> {
        (self.api_client)()
    }

    /// Returns the optional current [`ApiClient`] without subscribing the caller to signal updates.
    #[must_use]
    pub fn peek_api_client(&self) -> Option<ApiClient> {
        self.api_client.peek().clone()
    }

    /// Returns `true` when an authenticated [`ApiClient`] is active.
    #[must_use]
    pub fn is_server_authenticated(&self) -> bool {
        self.api_client()
            .as_ref()
            .is_some_and(ApiClient::is_authenticated)
    }

    /// Returns `true` while the draggable floating HUD placement handle is active.
    pub fn is_repositioning_hud(&self) -> bool {
        (self.hud_reposition_mode)()
    }

    /// Opens or closes the draggable floating HUD placement handle.
    pub fn set_hud_reposition_mode(&self, active: bool) {
        let mut mode = self.hud_reposition_mode;
        if *mode.peek() != active {
            mode.set(active);
        }
    }

    /// Returns `true` while an app-lifetime serialized Avarum server push channel sync is in flight.
    pub fn push_sync_busy(&self) -> bool {
        (self.push_sync_busy)()
    }

    /// Returns the latest plain-sentence `(ok, message)` status for mobile push sync/tests.
    pub fn push_sync_status(&self) -> Option<(bool, String)> {
        (self.push_sync_status)()
    }

    /// Updates the displayed mobile push status (used by Settings test buttons).
    pub fn set_push_sync_status(&self, status: Option<(bool, String)>) {
        let mut sig = self.push_sync_status;
        sig.set(status);
    }

    /// Enqueues a serialized Avarum server push channel sync (`PUT` or `DELETE`) on the
    /// app-lifetime worker so navigating away from Settings never cancels in-flight syncs.
    pub fn sync_server_push(&self, push_cfg: PushNotificationConfig, commit_enable_on_ok: bool) {
        let mut status = self.push_sync_status;
        let Some(api) = self.api_client.peek().clone() else {
            if push_cfg.server_24x7_enabled {
                status.set(Some((
                    false,
                    "Avarum server is unavailable for 24/7 alerts.".to_owned(),
                )));
            } else {
                status.set(Some((false, "Disabled locally.".to_owned())));
            }
            return;
        };
        if !api.is_authenticated() {
            if push_cfg.server_24x7_enabled {
                status.set(Some((
                    false,
                    "24/7 server push alerts are unavailable on public connections.".to_owned(),
                )));
            } else {
                status.set(Some((false, "Disabled locally.".to_owned())));
            }
            return;
        }
        let _ = self.push_sync_tx.peek().send(ServerPushSyncJob {
            api,
            push_cfg,
            commit_enable_on_ok,
        });
    }
}

/// Pre-created notification intake channel allowing root app hooks, SSE tasks,
/// and secondary window bridges to hold a [`NotificationSender`] before
/// [`use_notification_controller`] starts its intake loop.
pub struct NotificationChannel {
    sender: NotificationSender,
    rx: Rc<RefCell<Option<mpsc::UnboundedReceiver<NotificationCommand>>>>,
}

impl NotificationChannel {
    /// Creates a fresh unbounded notification channel pair.
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            sender: NotificationSender { tx },
            rx: Rc::new(RefCell::new(Some(rx))),
        }
    }

    /// Returns a clonable, thread-safe [`NotificationSender`] feeding this channel.
    pub fn sender(&self) -> NotificationSender {
        self.sender.clone()
    }

    /// Drains all emitted [`NotificationRequest`] items queued on this channel for tests.
    #[cfg(test)]
    pub fn drain_emitted(&self) -> Vec<NotificationRequest> {
        let mut out = Vec::new();
        if let Some(rx) = self.rx.borrow_mut().as_mut() {
            while let Ok(cmd) = rx.try_recv() {
                if let NotificationCommand::Emit(req) = cmd {
                    out.push(*req);
                }
            }
        }
        out
    }
}

impl Default for NotificationChannel {
    fn default() -> Self {
        Self::new()
    }
}

/// Runtime hooks passed into [`use_notification_controller`] from the root `App`.
pub struct NotificationControllerArgs {
    /// Active persisted application configuration signal.
    pub cfg: Signal<AppConfig>,
    /// Whether the main `avarum-desktop` window currently holds focus.
    pub main_focused: Signal<bool>,
    /// Memoized `ApiClient` for resolving `/icons/*` URLs.
    pub api_client: Option<ApiClient>,
    /// Shared compiled stylesheet embedded into secondary windows.
    pub stylesheet: &'static str,
    /// Shared app shutdown watch channel so closing the app closes the HUD cleanly.
    pub shutdown_tx: watch::Sender<bool>,
    /// Handler navigating the main window when a `Navigate` action button is clicked.
    pub on_navigate: EventHandler<NotificationNavTarget>,
    /// Handler persisting HUD drag or reset updates originating from the HUD window.
    pub on_hud_position_change: EventHandler<HudPositionUpdate>,
    /// Handler persisting confirmed Avarum server push sync state updates (`server_24x7_enabled`, token clear ack).
    pub on_push_sync_commit: EventHandler<PushSyncCommit>,
    /// Optional pre-created intake channel shared with earlier root hooks/bridges.
    pub channel: Option<NotificationChannel>,
    /// Optional watch receiver delivering live opt-in client log watcher updates.
    pub client_log_rx: Option<watch::Receiver<ClientLogState>>,
    /// Live SSE connection state used to coordinate desktop<->server Market push deduplication.
    pub connection_state: Signal<ConnectionState>,
}

/// Initializes the standalone notification subsystem: pre-warms the hidden
/// non-focus-stealing HUD overlay window, wires deduplication, delivery routing,
/// action handling, and exposes [`NotificationBus`] via Dioxus context.
#[allow(clippy::too_many_lines)]
pub fn use_notification_controller(args: NotificationControllerArgs) -> NotificationBus {
    let main_win = use_window();
    let cfg = args.cfg;
    let main_focused = args.main_focused;
    let connection_state = args.connection_state;
    let on_navigate = args.on_navigate;
    let on_hud_position_change = args.on_hud_position_change;
    let on_push_sync_commit = args.on_push_sync_commit;

    let mut api_sig = use_signal(|| args.api_client.clone());
    let mut history = use_signal(VecDeque::<NotificationRecord>::new);
    let mut in_app_toasts = use_signal(Vec::<ActiveInAppNotification>::new);
    let mut hud_items = use_signal(Vec::<HudNotificationItem>::new);
    let mut hud_reposition_mode = use_signal(|| false);
    let mut hud_win = use_signal(|| Option::<DesktopContext>::None);
    let mut push_sync_busy = use_signal(|| false);
    let mut push_sync_status = use_signal(|| Option::<(bool, String)>::None);

    if *api_sig.peek() != args.api_client {
        let was_auth = api_sig
            .peek()
            .as_ref()
            .is_some_and(ApiClient::is_authenticated);
        let is_auth = args
            .api_client
            .as_ref()
            .is_some_and(ApiClient::is_authenticated);
        api_sig.set(args.api_client);
        if was_auth && !is_auth {
            push_sync_status.set(None);
        }
    }

    let (push_sync_tx_init, push_sync_rx_opt) = use_hook(|| {
        let (tx, rx) = mpsc::unbounded_channel::<ServerPushSyncJob>();
        (tx, Rc::new(RefCell::new(Some(rx))))
    });
    let push_sync_tx_sig = use_signal(move || push_sync_tx_init);

    // App-lifetime serialized server push sync worker: executes one PUT/DELETE at a time,
    // coalesces bursts to the latest config, and survives SettingsView unmounts cleanly.
    use_future(move || {
        let rx_opt = push_sync_rx_opt.borrow_mut().take();
        async move {
            let Some(mut rx) = rx_opt else {
                return;
            };
            while let Some(mut job) = rx.recv().await {
                let mut combined_clear = job.push_cfg.ntfy_token_clear_pending;
                while let Ok(newer) = rx.try_recv() {
                    combined_clear = newer.push_cfg.ntfy_token_clear_pending
                        || (combined_clear && newer.push_cfg.ntfy_token.trim().is_empty());
                    job = newer;
                }
                let clear_token = combined_clear && job.push_cfg.ntfy_token.trim().is_empty();

                if api_sig.peek().as_ref() != Some(&job.api) || !job.api.is_authenticated() {
                    continue;
                }

                push_sync_busy.set(true);
                let (outcome, commit_opt) = if job.push_cfg.server_24x7_enabled {
                    let norm_url = normalize_ntfy_base_url(&job.push_cfg.ntfy_base_url);
                    let norm_topic = normalize_ntfy_topic(&job.push_cfg.ntfy_topic);
                    let norm_token = normalize_ntfy_token(Some(&job.push_cfg.ntfy_token));
                    match (norm_url, norm_topic, norm_token) {
                        (Ok(base_url), Ok(topic), Ok(token)) => {
                            let req = UpsertPushChannelRequest {
                                provider: job.push_cfg.provider,
                                enabled: true,
                                base_url,
                                topic,
                                clear_token: clear_token && token.is_none(),
                                token,
                                min_severity: job.push_cfg.min_severity,
                                notify_shocks: job.push_cfg.server_notify_shocks,
                                notify_new_leagues: job.push_cfg.server_notify_new_leagues,
                                games: if job.push_cfg.server_games.is_empty() {
                                    vec![Game::Poe1, Game::Poe2]
                                } else {
                                    job.push_cfg.server_games.clone()
                                },
                            };
                            match job.api.upsert_push_channel(&req).await {
                                Ok(_) => {
                                    let commit = (job.commit_enable_on_ok || clear_token)
                                        .then_some(PushSyncCommit {
                                            enable_server_24x7: job.commit_enable_on_ok,
                                            ack_token_clear: clear_token,
                                        });
                                    (
                                        (true, "Synced 24/7 ntfy channel to server.".to_owned()),
                                        commit,
                                    )
                                }
                                Err(err) => ((false, err.user_message()), None),
                            }
                        }
                        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                            ((false, e.to_string()), None)
                        }
                    }
                } else {
                    match job.api.delete_push_channel(job.push_cfg.provider).await {
                        Ok(()) => {
                            let commit = clear_token.then_some(PushSyncCommit {
                                enable_server_24x7: false,
                                ack_token_clear: true,
                            });
                            ((true, "Disabled 24/7 server push.".to_owned()), commit)
                        }
                        Err(err) => ((false, err.user_message()), None),
                    }
                };
                push_sync_busy.set(false);
                if api_sig.peek().as_ref() == Some(&job.api) {
                    if let Some(commit) = commit_opt {
                        on_push_sync_commit.call(commit);
                    }
                    push_sync_status.set(Some(outcome));
                }
            }
        }
    });

    let (
        emit_tx_init,
        emit_rx_opt,
        event_tx_init,
        hud_bridge_init,
        hud_action_rx_opt,
        client_log_rx_opt,
    ) = use_hook(|| {
        let (emit_tx, emit_rx_cell) = if let Some(ch) = args.channel {
            (ch.sender.tx, ch.rx)
        } else {
            let (tx, rx) = mpsc::unbounded_channel::<NotificationCommand>();
            (tx, Rc::new(RefCell::new(Some(rx))))
        };
        let (event_tx, _) = broadcast::channel::<NotificationEvent>(64);
        let (hud_bridge, hud_action_rx) = NotificationHudBridge::new(args.shutdown_tx.clone());
        (
            emit_tx,
            emit_rx_cell,
            event_tx,
            hud_bridge,
            Rc::new(RefCell::new(Some(hud_action_rx))),
            Rc::new(RefCell::new(args.client_log_rx)),
        )
    });

    let emit_tx_sig = use_signal(move || emit_tx_init);
    let event_tx_sig = use_signal(move || event_tx_init);
    let hud_bridge_sig = use_signal(move || hud_bridge_init);

    // Pre-warm the hidden always-on-top notification HUD window once on startup,
    // guarding against early app shutdown before WebView2 initialization finishes.
    let bridge_for_spawn = hud_bridge_sig.peek().clone();
    let stylesheet = args.stylesheet;
    let win_for_spawn = main_win.clone();
    use_hook(move || {
        spawn(async move {
            let shutdown_check = bridge_for_spawn.shutdown_tx.clone();
            let dom = VirtualDom::new_with_props(
                NotificationHudApp,
                NotificationHudAppProps {
                    bridge: bridge_for_spawn,
                },
            );
            let pending = win_for_spawn.new_window(dom, build_hud_config(stylesheet));
            let ctx = pending.await;
            if *shutdown_check.borrow() {
                close_hud_window(Some(&ctx));
                return;
            }
            hud_win.set(Some(ctx));
        });
    });

    // Close the pre-warmed HUD window immediately from the main window's controller
    // whenever app-wide shutdown is signaled.
    let shutdown_watch = hud_bridge_sig.peek().shutdown_tx.clone();
    use_future(move || {
        let mut rx = shutdown_watch.subscribe();
        async move {
            if *rx.borrow() {
                close_hud_window(hud_win.peek().as_ref());
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    close_hud_window(hud_win.peek().as_ref());
                    return;
                }
            }
        }
    });

    // Shared action executor for buttons clicked on the HUD, in-app toasts, or History Drawer.
    // Built with `use_callback` so the handle stays stable across `App` re-renders (no closure leak).
    let main_win_for_act = main_win.clone();
    let on_action_invoke =
        use_callback(
            move |(notif_id, action): (u64, NotificationAction)| match action.kind {
                NotificationActionKind::Navigate(target) => {
                    main_win_for_act.set_visible(true);
                    main_win_for_act.set_minimized(false);
                    main_win_for_act.set_focus();
                    on_navigate.call(target);
                }
                NotificationActionKind::CopyText(text) => {
                    copy_to_clipboard(&text);
                }
                NotificationActionKind::OpenUrl(raw) => match validate_action_url(&raw) {
                    Ok(valid) => {
                        let _ = webbrowser::open(&valid);
                    }
                    Err(err) => {
                        tracing::warn!(url = %raw, error = %err, "refused unsafe notification URL");
                    }
                },
                NotificationActionKind::Callback(payload) => {
                    let _ = event_tx_sig.peek().send(NotificationEvent::ActionInvoked {
                        notification_id: notif_id,
                        action_id: action.id,
                        payload,
                    });
                }
            },
        );

    // Listen for dismiss & action-button clicks originating from the floating HUD window.
    let bridge_for_actions = hud_bridge_sig.peek().clone();
    use_future(move || {
        let rx_opt = hud_action_rx_opt.borrow_mut().take();
        let bridge = bridge_for_actions.clone();
        async move {
            let Some(mut rx) = rx_opt else {
                return;
            };
            while let Some(ev) = rx.recv().await {
                match ev {
                    NotificationHudAction::Dismiss(id) => {
                        let dedupe_key =
                            dismiss_active_notification(in_app_toasts, hud_items, &bridge, id);
                        let _ = event_tx_sig.peek().send(NotificationEvent::Dismissed {
                            notification_id: id,
                            dedupe_key,
                        });
                    }
                    NotificationHudAction::InvokeAction {
                        notification_id,
                        action,
                    } => {
                        let mut hist = history;
                        if hist
                            .peek()
                            .iter()
                            .any(|r| r.id == notification_id && !r.read)
                        {
                            mark_history_entry_read(&mut hist.write(), notification_id);
                        }
                        let dismiss = action.dismiss_on_click;
                        on_action_invoke.call((notification_id, action));
                        if dismiss {
                            dismiss_active_notification(
                                in_app_toasts,
                                hud_items,
                                &bridge,
                                notification_id,
                            );
                        }
                    }
                    NotificationHudAction::SaveCustomPosition(pos) => {
                        on_hud_position_change.call(HudPositionUpdate::Custom(pos));
                    }
                    NotificationHudAction::ResetPosition => {
                        on_hud_position_change.call(HudPositionUpdate::Reset);
                    }
                    NotificationHudAction::ExitRepositionMode => {
                        hud_reposition_mode.set(false);
                    }
                }
            }
        }
    });

    // Keep the floating HUD synchronized when reposition mode toggles or when
    // Settings edits `hud_corner` / `hud_custom_position` while the HUD is active.
    let bridge_for_pos_sync = hud_bridge_sig.peek().clone();
    use_effect(move || {
        let notif_cfg = cfg().notifications;
        let corner = notif_cfg.hud_corner;
        let custom = notif_cfg.hud_custom_position;
        let repositioning = hud_reposition_mode();
        let prev = bridge_for_pos_sync.state_tx.borrow().clone();
        let changed = prev.reposition_mode != repositioning
            || ((repositioning || !prev.items.is_empty())
                && (prev.corner != corner || prev.custom_position != custom));
        if changed {
            let _ = bridge_for_pos_sync.state_tx.send(NotificationHudState {
                seq: prev.seq.wrapping_add(1),
                corner,
                custom_position: custom,
                reposition_mode: repositioning,
                anchor_point: prev.anchor_point,
                items: prev.items,
                audio_cue: None,
            });
        }
    });

    let (client_log_cfg_tx, client_log_cfg_rx) =
        use_hook(|| watch::channel(cfg.peek().client_log.clone()));
    let client_log_cfg_tx_sync = client_log_cfg_tx.clone();
    use_effect(move || {
        let next = cfg().client_log;
        if *client_log_cfg_tx_sync.borrow() != next {
            let _ = client_log_cfg_tx_sync.send(next);
        }
    });

    let push_worker = use_hook(|| DesktopPushWorker::spawn(args.shutdown_tx.subscribe()));

    // Main incoming notification intake loop: deduplicates, records History,
    // dispatches opted-in mobile pushes, routes to in-app toast stack or floating HUD,
    // holds non-urgent alerts during active maps until hideout/town return, and plays tones.
    let bridge_for_intake = hud_bridge_sig.peek().clone();
    let push_worker_for_intake = push_worker.clone();
    use_future(move || {
        let rx_opt = emit_rx_opt.borrow_mut().take();
        let mut client_log_rx = client_log_rx_opt.borrow_mut().take();
        let mut client_log_cfg_rx = client_log_cfg_rx.clone();
        let bridge = bridge_for_intake.clone();
        let push_worker = push_worker_for_intake.clone();
        async move {
            let Some(mut rx) = rx_opt else {
                return;
            };
            let mut deduper = NotificationDeduplicator::default();
            let mut held_batch: VecDeque<HeldNotification> = VecDeque::new();

            loop {
                enum IntakeEvent {
                    Command(Option<NotificationCommand>),
                    StateOrConfigChanged,
                }

                let event = tokio::select! {
                    cmd = rx.recv() => IntakeEvent::Command(cmd),
                    Ok(()) = async {
                        match client_log_rx.as_mut() {
                            Some(log_rx) => log_rx.changed().await,
                            None => std::future::pending().await,
                        }
                    } => IntakeEvent::StateOrConfigChanged,
                    Ok(()) = client_log_cfg_rx.changed() => IntakeEvent::StateOrConfigChanged,
                };

                match event {
                    IntakeEvent::StateOrConfigChanged => {
                        if held_batch.is_empty() {
                            continue;
                        }
                        let log_state = client_log_rx
                            .as_ref()
                            .map_or_default(|r| r.borrow().clone());
                        let app_cfg = cfg.peek().clone();
                        let now_in_map = log_state.is_in_map();
                        let batch_active =
                            app_cfg.client_log.enabled && app_cfg.client_log.batch_in_map;
                        if now_in_map && batch_active {
                            continue;
                        }

                        let drained: Vec<HeldNotification> = held_batch.drain(..).collect();
                        let notif_cfg = &app_cfg.notifications;
                        let afk_suppressed = app_cfg.client_log.enabled
                            && app_cfg.client_log.suppress_when_afk
                            && log_state.is_afk();
                        if !notif_cfg.enabled || notif_cfg.dnd || afk_suppressed {
                            continue;
                        }

                        let max_visible = notif_cfg.clamped_max_visible();
                        let volume_pct = notif_cfg.clamped_volume_pct();

                        if *main_focused.peek() {
                            let (flushed_toasts, batch_tone) =
                                build_in_app_flush_toasts(drained, max_visible, Utc::now());
                            if flushed_toasts.is_empty() {
                                continue;
                            }
                            let mut list = in_app_toasts.write();
                            for toast in flushed_toasts {
                                list.push(toast);
                            }
                            while list.len() > max_visible {
                                list.remove(0);
                            }
                            drop(list);
                            if notif_cfg.sound_enabled
                                && volume_pct > 0
                                && let Some(tone) = batch_tone.filter(|&t| t != TonePreset::Silent)
                            {
                                play_tone(tone, volume_pct);
                            }
                            continue;
                        }

                        if notif_cfg.hud_policy == HudDisplayPolicy::Never {
                            continue;
                        }
                        let poe_anchor =
                            tokio::task::spawn_blocking(crate::hotkey::foreground_poe_anchor_point)
                                .await
                                .ok()
                                .flatten();
                        if notif_cfg.hud_policy == HudDisplayPolicy::OnlyWhenPoeForeground
                            && poe_anchor.is_none()
                        {
                            continue;
                        }

                        let api_snap = api_sig.peek().clone();
                        let (flushed_items, batch_tone) =
                            build_hideout_flush_items(drained, max_visible, |file| {
                                api_snap.as_ref().map(|api| api.icon_url(file))
                            });
                        if flushed_items.is_empty() {
                            continue;
                        }

                        let mut list = hud_items.write();
                        for item in flushed_items {
                            list.push(item);
                        }
                        while list.len() > max_visible {
                            list.remove(0);
                        }
                        let items_snapshot = list.clone();
                        drop(list);

                        let audio_cue = if notif_cfg.sound_enabled && volume_pct > 0 {
                            batch_tone
                                .filter(|&t| t != TonePreset::Silent)
                                .map(|t| (t, volume_pct))
                        } else {
                            None
                        };
                        let prev_seq = bridge.state_tx.borrow().seq;
                        let _ = bridge.state_tx.send(NotificationHudState {
                            seq: prev_seq.wrapping_add(1),
                            corner: notif_cfg.hud_corner,
                            custom_position: notif_cfg.hud_custom_position.clone(),
                            reposition_mode: *hud_reposition_mode.peek(),
                            anchor_point: poe_anchor,
                            items: items_snapshot,
                            audio_cue,
                        });
                    }
                    IntakeEvent::Command(None) => return,
                    IntakeEvent::Command(Some(NotificationCommand::DismissByDedupeKey(key))) => {
                        held_batch
                            .retain(|h| h.request.dedupe_key.as_deref() != Some(key.as_str()));
                        dismiss_by_dedupe_key_active(in_app_toasts, hud_items, &bridge, &key);
                    }
                    IntakeEvent::Command(Some(NotificationCommand::Emit(req))) => {
                        let req = *req;
                        let is_preview = req.preview_overrides.is_some();
                        let force_surface = req.delivery != DeliveryOverride::Auto;
                        let app_cfg = cfg.peek().clone();
                        let notif_cfg = app_cfg.notifications;
                        let client_log_cfg = app_cfg.client_log;
                        if !is_preview
                            && !force_surface
                            && (!notif_cfg.enabled
                                || !notif_cfg.category_prefs(req.category).enabled)
                        {
                            continue;
                        }

                        let app_focused = *main_focused.peek();
                        let need_poe_anchor = match req.delivery {
                            DeliveryOverride::ForceHud => true,
                            DeliveryOverride::ForceInApp => false,
                            DeliveryOverride::Auto => !app_focused,
                        };
                        let poe_anchor = if need_poe_anchor {
                            tokio::task::spawn_blocking(crate::hotkey::foreground_poe_anchor_point)
                                .await
                                .ok()
                                .flatten()
                        } else {
                            None
                        };
                        let poe_foreground = poe_anchor.is_some();

                        let log_state = client_log_rx
                            .as_ref()
                            .map_or_default(|r| r.borrow().clone());
                        let activity =
                            PlayerDeliveryContext::from_state(&log_state, &client_log_cfg);

                        let decision = decide_delivery_with_activity(
                            &req,
                            &notif_cfg,
                            app_focused,
                            poe_foreground,
                            activity,
                        );
                        if !decision.accept {
                            continue;
                        }

                        if !is_preview
                            && let Some(key) = req.dedupe_key.as_deref()
                            && !deduper.should_allow(key, req.cooldown, Instant::now())
                        {
                            continue;
                        }

                        let server_connected =
                            matches!(*connection_state.peek(), ConnectionState::Live)
                                && api_sig
                                    .peek()
                                    .as_ref()
                                    .is_some_and(ApiClient::is_authenticated);
                        if should_send_mobile_push(
                            &req,
                            &notif_cfg,
                            app_focused,
                            activity,
                            server_connected,
                        ) {
                            push_worker.try_enqueue(&notif_cfg.push, &req);
                        }

                        let id = next_notification_id();
                        let created_at = Utc::now();
                        let ttl = req.effective_ttl(decision.effective_interaction);

                        if should_record_history(&req, decision) {
                            push_history_bounded(
                                &mut history.write(),
                                NotificationRecord {
                                    id,
                                    created_at,
                                    read: false,
                                    request: req.clone(),
                                    effective_interaction: decision.effective_interaction,
                                },
                                MAX_HISTORY,
                            );
                        }

                        if decision.defer_until_hideout {
                            let cat_sound = notif_cfg.category_prefs(req.category).sound;
                            let tone_on_flush = if notif_cfg.sound_enabled
                                && cat_sound
                                && notif_cfg.clamped_volume_pct() > 0
                                && req.effective_tone() != TonePreset::Silent
                            {
                                Some(req.effective_tone())
                            } else {
                                None
                            };
                            push_held_bounded(
                                &mut held_batch,
                                HeldNotification {
                                    id,
                                    request: req,
                                    effective_interaction: decision.effective_interaction,
                                    ttl,
                                    tone_on_flush,
                                },
                                MAX_HELD_MAP_BATCH,
                            );
                            continue;
                        }

                        let max_visible = req.preview_overrides.as_ref().map_or_else(
                            || notif_cfg.clamped_max_visible(),
                            |p| usize::from(p.max_visible.clamp(1, 5)),
                        );

                        if decision.show_in_app_toast {
                            let mut list = in_app_toasts.write();
                            if let Some(ref dk) = req.dedupe_key {
                                list.retain(|existing| {
                                    existing.request.dedupe_key.as_deref() != Some(dk.as_str())
                                });
                            }
                            list.push(ActiveInAppNotification {
                                id,
                                created_at,
                                request: req.clone(),
                                ttl,
                            });
                            while list.len() > max_visible {
                                list.remove(0);
                            }
                            drop(list);
                        }

                        if decision.show_hud {
                            if is_preview && *hud_reposition_mode.peek() {
                                hud_reposition_mode.set(false);
                            }
                            let corner = req
                                .preview_overrides
                                .as_ref()
                                .map_or(notif_cfg.hud_corner, |p| p.hud_corner);
                            let custom_position = req.preview_overrides.as_ref().map_or_else(
                                || notif_cfg.hud_custom_position.clone(),
                                |p| p.hud_custom_position.clone(),
                            );
                            let api_snap = api_sig.peek().clone();
                            let resolve_icon = |file: &str| {
                                api_snap
                                    .as_ref()
                                    .filter(|_| !file.is_empty())
                                    .map(|api| api.icon_url(file))
                            };
                            let icon_url = req.icon.as_deref().and_then(resolve_icon);
                            let boss_picker =
                                req.boss_picker.as_ref().map(|p| p.to_hud(resolve_icon));
                            let mut list = hud_items.write();
                            if let Some(ref dk) = req.dedupe_key {
                                list.retain(|existing| {
                                    existing.dedupe_key.as_deref() != Some(dk.as_str())
                                });
                            }
                            list.push(HudNotificationItem {
                                id,
                                dedupe_key: req.dedupe_key.clone(),
                                category: req.category,
                                tag: req.tag.clone(),
                                severity: req.severity,
                                title: req.title.clone(),
                                summary: req.summary.clone(),
                                metric: req.metric.clone(),
                                icon_url,
                                interaction: decision.effective_interaction,
                                actions: req
                                    .actions
                                    .iter()
                                    .take(MAX_ACTIONS_PER_NOTIFICATION)
                                    .cloned()
                                    .collect(),
                                boss_picker,
                                ttl,
                            });
                            while list.len() > max_visible {
                                list.remove(0);
                            }
                            let items_snapshot = list.clone();
                            drop(list);

                            let prev_seq = bridge.state_tx.borrow().seq;
                            let audio_cue = decision
                                .play_sound
                                .then(|| (req.effective_tone(), decision.volume_pct));
                            let _ = bridge.state_tx.send(NotificationHudState {
                                seq: prev_seq.wrapping_add(1),
                                corner,
                                custom_position,
                                reposition_mode: *hud_reposition_mode.peek(),
                                anchor_point: poe_anchor,
                                items: items_snapshot,
                                audio_cue,
                            });
                        } else if decision.play_sound {
                            play_tone(req.effective_tone(), decision.volume_pct);
                        }
                    }
                }
            }
        }
    });

    let bus = NotificationBus {
        emit_tx: emit_tx_sig,
        event_tx: event_tx_sig,
        history,
        in_app_toasts,
        hud_items,
        hud_reposition_mode,
        hud_bridge: hud_bridge_sig,
        _hud_win: hud_win,
        api_client: api_sig,
        on_action_invoke,
        push_sync_tx: push_sync_tx_sig,
        push_sync_busy,
        push_sync_status,
    };
    use_context_provider(move || bus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CategoryNotificationPrefs;

    #[test]
    fn deduplicator_blocks_within_cooldown_and_allows_after() {
        let mut deduper = NotificationDeduplicator::default();
        let t0 = Instant::now();
        let cd = Duration::from_secs(60);

        assert!(deduper.should_allow("watchlist:divine", cd, t0));
        assert!(!deduper.should_allow("watchlist:divine", cd, t0 + Duration::from_secs(59)));
        assert!(deduper.should_allow("watchlist:chaos", cd, t0 + Duration::from_secs(10)));
        assert!(deduper.should_allow("watchlist:divine", cd, t0 + Duration::from_secs(60)));
        // Empty key or zero cooldown never deduplicates.
        assert!(deduper.should_allow("", cd, t0));
        assert!(deduper.should_allow("watchlist:divine", Duration::ZERO, t0));
    }

    #[test]
    fn decide_delivery_routes_by_focus_dnd_policy_and_category() {
        let mut cfg = NotificationConfig::default();
        let req = NotificationRequest::interactive(
            NotificationCategory::Watchlist,
            NotificationSeverity::Opportunity,
            "Divine Orb hit target",
        );

        // Main app focused -> in-app toast only (no double HUD toast).
        let focused = decide_delivery(&req, &cfg, true, false);
        assert!(focused.accept);
        assert!(!focused.show_hud);
        assert!(focused.show_in_app_toast);
        assert!(focused.play_sound);
        assert_eq!(
            focused.effective_interaction,
            NotificationInteraction::Interactive
        );

        // Unfocused with AlwaysWhenAppUnfocused -> floating HUD.
        let unfocused = decide_delivery(&req, &cfg, false, false);
        assert!(unfocused.show_hud);
        assert!(!unfocused.show_in_app_toast);
        assert!(unfocused.play_sound);

        // OnlyWhenPoeForeground suppresses HUD when PoE is not foreground.
        cfg.hud_policy = HudDisplayPolicy::OnlyWhenPoeForeground;
        let not_in_poe = decide_delivery(&req, &cfg, false, false);
        assert!(not_in_poe.accept);
        assert!(!not_in_poe.show_hud);
        assert!(!not_in_poe.play_sound);

        let in_poe = decide_delivery(&req, &cfg, false, true);
        assert!(in_poe.show_hud);
        assert!(in_poe.play_sound);

        // DND suppresses HUD, in-app toast, and sound while still recording History.
        cfg.dnd = true;
        let dnd_blocked = decide_delivery(&req, &cfg, false, true);
        assert!(dnd_blocked.accept);
        assert!(!dnd_blocked.show_hud);
        assert!(!dnd_blocked.show_in_app_toast);
        assert!(!dnd_blocked.play_sound);

        // ForceHud preview bypasses DND and renders on HUD even while Settings is focused.
        let preview = req.clone().with_delivery(DeliveryOverride::ForceHud);
        let forced = decide_delivery(&preview, &cfg, true, false);
        assert!(forced.accept);
        assert!(forced.show_hud);
        assert!(!forced.show_in_app_toast);
        assert!(forced.play_sound);

        // Global force_click_through coerces interactive alerts to ClickThrough.
        cfg.dnd = false;
        cfg.force_click_through = true;
        let forced_ct = decide_delivery(&req, &cfg, false, true);
        assert_eq!(
            forced_ct.effective_interaction,
            NotificationInteraction::ClickThrough
        );

        // Disabled category drops non-preview alerts completely.
        cfg.set_category_prefs(
            NotificationCategory::Watchlist,
            CategoryNotificationPrefs {
                enabled: false,
                hud: true,
                sound: true,
                push: true,
            },
        );
        let disabled_cat = decide_delivery(&req, &cfg, false, true);
        assert!(!disabled_cat.accept);
        assert!(!disabled_cat.show_hud);
    }

    #[test]
    fn decide_delivery_handles_never_category_overrides_bypass_preview_and_sticky() {
        let req = NotificationRequest::interactive(
            NotificationCategory::Watchlist,
            NotificationSeverity::Opportunity,
            "Divine Orb hit target",
        );

        // `HudDisplayPolicy::Never` suppresses HUD while still recording History.
        let mut cfg2 = NotificationConfig {
            hud_policy: HudDisplayPolicy::Never,
            ..NotificationConfig::default()
        };
        let hud_off = decide_delivery(&req, &cfg2, false, true);
        assert!(hud_off.accept);
        assert!(!hud_off.show_hud);
        assert!(!hud_off.play_sound);

        // Per-category `hud = false` and `sound = false` overrides work independently.
        cfg2.hud_policy = HudDisplayPolicy::AlwaysWhenAppUnfocused;
        cfg2.set_category_prefs(
            NotificationCategory::Watchlist,
            CategoryNotificationPrefs {
                enabled: true,
                hud: false,
                sound: false,
                push: true,
            },
        );
        let cat_no_hud = decide_delivery(&req, &cfg2, false, true);
        assert!(cat_no_hud.accept);
        assert!(!cat_no_hud.show_hud);
        assert!(!cat_no_hud.play_sound);
        let cat_in_app_muted = decide_delivery(&req, &cfg2, true, false);
        assert!(cat_in_app_muted.show_in_app_toast);
        assert!(!cat_in_app_muted.play_sound);

        // `bypass_dnd` overrides DND for critical system notices.
        let mut dnd_cfg = NotificationConfig {
            dnd: true,
            ..NotificationConfig::default()
        };
        let bypass = req.clone().with_bypass_dnd(true);
        let bypass_dec = decide_delivery(&bypass, &dnd_cfg, false, true);
        assert!(bypass_dec.show_hud);
        assert!(bypass_dec.play_sound);

        // `preview_overrides` take precedence over persisted sound, volume, and force_click_through.
        dnd_cfg.sound_enabled = false;
        dnd_cfg.volume_pct = 0;
        dnd_cfg.force_click_through = false;
        let with_preview = req
            .clone()
            .with_preview_overrides(NotificationPreviewOverrides {
                hud_corner: crate::config::HudCorner::BottomLeft,
                hud_custom_position: None,
                max_visible: 2,
                force_click_through: true,
                sound_enabled: true,
                volume_pct: 80,
            });
        let prev_dec = decide_delivery(&with_preview, &dnd_cfg, false, true);
        assert!(prev_dec.accept);
        assert!(prev_dec.show_hud);
        assert!(prev_dec.play_sound);
        assert_eq!(prev_dec.volume_pct, 80);
        assert_eq!(
            prev_dec.effective_interaction,
            NotificationInteraction::ClickThrough
        );

        // Sticky (`Duration::ZERO`) promotes `ClickThrough` to `Interactive` unless forced click-through.
        let sticky_ct = NotificationRequest::click_through(
            NotificationCategory::System,
            NotificationSeverity::Critical,
            "Sticky",
        )
        .with_ttl(Duration::ZERO);
        let sticky_open = decide_delivery(&sticky_ct, &NotificationConfig::default(), false, true);
        assert_eq!(
            sticky_open.effective_interaction,
            NotificationInteraction::Interactive
        );
        let sticky_forced = decide_delivery(
            &sticky_ct,
            &NotificationConfig {
                force_click_through: true,
                ..NotificationConfig::default()
            },
            false,
            true,
        );
        assert_eq!(
            sticky_forced.effective_interaction,
            NotificationInteraction::ClickThrough
        );
    }

    #[test]
    fn sticky_notification_gets_safe_fallback_ttl_when_forced_click_through() {
        let sticky = NotificationRequest::click_through(
            NotificationCategory::System,
            NotificationSeverity::Critical,
            "Sticky alert",
        )
        .with_ttl(Duration::ZERO);

        assert_eq!(
            sticky.effective_ttl(NotificationInteraction::Interactive),
            None
        );
        assert_eq!(
            sticky.effective_ttl(NotificationInteraction::ClickThrough),
            Some(FORCED_CLICK_THROUGH_FALLBACK_TTL)
        );
    }

    #[test]
    fn validate_action_url_permits_only_allowlisted_https_hosts() {
        assert_eq!(
            validate_action_url("https://www.pathofexile.com/trade").unwrap(),
            "https://www.pathofexile.com/trade"
        );
        assert_eq!(
            validate_action_url("https://poe.ninja/economy").unwrap(),
            "https://poe.ninja/economy"
        );
        assert_eq!(
            validate_action_url("https://www.poewiki.net/wiki/Chaos_Orb").unwrap(),
            "https://www.poewiki.net/wiki/Chaos_Orb"
        );
        assert!(validate_action_url("http://127.0.0.1:4000/").is_err());
        assert!(validate_action_url("http://www.pathofexile.com/trade").is_err());
        assert!(validate_action_url("https://evil.example/trade").is_err());
        assert!(validate_action_url("https://www.pathofexile.com.evil.example/").is_err());
        assert!(validate_action_url("https://user@poe.ninja/").is_err());
        assert!(validate_action_url("https://poe.ninja:8443/").is_err());
        assert!(validate_action_url("javascript:alert(1)").is_err());
        assert!(validate_action_url("file:///C:/Windows/cmd.exe").is_err());
        assert!(validate_action_url("not a url").is_err());
    }

    #[test]
    fn bounded_history_keeps_newest_first_within_cap() {
        let mut hist = VecDeque::new();
        for i in 1..=5u64 {
            push_history_bounded(
                &mut hist,
                NotificationRecord {
                    id: i,
                    created_at: Utc::now(),
                    read: false,
                    request: NotificationRequest::click_through(
                        NotificationCategory::System,
                        NotificationSeverity::Info,
                        format!("Alert {i}"),
                    ),
                    effective_interaction: NotificationInteraction::ClickThrough,
                },
                3,
            );
        }
        let ids: Vec<u64> = hist.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![5, 4, 3]);
    }

    #[test]
    fn hud_dismiss_state_removes_item_bumps_seq_and_clears_audio_cue() {
        let prev = NotificationHudState {
            seq: 7,
            corner: crate::config::HudCorner::TopRight,
            custom_position: Some(HudCustomPosition {
                x: 0.25,
                y: 0.4,
                grow_upward: false,
                monitor_name: Some("\\\\.\\DISPLAY1".to_owned()),
                monitor_origin: Some((0, 0)),
            }),
            reposition_mode: false,
            anchor_point: Some((960, 540)),
            items: vec![
                HudNotificationItem {
                    id: 10,
                    dedupe_key: None,
                    category: NotificationCategory::Watchlist,
                    tag: None,
                    severity: NotificationSeverity::Opportunity,
                    title: "A".to_owned(),
                    summary: None,
                    metric: None,
                    icon_url: None,
                    interaction: NotificationInteraction::ClickThrough,
                    actions: Vec::new(),
                    boss_picker: None,
                    ttl: Some(Duration::from_secs(5)),
                },
                HudNotificationItem {
                    id: 11,
                    dedupe_key: None,
                    category: NotificationCategory::Orders,
                    tag: None,
                    severity: NotificationSeverity::Warning,
                    title: "B".to_owned(),
                    summary: None,
                    metric: None,
                    icon_url: None,
                    interaction: NotificationInteraction::Interactive,
                    actions: Vec::new(),
                    boss_picker: None,
                    ttl: Some(Duration::from_secs(8)),
                },
            ],
            audio_cue: Some((TonePreset::Chime, 55)),
        };

        assert_eq!(build_hud_dismiss_state(&prev, 999), None);

        let next = build_hud_dismiss_state(&prev, 10).expect("dismissed state");
        assert_eq!(next.seq, 8);
        assert_eq!(next.audio_cue, None);
        assert_eq!(next.custom_position, prev.custom_position);
        assert_eq!(next.reposition_mode, prev.reposition_mode);
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].id, 11);
    }

    #[test]
    fn with_tag_trims_non_empty_and_ignores_blank_values() {
        let tagged = NotificationRequest::click_through(
            NotificationCategory::Market,
            NotificationSeverity::Opportunity,
            "Veiled Orb",
        )
        .with_tag("  Squeeze  ");
        assert_eq!(tagged.tag.as_deref(), Some("Squeeze"));

        let blank = NotificationRequest::click_through(
            NotificationCategory::Market,
            NotificationSeverity::Opportunity,
            "Veiled Orb",
        )
        .with_tag("   ");
        assert_eq!(blank.tag, None);
    }

    #[test]
    fn ephemeral_notifications_skip_history_while_still_delivering() {
        let cfg = NotificationConfig::default();
        let recorded = NotificationRequest::click_through(
            NotificationCategory::System,
            NotificationSeverity::Warning,
            "Config save failed",
        );
        assert!(recorded.record_in_history);
        let rec_dec = decide_delivery(&recorded, &cfg, true, false);
        assert!(should_record_history(&recorded, rec_dec));

        let ephemeral = NotificationRequest::click_through(
            NotificationCategory::System,
            NotificationSeverity::Info,
            "Settings saved.",
        )
        .with_tone(TonePreset::Silent)
        .with_delivery(DeliveryOverride::ForceInApp)
        .ephemeral();
        assert!(!ephemeral.record_in_history);
        let eph_dec = decide_delivery(&ephemeral, &cfg, true, false);
        assert!(eph_dec.accept);
        assert!(eph_dec.show_in_app_toast);
        assert!(!eph_dec.play_sound);
        assert!(!should_record_history(&ephemeral, eph_dec));

        // Forced-surface alerts (e.g. UIPI HUD or explicit Save error) still deliver under DND
        // and when global notifications are disabled, while respecting category sound mute.
        let mut strict_cfg = NotificationConfig {
            enabled: false,
            dnd: true,
            hud_policy: HudDisplayPolicy::Never,
            ..NotificationConfig::default()
        };
        strict_cfg.set_category_prefs(
            NotificationCategory::System,
            CategoryNotificationPrefs {
                enabled: false,
                hud: false,
                sound: false,
                push: false,
            },
        );
        let forced_hud = NotificationRequest::click_through(
            NotificationCategory::System,
            NotificationSeverity::Critical,
            "Capture blocked",
        )
        .with_delivery(DeliveryOverride::ForceHud)
        .with_dedupe("system:uipi", Duration::from_secs(60));
        let hud_dec = decide_delivery(&forced_hud, &strict_cfg, false, true);
        assert!(hud_dec.accept);
        assert!(hud_dec.show_hud);
        assert!(!hud_dec.play_sound);
    }

    #[test]
    fn restore_history_entries_preserves_newer_arrivals_deduplicates_and_caps() {
        let mk = |id: u64| NotificationRecord {
            id,
            created_at: Utc::now(),
            read: true,
            effective_interaction: NotificationInteraction::ClickThrough,
            request: NotificationRequest::click_through(
                NotificationCategory::System,
                NotificationSeverity::Info,
                format!("Item {id}"),
            ),
        };
        let mut hist = VecDeque::from([mk(5)]);
        restore_history_entries(&mut hist, vec![mk(5), mk(4), mk(3), mk(2), mk(1)], 4);
        let ids: Vec<u64> = hist.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![5, 4, 3, 2]);
    }

    #[test]
    fn mark_history_entry_read_updates_only_matching_unread_record() {
        let mk = |id: u64, read: bool| NotificationRecord {
            id,
            created_at: Utc::now(),
            read,
            effective_interaction: NotificationInteraction::ClickThrough,
            request: NotificationRequest::click_through(
                NotificationCategory::Market,
                NotificationSeverity::Opportunity,
                format!("Alert {id}"),
            ),
        };
        let mut hist = VecDeque::from([mk(10, false), mk(11, true)]);

        assert!(mark_history_entry_read(&mut hist, 10));
        assert!(hist[0].read);
        // Already read returns false
        assert!(!mark_history_entry_read(&mut hist, 10));
        assert!(!mark_history_entry_read(&mut hist, 11));
        // Missing ID returns false
        assert!(!mark_history_entry_read(&mut hist, 999));
    }

    #[test]
    fn hideout_batching_holds_non_urgent_and_breaks_through_urgent_alerts() {
        let cfg = NotificationConfig::default();
        let in_map_ctx = PlayerDeliveryContext {
            in_map: true,
            afk: false,
            batch_in_map: true,
            suppress_when_afk: true,
        };

        // Non-critical Market, Filter, and System alerts wait for hideout while recording History.
        for (cat, sev) in [
            (
                NotificationCategory::Market,
                NotificationSeverity::Opportunity,
            ),
            (NotificationCategory::Filter, NotificationSeverity::Info),
            (NotificationCategory::System, NotificationSeverity::Warning),
        ] {
            let req = NotificationRequest::click_through(cat, sev, "Routine alert");
            let dec = decide_delivery_with_activity(&req, &cfg, false, true, in_map_ctx);
            assert!(dec.accept);
            assert!(dec.defer_until_hideout, "expected {cat:?}/{sev:?} to defer");
            assert!(!dec.show_hud);
            assert!(!dec.play_sound);
        }

        // Critical severity + Watchlist, Orders, and Trade break through mid-map.
        for (cat, sev) in [
            (NotificationCategory::Market, NotificationSeverity::Critical),
            (NotificationCategory::System, NotificationSeverity::Critical),
            (
                NotificationCategory::Watchlist,
                NotificationSeverity::Opportunity,
            ),
            (NotificationCategory::Orders, NotificationSeverity::Warning),
            (NotificationCategory::Trade, NotificationSeverity::Info),
        ] {
            let req = NotificationRequest::interactive(cat, sev, "Urgent alert");
            let dec = decide_delivery_with_activity(&req, &cfg, false, true, in_map_ctx);
            assert!(dec.accept);
            assert!(
                !dec.defer_until_hideout,
                "expected {cat:?}/{sev:?} to break through"
            );
            assert!(dec.show_hud);
            assert!(dec.play_sound);
        }

        // AFK suppresses HUD and audio cues even for Watchlist, while still accepting into History.
        let afk_ctx = PlayerDeliveryContext {
            in_map: false,
            afk: true,
            batch_in_map: true,
            suppress_when_afk: true,
        };
        let wl = NotificationRequest::interactive(
            NotificationCategory::Watchlist,
            NotificationSeverity::Opportunity,
            "Target hit",
        );
        let afk_dec = decide_delivery_with_activity(&wl, &cfg, false, true, afk_ctx);
        assert!(afk_dec.accept);
        assert!(!afk_dec.show_hud);
        assert!(!afk_dec.play_sound);
        assert!(!afk_dec.defer_until_hideout);

        // Ephemeral user confirmations (e.g. "Settings saved.") still show in-app even if PoE is AFK.
        let eph = NotificationRequest::click_through(
            NotificationCategory::System,
            NotificationSeverity::Info,
            "Settings saved.",
        )
        .ephemeral();
        let eph_dec = decide_delivery_with_activity(&eph, &cfg, true, false, afk_ctx);
        assert!(eph_dec.show_in_app_toast);
    }

    #[test]
    fn hideout_flush_deduplicates_caps_and_picks_single_highest_tone() {
        let mut queue = VecDeque::new();
        let mk_held = |id: u64, title: &str, sev: NotificationSeverity, key: Option<&str>| {
            let mut req =
                NotificationRequest::click_through(NotificationCategory::Market, sev, title);
            if let Some(k) = key {
                req = req.with_dedupe(k, Duration::from_secs(60));
            }
            HeldNotification {
                id,
                tone_on_flush: Some(req.effective_tone()),
                request: req,
                effective_interaction: NotificationInteraction::ClickThrough,
                ttl: Some(Duration::from_secs(5)),
            }
        };

        push_held_bounded(
            &mut queue,
            mk_held(
                1,
                "Filter synced",
                NotificationSeverity::Info,
                Some("filter"),
            ),
            10,
        );
        push_held_bounded(
            &mut queue,
            mk_held(
                2,
                "Filter synced v2",
                NotificationSeverity::Info,
                Some("filter"),
            ),
            10,
        );
        push_held_bounded(
            &mut queue,
            mk_held(3, "Market swing", NotificationSeverity::Warning, None),
            10,
        );
        push_held_bounded(
            &mut queue,
            mk_held(4, "Shock spike", NotificationSeverity::Opportunity, None),
            10,
        );
        assert_eq!(queue.len(), 3);
        assert_eq!(queue[0].id, 2);

        // Flushing 3 items into max_visible=2 yields newest 1 + 1 summary card, with Warning tone.
        let held_vec: Vec<HeldNotification> = queue.into_iter().collect();
        let (items, tone) = build_hideout_flush_items(held_vec.clone(), 2, |_| None);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Shock spike");
        assert!(items[1].title.contains("+2 earlier alerts while in map"));
        assert_eq!(tone, Some(TonePreset::DoubleLow));

        // Flushing into max_visible=1 collapses into a single summary card; max_visible>=len keeps all.
        let (single_items, _) = build_hideout_flush_items(held_vec.clone(), 1, |_| None);
        assert_eq!(single_items.len(), 1);
        assert_eq!(single_items[0].title, "3 alerts while in map");

        let (all_items, _) = build_hideout_flush_items(held_vec.clone(), 5, |_| None);
        assert_eq!(all_items.len(), 3);

        // In-app flush preserves toasts when avarum-desktop is focused at hideout return.
        let (in_app, in_app_tone) = build_in_app_flush_toasts(held_vec, 2, Utc::now());
        assert_eq!(in_app.len(), 2);
        assert_eq!(in_app[0].request.title, "Shock spike");
        assert!(
            in_app[1]
                .request
                .title
                .contains("+2 earlier alerts while in map")
        );
        assert_eq!(in_app_tone, Some(TonePreset::DoubleLow));

        // Cap eviction drops oldest held entries when exceeding `cap`.
        let mut capped = VecDeque::new();
        push_held_bounded(
            &mut capped,
            mk_held(10, "A", NotificationSeverity::Info, None),
            2,
        );
        push_held_bounded(
            &mut capped,
            mk_held(11, "B", NotificationSeverity::Info, None),
            2,
        );
        push_held_bounded(
            &mut capped,
            mk_held(12, "C", NotificationSeverity::Info, None),
            2,
        );
        let ids: Vec<u64> = capped.iter().map(|h| h.id).collect();
        assert_eq!(ids, vec![11, 12]);
    }
}

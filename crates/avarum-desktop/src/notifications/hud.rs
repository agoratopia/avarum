//! Pre-warmed, always-on-top, non-focus-stealing floating notification HUD window
//! rendered directly over Borderless Windowed Path of Exile 1 & 2.
//!
//! Supports per-alert interaction modes:
//! - [`NotificationInteraction::ClickThrough`]: native `WS_EX_TRANSPARENT` click-through.
//! - [`NotificationInteraction::Interactive`]: clickable action buttons and hover-paused
//!   auto-dismiss without stealing keyboard focus (`WS_EX_NOACTIVATE`).
//! - Mixed stacks (both kinds visible simultaneously): dynamically toggles click-through
//!   based on whether the cursor lies over an interactive card's measured DOM band.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use avarum_core::Game;
use avarum_core::encounters::DropPromptMode;
use dioxus::core::Task;
use dioxus::desktop::tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use dioxus::desktop::tao::event::Event;
use dioxus::desktop::tao::monitor::MonitorHandle;
#[cfg(target_os = "windows")]
use dioxus::desktop::tao::platform::windows::WindowBuilderExtWindows;
use dioxus::desktop::tao::window::Theme;
use dioxus::desktop::{
    Config as DesktopConfig, DesktopContext, WindowBuilder, WindowCloseBehaviour, WindowEvent,
    use_window, use_wry_event_handler,
};
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use tokio::sync::{mpsc, watch};

use crate::config::{HudCorner, HudCustomPosition, NotificationCategory};
use crate::hotkey::{CursorTracker, MonitorRect, scale_logical_px};
use crate::notifications::audio::{TonePreset, play_tone};
use crate::notifications::{
    BOSS_DROP_LOG_ACTION_ID, BossDropPickerSubmission, NotificationAction, NotificationActionStyle,
    NotificationInteraction, NotificationMetric, NotificationSeverity,
};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, ItemArtTile, ItemArtWell, ItemIcon, PresenceListItem, PresencePhase,
    use_presence_list,
};

/// Returns the screen edge (`"right"`, `"left"`, or `"top"`) from which HUD cards
/// anchored to `corner` should enter and exit.
pub const fn hud_corner_edge(corner: HudCorner) -> &'static str {
    if corner.is_center_x() {
        "top"
    } else if corner.is_right() {
        "right"
    } else {
        "left"
    }
}

/// Returns the effective slide-in/slide-out animation edge for the active HUD anchor.
pub fn hud_effective_edge(corner: HudCorner, custom: Option<&HudCustomPosition>) -> &'static str {
    custom.map_or_else(|| hud_corner_edge(corner), HudCustomPosition::slide_edge)
}

/// Returns `true` when stacked HUD cards should anchor their bottom edge and expand upward.
pub const fn hud_grows_upward(corner: HudCorner, custom: Option<&HudCustomPosition>) -> bool {
    match custom {
        Some(pos) => pos.grow_upward,
        None => corner.is_bottom(),
    }
}

/// Fixed logical width of the floating notification HUD window (`px`).
pub const HUD_WIDTH: i32 = 360;
/// Safe inset margin from monitor edges in logical pixels.
pub const HUD_MARGIN: i32 = 16;
/// Minimum fitted logical height of the HUD window (`px`).
const HUD_MIN_HEIGHT: f64 = 56.0;
/// Maximum logical height of the HUD window before capping (`px`).
const HUD_MAX_HEIGHT: f64 = 540.0;
/// Estimated logical height per stacked card before DOM measurement settles.
const HUD_CARD_ESTIMATE_H: f64 = 78.0;
/// Estimated logical height of the draggable HUD placement handle card (`px`).
const HUD_REPOSITION_ESTIMATE_H: f64 = 96.0;
/// Debounce delay (`ms`) before persisting a dragged custom HUD position.
const HUD_DRAG_SAVE_DEBOUNCE_MS: u64 = 120;
/// Maximum recent committed drag positions retained to recognize out-of-order echoes.
const MAX_COMMITTED_DRAG_HISTORY: usize = 8;
/// Maximum pre-reveal wait (`ms`) for initial DOM height measurement before `set_visible(true)`.
const HUD_PRE_REVEAL_WAIT_MS: u64 = 28;
/// Auto-dismiss countdown tick interval (`ms`).
const HUD_TTL_TICK_MS: u64 = 100;
/// Cursor hit-test interval (`ms`) active **only** while a mixed stack is visible.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const MIXED_CURSOR_POLL_MS: u64 = 50;

/// One drop chip ready to render inside the floating HUD or in-app boss drop picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudBossDropOption {
    /// Canonical drop display name.
    pub item_name: String,
    /// Optional compact live price hint (for example `"42 div"`).
    pub price_label: Option<String>,
    /// Optional resolved server icon URL.
    pub icon_url: Option<String>,
}

/// One selectable boss variant inside [`HudBossDropPicker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudBossPickerVariant {
    /// Stable encounter identifier slug.
    pub encounter_id: String,
    /// Concise boss display name.
    pub boss_name: String,
    /// Single-click instant log (`SinglePick`) vs. multi-toggle + `Log` (`MultiToggle`).
    pub prompt_mode: DropPromptMode,
    /// Clickable drop chips for this variant.
    pub drops: Vec<HudBossDropOption>,
}

/// Resolved post-boss drop picker payload rendered on HUD and in-app notification cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudBossDropPicker {
    /// Game this encounter belongs to.
    pub game: Game,
    /// Active league name.
    pub league: String,
    /// Optional instance deduplication key.
    pub instance_key: Option<String>,
    /// Stable prompt deduplication key.
    pub prompt_dedupe_key: Option<String>,
    /// Monotonic prompt generation.
    pub prompt_gen: u64,
    /// Optional zone monster level reported by `Client.txt` / `LatestClient.txt`.
    pub area_level: Option<u8>,
    /// Optional elapsed encounter duration in seconds.
    pub duration_secs: Option<u32>,
    /// Primary (index 0) and any alternate encounter variants sharing this boss arena.
    pub variants: Vec<HudBossPickerVariant>,
}

/// Single notification rendered inside the floating HUD overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudNotificationItem {
    /// Process-unique notification ID.
    pub id: u64,
    /// Optional deduplication key (allows cancelling pending prompts on same-instance re-entry).
    pub dedupe_key: Option<String>,
    /// Source category label.
    pub category: NotificationCategory,
    /// Optional concise right-hand tag overriding `category.label()` on the card.
    pub tag: Option<String>,
    /// Visual severity tier.
    pub severity: NotificationSeverity,
    /// Concise primary title.
    pub title: String,
    /// Optional single-line metadata summary.
    pub summary: Option<String>,
    /// Optional right-aligned tabular figure.
    pub metric: Option<NotificationMetric>,
    /// Optional resolved server icon URL.
    pub icon_url: Option<String>,
    /// Resolved interaction mode (`ClickThrough` or `Interactive`).
    pub interaction: NotificationInteraction,
    /// Clickable action buttons (shown when `interaction == Interactive`).
    pub actions: Vec<NotificationAction>,
    /// Optional interactive post-boss drop picker rendered inside this card.
    pub boss_picker: Option<HudBossDropPicker>,
    /// Auto-dismiss duration (`None` = sticky until dismissed).
    pub ttl: Option<Duration>,
}

/// Snapshot pushed from the main `App` to the pre-warmed [`NotificationHudApp`] window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationHudState {
    /// Monotonic revision sequence forcing reactive updates.
    pub seq: u64,
    /// Configured anchor corner on the target monitor.
    pub corner: HudCorner,
    /// Optional user-dragged custom anchor overriding `corner` when present.
    pub custom_position: Option<HudCustomPosition>,
    /// When `true`, renders the interactive draggable placement handle card.
    pub reposition_mode: bool,
    /// Optional screen point `(x, y)` (for example foreground PoE window center) selecting the target monitor.
    pub anchor_point: Option<(i32, i32)>,
    /// Currently active HUD cards (oldest to newest).
    pub items: Vec<HudNotificationItem>,
    /// Optional synthesized audio cue to play upon receiving this state revision.
    pub audio_cue: Option<(TonePreset, u8)>,
}

/// User actions emitted from the floating HUD window back to the main `App`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationHudAction {
    /// Dismisses notification `id` (expired TTL or user clicked close).
    Dismiss(u64),
    /// User clicked an action button on an interactive HUD card.
    InvokeAction {
        /// Notification ID owning the clicked button.
        notification_id: u64,
        /// Action definition to execute.
        action: NotificationAction,
    },
    /// User dragged the HUD placement card to a new custom position.
    SaveCustomPosition(HudCustomPosition),
    /// User clicked Reset on the HUD placement card to restore default `MidLeft`.
    ResetPosition,
    /// User clicked Done or closed the HUD placement card.
    ExitRepositionMode,
}

/// Shared communication channels between `App` and [`NotificationHudApp`].
#[allow(clippy::struct_field_names)]
#[derive(Clone)]
pub struct NotificationHudBridge {
    /// Broadcasts the latest [`NotificationHudState`] to the HUD window.
    pub state_tx: watch::Sender<NotificationHudState>,
    /// Sends dismiss & button click events back to the main `App`.
    pub action_tx: mpsc::UnboundedSender<NotificationHudAction>,
    /// App-wide shutdown channel ensuring the hidden HUD closes cleanly on quit.
    pub shutdown_tx: watch::Sender<bool>,
}

impl NotificationHudBridge {
    /// Creates a bridge paired with its main-app action receiver.
    pub fn new(
        shutdown_tx: watch::Sender<bool>,
    ) -> (Self, mpsc::UnboundedReceiver<NotificationHudAction>) {
        let (state_tx, _) = watch::channel(NotificationHudState::default());
        let (action_tx, action_rx) = mpsc::unbounded_channel();
        (
            Self {
                state_tx,
                action_tx,
                shutdown_tx,
            },
            action_rx,
        )
    }
}

impl PartialEq for NotificationHudBridge {
    fn eq(&self, other: &Self) -> bool {
        self.state_tx.same_channel(&other.state_tx)
    }
}

/// Aggregate mouse-passthrough mode derived from the currently visible HUD items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudInteractionMode {
    /// No cards visible or every visible card is click-through (`set_ignore_cursor_events(true)`).
    AllClickThrough,
    /// Every visible card is interactive (`set_ignore_cursor_events(false)`).
    AllInteractive,
    /// Both click-through and interactive cards are visible simultaneously; cursor hit-testing
    /// toggles passthrough dynamically per card band.
    Mixed,
}

/// Classifies the currently mounted HUD entries (including exiting cards) into [`HudInteractionMode`].
///
/// Any exiting card is treated as click-through so a departing card never blocks game clicks
/// even while a sibling interactive card remains clickable.
pub fn resolve_visible_hud_interaction_mode(
    entries: &[PresenceListItem<HudNotificationItem>],
) -> HudInteractionMode {
    if entries.is_empty() {
        return HudInteractionMode::AllClickThrough;
    }
    let mut has_ct = false;
    let mut has_interactive = false;
    for entry in entries {
        if entry.phase.is_exiting()
            || entry.item.interaction == NotificationInteraction::ClickThrough
        {
            has_ct = true;
        } else {
            has_interactive = true;
        }
    }
    match (has_ct, has_interactive) {
        (true, true) => HudInteractionMode::Mixed,
        (false, true) => HudInteractionMode::AllInteractive,
        (_, false) => HudInteractionMode::AllClickThrough,
    }
}

/// Estimates initial logical HUD height across all mounted `entries` (including exiting cards)
/// so dismissing a card never clips the collapsing stack before `ResizeObserver` settles.
pub fn estimate_visible_hud_height(entries: &[PresenceListItem<HudNotificationItem>]) -> f64 {
    let items: Vec<HudNotificationItem> = entries.iter().map(|e| e.item.clone()).collect();
    estimate_hud_height(&items)
}

/// Returns `true` when physical desktop `cursor` falls inside any interactive card's
/// logical vertical `(top, bottom)` band within the HUD window.
pub fn cursor_over_interactive_band(
    cursor: (i32, i32),
    win_pos: (i32, i32),
    win_size: (u32, u32),
    scale: f64,
    interactive_bands: &[(f64, f64)],
) -> bool {
    if interactive_bands.is_empty() || win_size.0 == 0 || win_size.1 == 0 {
        return false;
    }
    let rel_x = cursor.0.saturating_sub(win_pos.0);
    let rel_y = cursor.1.saturating_sub(win_pos.1);
    #[allow(clippy::cast_possible_wrap)]
    let max_x = win_size.0 as i32;
    #[allow(clippy::cast_possible_wrap)]
    let max_y = win_size.1 as i32;
    if rel_x < 0 || rel_x >= max_x || rel_y < 0 || rel_y >= max_y {
        return false;
    }
    let logical_y = f64::from(rel_y) / scale.max(1.0);
    interactive_bands
        .iter()
        .any(|&(top, bottom)| logical_y >= top && logical_y <= bottom)
}

/// Clamped physical HUD size and usable coordinate bounds within a monitor.
struct HudMonitorBounds {
    phys_w: i32,
    phys_h: i32,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    usable_h: i32,
}

impl HudMonitorBounds {
    fn compute(content_logical_h: f64, monitor: MonitorRect, scale: f64) -> Self {
        let scale = scale.max(1.0);
        let margin = scale_logical_px(HUD_MARGIN, scale);
        let max_avail_w = monitor
            .width
            .saturating_sub(margin.saturating_mul(2))
            .max(200);
        let max_avail_h = monitor
            .height
            .saturating_sub(margin.saturating_mul(2))
            .max(100);

        let phys_w = scale_logical_px(HUD_WIDTH, scale).clamp(200, max_avail_w);
        let safe_h = if content_logical_h.is_finite() && content_logical_h > 0.0 {
            content_logical_h.clamp(HUD_MIN_HEIGHT, HUD_MAX_HEIGHT)
        } else {
            HUD_MIN_HEIGHT
        };
        #[allow(clippy::cast_possible_truncation)]
        let min_phys_h = ((HUD_MIN_HEIGHT * scale).ceil() as i32).min(max_avail_h);
        #[allow(clippy::cast_possible_truncation)]
        let phys_h = ((safe_h * scale).ceil() as i32).clamp(min_phys_h, max_avail_h);

        let min_x = monitor.x.saturating_add(margin);
        let max_x = monitor
            .x
            .saturating_add(monitor.width)
            .saturating_sub(phys_w)
            .saturating_sub(margin)
            .max(min_x);
        let min_y = monitor.y.saturating_add(margin);
        let max_y = monitor
            .y
            .saturating_add(monitor.height)
            .saturating_sub(phys_h)
            .saturating_sub(margin)
            .max(min_y);
        let usable_h = monitor
            .height
            .saturating_sub(margin.saturating_mul(2))
            .max(1);

        Self {
            phys_w,
            phys_h,
            min_x,
            max_x,
            min_y,
            max_y,
            usable_h,
        }
    }
}

/// Computes the physical `(x, y, width, height)` for the notification HUD anchored
/// to `corner` inside `monitor` at DPI `scale`.
///
/// Bottom corners (`BottomRight`, `BottomLeft`) anchor their bottom edge so stacked
/// notifications grow smoothly upward without clipping off-screen.
pub fn compute_hud_rect(
    corner: HudCorner,
    content_logical_h: f64,
    monitor: MonitorRect,
    scale: f64,
) -> (i32, i32, u32, u32) {
    let b = HudMonitorBounds::compute(content_logical_h, monitor, scale);
    let x = if corner.is_center_x() {
        monitor
            .x
            .saturating_add(monitor.width.saturating_sub(b.phys_w) / 2)
            .clamp(b.min_x, b.max_x)
    } else if corner.is_right() {
        b.max_x
    } else {
        b.min_x
    };

    let y = if corner.is_bottom() {
        b.max_y
    } else if corner.is_mid_y() {
        // Anchor ~30% down from monitor top so MidLeft/MidRight clear the corner minimap,
        // top-left buffs, and bottom globes while keeping stacked cards vertically steady.
        let mid_offset = i32::try_from((i64::from(monitor.height) * 30) / 100).unwrap_or(0);
        monitor.y.saturating_add(mid_offset).clamp(b.min_y, b.max_y)
    } else {
        b.min_y
    };

    #[allow(clippy::cast_sign_loss)]
    (x, y, b.phys_w as u32, b.phys_h as u32)
}

/// Computes the physical `(x, y, width, height)` for the notification HUD using
/// `custom` when present, clamping safely inside `monitor` margins at DPI `scale`,
/// or falling back to [`compute_hud_rect`] for preset `corner` placement.
pub fn compute_hud_rect_for_position(
    corner: HudCorner,
    custom: Option<&HudCustomPosition>,
    content_logical_h: f64,
    monitor: MonitorRect,
    scale: f64,
) -> (i32, i32, u32, u32) {
    let Some(raw) = custom else {
        return compute_hud_rect(corner, content_logical_h, monitor, scale);
    };
    let pos = raw.clone().normalized();
    let b = HudMonitorBounds::compute(content_logical_h, monitor, scale);

    let span_x = b.max_x.saturating_sub(b.min_x);
    #[allow(clippy::cast_possible_truncation)]
    let x = b
        .min_x
        .saturating_add((pos.x * f64::from(span_x)).round() as i32)
        .clamp(b.min_x, b.max_x);

    #[allow(clippy::cast_possible_truncation)]
    let y = if pos.grow_upward {
        let target_bottom = b
            .min_y
            .saturating_add((pos.y * f64::from(b.usable_h)).round() as i32);
        target_bottom
            .saturating_sub(b.phys_h)
            .clamp(b.min_y, b.max_y)
    } else {
        b.min_y
            .saturating_add((pos.y * f64::from(b.usable_h)).round() as i32)
            .clamp(b.min_y, b.max_y)
    };

    #[allow(clippy::cast_sign_loss)]
    (x, y, b.phys_w as u32, b.phys_h as u32)
}

/// Converts a dragged HUD physical window rectangle inside `monitor` (at DPI `scale`)
/// into a DPI-independent normalized [`HudCustomPosition`].
///
/// Windows dropped in the lower half of `monitor` record `grow_upward = true` and
/// anchor their bottom edge so stacked notifications expand upward without clipping.
pub fn custom_position_from_window_rect(
    win_pos: (i32, i32),
    win_size: (u32, u32),
    monitor: MonitorRect,
    scale: f64,
    monitor_name: Option<String>,
) -> HudCustomPosition {
    let scale = scale.max(1.0);
    let margin = scale_logical_px(HUD_MARGIN, scale);
    #[allow(clippy::cast_possible_wrap)]
    let phys_w = (win_size.0 as i32).max(1);
    #[allow(clippy::cast_possible_wrap)]
    let phys_h = (win_size.1 as i32).max(1);

    let min_x = monitor.x.saturating_add(margin);
    let max_x = monitor
        .x
        .saturating_add(monitor.width)
        .saturating_sub(phys_w)
        .saturating_sub(margin)
        .max(min_x);
    let span_x = max_x.saturating_sub(min_x);
    let x = if span_x > 0 {
        f64::from(win_pos.0.clamp(min_x, max_x).saturating_sub(min_x)) / f64::from(span_x)
    } else {
        0.0
    };

    let min_y = monitor.y.saturating_add(margin);
    let max_y = monitor
        .y
        .saturating_add(monitor.height)
        .saturating_sub(phys_h)
        .saturating_sub(margin)
        .max(min_y);
    let clamped_y = win_pos.1.clamp(min_y, max_y);
    let usable_h = monitor
        .height
        .saturating_sub(margin.saturating_mul(2))
        .max(1);

    let center_y = clamped_y.saturating_add(phys_h / 2);
    let monitor_mid_y = monitor.y.saturating_add(monitor.height / 2);
    let grow_upward = center_y > monitor_mid_y;
    let y = if grow_upward {
        let bottom = clamped_y.saturating_add(phys_h);
        f64::from(bottom.saturating_sub(min_y)) / f64::from(usable_h)
    } else {
        f64::from(clamped_y.saturating_sub(min_y)) / f64::from(usable_h)
    };

    HudCustomPosition {
        x,
        y,
        grow_upward,
        monitor_name,
        monitor_origin: Some((monitor.x, monitor.y)),
    }
    .normalized()
}

/// Selects the target monitor index from available displays, preferring a saved
/// custom position's monitor (by OS name, then physical origin) before falling back
/// to `anchor_point`, `primary_idx`, or index `0`.
pub fn resolve_hud_monitor_index(
    monitors: &[(Option<&str>, MonitorRect)],
    custom: Option<&HudCustomPosition>,
    anchor_point: Option<(i32, i32)>,
    primary_idx: Option<usize>,
) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }
    if let Some(pos) = custom {
        if let Some(saved_name) = pos.monitor_name.as_deref().filter(|s| !s.is_empty())
            && let Some(idx) = monitors
                .iter()
                .position(|(name, _)| *name == Some(saved_name))
        {
            return Some(idx);
        }
        if let Some(saved_origin) = pos.monitor_origin
            && let Some(idx) = monitors
                .iter()
                .position(|(_, rect)| (rect.x, rect.y) == saved_origin)
        {
            return Some(idx);
        }
    }
    let rects: Vec<MonitorRect> = monitors.iter().map(|(_, r)| *r).collect();
    anchor_point
        .and_then(|pt| rects.iter().position(|m| m.contains(pt)))
        .or(primary_idx.filter(|&i| i < monitors.len()))
        .or(Some(0))
}

/// Returns `true` when an incoming reposition-mode state revision should leave
/// the dragged HUD window untouched rather than snapping `outer_position`.
///
/// Covers both items-only background updates (where neither `corner` nor
/// `custom_position` changed) and delayed / out-of-order echoes of positions
/// committed by an active drag session.
pub fn should_skip_reposition_snap(
    corner: HudCorner,
    custom_position: Option<&HudCustomPosition>,
    last_applied: Option<&(HudCorner, Option<HudCustomPosition>)>,
    has_pending_drag: bool,
    committed_drags: &VecDeque<HudCustomPosition>,
) -> bool {
    if last_applied.is_some_and(|(c, p)| *c == corner && p.as_ref() == custom_position) {
        return true;
    }
    custom_position
        .is_some_and(|pos| has_pending_drag || committed_drags.iter().any(|saved| saved == pos))
}

fn record_committed_drag(history: &RefCell<VecDeque<HudCustomPosition>>, pos: HudCustomPosition) {
    let mut guard = history.borrow_mut();
    guard.push_back(pos);
    while guard.len() > MAX_COMMITTED_DRAG_HISTORY {
        guard.pop_front();
    }
}

fn expected_reposition_phys_size(measured: Option<(u64, f64)>, seq: u64, scale: f64) -> (u32, u32) {
    let scale = scale.max(1.0);
    let logical_h = measured
        .filter(|(s, _)| *s == seq)
        .map_or(HUD_REPOSITION_ESTIMATE_H, |(_, h)| h)
        .clamp(HUD_MIN_HEIGHT, HUD_MAX_HEIGHT);
    let nw = scale_logical_px(HUD_WIDTH, scale).max(200);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let nh = ((logical_h * scale).ceil() as u32).max(56);
    #[allow(clippy::cast_sign_loss)]
    (nw as u32, nh)
}

/// Estimates initial logical HUD height before `ResizeObserver` reports exact bounds.
fn estimate_hud_height(items: &[HudNotificationItem]) -> f64 {
    if items.is_empty() {
        return HUD_MIN_HEIGHT;
    }
    #[allow(clippy::cast_precision_loss)]
    let est = items
        .iter()
        .map(|item| {
            let base = if item.summary.is_some() { 68.0 } else { 52.0 };
            let picker = if item.interaction == NotificationInteraction::Interactive
                && let Some(ref p) = item.boss_picker
            {
                let drop_rows = p.variants.first().map_or(0, |v| v.drops.len().div_ceil(2));
                let variant_h = if p.variants.len() > 1 { 32.0 } else { 0.0 };
                variant_h + (drop_rows as f64) * 56.0 + 44.0
            } else {
                0.0
            };
            let actions = if item.interaction == NotificationInteraction::Interactive
                && !item.actions.is_empty()
            {
                34.0
            } else {
                0.0
            };
            base + picker + actions
        })
        .sum::<f64>()
        + (items.len().saturating_sub(1) as f64) * 6.0
        + 12.0;
    est.max(HUD_CARD_ESTIMATE_H)
        .clamp(HUD_MIN_HEIGHT, HUD_MAX_HEIGHT)
}

/// Builds the frameless, always-on-top, non-focusable (`WS_EX_NOACTIVATE`),
/// hidden-at-launch `tao` [`WindowBuilder`] for the floating notification HUD.
pub fn build_hud_window_builder() -> WindowBuilder {
    let builder = WindowBuilder::new()
        .with_title("Avarum notifications")
        .with_inner_size(LogicalSize::new(f64::from(HUD_WIDTH), 120.0))
        .with_visible(false)
        .with_focused(false)
        .with_focusable(false)
        .with_decorations(false)
        .with_always_on_top(true)
        .with_resizable(false)
        .with_theme(Some(Theme::Dark));

    #[cfg(target_os = "windows")]
    let builder = builder
        .with_skip_taskbar(true)
        .with_undecorated_shadow(true);

    builder
}

/// Builds the Dioxus [`DesktopConfig`] for the pre-warmed notification HUD window.
pub fn build_hud_config(stylesheet: &str) -> DesktopConfig {
    let cfg = crate::ui::chrome::harden_desktop_config(
        DesktopConfig::new()
            .with_window(build_hud_window_builder())
            .with_background_color((18, 17, 16, 255))
            .with_close_behaviour(WindowCloseBehaviour::WindowHides)
            .with_tray_icon_show_window_on_click(false)
            .with_custom_head(crate::ui::chrome::custom_head_html(stylesheet)),
    );

    #[cfg(target_os = "windows")]
    let cfg = cfg
        .with_windows_browser_args(crate::ui::chrome::WINDOWS_WEBVIEW_BROWSER_ARGS)
        .with_on_window(|win, _| {
            win.set_outer_position(PhysicalPosition::new(-32_000, -32_000));
            let _ = win.set_ignore_cursor_events(true);
        });

    #[cfg(not(target_os = "macos"))]
    let cfg = cfg.with_menu(None);

    cfg
}

/// Closes the pre-warmed notification HUD window cleanly on application exit.
pub fn close_hud_window(hud_win: Option<&DesktopContext>) {
    if let Some(win) = hud_win {
        win.set_close_behavior(WindowCloseBehaviour::WindowCloses);
        win.close();
    }
}

fn monitor_handle_to_rect(m: &MonitorHandle) -> MonitorRect {
    let pos = m.position();
    let sz = m.size();
    #[allow(clippy::cast_possible_wrap)]
    MonitorRect {
        x: pos.x,
        y: pos.y,
        width: sz.width as i32,
        height: sz.height as i32,
    }
}

fn monitor_info_at_index(
    win: &DesktopContext,
    handles: &[MonitorHandle],
    rects: &[MonitorRect],
    idx: Option<usize>,
) -> (MonitorRect, f64, Option<String>) {
    let monitor = idx
        .and_then(|i| rects.get(i).copied())
        .unwrap_or(MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
    let scale = idx
        .and_then(|i| handles.get(i))
        .map_or_else(|| win.scale_factor(), MonitorHandle::scale_factor)
        .max(1.0);
    let name = idx
        .and_then(|i| handles.get(i))
        .and_then(MonitorHandle::name);
    (monitor, scale, name)
}

fn resolve_target_monitor(
    win: &DesktopContext,
    custom: Option<&HudCustomPosition>,
    anchor_point: Option<(i32, i32)>,
) -> (MonitorRect, f64) {
    let handles: Vec<_> = win.available_monitors().collect();
    let names: Vec<Option<String>> = handles.iter().map(MonitorHandle::name).collect();
    let rects: Vec<MonitorRect> = handles.iter().map(monitor_handle_to_rect).collect();
    let entries: Vec<(Option<&str>, MonitorRect)> = names
        .iter()
        .zip(rects.iter().copied())
        .map(|(n, r)| (n.as_deref(), r))
        .collect();
    let primary_idx = win.primary_monitor().and_then(|pm| {
        let pr = monitor_handle_to_rect(&pm);
        rects.iter().position(|&r| r == pr)
    });
    let target_idx = resolve_hud_monitor_index(&entries, custom, anchor_point, primary_idx);
    let (monitor, scale, _) = monitor_info_at_index(win, &handles, &rects, target_idx);
    (monitor, scale)
}

fn resolve_monitor_for_window_rect(
    win: &DesktopContext,
    win_pos: (i32, i32),
    win_size: (u32, u32),
) -> (MonitorRect, f64, Option<String>) {
    let handles: Vec<_> = win.available_monitors().collect();
    let rects: Vec<MonitorRect> = handles.iter().map(monitor_handle_to_rect).collect();
    #[allow(clippy::cast_possible_wrap)]
    let center = (
        win_pos.0.saturating_add((win_size.0 as i32) / 2),
        win_pos.1.saturating_add((win_size.1 as i32) / 2),
    );
    let idx = rects
        .iter()
        .position(|m| m.contains(center))
        .or_else(|| {
            win.current_monitor().and_then(|cm| {
                let cr = monitor_handle_to_rect(&cm);
                rects.iter().position(|&r| r == cr)
            })
        })
        .or_else(|| (!rects.is_empty()).then_some(0));
    monitor_info_at_index(win, &handles, &rects, idx)
}

/// Props passed into the secondary pre-warmed [`NotificationHudApp`] `VirtualDom`.
#[derive(Props, Clone, PartialEq)]
pub struct NotificationHudAppProps {
    /// Shared bridge connecting the HUD window to the main `App`.
    pub bridge: NotificationHudBridge,
}

/// Compact interactive boss-drop picker shared between the floating HUD card
/// and the in-app notification toast card.
#[component]
pub fn BossDropPickerSection(
    notification_id: u64,
    picker: HudBossDropPicker,
    disabled: bool,
    #[props(default = false)] wide: bool,
    onaction: EventHandler<(u64, NotificationAction)>,
    ondismiss: EventHandler<u64>,
) -> Element {
    let mut variant_idx = use_signal(|| 0usize);
    let mut selected_drops = use_signal(Vec::<String>::new);

    let variants = &picker.variants;
    let cur_idx = (*variant_idx.read()).min(variants.len().saturating_sub(1));
    let Some(active) = variants.get(cur_idx).cloned() else {
        return rsx! {};
    };
    let is_single = active.prompt_mode == DropPromptMode::SinglePick;
    let game = picker.game;
    let league = picker.league.clone();
    let instance_key = picker.instance_key.clone();
    let prompt_dedupe_key = picker.prompt_dedupe_key.clone();
    let prompt_gen = picker.prompt_gen;
    let area_level = picker.area_level;
    let duration_secs = picker.duration_secs;

    let emit_submit = move |enc_id: String, boss_name: String, drops: Vec<String>| {
        let payload = BossDropPickerSubmission {
            game,
            league: league.clone(),
            encounter_id: enc_id,
            boss_name,
            drops,
            instance_key: instance_key.clone(),
            prompt_dedupe_key: prompt_dedupe_key.clone(),
            prompt_gen,
            area_level,
            duration_secs,
        };
        if let Ok(json) = serde_json::to_string(&payload) {
            onaction.call((
                notification_id,
                NotificationAction::callback(
                    BOSS_DROP_LOG_ACTION_ID,
                    "Log",
                    json,
                    NotificationActionStyle::Primary,
                )
                .with_dismiss_on_click(false),
            ));
        }
    };

    let enc_for_nothing = active.encounter_id.clone();
    let name_for_nothing = active.boss_name.clone();
    let emit_nothing = emit_submit.clone();

    let enc_for_log = active.encounter_id.clone();
    let name_for_log = active.boss_name.clone();
    let emit_log = emit_submit.clone();
    let sel_count = selected_drops.read().len();

    rsx! {
        div { class: "mt-2 space-y-2 border-t border-line pt-2",
            if variants.len() > 1 {
                div {
                    class: "seg inline-flex max-w-full",
                    role: "group",
                    aria_label: "Boss encounter variant",
                    for (idx, var) in variants.iter().enumerate() {
                        {
                            let pressed = idx == cur_idx;
                            rsx! {
                                button {
                                    key: "{var.encounter_id}",
                                    r#type: "button",
                                    disabled,
                                    class: "seg-btn truncate px-2 text-xs",
                                    aria_pressed: pressed.to_string(),
                                    onclick: move |_| {
                                        if !disabled && *variant_idx.peek() != idx {
                                            variant_idx.set(idx);
                                            selected_drops.set(Vec::new());
                                        }
                                    },
                                    "{var.boss_name}"
                                }
                            }
                        }
                    }
                }
            }

            div {
                class: if wide {
                    "grid grid-cols-2 gap-2 sm:grid-cols-3"
                } else {
                    "grid grid-cols-2 gap-1.5"
                },
                for drop in active.drops.iter().cloned() {
                    {
                        let item_name = drop.item_name.clone();
                        let is_selected = !is_single
                            && selected_drops
                                .read()
                                .iter()
                                .any(|s| s.eq_ignore_ascii_case(&item_name));
                        let art_px: u32 = if wide { 40 } else { 36 };
                        let enc_click = active.encounter_id.clone();
                        let boss_click = active.boss_name.clone();
                        let name_click = item_name.clone();
                        let emit_click = emit_submit.clone();
                        rsx! {
                            ItemArtTile {
                                key: "{item_name}",
                                name: item_name.clone(),
                                price_label: drop.price_label.clone(),
                                icon_src: drop.icon_url.clone(),
                                art_size: art_px,
                                selected: is_selected,
                                multi_select: !is_single,
                                disabled,
                                onclick: move |()| {
                                    if is_single {
                                        emit_click(
                                            enc_click.clone(),
                                            boss_click.clone(),
                                            vec![name_click.clone()],
                                        );
                                    } else {
                                        let mut cur = selected_drops.write();
                                        if let Some(pos) = cur
                                            .iter()
                                            .position(|s| s.eq_ignore_ascii_case(&name_click))
                                        {
                                            cur.remove(pos);
                                        } else {
                                            cur.push(name_click.clone());
                                        }
                                    }
                                },
                            }
                        }
                    }
                }
            }

            div { class: "flex items-center justify-between gap-1.5 pt-0.5",
                div { class: "flex items-center gap-1.5",
                    if !is_single {
                        button {
                            r#type: "button",
                            disabled,
                            class: "btn-bronze btn-sm",
                            onclick: move |_| {
                                if !disabled {
                                    let chosen = selected_drops.peek().clone();
                                    emit_log(enc_for_log.clone(), name_for_log.clone(), chosen);
                                }
                            },
                            if sel_count > 0 {
                                "Log ({sel_count})"
                            } else {
                                "Log Nothing"
                            }
                        }
                    } else {
                        button {
                            r#type: "button",
                            disabled,
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                if !disabled {
                                    emit_nothing(
                                        enc_for_nothing.clone(),
                                        name_for_nothing.clone(),
                                        Vec::new(),
                                    );
                                }
                            },
                            "Nothing"
                        }
                    }
                }
                button {
                    r#type: "button",
                    disabled,
                    class: "btn-ghost btn-sm",
                    title: "Dismiss without logging this run",
                    onclick: move |_| {
                        if !disabled {
                            ondismiss.call(notification_id);
                        }
                    },
                    "Skip"
                }
            }
        }
    }
}

#[component]
fn HudCard(
    item: HudNotificationItem,
    phase: PresencePhase,
    edge: &'static str,
    ignore_cursor: Signal<bool>,
    ondismiss: EventHandler<u64>,
    onaction: EventHandler<(u64, NotificationAction)>,
) -> Element {
    let id = item.id;
    let ttl = item.ttl;
    let exiting = phase.is_exiting();
    let interactive = !exiting && item.interaction == NotificationInteraction::Interactive;
    let mut hovered = use_signal(|| false);
    let mut exiting_sig = use_signal(|| exiting);
    if *exiting_sig.peek() != exiting {
        exiting_sig.set(exiting);
    }

    // Clear `hovered` whenever click-through re-engages (WebView2 may not deliver
    // `onmouseleave` once `WS_EX_TRANSPARENT` is re-applied).
    use_effect(move || {
        if ignore_cursor() && *hovered.peek() {
            hovered.set(false);
        }
    });

    use_future(move || async move {
        let Some(dur) = ttl else {
            return;
        };
        let target_ms = u64::try_from(dur.as_millis()).unwrap_or(u64::MAX);
        let mut elapsed_ms = 0u64;
        while elapsed_ms < target_ms {
            tokio::time::sleep(Duration::from_millis(HUD_TTL_TICK_MS)).await;
            if *exiting_sig.peek() {
                return;
            }
            let paused = interactive && *hovered.peek() && !*ignore_cursor.peek();
            if !paused {
                elapsed_ms = elapsed_ms.saturating_add(HUD_TTL_TICK_MS);
            }
        }
        if !*exiting_sig.peek() {
            ondismiss.call(id);
        }
    });

    let border_cls = item.severity.border_class();
    let icon_cls = item.severity.icon_class();
    let sev_glyph = item.severity.glyph();
    let sev_slug = item.severity.slug();
    let tag_label = item
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| item.category.label());
    let show_controls = item.interaction == NotificationInteraction::Interactive;

    rsx! {
        div {
            class: "notif-slot",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "notif-slot-inner",
                div { class: "pb-1.5",
                    article {
                        class: "notif-card notif-enter rounded-sm border bg-raised px-3 py-2.5 {border_cls}",
                        "data-notif-id": "{id}",
                        "data-severity": "{sev_slug}",
                        "data-notif-interactive": interactive.to_string(),
                        "data-edge": "{edge}",
                        "data-state": phase.data_state(),
                        onmouseenter: move |_| {
                            if interactive {
                                hovered.set(true);
                            }
                        },
                        onmouseleave: move |_| {
                            if interactive {
                                hovered.set(false);
                            }
                        },

                        // Primary row: severity glyph or boss crest + title + tabular metric + dismiss
                        div { class: "flex items-start gap-2",
                            if item.boss_picker.is_some() {
                                ItemArtWell {
                                    src: item.icon_url.clone(),
                                    size: 28,
                                    unique: false,
                                    lazy: false,
                                }
                            } else {
                                span {
                                    class: "mt-0.5 shrink-0 {icon_cls}",
                                    title: "{item.severity.label()}",
                                    Glyph { kind: sev_glyph, size: 14 }
                                }
                                if let Some(ref src) = item.icon_url {
                                    ItemIcon {
                                        src: src.clone(),
                                        size: 18,
                                        lazy: false,
                                        class: "mt-0.5 h-[18px] w-[18px]".to_owned(),
                                    }
                                }
                            }
                            div { class: "min-w-0 flex-1",
                                div { class: "flex items-baseline justify-between gap-2",
                                    span { class: "font-nums min-w-0 truncate text-[13px] font-medium leading-[18px] text-value",
                                        "{item.title}"
                                    }
                                    if let Some(ref metric) = item.metric {
                                        span { class: "nums shrink-0 text-[13px] font-medium leading-[18px] {metric.tone.text_class()}",
                                            "{metric.value}"
                                        }
                                    }
                                }
                                div { class: "mt-0.5 flex items-center justify-between gap-2",
                                    if let Some(ref summary) = item.summary {
                                        span { class: "font-nums min-w-0 truncate text-xs leading-4 text-muted",
                                            "{summary}"
                                        }
                                    } else {
                                        span { class: "flex-1" }
                                    }
                                    span { class: "font-nums shrink-0 text-[11px] font-medium uppercase tracking-[0.05em] text-faint",
                                        "{tag_label}"
                                    }
                                }
                            }
                            if show_controls {
                                crate::ui::primitives::CloseButton {
                                    disabled: exiting,
                                    class: "-mr-1 -mt-0.5".to_owned(),
                                    aria_label: "Dismiss notification".to_owned(),
                                    title: Some("Dismiss".to_owned()),
                                    onclick: move |_| {
                                        if !*exiting_sig.peek() {
                                            ondismiss.call(id);
                                        }
                                    },
                                }
                            }
                        }

                        if show_controls && let Some(picker) = item.boss_picker {
                            BossDropPickerSection {
                                notification_id: id,
                                picker,
                                disabled: exiting,
                                onaction,
                                ondismiss,
                            }
                        } else if show_controls && !item.actions.is_empty() {
                            div { class: "mt-2 flex flex-wrap items-center gap-1.5 pl-5",
                                for action in item.actions {
                                    {
                                        let act_clone = action.clone();
                                        let btn_cls = match action.style {
                                            NotificationActionStyle::Primary => "btn-bronze btn-sm",
                                            NotificationActionStyle::Secondary => "btn-ghost btn-sm",
                                        };
                                        rsx! {
                                            button {
                                                key: "{action.id}",
                                                r#type: "button",
                                                disabled: exiting,
                                                class: "{btn_cls}",
                                                onclick: move |_| {
                                                    if !*exiting_sig.peek() {
                                                        onaction.call((id, act_clone.clone()));
                                                    }
                                                },
                                                "{action.label}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Draggable placement handle rendered inside the floating HUD while Settings
/// reposition mode is active.
#[component]
fn HudRepositionCard(
    corner: HudCorner,
    active_custom: Option<HudCustomPosition>,
    ondrag: EventHandler<()>,
    ondone: EventHandler<()>,
    onreset: EventHandler<()>,
) -> Element {
    let grows_up = hud_grows_upward(corner, active_custom.as_ref());
    let can_reset = active_custom.is_some() || corner != HudCorner::default();
    let coord_label = active_custom.as_ref().map_or_else(
        || corner.label().to_owned(),
        |p| format!("{}%, {}%", p.x_pct(), p.y_pct()),
    );
    let growth_tip = if grows_up {
        "Cards stack upward"
    } else {
        "Cards stack downward"
    };

    rsx! {
        div { class: "pb-1.5",
            article {
                class: "notif-card hud-reposition-card rounded-sm border border-bronze-edge bg-raised px-3 py-2.5 select-none",
                "data-notif-interactive": "true",
                onmousedown: move |ev| {
                    if ev.trigger_button() == Some(MouseButton::Primary) {
                        ondrag.call(());
                    }
                },
                div { class: "flex items-center gap-2",
                    span {
                        class: "shrink-0 text-bronze-hi",
                        title: "Drag anywhere to move HUD",
                        Glyph { kind: GlyphKind::Move, size: 14 }
                    }
                    span { class: "font-nums min-w-0 flex-1 truncate text-[13px] font-medium leading-[18px] text-value",
                        "HUD Position"
                    }
                    span {
                        class: "nums inline-flex shrink-0 items-center gap-1 text-xs leading-4 text-muted",
                        title: "{growth_tip}",
                        Glyph {
                            kind: if grows_up { GlyphKind::ArrowUp } else { GlyphKind::ArrowDown },
                            size: 11,
                        }
                        "{coord_label}"
                    }
                    div {
                        class: "shrink-0",
                        onmousedown: move |ev| ev.stop_propagation(),
                        crate::ui::primitives::CloseButton {
                            class: "-mr-1".to_owned(),
                            aria_label: "Finish repositioning HUD".to_owned(),
                            title: Some("Done".to_owned()),
                            onclick: move |_| ondone.call(()),
                        }
                    }
                }
                div {
                    class: "mt-2 flex items-center gap-1.5 pl-5",
                    onmousedown: move |ev| ev.stop_propagation(),
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm",
                        onclick: move |_| ondone.call(()),
                        Glyph { kind: GlyphKind::Check, size: 12 }
                        span { "Done" }
                    }
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        disabled: !can_reset,
                        title: "Reset HUD position to Mid Left",
                        onclick: move |_| onreset.call(()),
                        Glyph { kind: GlyphKind::Refresh, size: 12 }
                        span { "Reset" }
                    }
                }
            }
        }
    }
}

/// Root Dioxus component rendered inside the pre-warmed floating notification HUD.
#[allow(clippy::too_many_lines)]
#[component]
pub fn NotificationHudApp(props: NotificationHudAppProps) -> Element {
    let hud_win = use_window();
    let bridge = props.bridge.clone();

    let mut state = use_signal(|| bridge.state_tx.borrow().clone());
    let last_played_seq = use_hook(|| Rc::new(Cell::new(0u64)));
    let last_shown_seq = use_hook(|| Rc::new(Cell::new(0u64)));
    let measured_h = use_hook(|| Rc::new(Cell::new(Option::<(u64, f64)>::None)));
    let measured_tx = use_hook(|| watch::channel(Option::<(u64, f64)>::None).0);
    let interactive_bands = use_hook(|| Rc::new(RefCell::new((0u64, Vec::<(f64, f64)>::new()))));
    let last_ignore_cursor = use_hook(|| Rc::new(Cell::new(true)));
    let mut ignore_cursor_sig = use_signal(|| true);
    let mut reveal_task = use_signal(|| Option::<Task>::None);
    let mut mixed_poll_task = use_signal(|| Option::<Task>::None);
    let user_drag_active = use_hook(|| Rc::new(Cell::new(false)));
    let mut live_drag_pos = use_signal(|| Option::<HudCustomPosition>::None);
    let pending_drag_save = use_hook(|| Rc::new(RefCell::new(Option::<HudCustomPosition>::None)));
    let committed_drags = use_hook(|| Rc::new(RefCell::new(VecDeque::<HudCustomPosition>::new())));
    let last_applied_anchor = use_hook(|| {
        Rc::new(RefCell::new(
            Option::<(HudCorner, Option<HudCustomPosition>)>::None,
        ))
    });
    let mut drag_save_task = use_signal(|| Option::<Task>::None);

    // Ensure the pre-warmed HUD starts hidden and non-interactive on mount.
    let win_init = hud_win.clone();
    use_hook(move || {
        win_init.set_visible(false);
        let _ = win_init.set_ignore_cursor_events(true);
    });

    // Observe native window moves and DPI changes while dragging in reposition mode.
    let hud_id = hud_win.id();
    let win_for_wry = hud_win.clone();
    let drag_active_wry = Rc::clone(&user_drag_active);
    let pending_save_wry = Rc::clone(&pending_drag_save);
    let committed_drags_wry = Rc::clone(&committed_drags);
    let measured_wry = Rc::clone(&measured_h);
    let action_tx_wry = bridge.action_tx.clone();
    use_wry_event_handler(move |event, _| {
        if let Event::WindowEvent {
            window_id, event, ..
        } = event
            && *window_id == hud_id
        {
            match event {
                WindowEvent::Moved(new_pos)
                    if state.peek().reposition_mode
                        && win_for_wry.is_visible()
                        && drag_active_wry.get() =>
                {
                    let sz = win_for_wry.inner_size();
                    let (mon, scale, mon_name) = resolve_monitor_for_window_rect(
                        &win_for_wry,
                        (new_pos.x, new_pos.y),
                        (sz.width, sz.height),
                    );
                    let target_sz =
                        expected_reposition_phys_size(measured_wry.get(), state.peek().seq, scale);
                    let pos = custom_position_from_window_rect(
                        (new_pos.x, new_pos.y),
                        target_sz,
                        mon,
                        scale,
                        mon_name,
                    );
                    live_drag_pos.set(Some(pos.clone()));
                    *pending_save_wry.borrow_mut() = Some(pos);
                    if let Some(prev) = drag_save_task.write().take() {
                        prev.cancel();
                    }
                    let pending_async = Rc::clone(&pending_save_wry);
                    let committed_async = Rc::clone(&committed_drags_wry);
                    let tx = action_tx_wry.clone();
                    let task = spawn(async move {
                        tokio::time::sleep(Duration::from_millis(HUD_DRAG_SAVE_DEBOUNCE_MS)).await;
                        if let Some(saved) = pending_async.borrow_mut().take() {
                            record_committed_drag(&committed_async, saved.clone());
                            let _ = tx.send(NotificationHudAction::SaveCustomPosition(saved));
                        }
                    });
                    drag_save_task.set(Some(task));
                }
                WindowEvent::ScaleFactorChanged { scale_factor, .. }
                    if state.peek().reposition_mode && win_for_wry.is_visible() =>
                {
                    let next_scale = scale_factor.max(1.0);
                    let (nw, nh) = expected_reposition_phys_size(
                        measured_wry.get(),
                        state.peek().seq,
                        next_scale,
                    );
                    win_for_wry.set_inner_size(PhysicalSize::new(nw, nh));
                    if drag_active_wry.get()
                        && let Ok(cur_pos) = win_for_wry.outer_position()
                    {
                        let (mon, _, mon_name) = resolve_monitor_for_window_rect(
                            &win_for_wry,
                            (cur_pos.x, cur_pos.y),
                            (nw, nh),
                        );
                        let pos = custom_position_from_window_rect(
                            (cur_pos.x, cur_pos.y),
                            (nw, nh),
                            mon,
                            next_scale,
                            mon_name,
                        );
                        live_drag_pos.set(Some(pos.clone()));
                        *pending_save_wry.borrow_mut() = Some(pos);
                        if let Some(prev) = drag_save_task.write().take() {
                            prev.cancel();
                        }
                        let pending_async = Rc::clone(&pending_save_wry);
                        let committed_async = Rc::clone(&committed_drags_wry);
                        let tx = action_tx_wry.clone();
                        let task = spawn(async move {
                            tokio::time::sleep(Duration::from_millis(HUD_DRAG_SAVE_DEBOUNCE_MS))
                                .await;
                            if let Some(saved) = pending_async.borrow_mut().take() {
                                record_committed_drag(&committed_async, saved.clone());
                                let _ = tx.send(NotificationHudAction::SaveCustomPosition(saved));
                            }
                        });
                        drag_save_task.set(Some(task));
                    }
                }
                _ => {}
            }
        }
    });

    // Close cleanly whenever app shutdown is signaled.
    let win_sd = hud_win.clone();
    let shutdown_sub = bridge.shutdown_tx.clone();
    use_future(move || {
        let mut rx = shutdown_sub.subscribe();
        let win = win_sd.clone();
        async move {
            if *rx.borrow() {
                close_hud_window(Some(&win));
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    close_hud_window(Some(&win));
                    return;
                }
            }
        }
    });

    // Subscribe to HUD state updates from the main `App`, also playing any initial
    // audio cue that arrived during cold WebView2 pre-warm before mount.
    let state_tx_sub = bridge.state_tx.clone();
    let played_seq_sub = Rc::clone(&last_played_seq);
    use_future(move || {
        let mut rx = state_tx_sub.subscribe();
        let played = Rc::clone(&played_seq_sub);
        async move {
            let initial = rx.borrow().clone();
            if let Some((tone, vol)) = initial.audio_cue
                && initial.seq != played.get()
            {
                played.set(initial.seq);
                play_tone(tone, vol);
            }
            if initial.seq != state.peek().seq {
                state.set(initial);
            }
            while rx.changed().await.is_ok() {
                let next = rx.borrow().clone();
                if let Some((tone, vol)) = next.audio_cue
                    && next.seq != played.get()
                {
                    played.set(next.seq);
                    play_tone(tone, vol);
                }
                state.set(next);
            }
        }
    });

    // Continuous DOM ResizeObserver + interactive card vertical band reporter.
    let measured_for_obs = Rc::clone(&measured_h);
    let measured_tx_for_obs = measured_tx.clone();
    let bands_for_obs = Rc::clone(&interactive_bands);
    let drag_active_obs = Rc::clone(&user_drag_active);
    let win_for_obs = hud_win.clone();
    use_future(move || {
        let m_cell = Rc::clone(&measured_for_obs);
        let m_tx = measured_tx_for_obs.clone();
        let bands = Rc::clone(&bands_for_obs);
        let drag_active = Rc::clone(&drag_active_obs);
        let win = win_for_obs.clone();
        async move {
            let mut eval = dioxus::document::eval(
                r#"
                if (window.__poeHudRoCleanup) window.__poeHudRoCleanup();
                let rafId = 0;
                let lastSentKey = "";
                const send = () => {
                    rafId = 0;
                    const root = document.getElementById('poe-notif-hud-root');
                    if (!root) return;
                    const seq = Number(root.getAttribute('data-seq') || '0');
                    const h = Math.ceil(root.offsetHeight || root.getBoundingClientRect().height);
                    const rects = [];
                    const cards = root.querySelectorAll('[data-notif-interactive="true"]');
                    for (const el of cards) {
                        const top = el.offsetTop;
                        rects.push([top, top + el.offsetHeight]);
                    }
                    const key = seq + "|" + h + "|" + rects.map((r) => r[0] + ":" + r[1]).join(",");
                    if (key === lastSentKey) return;
                    lastSentKey = key;
                    dioxus.send([seq, h, rects]);
                };
                const scheduleSend = () => {
                    if (!rafId) {
                        rafId = requestAnimationFrame(send);
                    }
                };
                const ro = new ResizeObserver(scheduleSend);
                const mo = new MutationObserver(scheduleSend);
                const onAnimEnd = () => scheduleSend();
                let attachedRoot = null;
                const attach = () => {
                    const root = document.getElementById('poe-notif-hud-root');
                    if (!root) return false;
                    attachedRoot = root;
                    ro.observe(root);
                    mo.observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-seq', 'data-notif-interactive', 'data-state'] });
                    root.addEventListener('animationend', onAnimEnd, true);
                    root.addEventListener('transitionend', onAnimEnd, true);
                    scheduleSend();
                    return true;
                };
                const cleanup = () => {
                    if (rafId) {
                        cancelAnimationFrame(rafId);
                        rafId = 0;
                    }
                    ro.disconnect();
                    mo.disconnect();
                    if (attachedRoot) {
                        attachedRoot.removeEventListener('animationend', onAnimEnd, true);
                        attachedRoot.removeEventListener('transitionend', onAnimEnd, true);
                    }
                };
                if (!attach()) {
                    const id = setInterval(() => { if (attach()) clearInterval(id); }, 25);
                    window.__poeHudRoCleanup = () => { clearInterval(id); cleanup(); };
                } else {
                    window.__poeHudRoCleanup = cleanup;
                }
                await new Promise(() => {});
                "#,
            );
            while let Ok((seq, h, rects)) = eval.recv::<(u64, f64, Vec<(f64, f64)>)>().await {
                let cur = state.peek().clone();
                if seq != cur.seq {
                    continue;
                }
                *bands.borrow_mut() = (seq, rects);
                if h.is_finite() && h > 0.0 {
                    m_cell.set(Some((seq, h)));
                    let _ = m_tx.send(Some((seq, h)));
                    if (cur.reposition_mode || !cur.items.is_empty())
                        && win.is_visible()
                        && !(cur.reposition_mode && drag_active.get())
                    {
                        let (mon, scale) = resolve_target_monitor(
                            &win,
                            cur.custom_position.as_ref(),
                            cur.anchor_point,
                        );
                        let (nx, ny, nw, nh) = compute_hud_rect_for_position(
                            cur.corner,
                            cur.custom_position.as_ref(),
                            h,
                            mon,
                            scale,
                        );
                        let cur_pos = win.outer_position().unwrap_or_default();
                        let cur_sz = win.inner_size();
                        if cur_pos.x != nx || cur_pos.y != ny {
                            win.set_outer_position(PhysicalPosition::new(nx, ny));
                        }
                        if cur_sz.width != nw || cur_sz.height.abs_diff(nh) >= 2 {
                            win.set_inner_size(PhysicalSize::new(nw, nh));
                        }
                    }
                }
            }
        }
    });

    let cur_state = state();
    let visible_entries =
        use_presence_list(cur_state.items.clone(), |item| item.id, DEFAULT_EXIT_MS);
    let visible_mode = if cur_state.reposition_mode {
        HudInteractionMode::AllInteractive
    } else {
        resolve_visible_hud_interaction_mode(&visible_entries)
    };
    let visible_count = visible_entries.len();
    let visible_est_h = if cur_state.reposition_mode {
        HUD_REPOSITION_ESTIMATE_H
    } else {
        estimate_visible_hud_height(&visible_entries)
    };

    // Manage HUD visibility, monitor placement, and per-alert click-through mode.
    let win_for_fx = hud_win.clone();
    let shown_for_fx = Rc::clone(&last_shown_seq);
    let measured_for_fx = Rc::clone(&measured_h);
    let measured_tx_fx = measured_tx.clone();
    let bands_for_fx = Rc::clone(&interactive_bands);
    let ignore_for_fx = Rc::clone(&last_ignore_cursor);
    let drag_active_fx = Rc::clone(&user_drag_active);
    let pending_save_fx = Rc::clone(&pending_drag_save);
    let committed_drags_fx = Rc::clone(&committed_drags);
    let last_applied_fx = Rc::clone(&last_applied_anchor);
    let action_tx_fx = bridge.action_tx.clone();
    use_effect(use_reactive(
        &(
            visible_mode,
            visible_count,
            visible_est_h.to_bits(),
            cur_state.reposition_mode,
        ),
        move |(mode, vis_count, est_bits, repositioning)| {
            let cur = state();
            let vis_est_h = f64::from_bits(est_bits);
            if let Some(prev) = reveal_task.write().take() {
                prev.cancel();
            }
            if let Some(prev) = mixed_poll_task.write().take() {
                prev.cancel();
            }

            if !repositioning {
                if let Some(prev) = drag_save_task.write().take() {
                    prev.cancel();
                }
                if let Some(saved) = pending_save_fx.borrow_mut().take() {
                    let _ = action_tx_fx.send(NotificationHudAction::SaveCustomPosition(saved));
                }
                drag_active_fx.set(false);
                committed_drags_fx.borrow_mut().clear();
                *last_applied_fx.borrow_mut() = None;
                if live_drag_pos.peek().is_some() {
                    live_drag_pos.set(None);
                }
            }

            if !repositioning && cur.items.is_empty() {
                shown_for_fx.set(cur.seq);
                *bands_for_fx.borrow_mut() = (cur.seq, Vec::new());
                if !ignore_for_fx.get() {
                    let _ = win_for_fx.set_ignore_cursor_events(true);
                    ignore_for_fx.set(true);
                    ignore_cursor_sig.set(true);
                }
                if vis_count == 0 {
                    win_for_fx.set_visible(false);
                }
                return;
            }

            // Configure per-alert click-through vs. interactive cursor handling.
            match mode {
                HudInteractionMode::AllClickThrough => {
                    if !ignore_for_fx.get() {
                        let _ = win_for_fx.set_ignore_cursor_events(true);
                        ignore_for_fx.set(true);
                        ignore_cursor_sig.set(true);
                    }
                }
                HudInteractionMode::AllInteractive => {
                    if ignore_for_fx.get() {
                        let _ = win_for_fx.set_ignore_cursor_events(false);
                        ignore_for_fx.set(false);
                        ignore_cursor_sig.set(false);
                    }
                }
                HudInteractionMode::Mixed => {
                    // Fail-safe click-through until measured bands for `cur.seq` settle
                    // and confirm the cursor is over an interactive card.
                    if !ignore_for_fx.get() {
                        let _ = win_for_fx.set_ignore_cursor_events(true);
                        ignore_for_fx.set(true);
                        ignore_cursor_sig.set(true);
                    }
                    let win_poll = win_for_fx.clone();
                    let bands_poll = Rc::clone(&bands_for_fx);
                    let ignore_poll = Rc::clone(&ignore_for_fx);
                    let target_seq = cur.seq;
                    let task = spawn(async move {
                        let tracker = CursorTracker::new();
                        loop {
                            let want_ignore = if win_poll.is_visible()
                                && let Some(cursor) = tracker.position()
                            {
                                let guard = bands_poll.borrow();
                                if guard.0 == target_seq {
                                    let pos = win_poll.outer_position().unwrap_or_default();
                                    let sz = win_poll.inner_size();
                                    let scale = win_poll.scale_factor().max(1.0);
                                    !cursor_over_interactive_band(
                                        cursor,
                                        (pos.x, pos.y),
                                        (sz.width, sz.height),
                                        scale,
                                        &guard.1,
                                    )
                                } else {
                                    true
                                }
                            } else {
                                true
                            };
                            if ignore_poll.get() != want_ignore {
                                let _ = win_poll.set_ignore_cursor_events(want_ignore);
                                ignore_poll.set(want_ignore);
                                ignore_cursor_sig.set(want_ignore);
                            }
                            tokio::time::sleep(Duration::from_millis(MIXED_CURSOR_POLL_MS)).await;
                        }
                    });
                    mixed_poll_task.set(Some(task));
                }
            }

            if cur.seq == shown_for_fx.get() && win_for_fx.is_visible() {
                return;
            }
            shown_for_fx.set(cur.seq);

            let prev_scale = win_for_fx.scale_factor().max(1.0);
            let already_visible = win_for_fx.is_visible();
            if !repositioning && already_visible && vis_count > cur.items.len() {
                return;
            }

            // If this reposition-mode revision only echoes back a committed/pending drag
            // or updates background `items` without changing the anchor, leave the window
            // right where the user dragged it.
            if repositioning
                && already_visible
                && should_skip_reposition_snap(
                    cur.corner,
                    cur.custom_position.as_ref(),
                    last_applied_fx.borrow().as_ref(),
                    pending_save_fx.borrow().is_some(),
                    &committed_drags_fx.borrow(),
                )
            {
                *last_applied_fx.borrow_mut() = Some((cur.corner, cur.custom_position.clone()));
                return;
            }

            if repositioning {
                drag_active_fx.set(false);
                if let Some(prev) = drag_save_task.write().take() {
                    prev.cancel();
                }
                *pending_save_fx.borrow_mut() = None;
                committed_drags_fx.borrow_mut().clear();
                if live_drag_pos.peek().is_some() {
                    live_drag_pos.set(None);
                }
                *last_applied_fx.borrow_mut() = Some((cur.corner, cur.custom_position.clone()));
            }

            let (monitor, scale) =
                resolve_target_monitor(&win_for_fx, cur.custom_position.as_ref(), cur.anchor_point);
            let est_h = measured_for_fx
                .get()
                .filter(|(s, _)| *s == cur.seq)
                .map_or(vis_est_h, |(_, h)| h);
            let (x, y, phys_w, phys_h) = compute_hud_rect_for_position(
                cur.corner,
                cur.custom_position.as_ref(),
                est_h,
                monitor,
                scale,
            );
            win_for_fx.set_outer_position(PhysicalPosition::new(x, y));
            win_for_fx.set_inner_size(PhysicalSize::new(phys_w, phys_h));

            if already_visible || measured_for_fx.get().is_some_and(|(s, _)| s == cur.seq) {
                win_for_fx.set_visible(true);
                if (prev_scale - scale).abs() > 0.01 {
                    win_for_fx.set_outer_position(PhysicalPosition::new(x, y));
                    win_for_fx.set_inner_size(PhysicalSize::new(phys_w, phys_h));
                }
            } else {
                let win_show = win_for_fx.clone();
                let shown_chk = Rc::clone(&shown_for_fx);
                let mut rx_m = measured_tx_fx.subscribe();
                let target_seq = cur.seq;
                let corner = cur.corner;
                let custom = cur.custom_position.clone();
                let task = spawn(async move {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(HUD_PRE_REVEAL_WAIT_MS),
                        async {
                            loop {
                                if rx_m.borrow().is_some_and(|(s, _)| s == target_seq) {
                                    break;
                                }
                                if rx_m.changed().await.is_err() {
                                    break;
                                }
                            }
                        },
                    )
                    .await;
                    if shown_chk.get() != target_seq {
                        return;
                    }
                    let settled_h = rx_m
                        .borrow()
                        .filter(|(s, _)| *s == target_seq)
                        .map_or(est_h, |(_, h)| h);
                    let (nx, ny, nw, nh) = compute_hud_rect_for_position(
                        corner,
                        custom.as_ref(),
                        settled_h,
                        monitor,
                        scale,
                    );
                    win_show.set_outer_position(PhysicalPosition::new(nx, ny));
                    win_show.set_inner_size(PhysicalSize::new(nw, nh));
                    win_show.set_visible(true);
                    if (prev_scale - scale).abs() > 0.01 {
                        win_show.set_outer_position(PhysicalPosition::new(nx, ny));
                        win_show.set_inner_size(PhysicalSize::new(nw, nh));
                    }
                });
                reveal_task.set(Some(task));
            }
        },
    ));

    let action_tx_dismiss = bridge.action_tx.clone();
    let action_tx_click = bridge.action_tx.clone();
    let action_tx_done = bridge.action_tx.clone();
    let action_tx_reset = bridge.action_tx.clone();
    let win_for_drag = hud_win.clone();
    let win_for_reset = hud_win.clone();
    let drag_active_for_btn = Rc::clone(&user_drag_active);
    let drag_active_for_reset = Rc::clone(&user_drag_active);
    let pending_for_done = Rc::clone(&pending_drag_save);
    let pending_for_reset = Rc::clone(&pending_drag_save);
    let committed_for_done = Rc::clone(&committed_drags);
    let committed_for_reset = Rc::clone(&committed_drags);
    let last_applied_for_reset = Rc::clone(&last_applied_anchor);
    let measured_for_reset = Rc::clone(&measured_h);
    let edge = hud_effective_edge(cur_state.corner, cur_state.custom_position.as_ref());
    let exiting_all = !cur_state.reposition_mode && cur_state.items.is_empty();
    let stack_order_cls = if hud_grows_upward(cur_state.corner, cur_state.custom_position.as_ref())
    {
        "flex-col-reverse"
    } else {
        "flex-col"
    };
    let active_custom_display = live_drag_pos().or_else(|| cur_state.custom_position.clone());

    rsx! {
        div {
            id: "poe-notif-hud-root",
            class: "notif-hud-shell relative flex w-full bg-canvas px-1.5 pt-1.5 pb-0 {stack_order_cls}",
            "data-seq": "{cur_state.seq}",
            "data-exiting-all": exiting_all.to_string(),
            role: "region",
            aria_label: if cur_state.reposition_mode { "Reposition game notifications HUD" } else { "Game notifications" },
            if cur_state.reposition_mode {
                HudRepositionCard {
                    corner: cur_state.corner,
                    active_custom: active_custom_display,
                    ondrag: move |()| {
                        drag_active_for_btn.set(true);
                        win_for_drag.drag();
                    },
                    ondone: move |()| {
                        if let Some(prev) = drag_save_task.write().take() {
                            prev.cancel();
                        }
                        if let Some(saved) = pending_for_done.borrow_mut().take() {
                            record_committed_drag(&committed_for_done, saved.clone());
                            let _ = action_tx_done
                                .send(NotificationHudAction::SaveCustomPosition(saved));
                        }
                        let _ = action_tx_done.send(NotificationHudAction::ExitRepositionMode);
                    },
                    onreset: move |()| {
                        drag_active_for_reset.set(false);
                        if let Some(prev) = drag_save_task.write().take() {
                            prev.cancel();
                        }
                        *pending_for_reset.borrow_mut() = None;
                        committed_for_reset.borrow_mut().clear();
                        live_drag_pos.set(None);
                        // Snap the physical window back immediately even if the user dragged
                        // from default `MidLeft` and clicked Reset before debounce committed.
                        let cur = state.peek().clone();
                        let (mon, scale) = resolve_target_monitor(
                            &win_for_reset,
                            None,
                            cur.anchor_point,
                        );
                        let est_h = measured_for_reset
                            .get()
                            .filter(|(s, _)| *s == cur.seq)
                            .map_or(HUD_REPOSITION_ESTIMATE_H, |(_, h)| h);
                        let (nx, ny, nw, nh) = compute_hud_rect_for_position(
                            HudCorner::default(),
                            None,
                            est_h,
                            mon,
                            scale,
                        );
                        *last_applied_for_reset.borrow_mut() = Some((HudCorner::default(), None));
                        let prev_scale = win_for_reset.scale_factor().max(1.0);
                        win_for_reset.set_outer_position(PhysicalPosition::new(nx, ny));
                        win_for_reset.set_inner_size(PhysicalSize::new(nw, nh));
                        if (prev_scale - scale).abs() > 0.01 {
                            win_for_reset.set_outer_position(PhysicalPosition::new(nx, ny));
                            win_for_reset.set_inner_size(PhysicalSize::new(nw, nh));
                        }
                        let _ = action_tx_reset.send(NotificationHudAction::ResetPosition);
                    },
                }
            } else {
                for entry in visible_entries {
                    HudCard {
                        key: "{entry.id}",
                        item: entry.item,
                        phase: entry.phase,
                        edge,
                        ignore_cursor: ignore_cursor_sig,
                        ondismiss: {
                            let tx = action_tx_dismiss.clone();
                            move |id| {
                                let _ = tx.send(NotificationHudAction::Dismiss(id));
                            }
                        },
                        onaction: {
                            let tx = action_tx_click.clone();
                            move |(notification_id, action)| {
                                let _ = tx.send(NotificationHudAction::InvokeAction {
                                    notification_id,
                                    action,
                                });
                            }
                        },
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(id: u64, interaction: NotificationInteraction) -> HudNotificationItem {
        HudNotificationItem {
            id,
            dedupe_key: None,
            category: NotificationCategory::Watchlist,
            tag: None,
            severity: NotificationSeverity::Opportunity,
            title: format!("Alert {id}"),
            summary: Some("Divine Orb / Chaos Orb".to_owned()),
            metric: None,
            icon_url: None,
            interaction,
            actions: Vec::new(),
            boss_picker: None,
            ttl: Some(Duration::from_secs(6)),
        }
    }

    #[test]
    fn hud_window_builder_is_frameless_always_on_top_and_non_focusable() {
        let builder = build_hud_window_builder();
        let attrs = &builder.window;
        assert_eq!(attrs.title, "Avarum notifications");
        assert!(!attrs.visible);
        assert!(!attrs.focused);
        assert!(!attrs.focusable);
        assert!(!attrs.decorations);
        assert!(attrs.always_on_top);
        assert!(!attrs.resizable);
        assert_eq!(attrs.preferred_theme, Some(Theme::Dark));
    }

    #[test]
    fn compute_hud_rect_anchors_all_four_corners_with_dpi_and_negative_monitors() {
        let mon = MonitorRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let scale = 1.25;
        let margin = scale_logical_px(HUD_MARGIN, scale); // 20px
        let expected_w = scale_logical_px(HUD_WIDTH, scale).cast_unsigned(); // 450px
        let expected_h = 125u32; // ceil(100 * 1.25)

        let tr = compute_hud_rect(HudCorner::TopRight, 100.0, mon, scale);
        assert_eq!(
            tr,
            (
                -margin - expected_w.cast_signed(),
                margin,
                expected_w,
                expected_h
            )
        );

        let tl = compute_hud_rect(HudCorner::TopLeft, 100.0, mon, scale);
        assert_eq!(tl, (-1920 + margin, margin, expected_w, expected_h));

        let br = compute_hud_rect(HudCorner::BottomRight, 100.0, mon, scale);
        assert_eq!(
            br,
            (
                -margin - expected_w.cast_signed(),
                1080 - margin - expected_h.cast_signed(),
                expected_w,
                expected_h,
            )
        );

        let bl = compute_hud_rect(HudCorner::BottomLeft, 100.0, mon, scale);
        assert_eq!(
            bl,
            (
                -1920 + margin,
                1080 - margin - expected_h.cast_signed(),
                expected_w,
                expected_h,
            )
        );

        // Growing height on bottom corners keeps the bottom edge pinned (grows upward).
        let br_tall = compute_hud_rect(HudCorner::BottomRight, 220.0, mon, scale);
        assert_eq!(
            br.1 + br.3.cast_signed(),
            br_tall.1 + br_tall.3.cast_signed(),
            "bottom-anchored HUD should grow upward"
        );

        // Top Center centers horizontally at the top margin.
        let tc = compute_hud_rect(HudCorner::TopCenter, 100.0, mon, scale);
        assert_eq!(
            tc,
            (
                -1920 + (1920 - expected_w.cast_signed()) / 2,
                margin,
                expected_w,
                expected_h,
            )
        );

        // Mid Left & Mid Right anchor ~30% down from top (324px on 1080p), clear of minimap/buffs,
        // and keep their top edge steady as cards stack.
        let ml = compute_hud_rect(HudCorner::MidLeft, 100.0, mon, scale);
        let ml_tall = compute_hud_rect(HudCorner::MidLeft, 240.0, mon, scale);
        assert_eq!(ml, (-1920 + margin, 324, expected_w, expected_h));
        assert_eq!(
            ml.1, ml_tall.1,
            "mid-edge HUD should keep top edge steady while fitting"
        );

        let mr = compute_hud_rect(HudCorner::MidRight, 100.0, mon, scale);
        assert_eq!(
            mr,
            (
                -margin - expected_w.cast_signed(),
                324,
                expected_w,
                expected_h
            )
        );

        // Tall stacks on a short monitor clamp to `max_y` above the bottom margin instead of clipping.
        let short_mon = MonitorRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 600,
        };
        let ml_clamped = compute_hud_rect(HudCorner::MidLeft, 500.0, short_mon, 1.0);
        assert_eq!(ml_clamped.1, short_mon.height - 500 - HUD_MARGIN);

        // Negative vertical origin (upper secondary monitor) preserves `monitor.y` offset.
        let upper_mon = MonitorRect {
            x: 0,
            y: -1080,
            width: 1920,
            height: 1080,
        };
        let ml_upper = compute_hud_rect(HudCorner::MidLeft, 100.0, upper_mon, 1.0);
        assert_eq!(ml_upper, (HUD_MARGIN, -1080 + 324, HUD_WIDTH as u32, 100));
    }

    fn entry(
        id: u64,
        interaction: NotificationInteraction,
        phase: PresencePhase,
    ) -> PresenceListItem<HudNotificationItem> {
        PresenceListItem {
            id,
            item: sample_item(id, interaction),
            phase,
        }
    }

    #[test]
    fn resolve_visible_hud_interaction_mode_handles_uniform_mixed_and_exiting_stacks() {
        assert_eq!(
            resolve_visible_hud_interaction_mode(&[]),
            HudInteractionMode::AllClickThrough
        );
        assert_eq!(
            resolve_visible_hud_interaction_mode(&[entry(
                1,
                NotificationInteraction::ClickThrough,
                PresencePhase::Entered
            )]),
            HudInteractionMode::AllClickThrough
        );
        assert_eq!(
            resolve_visible_hud_interaction_mode(&[entry(
                1,
                NotificationInteraction::Interactive,
                PresencePhase::Entered
            )]),
            HudInteractionMode::AllInteractive
        );
        // Exiting interactive card immediately becomes click-through.
        assert_eq!(
            resolve_visible_hud_interaction_mode(&[entry(
                1,
                NotificationInteraction::Interactive,
                PresencePhase::Exiting
            )]),
            HudInteractionMode::AllClickThrough
        );
        // Exiting click-through card alongside an active interactive card keeps Mixed mode.
        assert_eq!(
            resolve_visible_hud_interaction_mode(&[
                entry(
                    1,
                    NotificationInteraction::ClickThrough,
                    PresencePhase::Exiting
                ),
                entry(
                    2,
                    NotificationInteraction::Interactive,
                    PresencePhase::Entered
                ),
            ]),
            HudInteractionMode::Mixed
        );
    }

    #[test]
    fn estimate_visible_hud_height_includes_exiting_cards_during_collapse() {
        let single_active = estimate_visible_hud_height(&[entry(
            2,
            NotificationInteraction::Interactive,
            PresencePhase::Entered,
        )]);
        let two_with_exiting = estimate_visible_hud_height(&[
            entry(
                1,
                NotificationInteraction::ClickThrough,
                PresencePhase::Exiting,
            ),
            entry(
                2,
                NotificationInteraction::Interactive,
                PresencePhase::Entered,
            ),
        ]);
        let last_exiting = estimate_visible_hud_height(&[entry(
            1,
            NotificationInteraction::ClickThrough,
            PresencePhase::Exiting,
        )]);

        assert!(
            two_with_exiting > single_active,
            "shrinking stack [1(exiting), 2] must reserve height for the exiting card"
        );
        assert!(
            last_exiting >= HUD_CARD_ESTIMATE_H,
            "last exiting card must keep full card height estimate"
        );
    }

    #[test]
    fn cursor_over_interactive_band_hits_only_interactive_card_regions() {
        let bands = [(80.0, 160.0)]; // Interactive card sits below click-through card (6..74)
        let win_pos = (1000, 100);
        let win_size = (450, 220); // 1.25x DPI -> 360x176 logical
        let scale = 1.25;

        // Over click-through card (logical y = 40 -> physical rel_y = 50)
        assert!(!cursor_over_interactive_band(
            (1100, 150),
            win_pos,
            win_size,
            scale,
            &bands
        ));
        // Over interactive card (logical y = 100 -> physical rel_y = 125)
        assert!(cursor_over_interactive_band(
            (1100, 225),
            win_pos,
            win_size,
            scale,
            &bands
        ));
        // Outside window horizontally
        assert!(!cursor_over_interactive_band(
            (999, 225),
            win_pos,
            win_size,
            scale,
            &bands
        ));
    }

    #[test]
    fn hud_corner_edge_matches_anchor_side() {
        assert_eq!(hud_corner_edge(HudCorner::TopRight), "right");
        assert_eq!(hud_corner_edge(HudCorner::MidRight), "right");
        assert_eq!(hud_corner_edge(HudCorner::BottomRight), "right");
        assert_eq!(hud_corner_edge(HudCorner::TopLeft), "left");
        assert_eq!(hud_corner_edge(HudCorner::MidLeft), "left");
        assert_eq!(hud_corner_edge(HudCorner::BottomLeft), "left");
        assert_eq!(hud_corner_edge(HudCorner::TopCenter), "top");
    }

    #[test]
    fn custom_position_round_trips_scales_and_pins_growth_direction() {
        let mon = MonitorRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let scale = 1.25;
        let expected_w = scale_logical_px(HUD_WIDTH, scale).cast_unsigned(); // 450px
        let card_h_phys = 120u32; // 96 logical px at 1.25x

        // Upper-half drop keeps top edge steady as more cards stack.
        let upper_pos = custom_position_from_window_rect(
            (-1600, 220),
            (expected_w, card_h_phys),
            mon,
            scale,
            Some("\\\\.\\DISPLAY2".to_owned()),
        );
        assert!(!upper_pos.grow_upward);
        assert_eq!(upper_pos.monitor_name.as_deref(), Some("\\\\.\\DISPLAY2"));
        assert_eq!(upper_pos.monitor_origin, Some((-1920, 0)));

        let r1 =
            compute_hud_rect_for_position(HudCorner::MidLeft, Some(&upper_pos), 96.0, mon, scale);
        let r2 =
            compute_hud_rect_for_position(HudCorner::MidLeft, Some(&upper_pos), 240.0, mon, scale);
        assert!((r1.0 - (-1600)).abs() <= 1);
        assert!((r1.1 - 220).abs() <= 1);
        assert_eq!(r1.1, r2.1, "upper-half custom position should pin top edge");

        // Lower-half drop pins bottom edge so stacked cards grow upward without clipping.
        let lower_pos = custom_position_from_window_rect(
            (-600, 860),
            (expected_w, card_h_phys),
            mon,
            scale,
            Some("\\\\.\\DISPLAY2".to_owned()),
        );
        assert!(lower_pos.grow_upward);
        let b1 =
            compute_hud_rect_for_position(HudCorner::MidLeft, Some(&lower_pos), 96.0, mon, scale);
        let b2 =
            compute_hud_rect_for_position(HudCorner::MidLeft, Some(&lower_pos), 240.0, mon, scale);
        assert!((b1.0 - (-600)).abs() <= 1);
        assert!((b1.1 - 860).abs() <= 1);
        assert_eq!(
            b1.1 + b1.3.cast_signed(),
            b2.1 + b2.3.cast_signed(),
            "lower-half custom position should pin bottom edge and grow upward"
        );

        // Moving onto a smaller monitor / different DPI clamps safely inside monitor margins.
        let small_mon = MonitorRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let clamped = compute_hud_rect_for_position(
            HudCorner::MidLeft,
            Some(&HudCustomPosition {
                x: 2.5,
                y: 2.5,
                grow_upward: false,
                monitor_name: None,
                monitor_origin: None,
            }),
            300.0,
            small_mon,
            1.5,
        );
        let m15 = scale_logical_px(HUD_MARGIN, 1.5);
        assert!(clamped.0 >= m15);
        assert!(clamped.0 + clamped.2.cast_signed() <= small_mon.width - m15);
        assert!(clamped.1 >= m15);
        assert!(clamped.1 + clamped.3.cast_signed() <= small_mon.height - m15);
    }

    #[test]
    fn resolve_hud_monitor_index_prefers_saved_monitor_and_falls_back_cleanly() {
        let primary = MonitorRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let side = MonitorRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let monitors = [
            (Some("\\\\.\\DISPLAY1"), primary),
            (Some("\\\\.\\DISPLAY2"), side),
        ];

        // Exact monitor name wins over PoE foreground anchor on primary monitor.
        let saved_side = HudCustomPosition {
            x: 0.2,
            y: 0.3,
            grow_upward: false,
            monitor_name: Some("\\\\.\\DISPLAY2".to_owned()),
            monitor_origin: Some((-1920, 0)),
        };
        assert_eq!(
            resolve_hud_monitor_index(&monitors, Some(&saved_side), Some((1280, 720)), Some(0)),
            Some(1)
        );

        // Origin fallback works when monitor names are unavailable.
        let unnamed = [(None, primary), (None, side)];
        assert_eq!(
            resolve_hud_monitor_index(&unnamed, Some(&saved_side), Some((1280, 720)), Some(0)),
            Some(1)
        );

        // Disconnected monitor falls back cleanly to anchor_point / primary.
        let primary_only = [(Some("\\\\.\\DISPLAY1"), primary)];
        assert_eq!(
            resolve_hud_monitor_index(&primary_only, Some(&saved_side), Some((1280, 720)), Some(0)),
            Some(0)
        );

        // Out-of-bounds anchor_point falls through to `primary_idx` (not hardcoded index 0).
        assert_eq!(
            resolve_hud_monitor_index(&monitors, None, Some((99_999, 99_999)), Some(1)),
            Some(1)
        );
    }

    #[test]
    fn should_skip_reposition_snap_handles_items_updates_and_out_of_order_drag_echoes() {
        let pos1 = HudCustomPosition {
            x: 0.2,
            y: 0.3,
            grow_upward: false,
            monitor_name: None,
            monitor_origin: None,
        };
        let pos2 = HudCustomPosition {
            x: 0.6,
            y: 0.7,
            grow_upward: true,
            monitor_name: None,
            monitor_origin: None,
        };
        let mut committed = VecDeque::new();
        committed.push_back(pos1.clone());
        committed.push_back(pos2.clone());

        // Items-only background alert keeps current anchor untouched.
        assert!(should_skip_reposition_snap(
            HudCorner::MidLeft,
            None,
            Some(&(HudCorner::MidLeft, None)),
            false,
            &VecDeque::new(),
        ));

        // Out-of-order echo for earlier committed drag `pos1` is skipped.
        assert!(should_skip_reposition_snap(
            HudCorner::MidLeft,
            Some(&pos1),
            Some(&(HudCorner::MidLeft, None)),
            false,
            &committed,
        ));

        // Preset click or Reset (`custom_position == None` with different anchor) MUST snap.
        assert!(!should_skip_reposition_snap(
            HudCorner::TopRight,
            None,
            Some(&(HudCorner::MidLeft, Some(pos2))),
            false,
            &committed,
        ));
        assert!(!should_skip_reposition_snap(
            HudCorner::MidLeft,
            None,
            Some(&(HudCorner::MidLeft, Some(pos1))),
            true,
            &committed,
        ));
    }

    #[test]
    fn hud_effective_edge_and_growth_reflect_custom_position() {
        let right_low = HudCustomPosition {
            x: 0.85,
            y: 0.9,
            grow_upward: true,
            monitor_name: None,
            monitor_origin: None,
        };
        assert_eq!(
            hud_effective_edge(HudCorner::MidLeft, Some(&right_low)),
            "right"
        );
        assert!(hud_grows_upward(HudCorner::MidLeft, Some(&right_low)));

        let center_high = HudCustomPosition {
            x: 0.5,
            y: 0.1,
            grow_upward: false,
            monitor_name: None,
            monitor_origin: None,
        };
        assert_eq!(
            hud_effective_edge(HudCorner::BottomRight, Some(&center_high)),
            "top"
        );
        assert!(!hud_grows_upward(
            HudCorner::BottomRight,
            Some(&center_high)
        ));
        assert!(hud_grows_upward(HudCorner::BottomRight, None));
    }

    #[test]
    fn estimate_hud_height_accounts_for_artwork_tile_rows_in_boss_picker() {
        let drops = (0..6)
            .map(|i| HudBossDropOption {
                item_name: format!("Drop {i}"),
                price_label: Some("10div".to_owned()),
                icon_url: None,
            })
            .collect();
        let item = HudNotificationItem {
            id: 1,
            category: NotificationCategory::Bosses,
            severity: NotificationSeverity::Opportunity,
            interaction: NotificationInteraction::Interactive,
            title: "Uber Eater · Log drop".to_owned(),
            summary: Some("Mirage · L85 · 1m 40s".to_owned()),
            tag: Some("Boss".to_owned()),
            metric: None,
            icon_url: None,
            actions: Vec::new(),
            boss_picker: Some(HudBossDropPicker {
                game: Game::Poe1,
                league: "Mirage".to_owned(),
                instance_key: Some("inst-1".to_owned()),
                prompt_dedupe_key: None,
                prompt_gen: 1,
                area_level: Some(85),
                duration_secs: Some(100),
                variants: vec![HudBossPickerVariant {
                    encounter_id: "poe1-uber-eater".to_owned(),
                    boss_name: "Uber Eater".to_owned(),
                    prompt_mode: DropPromptMode::MultiToggle,
                    drops,
                }],
            }),
            ttl: Some(Duration::ZERO),
            dedupe_key: None,
        };
        let height = estimate_hud_height(&[item]);
        // 68 base + 3 rows * 56 + 44 footer + 12 pad = 292
        assert!(
            height >= 290.0,
            "expected multi-row artwork boss picker height >= 290, got {height}"
        );
    }
}

//! Pre-warmed paired frameless hover comparison drawer anchored flush
//! to the left edge of the floating price-check overlay (flipping to the right
//! edge only when insufficient room exists on the left of the active monitor).
//!
//! Spawned once hidden at application startup alongside `OverlayApp` so
//! hovering a live trade listing row positions and reveals the comparison card
//! without shifting the main overlay window or stealing focus.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use avarum_core::Game;
use avarum_core::item_parser::ModKind;
use avarum_core::trade_query::{ComparedListingMod, DeltaDirection, ModRollDelta, TradeListing};
use dioxus::desktop::tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
#[cfg(target_os = "windows")]
use dioxus::desktop::tao::platform::windows::WindowBuilderExtWindows;
use dioxus::desktop::tao::window::Theme;
use dioxus::desktop::{
    Config as DesktopConfig, DesktopContext, WindowBuilder, WindowCloseBehaviour, use_window,
};
use dioxus::prelude::*;
use tokio::sync::watch;

use crate::format::format_amount;
use crate::hotkey::{MONITOR_MARGIN, MonitorRect, scale_logical_px};
use crate::notifications::NotificationSender;
use crate::notifications::system::clipboard_error_alert;
use crate::trade_client::TradeClient;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::{
    HideoutTravelState, copy_to_clipboard, format_native_price, hideout_button_meta,
    is_implicit_section_mod, spawn_hideout_travel,
};

/// Logical width of the floating listing comparison drawer (`px`).
pub const COMP_DRAWER_WIDTH: i32 = 312;
/// Minimum non-overlapping logical width the comparison drawer shrinks to on
/// narrow screens before falling back to an overlapping clamped placement (`px`).
pub const COMP_DRAWER_MIN_WIDTH: i32 = 240;
/// Logical gap between the comparison drawer and the overlay edge (`px`).
/// Sized to `4px` logical so native Windows DWM shadows never collide.
pub const COMP_DRAWER_GAP: i32 = 4;
/// Minimum fitted logical height of the comparison drawer (`px`).
const COMP_DRAWER_MIN_HEIGHT: f64 = 64.0;
/// Maximum fitted logical height of the comparison drawer (`px`).
const COMP_DRAWER_MAX_HEIGHT: f64 = 520.0;
/// Hover-intent open delay (`ms`) when the drawer is currently hidden.
pub const COMP_HOVER_OPEN_DELAY_MS: u64 = 90;
/// Safe-triangle hold delay (`ms`) when moving diagonally across rows toward the drawer edge.
pub const COMP_TRIANGLE_HOLD_MS: u64 = 140;
/// Pointer-bridge close grace (`ms`) when leaving a listing row.
pub const COMP_HOVER_CLOSE_GRACE_MS: u64 = 350;
/// Grace delay (`ms`) after pointer leaves the comparison drawer itself.
pub const COMP_DRAWER_LEAVE_GRACE_MS: u64 = 350;
/// Brief focus-transfer handshake window (`ms`) between the overlay and sidecard.
pub const COMP_BLUR_HANDSHAKE_MS: u64 = 150;
/// Maximum pre-reveal wait (`ms`) for initial DOM height measurement before showing the drawer.
const COMP_PRE_REVEAL_WAIT_MS: u64 = 28;
/// Duration (`ms`) that copied `Whisper` action buttons stay tinted.
const COMP_COPY_TTL_MS: u64 = 1_400;

/// Horizontal side on which the comparison drawer is anchored relative to the overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompDrawerSide {
    /// Flush against the overlay's left edge (default).
    Left,
    /// Flipped to the overlay's right edge when near the left monitor margin.
    Right,
}

impl CompDrawerSide {
    const fn slug(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

/// Physical bounds and monitor metrics of the visible main overlay window used
/// to anchor and clamp the paired comparison drawer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayAnchorRect {
    /// Physical top-left `(x, y)` of the main overlay window.
    pub pos: (i32, i32),
    /// Physical `(width, height)` of the main overlay window.
    pub size: (u32, u32),
    /// Active monitor rectangle in physical pixels.
    pub monitor: MonitorRect,
    /// Active monitor DPI scale factor (`>= 1.0`).
    pub scale: f64,
}

/// Payload sent from `OverlayBody` to the pre-warmed [`CompDrawerApp`] window.
#[derive(Clone, PartialEq)]
pub struct CompDrawerRequest {
    /// Monotonic reveal sequence number.
    pub seq: u64,
    /// Monotonic open-session identifier; increments only when transitioning from
    /// hidden to visible so row hover swaps never replay the entrance slide.
    pub open_session_id: u64,
    /// `true` when the comparison drawer is click/Enter-locked to this listing.
    pub locked: bool,
    /// Hovered or locked competing trade listing.
    pub listing: TradeListing,
    /// Active Path of Exile game (`PoE 1` or `PoE 2`) for hideout travel routing.
    pub game: Game,
    /// Optional direct GGG trade client for instant-buyout hideout travel.
    pub trade_client: Option<TradeClient>,
    /// Formatted equipment defence/DPS comparison specs (e.g. `"342 ES (+36)"`).
    pub equipment_specs: Vec<(String, &'static str)>,
    /// Listing modifiers annotated with numeric roll deltas against the hovered item.
    pub compared_mods: Vec<ComparedListingMod>,
    /// League base pricing currency unit (`"c"` or `"ex"`).
    pub base_unit: String,
    /// Hovered/locked listing row top edge in logical pixels relative to the overlay viewport.
    pub row_top_logical: f64,
    /// Current main overlay window anchor geometry.
    pub anchor: OverlayAnchorRect,
}

/// Shared channels and atomic focus/hover flags coordinating `OverlayApp` and
/// its paired [`CompDrawerApp`] sidecard window.
#[derive(Clone)]
pub struct CompDrawerBridge {
    /// Broadcasts `Some(request)` to show/update the drawer or `None` to hide it.
    pub request_tx: watch::Sender<Option<CompDrawerRequest>>,
    /// App-wide shutdown signal so the sidecard closes cleanly on exit.
    pub shutdown_tx: watch::Sender<bool>,
    /// `true` while the mouse pointer is inside the comparison drawer webview.
    pub drawer_hovered: Arc<AtomicBool>,
    /// `true` while the comparison drawer window holds DOM focus.
    pub drawer_focused: Arc<AtomicBool>,
    /// `true` while the main overlay window holds DOM focus.
    pub overlay_focused: Arc<AtomicBool>,
    /// `true` while the comparison drawer is explicitly click/Enter-locked to a row.
    pub locked: Arc<AtomicBool>,
    /// Monotonic counter incremented when the pointer leaves the comparison drawer
    /// so `OverlayBody` can run its pointer-bridge close check.
    pub drawer_leave_tx: watch::Sender<u64>,
    /// Monotonic counter incremented when the user clicks the Lock/Unlock toggle
    /// inside the comparison drawer header.
    pub toggle_lock_tx: watch::Sender<u64>,
    /// Monotonic counter incremented when `Escape` is pressed inside the comparison
    /// drawer so `OverlayApp` unlocks a locked drawer or dismisses both windows.
    pub dismiss_escape_tx: watch::Sender<u64>,
    /// Monotonic counter incremented when the comparison drawer loses focus to an
    /// external window so `OverlayApp` dismisses both windows when unpinned.
    pub dismiss_blur_tx: watch::Sender<u64>,
    /// Monotonic request sequence generator shared across `OverlayBody` remounts.
    next_seq: Arc<AtomicU64>,
    /// Monotonic open-session counter shared across `OverlayBody` remounts.
    next_session_id: Arc<AtomicU64>,
    /// Thread-safe notification sender for surfacing clipboard failures.
    pub notif_sender: NotificationSender,
}

impl CompDrawerBridge {
    /// Creates a new bridge sharing `shutdown_tx` and `notif_sender` with `OverlayBridge`.
    pub fn new(shutdown_tx: watch::Sender<bool>, notif_sender: NotificationSender) -> Self {
        let (request_tx, _) = watch::channel(None);
        let (drawer_leave_tx, _) = watch::channel(0u64);
        let (toggle_lock_tx, _) = watch::channel(0u64);
        let (dismiss_escape_tx, _) = watch::channel(0u64);
        let (dismiss_blur_tx, _) = watch::channel(0u64);
        Self {
            request_tx,
            shutdown_tx,
            drawer_hovered: Arc::new(AtomicBool::new(false)),
            drawer_focused: Arc::new(AtomicBool::new(false)),
            overlay_focused: Arc::new(AtomicBool::new(false)),
            locked: Arc::new(AtomicBool::new(false)),
            drawer_leave_tx,
            toggle_lock_tx,
            dismiss_escape_tx,
            dismiss_blur_tx,
            next_seq: Arc::new(AtomicU64::new(0)),
            next_session_id: Arc::new(AtomicU64::new(0)),
            notif_sender,
        }
    }

    /// Allocates the next non-zero monotonic comparison reveal sequence number.
    pub fn next_seq(&self) -> u64 {
        loop {
            let next = self
                .next_seq
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            if next != 0 {
                return next;
            }
        }
    }

    /// Allocates the next non-zero open-session ID when revealing a hidden drawer.
    pub fn next_open_session_id(&self) -> u64 {
        loop {
            let next = self
                .next_session_id
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1);
            if next != 0 {
                return next;
            }
        }
    }

    /// Hides the comparison drawer immediately and resets its hover/focus/lock flags.
    pub fn hide(&self) {
        self.drawer_hovered.store(false, Ordering::Release);
        self.drawer_focused.store(false, Ordering::Release);
        self.locked.store(false, Ordering::Release);
        if self.request_tx.borrow().is_some() {
            let _ = self.request_tx.send(None);
        }
    }
}

/// Returns `true` when pointer motion from `prev` to `curr` (in overlay viewport
/// logical CSS coordinates) is travelling diagonally toward the comparison
/// drawer's vertical span `[drawer_top_y, drawer_bottom_y]` on `side`.
///
/// Purely vertical travel down or up the listings table (or motion away from the
/// drawer edge) returns `false` so intentional row scanning stays instantaneous.
pub fn is_moving_toward_drawer(
    prev: (f64, f64),
    curr: (f64, f64),
    side: CompDrawerSide,
    overlay_width_logical: f64,
    drawer_top_y: f64,
    drawer_bottom_y: f64,
) -> bool {
    if !prev.0.is_finite()
        || !prev.1.is_finite()
        || !curr.0.is_finite()
        || !curr.1.is_finite()
        || !overlay_width_logical.is_finite()
        || overlay_width_logical <= 0.0
    {
        return false;
    }

    let dx = curr.0 - prev.0;
    let edge_x = match side {
        CompDrawerSide::Left => {
            if dx >= -0.5 {
                return false;
            }
            0.0
        }
        CompDrawerSide::Right => {
            if dx <= 0.5 {
                return false;
            }
            overlay_width_logical
        }
    };

    let t = (edge_x - prev.0) / dx;
    if !t.is_finite() || t <= 0.0 {
        return false;
    }
    let projected_y = prev.1 + (curr.1 - prev.1) * t;
    let pad = 24.0;
    let lo = drawer_top_y.min(drawer_bottom_y) - pad;
    let hi = drawer_top_y.max(drawer_bottom_y) + pad;
    projected_y >= lo && projected_y <= hi
}

impl PartialEq for CompDrawerBridge {
    fn eq(&self, other: &Self) -> bool {
        self.request_tx.same_channel(&other.request_tx)
    }
}

/// Estimates an initial logical height for the comparison drawer before the
/// DOM `ResizeObserver` reports its exact intrinsic height.
///
/// Accounts for the header (`82px` with metadata row), metadata wrap (`+14px`
/// when `open_affix_hint` or equipment specs push the metadata strip onto a
/// second line), and the `MODS | VS YOURS` column header strip (`+29px`) plus
/// body padding (`+18px`) when compared mods are present.
pub fn estimate_comp_drawer_height(
    listing: &TradeListing,
    mod_count: usize,
    equipment_spec_count: usize,
) -> f64 {
    let header_h: f64 = 82.0;
    let base_meta_count = usize::from(listing.item_level.is_some())
        + usize::from(listing.links >= 5)
        + usize::from(listing.corrupted);
    let extra = if listing.open_affix_hint.is_some()
        || (equipment_spec_count > 0 && equipment_spec_count + base_meta_count >= 3)
        || equipment_spec_count >= 2
    {
        14.0
    } else {
        0.0
    };
    if mod_count == 0 {
        return (header_h + extra).clamp(COMP_DRAWER_MIN_HEIGHT, COMP_DRAWER_MAX_HEIGHT);
    }
    let thead_and_chrome: f64 = 29.0 + 18.0;
    #[allow(clippy::cast_precision_loss)]
    let mods_h = (mod_count.min(12) as f64) * 30.0;
    (header_h + thead_and_chrome + mods_h + extra)
        .clamp(COMP_DRAWER_MIN_HEIGHT, COMP_DRAWER_MAX_HEIGHT)
}

/// Computes the physical `(x, y, width, height, side)` for the comparison
/// drawer anchored flush to the overlay's left edge (or flipped to the right
/// edge only when insufficient space exists on the left of `anchor.monitor`),
/// aligned vertically near `row_top_logical` and clamped to monitor bounds with
/// DPI-scaled `MONITOR_MARGIN` and `COMP_DRAWER_GAP`.
pub fn compute_comp_drawer_rect(
    anchor: OverlayAnchorRect,
    row_top_logical: f64,
    drawer_logical_h: f64,
) -> (i32, i32, u32, u32, CompDrawerSide) {
    let scale = anchor.scale.max(1.0);
    let mon = anchor.monitor;
    let margin = scale_logical_px(MONITOR_MARGIN, scale);
    let max_avail_w = mon.width.saturating_sub(margin.saturating_mul(2)).max(180);
    let max_avail_h = mon.height.saturating_sub(margin.saturating_mul(2)).max(120);

    let preferred_w = scale_logical_px(COMP_DRAWER_WIDTH, scale).clamp(180, max_avail_w);
    let min_non_overlap_w = scale_logical_px(COMP_DRAWER_MIN_WIDTH, scale).clamp(180, preferred_w);
    let safe_h = if drawer_logical_h.is_finite() && drawer_logical_h > 0.0 {
        drawer_logical_h.clamp(COMP_DRAWER_MIN_HEIGHT, COMP_DRAWER_MAX_HEIGHT)
    } else {
        COMP_DRAWER_MIN_HEIGHT
    };
    #[allow(clippy::cast_possible_truncation)]
    let min_phys_h = ((COMP_DRAWER_MIN_HEIGHT * scale).ceil() as i32).min(max_avail_h);
    #[allow(clippy::cast_possible_truncation)]
    let phys_h = ((safe_h * scale).ceil() as i32).clamp(min_phys_h, max_avail_h);
    let gap = scale_logical_px(COMP_DRAWER_GAP, scale);

    let min_x = mon.x.saturating_add(margin);
    let right_limit = mon.x.saturating_add(mon.width).saturating_sub(margin);

    #[allow(clippy::cast_possible_wrap)]
    let overlay_right = anchor.pos.0.saturating_add(anchor.size.0 as i32);
    let left_x = anchor.pos.0.saturating_sub(preferred_w).saturating_sub(gap);
    let right_x = overlay_right.saturating_add(gap);

    let (x, phys_w, side) = if left_x >= min_x {
        (left_x, preferred_w, CompDrawerSide::Left)
    } else if right_x.saturating_add(preferred_w) <= right_limit {
        (right_x, preferred_w, CompDrawerSide::Right)
    } else {
        let avail_left = anchor.pos.0.saturating_sub(min_x).saturating_sub(gap);
        let avail_right = right_limit
            .saturating_sub(overlay_right)
            .saturating_sub(gap);
        if avail_left >= min_non_overlap_w && avail_left >= avail_right {
            let shrunk_w = avail_left.min(preferred_w);
            (
                anchor.pos.0.saturating_sub(shrunk_w).saturating_sub(gap),
                shrunk_w,
                CompDrawerSide::Left,
            )
        } else if avail_right >= min_non_overlap_w {
            let shrunk_w = avail_right.min(preferred_w);
            (right_x, shrunk_w, CompDrawerSide::Right)
        } else {
            let max_x = right_limit.saturating_sub(preferred_w).max(min_x);
            if avail_left >= avail_right {
                (
                    left_x.clamp(min_x, max_x),
                    preferred_w,
                    CompDrawerSide::Left,
                )
            } else {
                (
                    right_x.clamp(min_x, max_x),
                    preferred_w,
                    CompDrawerSide::Right,
                )
            }
        }
    };

    let min_y = mon.y.saturating_add(margin);
    let max_y = mon
        .y
        .saturating_add(mon.height)
        .saturating_sub(phys_h)
        .saturating_sub(margin)
        .max(min_y);
    let row_y = if row_top_logical.is_finite() {
        row_top_logical.max(0.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation)]
    let desired_y = anchor
        .pos
        .1
        .saturating_add(((row_y - 12.0) * scale).round() as i32);
    let y = desired_y.clamp(min_y, max_y);

    #[allow(clippy::cast_sign_loss)]
    (x, y, phys_w as u32, phys_h as u32, side)
}

/// Builds the frameless, always-on-top, hidden-at-launch, unfocused `tao`
/// [`WindowBuilder`] for the pre-warmed hover comparison drawer.
pub fn build_comp_drawer_window_builder() -> WindowBuilder {
    let builder = WindowBuilder::new()
        .with_title("Avarum listing comparison")
        .with_inner_size(LogicalSize::new(f64::from(COMP_DRAWER_WIDTH), 220.0))
        .with_visible(false)
        .with_focused(false)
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

/// Builds the Dioxus desktop [`DesktopConfig`] for the pre-warmed hover
/// comparison drawer window, matching `--bg-base` (`#121110`).
pub fn build_comp_drawer_config(stylesheet: &str) -> DesktopConfig {
    let cfg = crate::ui::chrome::harden_desktop_config(
        DesktopConfig::new()
            .with_window(build_comp_drawer_window_builder())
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
        });

    #[cfg(not(target_os = "macos"))]
    let cfg = cfg.with_menu(None);

    cfg
}

/// Closes the paired comparison drawer window cleanly on application exit.
pub fn close_comp_drawer_window(drawer_win: Option<&DesktopContext>) {
    if let Some(win) = drawer_win {
        win.set_close_behavior(WindowCloseBehaviour::WindowCloses);
        win.close();
    }
}

/// Props passed into the secondary pre-warmed [`CompDrawerApp`] `VirtualDom`.
#[derive(Props, Clone, PartialEq)]
pub struct CompDrawerAppProps {
    /// Shared bridge connecting this drawer window to `OverlayApp`.
    pub bridge: CompDrawerBridge,
}

/// Root Dioxus component rendered inside the pre-warmed hover comparison drawer.
#[allow(clippy::too_many_lines)]
#[component]
pub fn CompDrawerApp(props: CompDrawerAppProps) -> Element {
    let drawer_win = use_window();
    let bridge = props.bridge.clone();
    let mut current_req = use_signal(|| bridge.request_tx.borrow().clone());
    let mut hideout_state = use_signal(HideoutTravelState::default);
    let mut copied_whisper = use_signal(|| Option::<String>::None);
    let mut copied_whisper_seq = use_signal(|| 0u64);
    let last_measured_h = use_hook(|| Rc::new(RefCell::new(Option::<(u64, String, f64)>::None)));
    let measured_tx = use_hook(|| watch::channel(Option::<(u64, f64)>::None).0);
    let last_shown_seq = use_hook(|| Rc::new(Cell::new(0u64)));
    let mut reveal_task = use_signal(|| Option::<dioxus::core::Task>::None);

    // Close cleanly whenever app shutdown is signaled.
    let win_for_shutdown = drawer_win.clone();
    let shutdown_sub = bridge.shutdown_tx.clone();
    use_future(move || {
        let mut rx = shutdown_sub.subscribe();
        let win_sd = win_for_shutdown.clone();
        async move {
            if *rx.borrow() {
                close_comp_drawer_window(Some(&win_sd));
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    close_comp_drawer_window(Some(&win_sd));
                    return;
                }
            }
        }
    });

    // Subscribe to listing comparison requests pushed from `OverlayBody`.
    let req_tx_sub = bridge.request_tx.clone();
    let hovered_for_sub = Arc::clone(&bridge.drawer_hovered);
    let focused_for_sub = Arc::clone(&bridge.drawer_focused);
    use_future(move || {
        let mut rx = req_tx_sub.subscribe();
        let hovered_flag = Arc::clone(&hovered_for_sub);
        let focused_flag = Arc::clone(&focused_for_sub);
        async move {
            let mut prev_ctx: Option<(Game, Option<TradeClient>)> = None;
            while rx.changed().await.is_ok() {
                let next = rx.borrow().clone();
                let next_ctx = next.as_ref().map(|r| (r.game, r.trade_client.clone()));
                if next.is_none() {
                    hovered_flag.store(false, Ordering::Release);
                    focused_flag.store(false, Ordering::Release);
                    hideout_state.write().reset();
                    let wseq = copied_whisper_seq.peek().wrapping_add(1);
                    copied_whisper_seq.set(wseq);
                    copied_whisper.set(None);
                } else if prev_ctx != next_ctx {
                    hideout_state.write().reset();
                }
                prev_ctx = next_ctx;
                current_req.set(next);
            }
        }
    });

    // Position and reveal/hide the window whenever `current_req` updates.
    // When opening from hidden, wait briefly for one DOM height measurement before
    // `set_visible(true)` so the native HWND reveals at its settled height.
    let win_for_reveal = drawer_win.clone();
    let measured_for_reveal = Rc::clone(&last_measured_h);
    let measured_tx_for_reveal = measured_tx.clone();
    let shown_seq_for_reveal = Rc::clone(&last_shown_seq);
    use_effect(move || {
        let req_opt = current_req();
        if let Some(req) = req_opt {
            if req.seq != shown_seq_for_reveal.get() {
                if let Some(prev) = reveal_task.write().take() {
                    prev.cancel();
                }
                shown_seq_for_reveal.set(req.seq);
                let prev_scale = win_for_reveal.scale_factor().max(1.0);
                let already_visible = win_for_reveal.is_visible();
                let est_h = measured_for_reveal
                    .borrow()
                    .as_ref()
                    .filter(|(seq, id, _)| {
                        *seq == req.seq || (already_visible && id == &req.listing.id)
                    })
                    .map_or_else(
                        || {
                            estimate_comp_drawer_height(
                                &req.listing,
                                req.compared_mods.len(),
                                req.equipment_specs.len(),
                            )
                        },
                        |(_, _, h)| *h,
                    );
                let (x, y, phys_w, phys_h, _side) =
                    compute_comp_drawer_rect(req.anchor, req.row_top_logical, est_h);
                win_for_reveal.set_outer_position(PhysicalPosition::new(x, y));
                win_for_reveal.set_inner_size(PhysicalSize::new(phys_w, phys_h));
                let has_exact_seq = measured_for_reveal
                    .borrow()
                    .as_ref()
                    .is_some_and(|(s, _, _)| *s == req.seq);
                if already_visible || has_exact_seq {
                    win_for_reveal.set_visible(true);
                    if (prev_scale - req.anchor.scale).abs() > 0.01 {
                        win_for_reveal.set_outer_position(PhysicalPosition::new(x, y));
                        win_for_reveal.set_inner_size(PhysicalSize::new(phys_w, phys_h));
                    }
                } else {
                    let win_show = win_for_reveal.clone();
                    let shown_check = Rc::clone(&shown_seq_for_reveal);
                    let mut rx_m = measured_tx_for_reveal.subscribe();
                    let target_seq = req.seq;
                    let anchor = req.anchor;
                    let row_top = req.row_top_logical;
                    let task = spawn(async move {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(COMP_PRE_REVEAL_WAIT_MS),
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
                        if shown_check.get() != target_seq {
                            return;
                        }
                        if let Some((s, h)) = *rx_m.borrow()
                            && s == target_seq
                        {
                            let (fx, fy, fw, fh, _) = compute_comp_drawer_rect(anchor, row_top, h);
                            win_show.set_outer_position(PhysicalPosition::new(fx, fy));
                            win_show.set_inner_size(PhysicalSize::new(fw, fh));
                        }
                        win_show.set_visible(true);
                        if (prev_scale - anchor.scale).abs() > 0.01 {
                            let h = rx_m
                                .borrow()
                                .filter(|(s, _)| *s == target_seq)
                                .map_or(est_h, |(_, h)| h);
                            let (fx, fy, fw, fh, _) = compute_comp_drawer_rect(anchor, row_top, h);
                            win_show.set_outer_position(PhysicalPosition::new(fx, fy));
                            win_show.set_inner_size(PhysicalSize::new(fw, fh));
                        }
                    });
                    reveal_task.set(Some(task));
                }
            }
        } else {
            if let Some(prev) = reveal_task.write().take() {
                prev.cancel();
            }
            shown_seq_for_reveal.set(0);
            *measured_for_reveal.borrow_mut() = None;
            let _ = measured_tx_for_reveal.send(None);
            win_for_reveal.set_visible(false);
        }
    });

    // DOM pointer-bridge, focus/blur handshake, Escape dismissal, and ResizeObserver height fit.
    let win_for_events = drawer_win;
    let hovered_ev = Arc::clone(&bridge.drawer_hovered);
    let focused_ev = Arc::clone(&bridge.drawer_focused);
    let overlay_focused_ev = Arc::clone(&bridge.overlay_focused);
    let leave_tx_ev = bridge.drawer_leave_tx.clone();
    let dismiss_escape_ev = bridge.dismiss_escape_tx.clone();
    let dismiss_blur_ev = bridge.dismiss_blur_tx.clone();
    let measured_ev = Rc::clone(&last_measured_h);
    let measured_tx_ev = measured_tx;
    use_future(move || {
        let win_ev = win_for_events.clone();
        let hovered_flag = Arc::clone(&hovered_ev);
        let focused_flag = Arc::clone(&focused_ev);
        let overlay_focus = Arc::clone(&overlay_focused_ev);
        let leave_tx = leave_tx_ev.clone();
        let dismiss_escape_tx = dismiss_escape_ev.clone();
        let dismiss_blur_tx = dismiss_blur_ev.clone();
        let measured = Rc::clone(&measured_ev);
        let measured_tx_inner = measured_tx_ev.clone();
        async move {
            let mut eval = dioxus::document::eval(
                r#"
                document.documentElement.addEventListener("pointerenter", () => {
                    dioxus.send("enter");
                });
                document.documentElement.addEventListener("pointerleave", () => {
                    dioxus.send("leave");
                });
                window.addEventListener("focus", () => dioxus.send("focus"));
                window.addEventListener("blur", () => dioxus.send("blur"));
                window.addEventListener("keydown", (e) => {
                    if (e.key === "Escape") {
                        e.preventDefault();
                        e.stopPropagation();
                        dioxus.send("escape");
                    }
                }, true);

                const observeTargets = new Set();
                let lastSeq = null;
                let lastSentH = "";
                let rafPending = false;
                let cachedBodyEl = null;
                let cachedBodyClass = "";
                let cachedBodyPadY = 0;
                let cachedRootEl = null;
                let cachedRootClass = "";
                let cachedBorderY = 0;
                let watchedRoot = null;
                let watchedSess = null;
                let watchedBody = null;
                const measureAndSend = () => {
                    rafPending = false;
                    const root = document.querySelector("[data-comp-seq]");
                    if (!root) {
                        lastSeq = null;
                        lastSentH = "";
                        cachedBodyEl = null;
                        cachedBodyClass = "";
                        cachedRootEl = null;
                        cachedRootClass = "";
                        return;
                    }
                    const seq = root.getAttribute("data-comp-seq");
                    if (seq !== lastSeq) {
                        lastSeq = seq;
                        lastSentH = "";
                        cachedBodyEl = null;
                        cachedBodyClass = "";
                        cachedRootEl = null;
                        cachedRootClass = "";
                        const prevBody = root.querySelector('[data-comp-part="body"]');
                        if (prevBody) prevBody.scrollTop = 0;
                    }
                    const header = root.querySelector('[data-comp-part="header"]');
                    const body = root.querySelector('[data-comp-part="body"]');
                    const inner = root.querySelector('[data-comp-part="body-inner"]');
                    if (!header) return;
                    let bodyH = 0;
                    if (body && inner) {
                        if (body !== cachedBodyEl || body.className !== cachedBodyClass) {
                            const cs = getComputedStyle(body);
                            cachedBodyPadY =
                                (parseFloat(cs.paddingTop) || 0) +
                                (parseFloat(cs.paddingBottom) || 0);
                            cachedBodyEl = body;
                            cachedBodyClass = body.className;
                        }
                        bodyH = inner.getBoundingClientRect().height + cachedBodyPadY;
                    }
                    if (root !== cachedRootEl || root.className !== cachedRootClass) {
                        const rcs = getComputedStyle(root);
                        cachedBorderY =
                            (parseFloat(rcs.borderTopWidth) || 0) +
                            (parseFloat(rcs.borderBottomWidth) || 0);
                        cachedRootEl = root;
                        cachedRootClass = root.className;
                    }
                    const total = header.getBoundingClientRect().height + bodyH + cachedBorderY;
                    const formatted = total.toFixed(2);
                    if (total > 0 && formatted !== lastSentH && seq) {
                        lastSentH = formatted;
                        dioxus.send("resize:" + seq + ":" + formatted);
                    }
                };
                const scheduleMeasure = () => {
                    if (!rafPending) {
                        rafPending = true;
                        requestAnimationFrame(measureAndSend);
                    }
                };
                const ro = new ResizeObserver(scheduleMeasure);
                const rootMo = new MutationObserver(() => syncObserved());
                const sessMo = new MutationObserver(() => syncObserved());
                const bodyMo = new MutationObserver(() => syncObserved());
                const syncObserved = () => {
                    const root = document.querySelector("[data-comp-seq]");
                    if (root !== watchedRoot) {
                        rootMo.disconnect();
                        watchedRoot = root;
                        if (root) {
                            rootMo.observe(root, {
                                childList: true,
                                subtree: false,
                                attributes: true,
                                attributeFilter: ["data-comp-seq"],
                            });
                        }
                    }
                    const sess = root ? root.querySelector(".comp-body-enter") : null;
                    if (sess !== watchedSess) {
                        sessMo.disconnect();
                        watchedSess = sess;
                        if (sess) {
                            sessMo.observe(sess, { childList: true, subtree: false });
                        }
                    }
                    const body = root ? root.querySelector('[data-comp-part="body"]') : null;
                    if (body !== watchedBody) {
                        bodyMo.disconnect();
                        watchedBody = body;
                        if (body) {
                            bodyMo.observe(body, { childList: true, subtree: false });
                        }
                    }
                    const seq = root ? root.getAttribute("data-comp-seq") : null;
                    const isNewSeq = seq !== lastSeq;
                    let changed = isNewSeq;
                    const next = new Set(
                        root
                            ? root.querySelectorAll(
                                  '[data-comp-part="header"], [data-comp-part="body-inner"]'
                              )
                            : []
                    );
                    for (const el of observeTargets) {
                        if (!next.has(el)) {
                            ro.unobserve(el);
                            observeTargets.delete(el);
                            changed = true;
                        }
                    }
                    for (const el of next) {
                        if (!observeTargets.has(el)) {
                            ro.observe(el);
                            observeTargets.add(el);
                            changed = true;
                        }
                    }
                    if (isNewSeq && seq) {
                        cachedBodyEl = null;
                        cachedRootEl = null;
                        setTimeout(measureAndSend, 0);
                    }
                    if (changed) {
                        cachedBodyEl = null;
                        cachedRootEl = null;
                        scheduleMeasure();
                    }
                };
                const mountHost = document.getElementById("main") || document.body;
                new MutationObserver(syncObserved).observe(mountHost, {
                    childList: true,
                    subtree: false,
                });
                syncObserved();
                await new Promise(() => {});
                "#,
            );
            let blur_seq = Rc::new(Cell::new(0u64));
            while let Ok(msg) = eval.recv::<String>().await {
                if let Some(rest) = msg.strip_prefix("resize:") {
                    if let Some((raw_seq, raw_h)) = rest.split_once(':')
                        && let Ok(msg_seq) = raw_seq.parse::<u64>()
                        && let Ok(content_h) = raw_h.parse::<f64>()
                        && let Some(req) = current_req.peek().clone()
                        && req.seq == msg_seq
                    {
                        *measured.borrow_mut() = Some((msg_seq, req.listing.id.clone(), content_h));
                        let _ = measured_tx_inner.send(Some((msg_seq, content_h)));
                        if win_ev.is_visible() {
                            let (x, y, phys_w, phys_h, _side) = compute_comp_drawer_rect(
                                req.anchor,
                                req.row_top_logical,
                                content_h,
                            );
                            let cur_pos = win_ev.outer_position().unwrap_or_default();
                            let cur_sz = win_ev.inner_size();
                            if cur_pos.x != x || cur_pos.y != y {
                                win_ev.set_outer_position(PhysicalPosition::new(x, y));
                            }
                            if cur_sz.width != phys_w
                                || (phys_h > cur_sz.height || cur_sz.height - phys_h >= 2)
                            {
                                win_ev.set_inner_size(PhysicalSize::new(phys_w, phys_h));
                            }
                        }
                    }
                    continue;
                }
                match msg.as_str() {
                    "enter" => {
                        hovered_flag.store(true, Ordering::Release);
                    }
                    "leave" => {
                        hovered_flag.store(false, Ordering::Release);
                        leave_tx.send_modify(|n| *n = n.wrapping_add(1));
                    }
                    "focus" => {
                        blur_seq.set(blur_seq.get().wrapping_add(1));
                        focused_flag.store(true, Ordering::Release);
                    }
                    "blur" => {
                        focused_flag.store(false, Ordering::Release);
                        let b_seq = blur_seq.get().wrapping_add(1);
                        blur_seq.set(b_seq);
                        let ov_f = Arc::clone(&overlay_focus);
                        let dr_f = Arc::clone(&focused_flag);
                        let dismiss = dismiss_blur_tx.clone();
                        let win_blur = win_ev.clone();
                        let blur_seq_check = Rc::clone(&blur_seq);
                        spawn(async move {
                            tokio::time::sleep(Duration::from_millis(COMP_BLUR_HANDSHAKE_MS)).await;
                            if blur_seq_check.get() != b_seq {
                                return;
                            }
                            if win_blur.is_visible()
                                && !ov_f.load(Ordering::Acquire)
                                && !dr_f.load(Ordering::Acquire)
                            {
                                dismiss.send_modify(|n| *n = n.wrapping_add(1));
                            }
                        });
                    }
                    "escape" => {
                        hovered_flag.store(false, Ordering::Release);
                        focused_flag.store(false, Ordering::Release);
                        dismiss_escape_tx.send_modify(|n| *n = n.wrapping_add(1));
                    }
                    _ => {}
                }
            }
        }
    });

    let Some(req) = current_req() else {
        return rsx! {
            div { class: "h-dvh-screen w-screen bg-canvas" }
        };
    };

    let listing = req.listing;
    let game = req.game;
    let trade_client = req.trade_client;
    let compared_mods = req.compared_mods;
    let is_locked = req.locked;
    let open_session_id = req.open_session_id;
    let est_h =
        estimate_comp_drawer_height(&listing, compared_mods.len(), req.equipment_specs.len());
    let (_, _, _, _, side) = compute_comp_drawer_rect(req.anchor, req.row_top_logical, est_h);
    let side_slug = side.slug();
    let swap_key = format!("swap-{}", listing.id);
    let price_txt = format_native_price(listing.price_amount, &listing.price_currency);
    let show_base_equiv = listing
        .normalized_base
        .filter(|v| v.is_finite() && *v > 0.0)
        .filter(|_| {
            !matches!(
                (listing.price_currency.as_str(), req.base_unit.as_str()),
                ("chaos", "c") | ("exalted", "ex")
            )
        })
        .map(|v| format!("{} {}", format_amount(v), req.base_unit));
    let hideout_token_opt = listing.hideout_token.clone();
    let whisper_opt = listing.whisper.clone();
    let hideout_snap = hideout_state();
    let hideout_meta = hideout_button_meta(
        &hideout_snap,
        &listing.id,
        trade_client.as_ref().is_some_and(TradeClient::has_session),
    );
    let whisper_copied = copied_whisper().as_deref() == Some(listing.id.as_str());
    let copied_sr_msg = if whisper_copied {
        "Copied trade whisper.".to_owned()
    } else {
        hideout_snap.last_announcement().to_owned()
    };

    let mut meta_specs: Vec<(String, &'static str)> = req.equipment_specs;
    if let Some(ilvl) = listing.item_level {
        meta_specs.push((format!("iLvl {ilvl}"), "text-muted"));
    }
    if listing.links >= 5 {
        meta_specs.push((format!("{}L", listing.links), "text-value font-medium"));
    }
    if listing.corrupted {
        meta_specs.push(("Corrupted".to_owned(), "text-corrupted-text font-medium"));
    }
    if let Some(ref hint) = listing.open_affix_hint {
        let tone = if hint.starts_with("Full") {
            "text-faint"
        } else {
            "text-value"
        };
        meta_specs.push((hint.clone(), tone));
    }

    let id_for_hideout = listing.id.clone();
    let id_for_whisper = listing.id.clone();
    let toggle_lock_tx = bridge.toggle_lock_tx;

    rsx! {
        div {
            class: "overlay-frame flex h-dvh-screen w-screen flex-col overflow-hidden text-body select-none",
            "data-comp-seq": "{req.seq}",
            "data-side": "{side_slug}",
            "data-locked": is_locked.to_string(),
            tabindex: "-1",

            span {
                class: "sr-only",
                role: "status",
                aria_live: "polite",
                "{copied_sr_msg}"
            }

            // Keyed on `open_session_id` so the inner directional slide runs once on
            // open (keeping root `.overlay-frame` stationary with zero DWM shadow peel).
            for sess in [open_session_id] {
                {
                    let id_hideout = id_for_hideout.clone();
                    let id_whisper = id_for_whisper.clone();
                    let hideout_for_sess = hideout_token_opt.clone();
                    let tc_for_sess = trade_client.clone();
                    let hideout_meta_for_sess = hideout_meta.clone();
                    let hideout_err_banner = hideout_meta.error.clone();
                    let whisper_for_sess = whisper_opt.clone();
                    let toggle_lock_for_sess = toggle_lock_tx.clone();
                    let notif_for_whisper = bridge.notif_sender.clone();
                    let swap_key_hdr = swap_key.clone();
                    let swap_key_body = swap_key.clone();
                    let specs_for_sess = meta_specs.clone();
                    rsx! {
                main {
                    key: "comp-sess-{sess}",
                    class: "comp-body-enter flex min-h-0 flex-1 flex-col overflow-hidden",
                    aria_label: "Competing listing comparison",
                    "data-side": "{side_slug}",

                    // Header: price, fixed-width trade actions, lock toggle, seller, age & metadata
                    div {
                        class: if compared_mods.is_empty() {
                            "shrink-0 bg-elevated px-3 py-2.5 space-y-1.5"
                        } else {
                            "shrink-0 border-b border-line-strong bg-elevated px-3 py-2.5 space-y-1.5"
                        },
                        "data-comp-part": "header",
                        div { class: "flex items-center justify-between gap-2",
                            for sk in [swap_key_hdr] {
                                div {
                                    key: "hdr-{sk}",
                                    class: "comp-swap-fade nums flex min-w-0 items-baseline gap-1.5",
                                    span {
                                        class: if listing.suspect_outlier {
                                            "whitespace-nowrap text-base font-medium leading-5 text-stale line-through"
                                        } else {
                                            "whitespace-nowrap text-base font-medium leading-5 text-value"
                                        },
                                        "{price_txt}"
                                    }
                                    if let Some(ref eq) = show_base_equiv {
                                        span { class: "truncate text-xs text-muted", "{eq}" }
                                    }
                                }
                            }
                            div { class: "flex shrink-0 items-center gap-1",
                                if let (Some(token), Some(tc)) = (hideout_for_sess, tc_for_sess) {
                                    button {
                                        r#type: "button",
                                        class: "comp-action-btn min-w-[78px]",
                                        disabled: hideout_meta_for_sess.sending,
                                        "aria-busy": hideout_meta_for_sess.sending.to_string(),
                                        "data-copied": hideout_meta_for_sess.sent.to_string(),
                                        "data-error": hideout_meta_for_sess.error.is_some().to_string(),
                                        title: "{hideout_meta_for_sess.tooltip}",
                                        aria_label: "{hideout_meta_for_sess.tooltip}",
                                        onclick: move |_| {
                                            spawn_hideout_travel(
                                                hideout_state,
                                                tc.clone(),
                                                game,
                                                id_hideout.clone(),
                                                token.clone(),
                                                None,
                                                None,
                                            );
                                        },
                                        Glyph {
                                            kind: hideout_meta_for_sess.glyph,
                                            size: 11,
                                        }
                                        span { "{hideout_meta_for_sess.label}" }
                                    }
                                }
                                if let Some(whisper) = whisper_for_sess {
                                    button {
                                        r#type: "button",
                                        class: "comp-action-btn min-w-[76px]",
                                        "data-copied": whisper_copied.to_string(),
                                        title: "Copy trade whisper",
                                        aria_label: if whisper_copied {
                                            "Copied trade whisper".to_owned()
                                        } else {
                                            "Copy trade whisper".to_owned()
                                        },
                                        onclick: move |_| {
                                            if copy_to_clipboard(&whisper) {
                                                let seq = copied_whisper_seq.peek().wrapping_add(1);
                                                copied_whisper_seq.set(seq);
                                                copied_whisper.set(Some(id_whisper.clone()));
                                                spawn(async move {
                                                    tokio::time::sleep(Duration::from_millis(
                                                        COMP_COPY_TTL_MS,
                                                    ))
                                                    .await;
                                                    if *copied_whisper_seq.peek() == seq {
                                                        copied_whisper.set(None);
                                                    }
                                                });
                                            } else {
                                                notif_for_whisper.emit(clipboard_error_alert());
                                            }
                                        },
                                        crate::ui::primitives::CopyStateGlyph {
                                            copied: whisper_copied,
                                            size: 11,
                                        }
                                        span { if whisper_copied { "Copied" } else { "Whisper" } }
                                    }
                                }
                                button {
                                    r#type: "button",
                                    class: "comp-lock-btn",
                                    aria_pressed: is_locked.to_string(),
                                    title: if is_locked {
                                        "Unlock comparison drawer"
                                    } else {
                                        "Lock comparison drawer"
                                    },
                                    aria_label: if is_locked {
                                        "Unlock comparison drawer"
                                    } else {
                                        "Lock comparison drawer"
                                    },
                                    onclick: move |_| {
                                        toggle_lock_for_sess.send_modify(|n| *n = n.wrapping_add(1));
                                    },
                                    Glyph {
                                        kind: if is_locked { GlyphKind::Lock } else { GlyphKind::Unlock },
                                        size: 12,
                                    }
                                }
                            }
                        }

                        // Seller, age & item metadata flags
                        div { class: "nums flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-xs text-muted",
                            span {
                                class: "max-w-[136px] truncate text-body",
                                title: "{listing.seller_account}",
                                "{listing.seller_account}"
                            }
                            if listing.seller_listing_count > 1 {
                                span { class: "text-faint", "×{listing.seller_listing_count}" }
                            }
                            span { class: "text-faint/60", "aria-hidden": "true", "·" }
                            if listing.suspect_outlier {
                                span {
                                    class: "inline-flex items-center gap-0.5 text-stale",
                                    title: "Stale outlier listing",
                                    Glyph { kind: GlyphKind::Clock, size: 10 }
                                    span { "{listing.age_label}" }
                                }
                            } else {
                                span { class: "text-faint", "{listing.age_label}" }
                            }
                            for (label, tone) in specs_for_sess {
                                span { class: "text-faint/60", "aria-hidden": "true", "·" }
                                span { class: "{tone}", "{label}" }
                            }
                        }
                        if let Some(ref err) = hideout_err_banner {
                            div {
                                class: "flex items-center gap-1.5 text-xs text-danger-text",
                                role: "alert",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                span { class: "truncate", title: "{err}", "{err}" }
                            }
                        }
                    }

                    // Competing listing modifiers with factual neutral roll deltas
                    if !compared_mods.is_empty() {
                        div {
                            class: "min-h-0 flex-1 overflow-y-auto overscroll-contain px-3 py-2",
                            "data-comp-part": "body",
                            for sk in [swap_key_body] {
                                div {
                                    key: "{sk}",
                                    class: "well comp-swap-fade",
                                    "data-comp-part": "body-inner",
                                    div {
                                        class: "label-sc flex items-center justify-between gap-2 border-b border-line-strong bg-raised px-2.5 py-1.5",
                                        span { "Mods" }
                                        span { "Vs Yours" }
                                    }
                                    for (idx, cm) in compared_mods.iter().enumerate() {
                                        {
                                            let next_explicit = idx + 1 < compared_mods.len()
                                                && !is_implicit_section_mod(compared_mods[idx + 1].kind);
                                            let row_cls = if is_implicit_section_mod(cm.kind) && next_explicit {
                                                "comp-mod-row comp-mod-row-section-end"
                                            } else {
                                                "comp-mod-row"
                                            };
                                            let mod_cls = comp_mod_text_class(cm.kind);
                                            rsx! {
                                                div { key: "cm-{idx}", class: "{row_cls}",
                                                    span { class: "nums min-w-0 flex-1 break-words text-xs leading-snug {mod_cls}",
                                                        "{cm.text}"
                                                    }
                                                    if let Some(ref d) = cm.delta {
                                                        {
                                                            let delta_cls = comp_delta_class(d.direction);
                                                            let delta_tip = comp_delta_title(d.direction);
                                                            let delta_txt = format_comp_delta_label(d);
                                                            rsx! {
                                                                span {
                                                                    class: "nums shrink-0 text-xs font-medium {delta_cls}",
                                                                    title: "{delta_tip}",
                                                                    aria_label: "{delta_tip}: {delta_txt}",
                                                                    "{delta_txt}"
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
                }
                    }
                }
            }
        }
    }
}

const fn comp_mod_text_class(kind: ModKind) -> &'static str {
    match kind {
        ModKind::Fractured => "text-mod-fractured",
        ModKind::Crafted => "text-mod-crafted",
        ModKind::Implicit | ModKind::Enchant => "text-mod-implicit",
        ModKind::Explicit | ModKind::Rune | ModKind::Desecrated | ModKind::Scourge => "text-body",
    }
}

/// Maps competitor roll delta direction to factual neutral polarity tokens
/// (avoiding profit/loss red/green semantics that invert for sellers vs buyers).
pub const fn comp_delta_class(dir: DeltaDirection) -> &'static str {
    match dir {
        DeltaDirection::Higher => "text-value",
        DeltaDirection::Lower => "text-muted",
        DeltaDirection::Equal => "text-faint",
    }
}

/// Formats a competitor roll delta using directional arrows (U+2191 / U+2193) and
/// Unicode minus (U+2212) for tabular clarity.
pub fn format_comp_delta_label(delta: &ModRollDelta) -> String {
    match delta.direction {
        DeltaDirection::Higher => format!("↑ {}", delta.label),
        DeltaDirection::Lower => format!("↓ {}", delta.label.replace('-', "−")),
        DeltaDirection::Equal => "=".to_owned(),
    }
}

const fn comp_delta_title(dir: DeltaDirection) -> &'static str {
    match dir {
        DeltaDirection::Higher => "Higher roll than your item",
        DeltaDirection::Lower => "Lower roll than your item",
        DeltaDirection::Equal => "Same roll as your item",
    }
}

#[cfg(test)]
mod tests {
    use dioxus::desktop::tao::dpi::{LogicalSize, Size};
    use dioxus::desktop::tao::window::Theme;

    use super::*;

    #[test]
    fn comp_drawer_window_builder_is_frameless_hidden_unfocused_always_on_top() {
        let builder = build_comp_drawer_window_builder();
        let attrs = &builder.window;
        assert!(!attrs.visible);
        assert!(!attrs.focused);
        assert!(!attrs.decorations);
        assert!(attrs.always_on_top);
        assert!(!attrs.resizable);
        assert_eq!(attrs.preferred_theme, Some(Theme::Dark));
        assert_eq!(
            attrs.inner_size,
            Some(Size::Logical(LogicalSize::new(
                f64::from(COMP_DRAWER_WIDTH),
                220.0,
            )))
        );
    }

    #[test]
    fn computes_comp_drawer_rect_left_flush_right_flip_clamping_and_hidpi() {
        let mon = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };

        // Default left-edge anchor flush against the overlay at 1x DPI.
        let (lx, ly, lw, lh, lside) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (700, 120),
                size: (520, 640),
                monitor: mon,
                scale: 1.0,
            },
            300.0,
            240.0,
        );
        assert_eq!(lside, CompDrawerSide::Left);
        assert_eq!(lw, u32::try_from(COMP_DRAWER_WIDTH).unwrap());
        assert_eq!(lh, 240);
        assert_eq!(lx, 700 - COMP_DRAWER_WIDTH - COMP_DRAWER_GAP);
        assert_eq!(ly, 120 + 300 - 12);

        // Near left monitor edge flips cleanly to the right side of the overlay.
        let (rx, ry, rw, _, rside) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (100, 120),
                size: (436, 520),
                monitor: mon,
                scale: 1.0,
            },
            200.0,
            200.0,
        );
        assert_eq!(rside, CompDrawerSide::Right);
        assert_eq!(rx, 100 + 436 + COMP_DRAWER_GAP);
        assert_eq!(rw, u32::try_from(COMP_DRAWER_WIDTH).unwrap());
        assert_eq!(ry, 120 + 200 - 12);

        // Near bottom monitor edge clamps upward inside MONITOR_MARGIN.
        let (_, by, _, bh, _) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (700, 400),
                size: (520, 640),
                monitor: mon,
                scale: 1.0,
            },
            600.0,
            300.0,
        );
        assert_eq!(bh, 300);
        assert_eq!(by, 1080 - 300 - MONITOR_MARGIN);

        // Fractional HiDPI (1.25x) scales MONITOR_MARGIN (15px) and COMP_DRAWER_GAP (5px).
        let left_mon = MonitorRect {
            x: -2560,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let (hx, hy, hw, hh, hside) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (-1400, 100),
                size: (650, 700),
                monitor: left_mon,
                scale: 1.25,
            },
            240.0,
            250.0,
        );
        assert_eq!(hside, CompDrawerSide::Left);
        assert_eq!(hw, 390);
        assert_eq!(hh, 313);
        assert_eq!(hx, -1400 - 390 - scale_logical_px(COMP_DRAWER_GAP, 1.25));
        assert!(hx >= left_mon.x + scale_logical_px(MONITOR_MARGIN, 1.25));
        assert!(hy >= left_mon.y + scale_logical_px(MONITOR_MARGIN, 1.25));
    }

    #[test]
    fn computes_comp_drawer_rect_compact_non_finite_and_narrow_monitor() {
        let mon = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };

        // Zero-mod compact height respects COMP_DRAWER_MIN_HEIGHT (64px), not 96px.
        let (_, _, _, compact_h, _) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (700, 120),
                size: (520, 640),
                monitor: mon,
                scale: 1.0,
            },
            100.0,
            72.0,
        );
        assert_eq!(compact_h, 72);

        // Non-finite height and row_top_logical degrade safely to bounded defaults.
        let (_, nf_y, _, nf_h, _) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (700, 120),
                size: (520, 640),
                monitor: mon,
                scale: 1.0,
            },
            f64::NAN,
            f64::INFINITY,
        );
        assert_eq!(nf_h, 64);
        assert_eq!(nf_y, 120 - 12);

        // Narrow monitor where neither side fits full width clamps inside monitor bounds.
        let narrow = MonitorRect {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        };
        let (nx, ny, nw, nh, nside) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (100, 40),
                size: (420, 400),
                monitor: narrow,
                scale: 1.0,
            },
            120.0,
            240.0,
        );
        assert_eq!(nside, CompDrawerSide::Right);
        assert!(nx >= MONITOR_MARGIN);
        assert!(nx + i32::try_from(nw).unwrap() <= narrow.width - MONITOR_MARGIN);
        assert!(ny >= MONITOR_MARGIN);
        assert!(ny + i32::try_from(nh).unwrap() <= narrow.height - MONITOR_MARGIN);

        // Medium-narrow monitor where neither side fits full 312px shrinks down to >= 240px
        // instead of overlapping the anchor overlay.
        let medium = MonitorRect {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        let (rx, _, rw, _, rside) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (100, 40),
                size: (420, 400),
                monitor: medium,
                scale: 1.0,
            },
            120.0,
            240.0,
        );
        assert_eq!(rside, CompDrawerSide::Right);
        assert_eq!(rx, 100 + 420 + COMP_DRAWER_GAP);
        assert_eq!(
            i32::try_from(rw).unwrap(),
            medium.width - MONITOR_MARGIN - (100 + 420 + COMP_DRAWER_GAP)
        );
        assert!(i32::try_from(rw).unwrap() >= COMP_DRAWER_MIN_WIDTH);
        assert!(i32::try_from(rw).unwrap() < COMP_DRAWER_WIDTH);

        let (lx, _, lw, _, lside) = compute_comp_drawer_rect(
            OverlayAnchorRect {
                pos: (280, 40),
                size: (420, 400),
                monitor: medium,
                scale: 1.0,
            },
            120.0,
            240.0,
        );
        assert_eq!(lside, CompDrawerSide::Left);
        assert_eq!(lx, MONITOR_MARGIN);
        assert_eq!(lx + i32::try_from(lw).unwrap() + COMP_DRAWER_GAP, 280);
        assert!(i32::try_from(lw).unwrap() >= COMP_DRAWER_MIN_WIDTH);
        assert!(i32::try_from(lw).unwrap() < COMP_DRAWER_WIDTH);
    }

    #[test]
    fn estimates_comp_drawer_height_and_bridge_hides_and_sequences_monotonically() {
        let mut listing = TradeListing {
            id: "h1".to_owned(),
            price_amount: 10.0,
            price_currency: "chaos".to_owned(),
            normalized_base: Some(10.0),
            seller_account: "Seller".to_owned(),
            seller_listing_count: 1,
            indexed_at: 0,
            age_label: "1m".to_owned(),
            item_level: Some(84),
            links: 0,
            corrupted: false,
            whisper: None,
            hideout_token: None,
            key_mods: Vec::new(),
            mod_details: Vec::new(),
            open_affix_hint: None,
            equipment: avarum_core::trade_query::ListingEquipmentStats::default(),
            suspect_outlier: false,
        };
        assert_eq!(estimate_comp_drawer_height(&listing, 0, 0), 82.0);
        let h4 = estimate_comp_drawer_height(&listing, 4, 0);
        assert_eq!(h4, 82.0 + 29.0 + 18.0 + 4.0 * 30.0);
        assert_eq!(estimate_comp_drawer_height(&listing, 4, 2), h4 + 14.0);
        listing.open_affix_hint = Some("1P·3S · Open Prefix".to_owned());
        assert_eq!(estimate_comp_drawer_height(&listing, 4, 0), h4 + 14.0);
        assert_eq!(
            estimate_comp_drawer_height(&listing, 30, 0),
            82.0 + 29.0 + 18.0 + 12.0 * 30.0 + 14.0
        );

        let (sd_tx, _) = watch::channel(false);
        let notif_ch = crate::notifications::NotificationChannel::new();
        let bridge = CompDrawerBridge::new(sd_tx, notif_ch.sender());
        assert_eq!(bridge.next_seq(), 1);
        assert_eq!(bridge.next_seq(), 2);
        assert_eq!(bridge.next_open_session_id(), 1);
        assert_eq!(bridge.next_open_session_id(), 2);
        bridge.drawer_hovered.store(true, Ordering::Release);
        bridge.drawer_focused.store(true, Ordering::Release);
        bridge.locked.store(true, Ordering::Release);
        let _ = bridge.request_tx.send(Some(CompDrawerRequest {
            seq: 1,
            open_session_id: 1,
            locked: true,
            listing,
            game: Game::Poe1,
            trade_client: None,
            equipment_specs: Vec::new(),
            compared_mods: Vec::new(),
            base_unit: "c".to_owned(),
            row_top_logical: 100.0,
            anchor: OverlayAnchorRect {
                pos: (700, 120),
                size: (520, 640),
                monitor: MonitorRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                scale: 1.0,
            },
        }));
        bridge.hide();
        assert!(bridge.request_tx.borrow().is_none());
        assert!(!bridge.drawer_hovered.load(Ordering::Acquire));
        assert!(!bridge.drawer_focused.load(Ordering::Acquire));
        assert!(!bridge.locked.load(Ordering::Acquire));
    }

    #[test]
    fn diagonal_safe_triangle_guards_corridor_without_blocking_vertical_scan() {
        // Left-side drawer spanning overlay viewport y = [150, 420].
        // Moving diagonally left-down toward the drawer activates hold.
        assert!(is_moving_toward_drawer(
            (180.0, 220.0),
            (140.0, 244.0),
            CompDrawerSide::Left,
            436.0,
            150.0,
            420.0,
        ));
        // Moving straight down the Price column does NOT activate hold (instant row swap).
        assert!(!is_moving_toward_drawer(
            (180.0, 220.0),
            (180.0, 256.0),
            CompDrawerSide::Left,
            436.0,
            150.0,
            420.0,
        ));
        // Moving right away from a Left drawer does NOT activate hold.
        assert!(!is_moving_toward_drawer(
            (180.0, 220.0),
            (220.0, 240.0),
            CompDrawerSide::Left,
            436.0,
            150.0,
            420.0,
        ));
        // Moving steeply down with tiny leftward drift misses the drawer span -> no hold.
        assert!(!is_moving_toward_drawer(
            (180.0, 220.0),
            (178.0, 260.0),
            CompDrawerSide::Left,
            436.0,
            150.0,
            420.0,
        ));
        // Right-side drawer mirrors cleanly toward edge x = 436.
        assert!(is_moving_toward_drawer(
            (240.0, 220.0),
            (280.0, 240.0),
            CompDrawerSide::Right,
            436.0,
            150.0,
            420.0,
        ));
        assert!(!is_moving_toward_drawer(
            (240.0, 220.0),
            (200.0, 240.0),
            CompDrawerSide::Right,
            436.0,
            150.0,
            420.0,
        ));
    }

    #[test]
    fn comp_deltas_use_neutral_polarity_and_unicode_minus() {
        assert_eq!(comp_delta_class(DeltaDirection::Higher), "text-value");
        assert_eq!(comp_delta_class(DeltaDirection::Lower), "text-muted");
        assert_eq!(comp_delta_class(DeltaDirection::Equal), "text-faint");
        assert_eq!(
            format_comp_delta_label(&ModRollDelta {
                diff: 10.0,
                direction: DeltaDirection::Higher,
                label: "+10".to_owned(),
            }),
            "↑ +10"
        );
        assert_eq!(
            format_comp_delta_label(&ModRollDelta {
                diff: -7.0,
                direction: DeltaDirection::Lower,
                label: "-7".to_owned(),
            }),
            "↓ −7"
        );
        assert_eq!(
            format_comp_delta_label(&ModRollDelta {
                diff: 0.0,
                direction: DeltaDirection::Equal,
                label: "=".to_owned(),
            }),
            "="
        );
    }
}

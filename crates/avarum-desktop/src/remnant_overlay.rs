//! Pre-warmed, non-focus-stealing row-aligned vertical price rail docked flush
//! beside PoE 2's left-anchored Runeshape Combinations parchment panel.
//!
//! Uses flat OKLCH charcoal
//! surface (`--bg-base`), `1px` translucent warm-white hairline border, native
//! Windows DWM shadow, non-focusable (`WS_EX_NOACTIVATE`) window so players can
//! click runes beside the rail without focus fighting, and Instrument Sans tabular
//! price badges vertically aligned to each in-game row's OCR bounding box.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use avarum_core::remnant_pricer::{PricedRemnantRow, RemnantValuation};
use chrono::Utc;
use dioxus::desktop::tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use dioxus::desktop::tao::monitor::MonitorHandle;
#[cfg(target_os = "windows")]
use dioxus::desktop::tao::platform::windows::WindowBuilderExtWindows;
use dioxus::desktop::tao::window::Theme;
use dioxus::desktop::{
    Config as DesktopConfig, DesktopContext, WindowBuilder, WindowCloseBehaviour, use_window,
};
use dioxus::prelude::*;
use tokio::sync::watch;

use crate::format::{format_clean_amount, format_timestamp_freshness};
use crate::hotkey::{MONITOR_MARGIN, MonitorRect, pick_monitor_index_for_cursor, scale_logical_px};
use crate::remnant_ocr::WindowBounds;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::format_dual_price_parts;

/// Logical width of the docked vertical Remnant price rail (`px`).
pub const REMNANT_RAIL_WIDTH: i32 = 148;
/// Logical width of the compact empty/error status pill (`px`).
pub const REMNANT_STATUS_PILL_WIDTH: i32 = 228;
/// Logical horizontal gap (`px`) separating the rail from the parchment book's right edge.
pub const RAIL_PANEL_GAP: i32 = 4;
/// Logical height of the quiet top header strip (`px`).
const RAIL_HEADER_HEIGHT: f64 = 28.0;
/// Logical top/bottom padding inside the aligned badge track (`px`).
const RAIL_TRACK_PAD_Y: f64 = 6.0;
/// Minimum vertical clearance (`px`) enforced between adjacent aligned badges.
const MIN_BADGE_GAP: f64 = 4.0;
/// Logical height (`px`) for a two-line priced badge (top pick, dual div/ex, or thin/stale).
const TALL_BADGE_HEIGHT: f64 = 40.0;
/// Logical height (`px`) for a single-line routine priced badge.
const COMPACT_BADGE_HEIGHT: f64 = 28.0;
/// Logical height (`px`) for an unpriced pool row marker (`- Pool`).
const POOL_BADGE_HEIGHT: f64 = 24.0;
/// Logical height (`px`) of the compact empty status pill.
const EMPTY_PILL_HEIGHT: f64 = 66.0;
/// Logical height (`px`) of the compact error status pill.
const ERROR_PILL_HEIGHT: f64 = 96.0;
/// Window title matched by `hotkey::is_overlay_window_title`.
pub const REMNANT_OVERLAY_TITLE: &str = "Avarum remnant pricer";

/// Payload pushed from `OverlayController` into the pre-warmed [`RemnantOverlayApp`].
#[derive(Clone, PartialEq)]
pub struct RemnantOverlayRequest {
    /// Monotonic reveal/rescan sequence number.
    pub seq: u64,
    /// Active PoE 2 league name.
    pub league: String,
    /// Short base pricing currency unit (`"ex"`).
    pub base_unit: String,
    /// Base-unit price of 1 Divine Orb, if known.
    pub divine_rate: Option<f64>,
    /// Newest exchange/ninja timestamp included in the lookup index (Unix seconds).
    pub updated_at: Option<i64>,
    /// Matched Remnant rewards produced by `avarum_core::remnant_pricer` (ranked best-first).
    pub rows: Vec<PricedRemnantRow>,
    /// Physical desktop origin `(x, y)` of the OCR capture region.
    pub capture_origin: (i32, i32),
    /// Detected Runeshape parchment panel bounds in physical desktop coordinates, when found.
    pub panel_bounds: Option<WindowBounds>,
    /// Fallback physical anchor coordinate `(x, y)` when `panel_bounds` is absent.
    pub anchor_point: (i32, i32),
    /// Optional error sentence when capture, OCR, or price-index lookup could not run.
    pub error_message: Option<String>,
    /// `true` while a debounced scroll/tab auto-rescan is in flight (quietly dims stale badges).
    pub scanning: bool,
    /// `true` when triggered from Settings `"Test Remnant Overlay"` preview.
    pub is_preview: bool,
}

/// Shared channels coordinating `OverlayController` and the pre-warmed [`RemnantOverlayApp`].
#[derive(Clone)]
pub struct RemnantOverlayBridge {
    /// Broadcasts `Some(request)` to show/update the rail or `None` to hide it.
    pub request_tx: watch::Sender<Option<RemnantOverlayRequest>>,
    /// App-wide shutdown signal so the secondary window closes cleanly on exit.
    pub shutdown_tx: watch::Sender<bool>,
    next_seq: Arc<AtomicU64>,
}

impl RemnantOverlayBridge {
    /// Creates a new bridge sharing `shutdown_tx` with `OverlayBridge`.
    pub fn new(shutdown_tx: watch::Sender<bool>) -> Self {
        let (request_tx, _) = watch::channel(None);
        Self {
            request_tx,
            shutdown_tx,
            next_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Allocates the next non-zero monotonic reveal sequence number.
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

    /// Pushes `request` to the pre-warmed Remnant price rail window.
    pub fn show(&self, request: RemnantOverlayRequest) {
        let _ = self.request_tx.send_replace(Some(request));
    }

    /// Toggles the quiet `scanning` visual state on the currently visible rail
    /// without altering `seq` or repositioning the window.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn set_scanning(&self, scanning: bool) {
        self.request_tx.send_if_modified(|cur| {
            let Some(req) = cur.as_mut() else {
                return false;
            };
            if req.scanning == scanning {
                return false;
            }
            req.scanning = scanning;
            true
        });
    }

    /// Returns `true` when a Remnant overlay request is currently active.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.request_tx.borrow().is_some()
    }

    /// Hides the Remnant price rail window immediately.
    pub fn hide(&self) {
        if self.request_tx.borrow().is_some() {
            let _ = self.request_tx.send_replace(None);
        }
    }
}

impl PartialEq for RemnantOverlayBridge {
    fn eq(&self, other: &Self) -> bool {
        self.request_tx.same_channel(&other.request_tx)
    }
}

/// One vertically placed badge inside the rail track, referencing `row_index` in `req.rows`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedRailBadge {
    /// Index into [`RemnantOverlayRequest::rows`].
    pub row_index: usize,
    /// `true` when this row is the highest-value liquid reward on screen.
    pub is_best: bool,
    /// Logical top offset (`px`) inside the rail body container (below the header).
    pub top_logical_px: f64,
    /// Logical badge height (`px`).
    pub height_logical_px: f64,
}

/// Complete physical window placement and logical badge positions for the price rail.
#[derive(Debug, Clone, PartialEq)]
pub struct RailLayout {
    /// Physical outer window `(x, y, width, height)` clamped to the target monitor.
    pub window_rect: (i32, i32, u32, u32),
    /// Logical height (`px`) required by the badge track inside the scrollable rail body.
    pub track_height_logical: f64,
    /// Row badges ordered top-to-bottom with guaranteed non-overlapping vertical offsets.
    pub badges: Vec<PositionedRailBadge>,
}

/// Builds deterministic per-row DOM keys for the Remnant rail so matching rows glide
/// smoothly to updated Y coordinates across OCR rescans, even when ranking order shifts
/// or duplicate reward names appear on screen.
#[must_use]
pub fn remnant_badge_keys(rows: &[PricedRemnantRow]) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, usize> =
        std::collections::HashMap::with_capacity(rows.len());
    rows.iter()
        .map(|row| {
            let base = match &row.valuation {
                RemnantValuation::Priced { display_name, .. } => {
                    format!("priced:{}:{}", row.quantity, display_name)
                }
                RemnantValuation::UnpricedPool { label } => {
                    format!("pool:{}:{}", row.quantity, label)
                }
            };
            let occ = seen.entry(base.clone()).or_insert(0);
            let key = format!("{base}#{occ}");
            *occ += 1;
            key
        })
        .collect()
}

/// Returns the index of the single highest-value liquid priced row (`thin == false`), if any.
#[must_use]
pub fn find_best_liquid_row_index(rows: &[PricedRemnantRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter_map(|(idx, row)| match row.valuation {
            RemnantValuation::Priced {
                thin: false,
                total_base,
                ..
            } if total_base.is_finite() => Some((idx, total_base)),
            _ => None,
        })
        .max_by(|(ia, va), (ib, vb)| va.total_cmp(vb).then_with(|| ib.cmp(ia)))
        .map(|(idx, _)| idx)
}

/// Computes the deterministic logical badge height (`px`) for `row`.
#[must_use]
fn badge_height_for_row(
    row: &PricedRemnantRow,
    is_best: bool,
    base_unit: &str,
    divine_rate: Option<f64>,
) -> f64 {
    match &row.valuation {
        RemnantValuation::UnpricedPool { .. } => POOL_BADGE_HEIGHT,
        RemnantValuation::Priced {
            total_base,
            thin,
            stale,
            from_exchange_bid,
            ..
        } => {
            let (_, _, sec) = format_dual_price_parts(*total_base, base_unit, divine_rate);
            let has_second_line = (is_best && row.quantity > 1)
                || sec.is_some()
                || *thin
                || *stale
                || !*from_exchange_bid;
            if has_second_line {
                TALL_BADGE_HEIGHT
            } else {
                COMPACT_BADGE_HEIGHT
            }
        }
    }
}

/// Computes physical window bounds and collision-free, row-aligned logical badge
/// positions for the docked Remnant vertical price rail (or compact status pill
/// when empty/error).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn compute_remnant_rail_layout(
    rows: &[PricedRemnantRow],
    base_unit: &str,
    divine_rate: Option<f64>,
    capture_origin: (i32, i32),
    panel_bounds: Option<WindowBounds>,
    anchor_point: (i32, i32),
    has_error: bool,
    monitor: MonitorRect,
    scale: f64,
) -> RailLayout {
    let scale = scale.max(1.0);
    let margin = scale_logical_px(MONITOR_MARGIN, scale);
    let gap = scale_logical_px(RAIL_PANEL_GAP, scale);
    let min_x = monitor.x.saturating_add(margin);
    let min_y = monitor.y.saturating_add(margin);
    let max_avail_w = monitor
        .width
        .saturating_sub(margin.saturating_mul(2))
        .max(120);
    let max_avail_h = monitor
        .height
        .saturating_sub(margin.saturating_mul(2))
        .max(64);

    // Preferred horizontal dock: immediately right of the parchment panel (or fallback anchor).
    let raw_x = if let Some(pb) = panel_bounds {
        #[allow(clippy::cast_possible_wrap)]
        pb.x.saturating_add(pb.width as i32).saturating_add(gap)
    } else {
        anchor_point.0.saturating_add(gap)
    };

    let status_pill = || {
        compute_status_pill_layout(
            raw_x,
            panel_bounds.map_or(anchor_point.1, |pb| pb.y),
            has_error,
            monitor,
            scale,
        )
    };
    if has_error || rows.is_empty() {
        return status_pill();
    }

    let phys_w = scale_logical_px(REMNANT_RAIL_WIDTH, scale).clamp(120, max_avail_w);
    let max_x = monitor
        .x
        .saturating_add(monitor.width)
        .saturating_sub(phys_w)
        .saturating_sub(margin)
        .max(min_x);
    let dock_x = raw_x.clamp(min_x, max_x);

    let entries = build_sorted_rail_entries(rows, base_unit, divine_rate, capture_origin, scale);

    #[allow(clippy::cast_possible_truncation)]
    let header_phys = (RAIL_HEADER_HEIGHT * scale).ceil() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let pad_top_phys = (RAIL_TRACK_PAD_Y * scale).ceil() as i32;

    // Position the rail top so the header sits cleanly right above the topmost row's badge.
    let Some(&(_, _, first_center_phys, first_h)) = entries.first() else {
        return status_pill();
    };
    let first_half_phys = first_h * scale * 0.5;
    #[allow(clippy::cast_possible_truncation)]
    let ideal_top_phys =
        (first_center_phys - first_half_phys).round() as i32 - header_phys - pad_top_phys;
    let mut rail_top_phys = ideal_top_phys.max(min_y);

    // First layout pass to compute required track height.
    let (mut badges, mut track_h) = layout_badges_for_origin(
        &entries,
        f64::from(rail_top_phys.saturating_add(header_phys)),
        scale,
    );

    let total_logical_h = RAIL_HEADER_HEIGHT + track_h;
    #[allow(clippy::cast_possible_truncation)]
    let phys_h = ((total_logical_h * scale).ceil() as i32).clamp(64, max_avail_h);
    let max_y = monitor
        .y
        .saturating_add(monitor.height)
        .saturating_sub(phys_h)
        .saturating_sub(margin)
        .max(min_y);

    // If clamping shifts the rail upward, recompute badge offsets relative to the shifted top.
    let clamped_top = rail_top_phys.clamp(min_y, max_y);
    if clamped_top != rail_top_phys {
        rail_top_phys = clamped_top;
        let (relaid, new_track_h) = layout_badges_for_origin(
            &entries,
            f64::from(rail_top_phys.saturating_add(header_phys)),
            scale,
        );
        badges = relaid;
        track_h = new_track_h;
    }

    #[allow(clippy::cast_sign_loss)]
    RailLayout {
        window_rect: (dock_x, rail_top_phys, phys_w as u32, phys_h as u32),
        track_height_logical: track_h,
        badges,
    }
}

/// Computes physical vertical centers and logical heights for every priced
/// remnant row, sorted top-to-bottom for deterministic rail badge layout.
fn build_sorted_rail_entries(
    rows: &[PricedRemnantRow],
    base_unit: &str,
    divine_rate: Option<f64>,
    capture_origin: (i32, i32),
    scale: f64,
) -> Vec<(usize, bool, f64, f64)> {
    let best_idx = find_best_liquid_row_index(rows);
    let mut entries: Vec<(usize, bool, f64, f64)> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let is_best = best_idx == Some(idx);
            let h = badge_height_for_row(row, is_best, base_unit, divine_rate);
            let src_h = if row.source_height.is_finite() && row.source_height > 0.0 {
                f64::from(row.source_height)
            } else {
                22.0 * scale
            };
            let src_y = if row.source_y.is_finite() {
                f64::from(row.source_y)
            } else {
                0.0
            };
            let center_y_phys = f64::from(capture_origin.1) + src_y + src_h * 0.5;
            (idx, is_best, center_y_phys, h)
        })
        .collect();
    entries.sort_by(|a, b| a.2.total_cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
    entries
}

/// Computes clamped physical bounds for the compact empty/error status pill.
fn compute_status_pill_layout(
    raw_x: i32,
    desired_y: i32,
    has_error: bool,
    monitor: MonitorRect,
    scale: f64,
) -> RailLayout {
    let margin = scale_logical_px(MONITOR_MARGIN, scale);
    let min_x = monitor.x.saturating_add(margin);
    let min_y = monitor.y.saturating_add(margin);
    let max_avail_w = monitor
        .width
        .saturating_sub(margin.saturating_mul(2))
        .max(120);
    let max_avail_h = monitor
        .height
        .saturating_sub(margin.saturating_mul(2))
        .max(64);
    let phys_w = scale_logical_px(REMNANT_STATUS_PILL_WIDTH, scale).clamp(160, max_avail_w);
    let pill_h = if has_error {
        ERROR_PILL_HEIGHT
    } else {
        EMPTY_PILL_HEIGHT
    };
    #[allow(clippy::cast_possible_truncation)]
    let phys_h = ((pill_h * scale).ceil() as i32).clamp(52, max_avail_h);
    let max_x = monitor
        .x
        .saturating_add(monitor.width)
        .saturating_sub(phys_w)
        .saturating_sub(margin)
        .max(min_x);
    let max_y = monitor
        .y
        .saturating_add(monitor.height)
        .saturating_sub(phys_h)
        .saturating_sub(margin)
        .max(min_y);
    #[allow(clippy::cast_sign_loss)]
    RailLayout {
        window_rect: (
            raw_x.clamp(min_x, max_x),
            desired_y.clamp(min_y, max_y),
            phys_w as u32,
            phys_h as u32,
        ),
        track_height_logical: 0.0,
        badges: Vec::new(),
    }
}

/// Maps sorted `(row_index, is_best, center_y_phys, badge_height)` entries into
/// non-overlapping logical vertical positions relative to `body_origin_y_phys`.
fn layout_badges_for_origin(
    entries: &[(usize, bool, f64, f64)],
    body_origin_y_phys: f64,
    scale: f64,
) -> (Vec<PositionedRailBadge>, f64) {
    let mut badges = Vec::with_capacity(entries.len());
    let mut cursor_bottom = RAIL_TRACK_PAD_Y - MIN_BADGE_GAP;

    for &(row_index, is_best, center_y_phys, badge_h) in entries {
        let natural_top = (center_y_phys - body_origin_y_phys) / scale - badge_h * 0.5;
        let top = natural_top
            .max(RAIL_TRACK_PAD_Y)
            .max(cursor_bottom + MIN_BADGE_GAP);
        cursor_bottom = top + badge_h;
        badges.push(PositionedRailBadge {
            row_index,
            is_best,
            top_logical_px: top,
            height_logical_px: badge_h,
        });
    }

    let track_h = (cursor_bottom + RAIL_TRACK_PAD_Y).max(40.0);
    (badges, track_h)
}

/// Builds the frameless, always-on-top, non-focusable (`WS_EX_NOACTIVATE`),
/// hidden-at-launch `tao` [`WindowBuilder`] for the Remnant vertical price rail.
pub fn build_remnant_window_builder() -> WindowBuilder {
    let builder = WindowBuilder::new()
        .with_title(REMNANT_OVERLAY_TITLE)
        .with_inner_size(LogicalSize::new(f64::from(REMNANT_RAIL_WIDTH), 320.0))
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

/// Builds the Dioxus desktop [`DesktopConfig`] for the pre-warmed Remnant price rail.
pub fn build_remnant_overlay_config(stylesheet: &str) -> DesktopConfig {
    let cfg = crate::ui::chrome::harden_desktop_config(
        DesktopConfig::new()
            .with_window(build_remnant_window_builder())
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

/// Closes the pre-warmed Remnant overlay window cleanly on application exit.
pub fn close_remnant_overlay_window(win: Option<&DesktopContext>) {
    if let Some(w) = win {
        w.set_close_behavior(WindowCloseBehaviour::WindowCloses);
        w.close();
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

/// Resolves the [`MonitorRect`] and DPI scale factor for the display containing `point`.
fn resolve_monitor_for_point(ctx: &DesktopContext, point: (i32, i32)) -> (MonitorRect, f64) {
    let handles: Vec<_> = ctx.available_monitors().collect();
    let rects: Vec<MonitorRect> = handles.iter().map(monitor_handle_to_rect).collect();
    let idx = pick_monitor_index_for_cursor(point, &rects);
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
        .map_or_else(|| ctx.scale_factor(), MonitorHandle::scale_factor)
        .max(1.0);
    (monitor, scale)
}

/// Builds deterministic sample Remnant rows spaced at realistic Runeshape row
/// intervals for the Settings `"Test Remnant Overlay"` preview.
#[must_use]
pub fn sample_remnant_preview_rows() -> Vec<PricedRemnantRow> {
    vec![
        PricedRemnantRow {
            raw_text: "2x Divine Orb".to_owned(),
            quantity: 2,
            match_confidence: 1.0,
            valuation: RemnantValuation::Priced {
                entry_key: "item:divine orb".to_owned(),
                display_name: "Divine Orb".to_owned(),
                icon_file: None,
                unit_base: 196.0,
                total_base: 392.0,
                total_divine: Some(1.96),
                from_exchange_bid: true,
                thin: false,
                stale: false,
                listings: None,
                volume_24h: Some(3200.0),
            },
            source_y: 96.0,
            source_height: 24.0,
        },
        PricedRemnantRow {
            raw_text: "1x Runefather's Alloy".to_owned(),
            quantity: 1,
            match_confidence: 0.98,
            valuation: RemnantValuation::Priced {
                entry_key: "item:runefather's alloy".to_owned(),
                display_name: "Runefather's Alloy".to_owned(),
                icon_file: None,
                unit_base: 145.0,
                total_base: 145.0,
                total_divine: Some(0.725),
                from_exchange_bid: true,
                thin: false,
                stale: false,
                listings: None,
                volume_24h: Some(48.0),
            },
            source_y: 40.0,
            source_height: 24.0,
        },
        PricedRemnantRow {
            raw_text: "3x Orb of Annulment".to_owned(),
            quantity: 3,
            match_confidence: 1.0,
            valuation: RemnantValuation::Priced {
                entry_key: "item:orb of annulment".to_owned(),
                display_name: "Orb of Annulment".to_owned(),
                icon_file: None,
                unit_base: 18.0,
                total_base: 54.0,
                total_divine: Some(0.27),
                from_exchange_bid: true,
                thin: false,
                stale: false,
                listings: None,
                volume_24h: Some(410.0),
            },
            source_y: 152.0,
            source_height: 24.0,
        },
        PricedRemnantRow {
            raw_text: "1x Uncut Skill Gem (Level 19)".to_owned(),
            quantity: 1,
            match_confidence: 1.0,
            valuation: RemnantValuation::Priced {
                entry_key: "item:uncut skill gem (level 19)".to_owned(),
                display_name: "Uncut Skill Gem (Level 19)".to_owned(),
                icon_file: None,
                unit_base: 42.0,
                total_base: 42.0,
                total_divine: Some(0.21),
                from_exchange_bid: false,
                thin: true,
                stale: false,
                listings: Some(3),
                volume_24h: None,
            },
            source_y: 208.0,
            source_height: 24.0,
        },
        PricedRemnantRow {
            raw_text: "1x Unique Belt".to_owned(),
            quantity: 1,
            match_confidence: 1.0,
            valuation: RemnantValuation::UnpricedPool {
                label: "Unique Belt".to_owned(),
            },
            source_y: 264.0,
            source_height: 24.0,
        },
    ]
}

/// Props passed into [`RemnantOverlayApp`].
#[derive(Props, Clone, PartialEq)]
pub struct RemnantOverlayAppProps {
    /// Shared bridge connecting this window to `OverlayController`.
    pub bridge: RemnantOverlayBridge,
}

/// Root Dioxus component rendered inside the pre-warmed Remnant vertical price rail.
#[allow(clippy::too_many_lines)]
#[component]
pub fn RemnantOverlayApp(props: RemnantOverlayAppProps) -> Element {
    let win = use_window();
    let bridge = props.bridge.clone();
    let mut current_req = use_signal(|| bridge.request_tx.borrow().clone());
    let last_applied_seq = use_hook(|| Rc::new(Cell::new(0u64)));

    // Close cleanly when the main app signals shutdown.
    let win_sd = win.clone();
    let shutdown_sub = bridge.shutdown_tx.clone();
    use_future(move || {
        let mut rx = shutdown_sub.subscribe();
        let w = win_sd.clone();
        async move {
            if *rx.borrow() {
                close_remnant_overlay_window(Some(&w));
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    close_remnant_overlay_window(Some(&w));
                    return;
                }
            }
        }
    });

    // Subscribe to incoming Remnant rail payloads.
    let req_tx_sub = bridge.request_tx.clone();
    use_future(move || {
        let mut rx = req_tx_sub.subscribe();
        async move {
            while rx.changed().await.is_ok() {
                current_req.set(rx.borrow().clone());
            }
        }
    });

    // Compute rail geometry synchronously from the current request so DOM badges
    // and native window bounds always match the exact same `seq` with zero stale frame.
    let win_for_layout = win.clone();
    let computed_layout = use_memo(move || {
        let req = current_req()?;
        let (monitor, scale) = resolve_monitor_for_point(&win_for_layout, req.anchor_point);
        let layout = compute_remnant_rail_layout(
            &req.rows,
            &req.base_unit,
            req.divine_rate,
            req.capture_origin,
            req.panel_bounds,
            req.anchor_point,
            req.error_message.is_some(),
            monitor,
            scale,
        );
        Some((req.seq, scale, layout))
    });

    // Position and reveal/hide the non-focus-stealing window whenever a new scan sequence arrives.
    let win_rev = win.clone();
    let seq_rev = Rc::clone(&last_applied_seq);
    use_effect(move || {
        if let Some((seq, scale, layout)) = computed_layout() {
            if seq != seq_rev.get() {
                seq_rev.set(seq);
                let prev_scale = win_rev.scale_factor().max(1.0);
                let (x, y, phys_w, phys_h) = layout.window_rect;

                let cur_pos = win_rev.outer_position().ok();
                let cur_sz = win_rev.inner_size();
                if cur_pos.is_none_or(|p| p.x != x || p.y != y) {
                    win_rev.set_outer_position(PhysicalPosition::new(x, y));
                }
                if cur_sz.width != phys_w || cur_sz.height != phys_h {
                    win_rev.set_inner_size(PhysicalSize::new(phys_w, phys_h));
                }
                if !win_rev.is_visible() {
                    win_rev.set_visible(true);
                }
                if (prev_scale - scale).abs() > 0.01 {
                    win_rev.set_outer_position(PhysicalPosition::new(x, y));
                    win_rev.set_inner_size(PhysicalSize::new(phys_w, phys_h));
                }
            }
        } else {
            seq_rev.set(0);
            if win_rev.is_visible() {
                win_rev.set_visible(false);
            }
        }
    });

    // Escape key fallback if the user focuses the preview window directly.
    let bridge_esc = bridge.clone();
    use_future(move || {
        let b = bridge_esc.clone();
        async move {
            let mut eval = dioxus::document::eval(
                r#"
                window.addEventListener("keydown", (e) => {
                    if (e.key === "Escape") {
                        e.preventDefault();
                        e.stopPropagation();
                        dioxus.send("escape");
                    }
                }, true);
                await new Promise(() => {});
                "#,
            );
            while let Ok(msg) = eval.recv::<String>().await {
                if msg == "escape" {
                    b.hide();
                }
            }
        }
    });

    let Some(req) = current_req() else {
        return rsx! {
            div { class: "h-dvh-screen w-screen bg-canvas" }
        };
    };

    let now_secs = Utc::now().timestamp();
    let freshness_label = req.updated_at.map(|ts| {
        let f = format_timestamp_freshness(Some(ts), now_secs);
        let short = f
            .label
            .replace("Just now", "<1m")
            .replace(" min ago", "m")
            .replace(" hr ago", "h")
            .replace(" d ago", "d");
        (short, f.stale)
    });

    let bridge_close = bridge.clone();
    let layout_snap = computed_layout().map(|(_, _, layout)| layout);
    // Suppress badge Y-glide when the OS window origin shifted vertically so
    // stationary badges stay locked to their parchment rows instead of jumping off-row.
    let prev_win_y = use_hook(|| Rc::new(Cell::new(Option::<i32>::None)));
    let snap_badges = layout_snap.as_ref().is_some_and(|l| {
        let next_y = l.window_rect.1;
        let changed = prev_win_y.get().is_some_and(|py| py != next_y);
        prev_win_y.set(Some(next_y));
        changed
    });
    let scan_cls = if req.scanning {
        "text-muted transition-colors duration-base"
    } else {
        "opacity-100 transition-opacity duration-base"
    };

    rsx! {
        div {
            "data-remnant-seq": "{req.seq}",
            "data-scanning": req.scanning.to_string(),
            class: "overlay-frame flex h-dvh-screen w-screen flex-col overflow-hidden bg-canvas text-body select-none",

            // Compact header strip (28px): freshness/preview + close
            div {
                class: "flex h-7 shrink-0 items-center justify-between gap-1.5 border-b border-line bg-elevated px-2",
                div { class: "flex min-w-0 items-center gap-1.5",
                    if req.is_preview {
                        span { class: "nums text-xs font-medium text-new truncate", "Preview" }
                    } else if let Some((age, stale)) = freshness_label {
                        span {
                            class: if stale {
                                "nums inline-flex items-center gap-1 text-xs text-stale truncate"
                            } else {
                                "nums text-xs text-faint truncate"
                            },
                            title: if stale { "Market quotes older than 2 hours" } else { "Market quote age" },
                            if stale {
                                Glyph { kind: GlyphKind::Clock, size: 11 }
                                span { "{age} stale" }
                            } else {
                                span { "{age}" }
                            }
                        }
                    } else {
                        span { class: "label-sc truncate", "Remnants" }
                    }
                }
                crate::ui::primitives::CloseButton {
                    class: "-mr-1".to_owned(),
                    onclick: move |_| bridge_close.hide(),
                }
            }

            // Body: error status pill, empty status pill, or row-aligned badge track
            if let Some(err) = req.error_message.as_deref() {
                div { class: "flex min-h-0 flex-1 items-center p-2",
                    div {
                        role: "alert",
                        class: "flex w-full items-start gap-2 rounded-sm border border-danger-edge bg-raised px-2.5 py-2 text-xs text-danger-text",
                        span { class: "mt-0.5 shrink-0",
                            Glyph { kind: GlyphKind::Warn, size: 13 }
                        }
                        span { class: "leading-snug", "{err}" }
                    }
                }
            } else if req.rows.is_empty() {
                div { class: "flex min-h-0 flex-1 items-center justify-center px-2.5 py-2",
                    span { class: "text-xs font-medium text-muted", "No Remnant panel" }
                }
            } else if let Some(layout) = layout_snap {
                {
                    let badge_keys = remnant_badge_keys(&req.rows);
                    let badge_items: Vec<(PositionedRailBadge, String, PricedRemnantRow)> = layout
                        .badges
                        .iter()
                        .copied()
                        .filter_map(|badge| {
                            let row = req.rows.get(badge.row_index)?.clone();
                            let key = badge_keys
                                .get(badge.row_index)
                                .cloned()
                                .unwrap_or_else(|| format!("rail-{}", badge.row_index));
                            Some((badge, key, row))
                        })
                        .collect();
                    rsx! {
                        div { class: "relative min-h-0 flex-1 overflow-y-auto overflow-x-hidden {scan_cls}",
                            div {
                                class: "remnant-rail-track relative w-full",
                                "data-snap": snap_badges.to_string(),
                                style: "height: {layout.track_height_logical:.1}px;",
                                for (badge, badge_key, row) in badge_items {
                                    RailBadgeItem {
                                        key: "{badge_key}",
                                        badge,
                                        row,
                                        base_unit: req.base_unit.clone(),
                                        divine_rate: req.divine_rate,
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

/// Renders one vertically positioned price badge (or compact `- Pool` marker)
/// inside the docked Remnant rail, pairing every semantic state with a glyph or
/// word alongside colour.
#[allow(clippy::too_many_lines)]
#[component]
fn RailBadgeItem(
    badge: PositionedRailBadge,
    row: PricedRemnantRow,
    base_unit: String,
    divine_rate: Option<f64>,
) -> Element {
    let style_pos = format!(
        "transform: translate3d(0, {:.1}px, 0); height: {:.1}px;",
        badge.top_logical_px, badge.height_logical_px
    );

    match &row.valuation {
        RemnantValuation::Priced {
            display_name,
            unit_base,
            total_base,
            thin,
            stale,
            from_exchange_bid,
            ..
        } => {
            let (tot_num, tot_unit, tot_sec) =
                format_dual_price_parts(*total_base, &base_unit, divine_rate);
            let source_label = if *from_exchange_bid {
                "Exchange bid"
            } else {
                "poe.ninja"
            };
            let tooltip = if row.quantity > 1 {
                format!(
                    "{}× {display_name} · {} {base_unit} each · {source_label}",
                    row.quantity,
                    format_clean_amount(*unit_base)
                )
            } else {
                format!("{display_name} · {source_label}")
            };

            let card_cls = if badge.is_best {
                "remnant-rail-badge remnant-badge-best absolute top-0 right-1.5 left-1.5 flex flex-col justify-center overflow-hidden rounded-sm border border-profit-edge bg-open px-2"
            } else {
                "remnant-rail-badge absolute top-0 right-1.5 left-1.5 flex flex-col justify-center rounded-sm border border-line bg-raised px-2"
            };
            let price_cls = if badge.is_best {
                "nums text-xs font-semibold leading-tight text-profit"
            } else if *thin || *stale {
                "nums text-xs font-medium leading-tight text-muted"
            } else {
                "nums text-xs font-medium leading-tight text-value"
            };

            let show_second_row = (badge.is_best && row.quantity > 1)
                || tot_sec.is_some()
                || *thin
                || *stale
                || !*from_exchange_bid;

            rsx! {
                div {
                    class: "{card_cls}",
                    style: "{style_pos}",
                    title: "{tooltip}",
                    div { class: "flex items-center justify-between gap-1",
                        if row.quantity > 1 {
                            span { class: "nums shrink-0 text-xs text-muted", "{row.quantity}×" }
                        } else if badge.is_best {
                            span { class: "nums inline-flex shrink-0 items-center gap-0.5 text-xs font-medium text-profit",
                                Glyph { kind: GlyphKind::ArrowUp, size: 11 }
                                span { "Best" }
                            }
                        } else {
                            span {}
                        }
                        span { class: "{price_cls}", "{tot_num} {tot_unit}" }
                    }
                    if show_second_row {
                        div { class: "mt-0.5 flex items-center justify-between gap-1 text-xs leading-none",
                            div { class: "flex min-w-0 items-center gap-1",
                                if badge.is_best && row.quantity > 1 {
                                    span { class: "nums inline-flex shrink-0 items-center gap-0.5 font-medium text-profit",
                                        Glyph { kind: GlyphKind::ArrowUp, size: 10 }
                                        span { "Best" }
                                    }
                                } else if *thin {
                                    span { class: "inline-flex shrink-0 items-center gap-0.5 text-warn",
                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                        span { "Thin" }
                                    }
                                } else if *stale {
                                    span { class: "inline-flex shrink-0 items-center gap-0.5 text-stale",
                                        Glyph { kind: GlyphKind::Clock, size: 11 }
                                        span { "Stale" }
                                    }
                                } else if !*from_exchange_bid {
                                    span { class: "text-faint", "Ninja" }
                                }
                            }
                            if let Some(sec) = tot_sec {
                                span { class: "nums shrink-0 text-faint", "{sec}" }
                            }
                        }
                    }
                }
            }
        }
        RemnantValuation::UnpricedPool { label } => {
            let tooltip = if row.quantity > 1 {
                format!("{}× {label} (unpriced pool)", row.quantity)
            } else {
                format!("{label} (unpriced pool)")
            };
            rsx! {
                div {
                    class: "remnant-rail-badge absolute top-0 right-1.5 left-1.5 flex items-center justify-between rounded-sm border border-line bg-sunken px-2 text-xs text-faint",
                    style: "{style_pos}",
                    title: "{tooltip}",
                    span { "Pool" }
                    span { class: "nums", "—" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_monitor() -> MonitorRect {
        MonitorRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        }
    }

    #[test]
    fn rail_docks_flush_right_of_parchment_and_aligns_rows_without_overlap() {
        let rows = sample_remnant_preview_rows();
        let panel = WindowBounds {
            x: 16,
            y: 90,
            width: 560,
            height: 1100,
        };
        let scale = 1.25;
        let capture_origin = (0, 200);
        let layout = compute_remnant_rail_layout(
            &rows,
            "ex",
            Some(200.0),
            capture_origin,
            Some(panel),
            (576, 200),
            false,
            mk_monitor(),
            scale,
        );

        // Docks immediately right of parchment panel (`16 + 560 + ceil(4 * 1.25) = 581`).
        assert_eq!(layout.window_rect.0, 581);
        assert_eq!(
            layout.window_rect.2,
            u32::try_from(scale_logical_px(REMNANT_RAIL_WIDTH, scale)).unwrap()
        );
        assert_eq!(layout.badges.len(), rows.len());

        // Rail top sits cleanly right above the topmost row (not pinned to monitor top edge).
        assert!(
            layout.window_rect.1 > 150,
            "expected rail top aligned near first row (~193px), got {}",
            layout.window_rect.1
        );

        // Badges are ordered top-to-bottom on screen (Runefather's Alloy at y=40 precedes Divine at y=96).
        assert_eq!(layout.badges[0].row_index, 1);
        assert!(!layout.badges[0].is_best);
        assert_eq!(layout.badges[1].row_index, 0);
        assert!(layout.badges[1].is_best);

        // Screen-Y center of each badge aligns tightly with its source OCR row center.
        #[allow(clippy::cast_possible_truncation)]
        let header_phys = (RAIL_HEADER_HEIGHT * scale).ceil() as i32;
        for badge in &layout.badges {
            let row = &rows[badge.row_index];
            let expected_center_y = f64::from(capture_origin.1)
                + f64::from(row.source_y)
                + f64::from(row.source_height) * 0.5;
            let actual_center_y = f64::from(layout.window_rect.1 + header_phys)
                + (badge.top_logical_px + badge.height_logical_px * 0.5) * scale;
            assert!(
                (actual_center_y - expected_center_y).abs() <= 2.0,
                "badge {} misaligned: actual={actual_center_y:.1}, expected={expected_center_y:.1}",
                badge.row_index
            );
        }

        // Guaranteed non-overlapping spacing between every adjacent pair.
        for pair in layout.badges.windows(2) {
            let prev_bottom = pair[0].top_logical_px + pair[0].height_logical_px;
            assert!(
                pair[1].top_logical_px >= prev_bottom + MIN_BADGE_GAP - 1e-6,
                "badges overlapped: {pair:?}"
            );
        }
    }

    #[test]
    fn fallback_and_bottom_clamping_align_to_rows_without_pinning_to_monitor_top() {
        let rows = sample_remnant_preview_rows();
        // Without panel_bounds (Settings preview / fallback), rail must align near rows (not min_y=12).
        let preview = compute_remnant_rail_layout(
            &rows,
            "ex",
            Some(200.0),
            (400, 320),
            None,
            (400, 320),
            false,
            mk_monitor(),
            1.0,
        );
        assert!(
            preview.window_rect.1 > 280,
            "preview rail pinned to monitor top instead of rows: y={}",
            preview.window_rect.1
        );

        // Near bottom of monitor, rail shifts up to stay strictly inside monitor margins.
        let near_bottom = compute_remnant_rail_layout(
            &rows,
            "ex",
            Some(200.0),
            (0, 1200),
            None,
            (580, 1200),
            false,
            mk_monitor(),
            1.0,
        );
        #[allow(clippy::cast_possible_wrap)]
        {
            assert!(
                near_bottom.window_rect.1 + near_bottom.window_rect.3 as i32
                    <= 1440 - MONITOR_MARGIN
            );
        }
    }

    #[test]
    fn bridge_is_active_and_set_scanning_toggle_cleanly_without_bumping_seq() {
        let (sd_tx, _) = watch::channel(false);
        let bridge = RemnantOverlayBridge::new(sd_tx);
        assert!(!bridge.is_active());
        bridge.set_scanning(true);
        assert!(!bridge.is_active());

        let seq = bridge.next_seq();
        bridge.show(RemnantOverlayRequest {
            seq,
            league: "Runes of Aldur".to_owned(),
            base_unit: "ex".to_owned(),
            divine_rate: Some(200.0),
            updated_at: None,
            rows: sample_remnant_preview_rows(),
            capture_origin: (0, 72),
            panel_bounds: None,
            anchor_point: (580, 72),
            error_message: None,
            scanning: false,
            is_preview: false,
        });
        assert!(bridge.is_active());
        bridge.set_scanning(true);
        let cur = bridge.request_tx.borrow().clone().unwrap();
        assert_eq!(cur.seq, seq);
        assert!(cur.scanning);
        bridge.hide();
        assert!(!bridge.is_active());
    }

    #[test]
    fn single_quantity_best_row_without_secondary_uses_compact_badge_height() {
        let row = PricedRemnantRow {
            raw_text: "1x Runic Alloy".to_owned(),
            quantity: 1,
            match_confidence: 1.0,
            valuation: RemnantValuation::Priced {
                entry_key: "item:runic alloy".to_owned(),
                display_name: "Runic Alloy".to_owned(),
                icon_file: None,
                unit_base: 45.0,
                total_base: 45.0,
                total_divine: Some(0.225),
                from_exchange_bid: true,
                thin: false,
                stale: false,
                listings: None,
                volume_24h: Some(90.0),
            },
            source_y: 80.0,
            source_height: 22.0,
        };
        assert!(
            (badge_height_for_row(&row, true, "ex", Some(200.0)) - COMPACT_BADGE_HEIGHT).abs()
                < 1e-6
        );
    }

    #[test]
    fn dense_overlapping_rows_resolve_cleanly_without_collision() {
        let mut rows = sample_remnant_preview_rows();
        // Pack all rows 6px apart vertically in OCR space.
        for (i, row) in rows.iter_mut().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            {
                row.source_y = 100.0 + (i as f32) * 6.0;
                row.source_height = 20.0;
            }
        }
        let layout = compute_remnant_rail_layout(
            &rows,
            "ex",
            Some(200.0),
            (0, 72),
            None,
            (580, 100),
            false,
            mk_monitor(),
            1.0,
        );
        assert_eq!(layout.badges.len(), rows.len());
        for pair in layout.badges.windows(2) {
            let prev_bottom = pair[0].top_logical_px + pair[0].height_logical_px;
            assert!(pair[1].top_logical_px >= prev_bottom + MIN_BADGE_GAP - 1e-6);
        }
    }

    #[test]
    fn empty_and_error_states_produce_compact_clamped_status_pill() {
        let empty = compute_remnant_rail_layout(
            &[],
            "ex",
            None,
            (0, 72),
            None,
            (2540, 1420),
            false,
            mk_monitor(),
            1.0,
        );
        assert_eq!(empty.badges, []);
        assert_eq!(empty.window_rect.2, 228);
        #[allow(clippy::cast_possible_wrap)]
        {
            assert!(empty.window_rect.0 + empty.window_rect.2 as i32 <= 2560 - MONITOR_MARGIN);
            assert!(empty.window_rect.1 + empty.window_rect.3 as i32 <= 1440 - MONITOR_MARGIN);
        }

        let err = compute_remnant_rail_layout(
            &sample_remnant_preview_rows(),
            "ex",
            Some(200.0),
            (0, 72),
            None,
            (580, 100),
            true,
            mk_monitor(),
            1.0,
        );
        assert_eq!(err.badges, []);
        assert!(err.window_rect.3 > empty.window_rect.3);
    }

    #[test]
    fn remnant_badge_keys_disambiguate_duplicate_names_and_pools() {
        let mut rows = sample_remnant_preview_rows();
        let dup_priced = rows[0].clone();
        rows.push(dup_priced);
        let pool_idx = rows
            .iter()
            .position(|r| matches!(r.valuation, RemnantValuation::UnpricedPool { .. }))
            .expect("preview rows include an UnpricedPool entry");
        let dup_pool = rows[pool_idx].clone();
        rows.push(dup_pool.clone());
        // Priced row sharing the exact quantity + label of an UnpricedPool stays namespace-separated.
        let mut same_name_priced = rows[0].clone();
        same_name_priced.quantity = dup_pool.quantity;
        if let (
            RemnantValuation::UnpricedPool { label },
            RemnantValuation::Priced { display_name, .. },
        ) = (&dup_pool.valuation, &mut same_name_priced.valuation)
        {
            *display_name = label.clone();
        }
        rows.push(same_name_priced);

        let keys = remnant_badge_keys(&rows);
        let unique: std::collections::HashSet<&str> = keys.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), rows.len());
        assert!(keys[0].starts_with("priced:") && keys[0].ends_with("#0"));
        assert!(keys[pool_idx].starts_with("pool:") && keys[pool_idx].ends_with("#0"));
        assert!(keys[rows.len() - 2].starts_with("pool:") && keys[rows.len() - 2].ends_with("#1"));
        assert!(
            keys[rows.len() - 1].starts_with("priced:") && keys[rows.len() - 1].ends_with("#0")
        );
    }
}

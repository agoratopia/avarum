//! Global hotkey parsing/conversion, foreground Path of Exile detection,
//! 1-to-1 clipboard capture, cursor-to-monitor clamping, and Windows system
//! tray construction.
//!
//! Pure parsing, game detection, and multi-monitor positioning logic compile
//! and are unit-tested on all platforms. Native Windows hotkey conversion,
//! tray icon setup, and clipboard/keystroke capture are compiled on Windows
//! only so Linux CI builds cleanly without desktop daemon dependencies.

use avarum_core::Game;
use avarum_core::item_parser::{ItemRarity, ParsedItem};
use avarum_core::map_danger::DangerModConfig;

use crate::config::OverlayPlacement;

/// Fixed floating overlay width in logical pixels (compact/near-cursor mode).
pub const OVERLAY_WIDTH: i32 = 436;
/// Center-corridor window target width in logical pixels (`SidePanel` mode).
pub const OVERLAY_PANEL_WIDTH: i32 = 520;
/// Minimum corridor width in logical pixels before falling back to monitor-centered placement.
/// Sized to `352px` so 1080p at 125% DPI (`~354px` logical corridor) and 1440p at 150% DPI
/// (`~397px` logical corridor) remain cleanly docked between Stash and Inventory.
pub const OVERLAY_PANEL_MIN_WIDTH: i32 = 352;
/// Minimum estimated floating overlay height in logical pixels.
pub const OVERLAY_MIN_HEIGHT: i32 = 180;
/// Maximum compact floating overlay height in logical pixels (`NearCursor` mode).
pub const OVERLAY_MAX_HEIGHT: i32 = 680;
/// Horizontal gap in logical pixels between the cursor and the overlay edge (`NearCursor` mode).
pub const CURSOR_OFFSET: i32 = 20;
/// Vertical offset in logical pixels placing the overlay top slightly above the cursor.
pub const CURSOR_Y_OFFSET: i32 = 36;
/// Clearance in logical pixels kept from Path of Exile's Stash Tab List and Inventory edges.
pub const CORRIDOR_GAP: i32 = 12;
/// Path of Exile Stash + expanded Tab List horizontal footprint as a fraction of monitor height.
const POE_STASH_TABLIST_RATIO: f64 = 0.735;
/// Path of Exile Inventory horizontal footprint as a fraction of monitor height.
const POE_INVENTORY_RATIO: f64 = 0.605;
/// Outer safety margin from monitor screen edges in logical pixels.
pub const MONITOR_MARGIN: i32 = 12;

/// Scales a logical CSS pixel value into physical pixels using a single-stage `.ceil()`.
pub fn scale_logical_px(logical: i32, scale: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    let px = (f64::from(logical) * scale.max(1.0)).ceil() as i32;
    px
}

/// Content signals used to estimate initial floating overlay height before DOM layout settles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OverlayHeightHints {
    /// Whether the Exchange buy/sell callout band is visible.
    pub has_exchange: bool,
    /// Whether a profit-hook strip is visible.
    pub has_hooks: bool,
    /// Whether Map / Waystone danger-modifier chips are shown in the header.
    pub has_danger_tags: bool,
}

/// Screen bounds of one display monitor in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    /// Left X origin (may be negative on left-side secondary monitors).
    pub x: i32,
    /// Top Y origin (may be negative on upper monitors).
    pub y: i32,
    /// Monitor width in pixels.
    pub width: i32,
    /// Monitor height in pixels.
    pub height: i32,
}

impl MonitorRect {
    /// Returns `true` if `point` lies within this monitor rectangle.
    pub const fn contains(self, point: (i32, i32)) -> bool {
        point.0 >= self.x
            && point.0 < self.x.saturating_add(self.width)
            && point.1 >= self.y
            && point.1 < self.y.saturating_add(self.height)
    }
}

/// Supported primary key codes for a user-configured price-check hotkey chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyKey {
    /// ASCII letter (`'A'..='Z'`).
    Letter(char),
    /// ASCII digit (`'0'..='9'`).
    Digit(char),
    /// Function key (`1..=12`).
    Function(u8),
}

/// Parsed global hotkey chord (e.g. `"Ctrl+D"`, `"Alt+Shift+E"`, `"F6"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    /// Control modifier required.
    pub ctrl: bool,
    /// Alt modifier required.
    pub alt: bool,
    /// Shift modifier required.
    pub shift: bool,
    /// Primary non-modifier key.
    pub key: HotkeyKey,
}

/// Parses a human-readable hotkey chord string such as `"Ctrl+D"` or `"F5"`.
///
/// # Errors
/// Returns a user-facing error sentence if the chord is empty, has an unknown
/// token, has more than one main key, uses a bare letter/digit without a
/// modifier, or conflicts with Path of Exile's reserved `Ctrl+C` / `Ctrl+Alt+C`
/// copy shortcuts.
pub fn parse_hotkey_chord(raw: &str) -> Result<ParsedHotkey, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Hotkey must not be empty (for example, Ctrl+D).".to_owned());
    }

    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key: Option<HotkeyKey> = None;

    for token in trimmed.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        let upper = token.to_ascii_uppercase();
        match upper.as_str() {
            "CTRL" | "CONTROL" => ctrl = true,
            "ALT" => alt = true,
            "SHIFT" => shift = true,
            _ => {
                if key.is_some() {
                    return Err("Hotkey may only include one primary key.".to_owned());
                }
                key = Some(parse_primary_key(&upper)?);
            }
        }
    }

    let Some(primary) = key else {
        return Err("Hotkey must include a key such as D or F5.".to_owned());
    };

    if !matches!(primary, HotkeyKey::Function(_)) && !ctrl && !alt && !shift {
        return Err("Letter and number hotkeys require Ctrl, Alt, or Shift.".to_owned());
    }

    if ctrl && !shift && primary == HotkeyKey::Letter('C') {
        return Err(
            "Ctrl+C and Ctrl+Alt+C are reserved by Path of Exile for copying items.".to_owned(),
        );
    }

    Ok(ParsedHotkey {
        ctrl,
        alt,
        shift,
        key: primary,
    })
}

fn parse_primary_key(upper: &str) -> Result<HotkeyKey, String> {
    if let Some(rest) = upper.strip_prefix('F')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=12).contains(&n)
    {
        return Ok(HotkeyKey::Function(n));
    }
    let mut chars = upper.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if ch.is_ascii_uppercase() {
            return Ok(HotkeyKey::Letter(ch));
        }
        if ch.is_ascii_digit() {
            return Ok(HotkeyKey::Digit(ch));
        }
    }
    Err(format!(
        "Unsupported hotkey key \"{upper}\". Use A–Z, 0–9, or F1–F12."
    ))
}

/// Chat command sent to Path of Exile when triggering the hideout shortcut.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const HIDEOUT_CHAT_COMMAND: &str = "/hideout";

/// Returns `true` when two valid hotkey strings represent the same physical chord
/// (case-, whitespace-, and modifier-order-insensitive).
pub fn hotkeys_conflict(a: &str, b: &str) -> bool {
    match (parse_hotkey_chord(a), parse_hotkey_chord(b)) {
        (Ok(pa), Ok(pb)) => pa == pb,
        _ => false,
    }
}

/// Returns `true` when `window_title` matches `Avarum`'s floating price-check
/// overlay or listing comparison drawer.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn is_overlay_window_title(window_title: &str) -> bool {
    let t = window_title.trim();
    t.eq_ignore_ascii_case("Avarum price check")
        || t.eq_ignore_ascii_case("Avarum listing comparison")
        || t.eq_ignore_ascii_case(crate::remnant_overlay::REMNANT_OVERLAY_TITLE)
}

/// Identifies whether a foreground process path and window title belong to
/// Path of Exile 1 or Path of Exile 2.
///
/// Fails closed whenever `process_path` is empty and requires the executable
/// name to begin with `pathofexile` so non-game or unreadable elevated windows
/// (such as Explorer or an admin browser titled `"Path of Exile"`) never receive
/// synthetic copy keystrokes.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn detect_poe_game(process_path: &str, window_title: &str) -> Option<Game> {
    let trimmed_path = process_path.trim();
    if trimmed_path.is_empty() {
        return None;
    }
    let title = window_title.trim().to_ascii_lowercase();

    let exe_name = trimmed_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed_path)
        .to_ascii_lowercase();

    if !exe_name.starts_with("pathofexile") {
        return None;
    }
    if exe_name.starts_with("pathofexile2") || title == "path of exile 2" {
        Some(Game::Poe2)
    } else {
        Some(Game::Poe1)
    }
}

/// Computes an uncluttered, content-fitted height for the compact floating
/// overlay in logical pixels (`OVERLAY_MIN_HEIGHT..=OVERLAY_MAX_HEIGHT`).
///
/// Accounts for folded compact mod rows (up to 5 visible + `28px` fold button),
/// `danger_tags` header row, and Gem filters without adding phantom unloaded listings.
pub fn estimate_overlay_height(item: &ParsedItem, hints: OverlayHeightHints) -> i32 {
    let base_header_and_glance = 132;
    let danger_h = if hints.has_danger_tags { 24 } else { 0 };
    let exchange_h = if hints.has_exchange { 38 } else { 0 };
    let hook_h = if hints.has_hooks { 46 } else { 0 };

    let content_h = if item.is_commodity() {
        let body_pad = if hints.has_hooks { 16 } else { 0 };
        base_header_and_glance + danger_h + exchange_h + hook_h + body_pad
    } else if item.rarity == ItemRarity::Gem {
        base_header_and_glance + danger_h + exchange_h + hook_h + 76
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let mod_rows = (item.mods.len().min(5) as i32) * 33;
        let fold_btn = if item.mods.len() > 5 { 28 } else { 0 };
        let filters_and_mods_header = 116;
        base_header_and_glance
            + danger_h
            + exchange_h
            + hook_h
            + filters_and_mods_header
            + mod_rows
            + fold_btn
    };

    content_h.clamp(OVERLAY_MIN_HEIGHT, OVERLAY_MAX_HEIGHT)
}

/// Computes a content-fitted initial height in logical pixels for the
/// window-scale corridor overlay (`SidePanel` mode) before DOM layout settles.
pub fn estimate_side_panel_height(item: &ParsedItem, hints: OverlayHeightHints) -> i32 {
    let base_header_and_glance = 158;
    let danger_h = if hints.has_danger_tags { 26 } else { 0 };
    let exchange_h = if hints.has_exchange { 48 } else { 0 };
    let hook_h = if hints.has_hooks { 52 } else { 0 };

    let content_h = if item.is_commodity() {
        let body_pad = if hints.has_hooks { 24 } else { 0 };
        base_header_and_glance + danger_h + exchange_h + hook_h + body_pad
    } else if item.rarity == ItemRarity::Gem {
        base_header_and_glance + danger_h + exchange_h + hook_h + 92
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let mod_rows = (item.mods.len().min(10) as i32) * 34;
        let filters_and_mods_header = 138;
        base_header_and_glance + danger_h + exchange_h + hook_h + filters_and_mods_header + mod_rows
    };

    content_h.max(OVERLAY_MIN_HEIGHT)
}

/// Clamps the floating overlay position near `cursor` within `monitor` at DPI
/// `scale`, preferring `CURSOR_OFFSET` logical pixels right of the cursor and
/// flipping cleanly to the opposite cursor side before overlapping `cursor.0`.
pub fn clamp_overlay_position(
    cursor: (i32, i32),
    size: (i32, i32),
    monitor: MonitorRect,
    scale: f64,
) -> (i32, i32) {
    let scale = scale.max(1.0);
    let margin = scale_logical_px(MONITOR_MARGIN, scale);
    let cursor_offset = scale_logical_px(CURSOR_OFFSET, scale);
    let cursor_y_offset = scale_logical_px(CURSOR_Y_OFFSET, scale);

    let (w, h) = (size.0.max(1), size.1.max(1));
    let min_x = monitor.x.saturating_add(margin);
    let right_limit = monitor
        .x
        .saturating_add(monitor.width)
        .saturating_sub(margin);
    let max_x = right_limit.saturating_sub(w).max(min_x);

    let min_y = monitor.y.saturating_add(margin);
    let max_y = monitor
        .y
        .saturating_add(monitor.height)
        .saturating_sub(h)
        .saturating_sub(margin)
        .max(min_y);

    let right_candidate = cursor.0.saturating_add(cursor_offset);
    let left_candidate = cursor.0.saturating_sub(cursor_offset).saturating_sub(w);

    let x = if right_candidate.saturating_add(w) <= right_limit {
        right_candidate.clamp(min_x, max_x)
    } else if left_candidate >= min_x {
        left_candidate.clamp(min_x, max_x)
    } else {
        let clamped_right = right_candidate.clamp(min_x, max_x);
        let clamped_left = left_candidate.clamp(min_x, max_x);
        let right_overlaps =
            clamped_right <= cursor.0 && cursor.0 < clamped_right.saturating_add(w);
        let left_overlaps = clamped_left <= cursor.0 && cursor.0 < clamped_left.saturating_add(w);
        if !right_overlaps && left_overlaps {
            clamped_right
        } else if !left_overlaps && right_overlaps {
            clamped_left
        } else {
            let space_right = right_limit.saturating_sub(cursor.0);
            let space_left = cursor.0.saturating_sub(min_x);
            if space_right >= space_left {
                clamped_right
            } else {
                clamped_left
            }
        }
    };
    let desired_y = cursor.1.saturating_sub(cursor_y_offset);

    (x, desired_y.clamp(min_y, max_y))
}

/// Computes the target physical `(x, y, width, height)` for the floating overlay
/// on `monitor` at `scale`, honoring `placement`:
///
/// - [`OverlayPlacement::SidePanel`]: docks a content-fitted window (anchored
///   near the top margin and capped to usable monitor height) centered inside
///   Path of Exile's open Stash-to-Inventory corridor for every item type so
///   both Stash (including the expanded Tab List) and Inventory remain unobstructed.
/// - [`OverlayPlacement::NearCursor`]: places a compact `436px` card beside
///   `cursor`, flipping left near the right screen edge.
pub fn compute_overlay_rect(
    placement: OverlayPlacement,
    cursor: (i32, i32),
    monitor: MonitorRect,
    scale: f64,
    item: &ParsedItem,
    hints: OverlayHeightHints,
) -> (i32, i32, u32, u32) {
    let scale = scale.max(1.0);
    let margin = scale_logical_px(MONITOR_MARGIN, scale);
    let max_avail_w = monitor
        .width
        .saturating_sub(margin.saturating_mul(2))
        .max(200);
    let max_avail_h = monitor
        .height
        .saturating_sub(margin.saturating_mul(2))
        .max(200);

    match placement {
        OverlayPlacement::NearCursor => {
            let h_logical = estimate_overlay_height(item, hints);
            #[allow(clippy::cast_sign_loss)]
            let phys_w = scale_logical_px(OVERLAY_WIDTH, scale).clamp(200, max_avail_w) as u32;
            #[allow(clippy::cast_sign_loss)]
            let phys_h = scale_logical_px(h_logical, scale).clamp(200, max_avail_h) as u32;
            #[allow(clippy::cast_possible_wrap)]
            let (x, y) =
                clamp_overlay_position(cursor, (phys_w as i32, phys_h as i32), monitor, scale);
            (x, y, phys_w, phys_h)
        }
        OverlayPlacement::SidePanel => {
            let full_w = monitor.width.max(200);
            let h_f = f64::from(monitor.height);
            #[allow(clippy::cast_possible_truncation)]
            let corridor_left = monitor
                .x
                .saturating_add((h_f * POE_STASH_TABLIST_RATIO).round() as i32);
            #[allow(clippy::cast_possible_truncation)]
            let corridor_right = monitor
                .x
                .saturating_add(monitor.width)
                .saturating_sub((h_f * POE_INVENTORY_RATIO).round() as i32);
            let corridor_gap = scale_logical_px(CORRIDOR_GAP, scale);
            let usable_corridor = corridor_right
                .saturating_sub(corridor_left)
                .saturating_sub(corridor_gap.saturating_mul(2));

            let target_w = scale_logical_px(OVERLAY_PANEL_WIDTH, scale).clamp(200, full_w);
            let min_w = scale_logical_px(OVERLAY_PANEL_MIN_WIDTH, scale).clamp(200, full_w);
            let fallback_w = scale_logical_px(OVERLAY_WIDTH, scale).clamp(200, max_avail_w);

            let (panel_width, desired_x) = if usable_corridor >= min_w {
                let w = target_w.min(usable_corridor);
                let corridor_center =
                    corridor_left.saturating_add(corridor_right.saturating_sub(corridor_left) / 2);
                (w, corridor_center.saturating_sub(w / 2))
            } else {
                let w = fallback_w.min(max_avail_w);
                let x = monitor
                    .x
                    .saturating_add(monitor.width.saturating_sub(w) / 2);
                (w, x)
            };

            let logical_w = f64::from(panel_width) / scale;
            let h_logical = if logical_w < 480.0 {
                estimate_overlay_height(item, hints)
            } else {
                estimate_side_panel_height(item, hints)
            };
            #[allow(clippy::cast_sign_loss)]
            let panel_height = scale_logical_px(h_logical, scale).clamp(180, max_avail_h) as u32;

            let min_x = monitor.x.saturating_add(margin);
            let max_x = monitor
                .x
                .saturating_add(monitor.width)
                .saturating_sub(panel_width)
                .saturating_sub(margin)
                .max(min_x);

            #[allow(clippy::cast_sign_loss)]
            (
                desired_x.clamp(min_x, max_x),
                monitor.y.saturating_add(margin),
                panel_width as u32,
                panel_height,
            )
        }
    }
}

/// Selects the monitor index containing `cursor`, falling back to `0`.
pub fn pick_monitor_index_for_cursor(
    cursor: (i32, i32),
    monitors: &[MonitorRect],
) -> Option<usize> {
    monitors
        .iter()
        .position(|m| m.contains(cursor))
        .or_else(|| (!monitors.is_empty()).then_some(0))
}

/// Outcome of evaluating whether an untouched floating overlay should
/// auto-dismiss as the cursor moves across the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorDismissCheck {
    /// Cursor entered the overlay bounds (lock open until Escape or blur).
    InsideOverlay,
    /// Cursor remains near the hovered item origin or inside the travel corridor toward the overlay.
    InSafeZone,
    /// Cursor moved cleanly away from both the hovered item and the overlay travel path.
    Dismiss,
}

/// Evaluates whether an untouched overlay should stay open, lock open, or
/// dismiss given the live `cursor`, item capture `origin`, `overlay` physical
/// bounds, and DPI `scale`.
pub fn evaluate_cursor_auto_dismiss(
    cursor: (i32, i32),
    origin: (i32, i32),
    overlay: MonitorRect,
    scale: f64,
) -> CursorDismissCheck {
    if overlay.contains(cursor) {
        return CursorDismissCheck::InsideOverlay;
    }

    let scale = scale.max(1.0);
    let origin_radius = 96.0 * scale;
    let dx = f64::from(cursor.0.saturating_sub(origin.0));
    let dy = f64::from(cursor.1.saturating_sub(origin.1));
    if dx.hypot(dy) <= origin_radius {
        return CursorDismissCheck::InSafeZone;
    }

    // Must remain within the bounding box spanning the origin deadzone and overlay,
    // and never retreat past `origin` away from the overlay when outside the deadzone.
    let left = f64::from(overlay.x);
    let top = f64::from(overlay.y);
    let right = f64::from(overlay.x.saturating_add(overlay.width));
    let bottom = f64::from(overlay.y.saturating_add(overlay.height));
    let ox = f64::from(origin.0);
    let oy = f64::from(origin.1);
    let px = f64::from(cursor.0);
    let py = f64::from(cursor.1);

    if (ox < left && px <= ox)
        || (ox > right && px >= ox)
        || (oy < top && py <= oy)
        || (oy > bottom && py >= oy)
    {
        return CursorDismissCheck::Dismiss;
    }

    let gap_x = if ox < left {
        left - ox
    } else if ox > right {
        ox - right
    } else {
        0.0
    };
    let gap_y = if oy < top {
        top - oy
    } else if oy > bottom {
        oy - bottom
    } else {
        0.0
    };
    let pad = (24.0 * scale).min((gap_x.max(gap_y) * 0.4).max(0.0));
    let rx1 = left - pad;
    let ry1 = top - pad;
    let rx2 = right + pad;
    let ry2 = bottom + pad;

    let min_x = rx1.min(ox);
    let max_x = rx2.max(ox);
    let min_y = ry1.min(oy);
    let max_y = ry2.max(oy);
    if px < min_x || px > max_x || py < min_y || py > max_y {
        return CursorDismissCheck::Dismiss;
    }

    // Compute the angular wedge from `origin` to the 4 corners of the overlay.
    let cx = f64::midpoint(rx1, rx2) - ox;
    let cy = f64::midpoint(ry1, ry2) - oy;
    let center_angle = cy.atan2(cx);
    let corners = [(rx1, ry1), (rx2, ry1), (rx2, ry2), (rx1, ry2)];
    let mut min_rel = f64::INFINITY;
    let mut max_rel = f64::NEG_INFINITY;
    for (kx, ky) in corners {
        let rel = normalize_angle_delta((ky - oy).atan2(kx - ox) - center_angle);
        min_rel = min_rel.min(rel);
        max_rel = max_rel.max(rel);
    }

    let cursor_rel = normalize_angle_delta(dy.atan2(dx) - center_angle);
    let slack = if gap_x.max(gap_y) > 80.0 * scale {
        0.12
    } else {
        0.04
    };
    if cursor_rel >= min_rel - slack && cursor_rel <= max_rel + slack {
        CursorDismissCheck::InSafeZone
    } else {
        CursorDismissCheck::Dismiss
    }
}

fn normalize_angle_delta(mut angle: f64) -> f64 {
    use std::f64::consts::PI;
    while angle > PI {
        angle -= 2.0 * PI;
    }
    while angle < -PI {
        angle += 2.0 * PI;
    }
    angle
}

/// Unsaved Price Checker draft overrides applied by Settings `"Test Overlay"`
/// previews without mutating persisted configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayPreviewDraft {
    /// Placement strategy selected in Settings.
    pub placement: OverlayPlacement,
    /// Roll minimum tolerance percentage (`50..=100`).
    pub roll_tolerance_pct: u8,
    /// Whether non-exchange items auto-trigger a live trade search.
    pub auto_search_rares: bool,
    /// Whether identified PoE 1 rares query `poeprices.info` for an instant estimate.
    pub poeprices_enabled: bool,
    /// Map & Waystone danger-modifier highlight rules (presets + custom phrases).
    pub danger_mods: DangerModConfig,
}

/// Captured payload emitted when the user triggers the global price-check hotkey.
#[derive(Debug, Clone, PartialEq)]
pub struct HotkeyTrigger {
    /// Raw Path of Exile clipboard text captured from the hovered item.
    pub raw_text: String,
    /// Pre-parsed item produced during capture validation so the UI skips re-parsing.
    pub parsed: Option<ParsedItem>,
    /// Game detected from the foreground Path of Exile window, if any.
    pub detected_game: Option<Game>,
    /// Screen cursor coordinates `(x, y)` in physical pixels at trigger time.
    pub cursor: (i32, i32),
    /// Optional unsaved Settings draft overrides (used by `"Test Overlay"` previews).
    pub preview_overrides: Option<OverlayPreviewDraft>,
    /// Optional auto-dismiss override (disabled for Settings `"Test Overlay"` previews).
    pub auto_dismiss_override: Option<bool>,
    /// Monotonic capture attempt epoch (`0` for non-hotkey triggers like Settings previews).
    pub capture_epoch: u64,
}

/// Returns `true` when restoring the pre-capture clipboard snapshot is safe
/// after dispatching the overlay trigger (i.e. the clipboard still contains
/// the exact captured item text and nothing else replaced or locked it).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn should_restore_captured_clipboard(
    current_text: Option<&str>,
    captured_raw: &str,
) -> bool {
    current_text == Some(captured_raw)
}

/// User actions originating from the Windows system tray icon / context menu.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// Restore and focus the main `Avarum` window.
    OpenApp,
    /// Toggle paused state for the global price-check hotkey.
    TogglePause,
    /// Toggle Do Not Disturb mode for notifications.
    ToggleDnd,
    /// Exit the desktop application cleanly.
    Quit,
}

/// Maps a `muda` / tray menu event ID string to a [`TrayCommand`], ignoring
/// unrelated IDs (such as Dioxus's built-in menubar items).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn classify_tray_menu_id(
    event_id: &str,
    open_id: Option<&str>,
    pause_id: Option<&str>,
    dnd_id: Option<&str>,
    quit_id: Option<&str>,
) -> Option<TrayCommand> {
    if open_id == Some(event_id) {
        Some(TrayCommand::OpenApp)
    } else if pause_id == Some(event_id) {
        Some(TrayCommand::TogglePause)
    } else if dnd_id == Some(event_id) {
        Some(TrayCommand::ToggleDnd)
    } else if quit_id == Some(event_id) {
        Some(TrayCommand::Quit)
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use active_win_pos_rs::get_active_window;
    use arboard::{Clipboard, Error as ClipboardError, ImageData, SetExtWindows};
    use avarum_core::Game;
    use avarum_core::item_parser::{ParsedItem, parse_item_text};
    use dioxus::desktop::trayicon::menu::{Menu, MenuEvent, MenuId, MenuItem};
    use dioxus::desktop::trayicon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };
    use enigo::{Direction, Enigo, Key, Keyboard, Mouse, Settings};

    use super::{
        HIDEOUT_CHAT_COMMAND, HotkeyTrigger, ParsedHotkey, TrayCommand, classify_tray_menu_id,
        detect_poe_game, is_overlay_window_title, should_restore_captured_clipboard,
    };

    const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(4);
    const FAST_POLL_MAX: Duration = Duration::from_millis(130);
    const FALLBACK_POLL_MAX: Duration = Duration::from_millis(200);
    const HIDE_FOCUS_POLL_INTERVAL: Duration = Duration::from_millis(5);
    const HIDE_FOCUS_POLL_MAX: Duration = Duration::from_millis(45);
    const CHAT_KEY_HOLD: Duration = Duration::from_millis(15);
    const CHAT_OPEN_DELAY: Duration = Duration::from_millis(20);
    const CHAT_PASTE_DELAY: Duration = Duration::from_millis(20);
    const CHAT_CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(45);

    /// Result of attempting a Windows hovered-item clipboard capture.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CaptureOutcome {
        /// Captured, validated, and dispatched a Path of Exile item tooltip.
        Dispatched {
            /// Instant when the item was captured and dispatched (before any
            /// post-dispatch clipboard restore finished).
            captured_at: Instant,
        },
        /// Foreground window was not PoE, or cursor was not hovering an item.
        NoItem,
        /// `SendInput` was blocked by Windows UIPI (Path of Exile running as Administrator).
        ElevationRequired,
    }

    /// Result of attempting to send `/hideout` to the foreground Path of Exile window.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum HideoutOutcome {
        /// Sent `/hideout` to Path of Exile.
        Sent,
        /// Foreground window was not Path of Exile.
        NotInGame,
        /// `SendInput` was blocked by Windows UIPI (Path of Exile running as Administrator).
        ElevationRequired,
    }

    enum ClipboardBackup {
        Text(String),
        Image(ImageData<'static>),
        Files(Vec<PathBuf>),
        Empty,
    }

    /// Active Windows system tray handle and menu item IDs owned on the UI thread.
    ///
    /// Events are delivered natively by Dioxus via `use_muda_event_handler`,
    /// `use_tray_menu_event_handler`, and `use_tray_icon_event_handler` (never via `::receiver()`).
    pub struct TrayHandles {
        #[allow(dead_code)]
        tray_icon: Option<TrayIcon>,
        open_id: Option<MenuId>,
        pause_id: Option<MenuId>,
        dnd_id: Option<MenuId>,
        quit_id: Option<MenuId>,
        pause_item: Option<MenuItem>,
        dnd_item: Option<MenuItem>,
    }

    impl TrayHandles {
        /// Builds the Windows system tray icon with left-click restore and
        /// right-click menu (`Open Avarum`, `Pause Hotkeys`, `Do Not Disturb`, `Quit`).
        pub fn init() -> Self {
            let open_item = MenuItem::new("Open Avarum", true, None);
            let pause_item = MenuItem::new("Pause Hotkeys", true, None);
            let dnd_item = MenuItem::new("Do Not Disturb", true, None);
            let quit_item = MenuItem::new("Quit", true, None);

            let menu = Menu::new();
            if menu
                .append_items(&[&open_item, &pause_item, &dnd_item, &quit_item])
                .is_err()
            {
                return Self::empty();
            }
            let Some(rgba) = crate::app_icon::tray_icon_rgba() else {
                tracing::warn!("embedded 32x32 tray icon unavailable");
                return Self::empty();
            };
            let Ok(icon) = Icon::from_rgba(
                rgba,
                crate::app_icon::TRAY_ICON_SIZE,
                crate::app_icon::TRAY_ICON_SIZE,
            ) else {
                return Self::empty();
            };
            match TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip("Avarum")
                .with_icon(icon)
                .build()
            {
                Ok(tray) => Self {
                    tray_icon: Some(tray),
                    open_id: Some(open_item.id().clone()),
                    pause_id: Some(pause_item.id().clone()),
                    dnd_id: Some(dnd_item.id().clone()),
                    quit_id: Some(quit_item.id().clone()),
                    pause_item: Some(pause_item),
                    dnd_item: Some(dnd_item),
                },
                Err(_) => Self::empty(),
            }
        }

        fn empty() -> Self {
            Self {
                tray_icon: None,
                open_id: None,
                pause_id: None,
                dnd_id: None,
                quit_id: None,
                pause_item: None,
                dnd_item: None,
            }
        }

        /// Updates the tray menu's pause/resume label to reflect `paused`.
        pub fn set_paused_label(&self, paused: bool) {
            if let Some(item) = self.pause_item.as_ref() {
                item.set_text(if paused {
                    "Resume Hotkeys"
                } else {
                    "Pause Hotkeys"
                });
            }
        }

        /// Updates the tray menu's Do Not Disturb label to reflect `dnd`.
        pub fn set_dnd_label(&self, dnd: bool) {
            if let Some(item) = self.dnd_item.as_ref() {
                item.set_text(if dnd {
                    "Resume Alerts"
                } else {
                    "Do Not Disturb"
                });
            }
        }

        /// Classifies a Dioxus tray / `muda` menu event into a [`TrayCommand`].
        pub fn map_menu_event(&self, event: &MenuEvent) -> Option<TrayCommand> {
            classify_tray_menu_id(
                event.id.as_ref(),
                self.open_id.as_ref().map(AsRef::as_ref),
                self.pause_id.as_ref().map(AsRef::as_ref),
                self.dnd_id.as_ref().map(AsRef::as_ref),
                self.quit_id.as_ref().map(AsRef::as_ref),
            )
        }

        /// Classifies a Dioxus tray icon click into a [`TrayCommand`].
        pub fn map_icon_event(event: &TrayIconEvent) -> Option<TrayCommand> {
            matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            )
            .then_some(TrayCommand::OpenApp)
        }
    }

    /// Reusable physical cursor position reader avoiding repeated `Enigo::new`
    /// initialization on every auto-dismiss polling tick.
    pub struct CursorTracker {
        enigo: Option<Enigo>,
    }

    impl CursorTracker {
        /// Creates a reusable cursor position tracker.
        pub fn new() -> Self {
            let settings = Settings {
                release_keys_when_dropped: false,
                ..Settings::default()
            };
            Self {
                enigo: Enigo::new(&settings).ok(),
            }
        }

        /// Reads the current physical desktop cursor position on Windows.
        pub fn position(&self) -> Option<(i32, i32)> {
            self.enigo.as_ref()?.location().ok()
        }
    }

    fn is_own_overlay_window(process_id: u64, title: &str) -> bool {
        process_id == u64::from(std::process::id()) && is_overlay_window_title(title)
    }

    /// Returns the center screen point `(x, y)` of the active Path of Exile window
    /// (or `Avarum`'s own floating overlay / comparison drawer over PoE) when
    /// foreground, used to anchor the floating notification HUD on the game's monitor.
    pub fn foreground_poe_anchor_point() -> Option<(i32, i32)> {
        let win = get_active_window().ok()?;
        let proc_path = win.process_path.to_string_lossy();
        let is_poe_or_overlay = detect_poe_game(&proc_path, &win.title).is_some()
            || is_own_overlay_window(win.process_id, &win.title);
        if !is_poe_or_overlay {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let cx = (win.position.x + win.position.width / 2.0).round() as i32;
        #[allow(clippy::cast_possible_truncation)]
        let cy = (win.position.y + win.position.height / 2.0).round() as i32;
        Some((cx, cy))
    }
    fn wait_for_foreground_game(allow_outside_poe: bool, just_hid_overlay: bool) -> Option<Game> {
        let query = || {
            get_active_window().ok().map(|win| {
                let proc_path = win.process_path.to_string_lossy();
                let game = detect_poe_game(&proc_path, &win.title);
                let is_overlay = is_own_overlay_window(win.process_id, &win.title);
                (game, is_overlay)
            })
        };

        if !just_hid_overlay {
            return query().and_then(|(game, _)| game);
        }

        // Poll briefly for Windows to return foreground focus back to Path of Exile
        // after hiding an already-visible or pinned overlay window.
        let start = Instant::now();
        loop {
            if let Some((game, is_overlay)) = query() {
                if game.is_some() {
                    return game;
                }
                if allow_outside_poe && !is_overlay {
                    return None;
                }
            }
            if start.elapsed() >= HIDE_FOCUS_POLL_MAX {
                return query().and_then(|(game, _)| game);
            }
            std::thread::sleep(HIDE_FOCUS_POLL_INTERVAL);
        }
    }

    /// Executes one GGG-ToS-compliant 1-to-1 clipboard capture on a blocking
    /// worker: preserves text, image, and file clipboard contents, avoids
    /// releasing `Ctrl`/`Alt` while the user's hotkey chord is still physically
    /// held, sends layout-independent `Ctrl+Alt+C` (`Key::C`), polls for valid
    /// parsed item text, dispatches the captured trigger immediately via
    /// `on_captured`, and restores the clipboard excluded from `Win+V` history
    /// as long as no newer clipboard write occurred in the meantime.
    pub fn capture_hovered_item(
        allow_outside_poe: bool,
        chord: ParsedHotkey,
        just_hid_overlay: bool,
        on_captured: impl FnOnce(HotkeyTrigger),
    ) -> CaptureOutcome {
        let detected_game = wait_for_foreground_game(allow_outside_poe, just_hid_overlay);

        if detected_game.is_none() && !allow_outside_poe {
            return CaptureOutcome::NoItem;
        }

        let enigo_settings = Settings {
            release_keys_when_dropped: false,
            ..Settings::default()
        };
        let Ok(mut enigo) = Enigo::new(&enigo_settings) else {
            return CaptureOutcome::NoItem;
        };
        let cursor = enigo.location().unwrap_or((400, 300));
        let Ok(mut clipboard) = Clipboard::new() else {
            return CaptureOutcome::NoItem;
        };
        let previous = snapshot_clipboard(&mut clipboard);

        if detected_game.is_some() {
            // Clear clipboard with brief retries; abort if locked so stale text is never read.
            let mut cleared = false;
            for _ in 0..3 {
                if clipboard.clear().is_ok() {
                    cleared = true;
                    break;
                }
                std::thread::sleep(CLIPBOARD_POLL_INTERVAL);
            }
            if !cleared {
                return CaptureOutcome::NoItem;
            }

            // Release both Left and Right Shift if the hotkey chord included Shift so PoE
            // sees Ctrl+Alt+C cleanly rather than Ctrl+Alt+Shift+C.
            if chord.shift {
                let _ = enigo.key(Key::LShift, Direction::Release);
                let _ = enigo.key(Key::RShift, Direction::Release);
            }

            // Fast path: only synthesize modifiers NOT already physically held by the user's
            // hotkey chord so rapid stash checks never break held Ctrl / Ctrl+Click.
            let synth_ctrl = !chord.ctrl;
            let synth_alt = !chord.alt;
            if !send_copy_chord(&mut enigo, synth_ctrl, synth_alt) {
                restore_clipboard(&mut clipboard, &previous);
                return CaptureOutcome::ElevationRequired;
            }

            let mut captured = poll_item_clipboard(&mut clipboard, FAST_POLL_MAX);

            // Fallback: if the user released Ctrl/Alt ultra-fast before Key::C landed,
            // synthesize the full Ctrl+Alt+C chord once (now safe to release modifiers).
            if captured.is_none() && (chord.ctrl || chord.alt) {
                if !send_copy_chord(&mut enigo, true, true) {
                    restore_clipboard(&mut clipboard, &previous);
                    return CaptureOutcome::ElevationRequired;
                }
                captured = poll_item_clipboard(&mut clipboard, FALLBACK_POLL_MAX);
            }

            return if let Some((raw_text, parsed)) = captured {
                // Dispatch immediately so the overlay opens while any heavy
                // clipboard snapshot (e.g. screenshot bitmap) restores right after.
                let captured_at = Instant::now();
                on_captured(HotkeyTrigger {
                    raw_text: raw_text.clone(),
                    parsed: Some(parsed),
                    detected_game,
                    cursor,
                    preview_overrides: None,
                    auto_dismiss_override: None,
                    capture_epoch: 0,
                });
                let cur_text = clipboard.get_text().ok();
                if should_restore_captured_clipboard(cur_text.as_deref(), &raw_text) {
                    restore_clipboard(&mut clipboard, &previous);
                }
                CaptureOutcome::Dispatched { captured_at }
            } else {
                restore_clipboard(&mut clipboard, &previous);
                CaptureOutcome::NoItem
            };
        }

        // Outside PoE (when explicitly opted in via Settings): read current clipboard text if valid.
        match previous {
            ClipboardBackup::Text(raw_text) => {
                if let Ok(parsed) = parse_item_text(&raw_text) {
                    let captured_at = Instant::now();
                    on_captured(HotkeyTrigger {
                        raw_text,
                        parsed: Some(parsed),
                        detected_game,
                        cursor,
                        preview_overrides: None,
                        auto_dismiss_override: None,
                        capture_epoch: 0,
                    });
                    CaptureOutcome::Dispatched { captured_at }
                } else {
                    CaptureOutcome::NoItem
                }
            }
            _ => CaptureOutcome::NoItem,
        }
    }

    /// Executes one GGG-ToS-compliant 1-to-1 `/hideout` chat command in Path of
    /// Exile (1 server action per manual keypress): verifies Path of Exile is the
    /// foreground window, preserves and restores clipboard contents (excluded from
    /// `Win+V` history), releases any held chord modifiers so `Enter` never
    /// triggers `Alt+Enter` or `Ctrl+Enter`, opens chat, pastes `/hideout`
    /// (falling back to Unicode text input if the clipboard is busy), and submits.
    pub fn send_hideout_command(chord: ParsedHotkey, just_hid_overlay: bool) -> HideoutOutcome {
        if wait_for_foreground_game(false, just_hid_overlay).is_none() {
            return HideoutOutcome::NotInGame;
        }

        let enigo_settings = Settings {
            release_keys_when_dropped: false,
            ..Settings::default()
        };
        let Ok(mut enigo) = Enigo::new(&enigo_settings) else {
            return HideoutOutcome::NotInGame;
        };

        let mut clipboard = Clipboard::new().ok();
        let mut previous = None;
        let mut wrote_clipboard = false;
        if let Some(cb) = clipboard.as_mut()
            && let Some(snapshot) = try_snapshot_clipboard(cb)
        {
            for _ in 0..3 {
                if cb
                    .set()
                    .exclude_from_history()
                    .exclude_from_monitoring()
                    .exclude_from_cloud()
                    .text(HIDEOUT_CHAT_COMMAND)
                    .is_ok()
                {
                    previous = Some(snapshot);
                    wrote_clipboard = true;
                    break;
                }
                std::thread::sleep(CLIPBOARD_POLL_INTERVAL);
            }
        }

        // Re-verify Path of Exile still holds focus after clipboard snapshotting
        // and write retries so Alt-Tab or popups never receive Enter / /hideout.
        if wait_for_foreground_game(false, false).is_none() {
            if wrote_clipboard
                && let (Some(cb), Some(prev)) = (clipboard.as_mut(), previous.as_ref())
            {
                restore_clipboard_if_matching(cb, HIDEOUT_CHAT_COMMAND, prev);
            }
            return HideoutOutcome::NotInGame;
        }

        // Release any modifiers from the user's trigger chord immediately before
        // sending Enter so Alt+Enter never toggles fullscreen and Ctrl+Enter never
        // opens a whisper reply instead of normal chat.
        if chord.alt {
            let _ = enigo.key(Key::Alt, Direction::Release);
            let _ = enigo.key(Key::LMenu, Direction::Release);
            let _ = enigo.key(Key::RMenu, Direction::Release);
        }
        if chord.shift {
            let _ = enigo.key(Key::LShift, Direction::Release);
            let _ = enigo.key(Key::RShift, Direction::Release);
        }
        if chord.ctrl {
            let _ = enigo.key(Key::LControl, Direction::Release);
            let _ = enigo.key(Key::RControl, Direction::Release);
            let _ = enigo.key(Key::Control, Direction::Release);
        }

        let sent = send_return_key(&mut enigo) && {
            std::thread::sleep(CHAT_OPEN_DELAY);
            let body_ok = if wrote_clipboard {
                send_paste_chord(&mut enigo)
            } else {
                enigo.text(HIDEOUT_CHAT_COMMAND).is_ok()
            };
            body_ok && {
                std::thread::sleep(CHAT_PASTE_DELAY);
                send_return_key(&mut enigo)
            }
        };

        if wrote_clipboard && let (Some(cb), Some(prev)) = (clipboard.as_mut(), previous.as_ref()) {
            if sent {
                std::thread::sleep(CHAT_CLIPBOARD_RESTORE_DELAY);
            }
            restore_clipboard_if_matching(cb, HIDEOUT_CHAT_COMMAND, prev);
        }

        if sent {
            HideoutOutcome::Sent
        } else {
            HideoutOutcome::ElevationRequired
        }
    }

    fn send_return_key(enigo: &mut Enigo) -> bool {
        if enigo.key(Key::Return, Direction::Press).is_err() {
            return false;
        }
        std::thread::sleep(CHAT_KEY_HOLD);
        let _ = enigo.key(Key::Return, Direction::Release);
        true
    }

    fn send_paste_chord(enigo: &mut Enigo) -> bool {
        if enigo.key(Key::Control, Direction::Press).is_err() {
            return false;
        }
        let ok = if enigo.key(Key::V, Direction::Press).is_ok() {
            std::thread::sleep(CHAT_KEY_HOLD);
            let _ = enigo.key(Key::V, Direction::Release);
            true
        } else {
            false
        };
        let _ = enigo.key(Key::Control, Direction::Release);
        ok
    }

    /// Synthesizes `Key::C` with only the modifiers (`press_ctrl`, `press_alt`)
    /// not already physically held by the user's trigger chord, releasing only
    /// what this call pressed so held `Ctrl`/`Alt` stays intact in-game.
    fn send_copy_chord(enigo: &mut Enigo, press_ctrl: bool, press_alt: bool) -> bool {
        let mut ctrl_down = false;
        let mut alt_down = false;
        let mut ok = true;

        if press_ctrl {
            if enigo.key(Key::Control, Direction::Press).is_ok() {
                ctrl_down = true;
            } else {
                ok = false;
            }
        }
        if ok && press_alt {
            if enigo.key(Key::Alt, Direction::Press).is_ok() {
                alt_down = true;
            } else {
                ok = false;
            }
        }
        if ok {
            if enigo.key(Key::C, Direction::Press).is_ok() {
                std::thread::sleep(Duration::from_millis(18));
                let _ = enigo.key(Key::C, Direction::Release);
            } else {
                ok = false;
            }
        }
        if alt_down {
            let _ = enigo.key(Key::Alt, Direction::Release);
        }
        if ctrl_down {
            let _ = enigo.key(Key::Control, Direction::Release);
        }
        ok
    }

    fn poll_item_clipboard(
        clipboard: &mut Clipboard,
        max_wait: Duration,
    ) -> Option<(String, ParsedItem)> {
        let start = Instant::now();
        loop {
            if let Ok(text) = clipboard.get_text()
                && !text.is_empty()
                && let Ok(parsed) = parse_item_text(&text)
            {
                return Some((text, parsed));
            }
            if start.elapsed() >= max_wait {
                return None;
            }
            std::thread::sleep(CLIPBOARD_POLL_INTERVAL);
        }
    }

    /// Snapshots existing text, image (e.g. `Win+Shift+S` screenshots), or
    /// copied file-list clipboard contents, returning `None` if the clipboard
    /// is occupied by another process so callers never misclassify a locked
    /// clipboard as empty.
    fn try_snapshot_clipboard(clipboard: &mut Clipboard) -> Option<ClipboardBackup> {
        match clipboard.get_text() {
            Ok(text) => return Some(ClipboardBackup::Text(text)),
            Err(ClipboardError::ClipboardOccupied) => return None,
            Err(_) => {}
        }
        match clipboard.get_image() {
            Ok(img) => return Some(ClipboardBackup::Image(img.to_owned_img())),
            Err(ClipboardError::ClipboardOccupied) => return None,
            Err(_) => {}
        }
        match clipboard.get().file_list() {
            Ok(files) if !files.is_empty() => return Some(ClipboardBackup::Files(files)),
            Err(ClipboardError::ClipboardOccupied) => return None,
            Ok(_) | Err(_) => {}
        }
        Some(ClipboardBackup::Empty)
    }

    /// Snapshots existing text, image (e.g. `Win+Shift+S` screenshots), or
    /// copied file-list clipboard contents before clearing for item capture.
    fn snapshot_clipboard(clipboard: &mut Clipboard) -> ClipboardBackup {
        try_snapshot_clipboard(clipboard).unwrap_or(ClipboardBackup::Empty)
    }

    /// Retries briefly on transient `ClipboardOccupied` contention before
    /// verifying that the clipboard still holds `expected` and restoring `previous`.
    fn restore_clipboard_if_matching(
        clipboard: &mut Clipboard,
        expected: &str,
        previous: &ClipboardBackup,
    ) {
        let mut cur_text = None;
        for attempt in 0..3 {
            match clipboard.get_text() {
                Ok(text) => {
                    cur_text = Some(text);
                    break;
                }
                Err(ClipboardError::ClipboardOccupied) if attempt < 2 => {
                    std::thread::sleep(CLIPBOARD_POLL_INTERVAL);
                }
                Err(_) => break,
            }
        }
        if !should_restore_captured_clipboard(cur_text.as_deref(), expected) {
            return;
        }
        for attempt in 0..3 {
            if try_restore_clipboard(clipboard, previous) || attempt == 2 {
                break;
            }
            std::thread::sleep(CLIPBOARD_POLL_INTERVAL);
        }
    }

    /// Restores a [`ClipboardBackup`] while excluding the write from Windows
    /// `Win+V` Clipboard History, cloud sync, and clipboard monitors.
    fn restore_clipboard(clipboard: &mut Clipboard, previous: &ClipboardBackup) {
        let _ = try_restore_clipboard(clipboard, previous);
    }

    fn try_restore_clipboard(clipboard: &mut Clipboard, previous: &ClipboardBackup) -> bool {
        match previous {
            ClipboardBackup::Text(prev) => clipboard
                .set()
                .exclude_from_history()
                .exclude_from_monitoring()
                .exclude_from_cloud()
                .text(prev.as_str())
                .is_ok(),
            ClipboardBackup::Image(img) => clipboard
                .set()
                .exclude_from_history()
                .exclude_from_monitoring()
                .exclude_from_cloud()
                .image(ImageData {
                    width: img.width,
                    height: img.height,
                    bytes: std::borrow::Cow::Borrowed(img.bytes.as_ref()),
                })
                .is_ok(),
            ClipboardBackup::Files(files) => {
                // `arboard`'s `Set::file_list` does not empty existing text formats
                // on Windows, so clear PoE's copied item text before restoring `CF_HDROP`.
                let _ = clipboard.clear();
                clipboard
                    .set()
                    .exclude_from_history()
                    .exclude_from_monitoring()
                    .exclude_from_cloud()
                    .file_list(files)
                    .is_ok()
            }
            ClipboardBackup::Empty => clipboard.clear().is_ok(),
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use dioxus::desktop::trayicon::TrayIconEvent;
    use dioxus::desktop::trayicon::menu::MenuEvent;

    use super::TrayCommand;

    /// No-op system tray stand-in on non-Windows targets.
    pub struct TrayHandles;

    #[allow(clippy::unused_self)]
    impl TrayHandles {
        /// Returns a no-op tray handle on non-Windows targets.
        pub fn init() -> Self {
            Self
        }

        /// No-op on non-Windows targets.
        pub fn set_paused_label(&self, _paused: bool) {}

        /// No-op on non-Windows targets.
        pub fn set_dnd_label(&self, _dnd: bool) {}

        /// Always returns `None` on non-Windows targets.
        pub fn map_menu_event(&self, _event: &MenuEvent) -> Option<TrayCommand> {
            None
        }

        /// Always returns `None` on non-Windows targets.
        pub fn map_icon_event(_event: &TrayIconEvent) -> Option<TrayCommand> {
            None
        }
    }

    /// No-op cursor position tracker on non-Windows targets.
    pub struct CursorTracker;

    #[allow(clippy::unused_self)]
    impl CursorTracker {
        /// Creates a no-op cursor tracker on non-Windows targets.
        pub fn new() -> Self {
            Self
        }

        /// Always returns `None` on non-Windows targets.
        pub fn position(&self) -> Option<(i32, i32)> {
            None
        }
    }

    /// Always returns `None` on non-Windows targets.
    pub const fn foreground_poe_anchor_point() -> Option<(i32, i32)> {
        None
    }
}

#[cfg(target_os = "windows")]
pub use platform::{CaptureOutcome, HideoutOutcome, capture_hovered_item, send_hideout_command};
pub use platform::{CursorTracker, TrayHandles, foreground_poe_anchor_point};

#[cfg(test)]
mod tests {
    use avarum_core::item_parser::parse_item_text;

    use super::*;

    #[test]
    fn parses_valid_hotkey_chords_and_rejects_bad_inputs() {
        assert_eq!(
            parse_hotkey_chord("Ctrl+D").unwrap(),
            ParsedHotkey {
                ctrl: true,
                alt: false,
                shift: false,
                key: HotkeyKey::Letter('D'),
            }
        );
        assert_eq!(
            parse_hotkey_chord("  alt + shift + f6 ").unwrap(),
            ParsedHotkey {
                ctrl: false,
                alt: true,
                shift: true,
                key: HotkeyKey::Function(6),
            }
        );
        assert_eq!(
            parse_hotkey_chord("F4").unwrap(),
            ParsedHotkey {
                ctrl: false,
                alt: false,
                shift: false,
                key: HotkeyKey::Function(4),
            }
        );
        assert_eq!(
            parse_hotkey_chord("F5").unwrap(),
            ParsedHotkey {
                ctrl: false,
                alt: false,
                shift: false,
                key: HotkeyKey::Function(5),
            }
        );
        assert!(parse_hotkey_chord("").is_err());
        assert!(parse_hotkey_chord("D").is_err());
        assert!(parse_hotkey_chord("Ctrl+").is_err());
        assert!(parse_hotkey_chord("Ctrl+D+E").is_err());
        assert!(parse_hotkey_chord("Ctrl+F13").is_err());
        assert!(parse_hotkey_chord("Ctrl+C").is_err());
        assert!(parse_hotkey_chord("Ctrl+Alt+C").is_err());
        assert!(parse_hotkey_chord("Ctrl+Shift+C").is_ok());
    }

    #[test]
    fn detects_conflicting_hotkeys_and_overlay_window_titles() {
        assert!(hotkeys_conflict("F5", "f5"));
        assert!(hotkeys_conflict("Ctrl+Alt+F5", " alt + control + f5 "));
        assert!(!hotkeys_conflict("Ctrl+D", "F5"));
        assert!(!hotkeys_conflict("Ctrl+D", ""));
        assert!(!hotkeys_conflict("", ""));

        assert!(is_overlay_window_title("Avarum price check"));
        assert!(is_overlay_window_title("  AVARUM LISTING COMPARISON  "));
        assert!(is_overlay_window_title(
            crate::remnant_overlay::REMNANT_OVERLAY_TITLE
        ));
        assert!(is_overlay_window_title("  AVARUM REMNANT PRICER  "));
        assert!(!is_overlay_window_title("Avarum"));
        assert!(!is_overlay_window_title("Path of Exile"));
    }

    #[test]
    fn detects_poe1_and_poe2_processes_and_ignores_other_windows() {
        assert_eq!(
            detect_poe_game(
                r"C:\Program Files (x86)\Grinding Gear Games\Path of Exile\PathOfExile_x64Steam.exe",
                "Path of Exile",
            ),
            Some(Game::Poe1)
        );
        assert_eq!(
            detect_poe_game(
                r"D:\SteamLibrary\steamapps\common\Path of Exile 2\PathOfExile2Steam.exe",
                "Path of Exile 2",
            ),
            Some(Game::Poe2)
        );
        // Non-PoE processes with identical window titles must be rejected.
        assert_eq!(
            detect_poe_game(r"C:\Windows\explorer.exe", "Path of Exile"),
            None
        );
        assert_eq!(
            detect_poe_game(r"C:\Windows\explorer.exe", "Path of Exile 2"),
            None
        );
        assert_eq!(
            detect_poe_game(r"C:\Windows\System32\notepad.exe", "notes.txt"),
            None
        );
        assert_eq!(
            detect_poe_game(r"C:\Program Files\Chrome\chrome.exe", "Path of Exile Trade"),
            None
        );
        // Unreadable/empty process paths must fail closed even on exact title matches.
        assert_eq!(detect_poe_game("", "Path of Exile"), None);
        assert_eq!(detect_poe_game("   ", "Path of Exile 2"), None);
    }

    #[test]
    fn clamps_overlay_position_across_multi_monitor_edges() {
        let primary = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let left_monitor = MonitorRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };

        // Normal center placement goes CURSOR_OFFSET (20px) right of cursor and CURSOR_Y_OFFSET (36px) up.
        let (x, y) = clamp_overlay_position((500, 400), (OVERLAY_WIDTH, 420), primary, 1.0);
        assert_eq!(x, 500 + CURSOR_OFFSET);
        assert_eq!(y, 400 - CURSOR_Y_OFFSET);

        // Near right edge flips left of cursor.
        let (rx, ry) = clamp_overlay_position((1850, 950), (OVERLAY_WIDTH, 420), primary, 1.0);
        assert_eq!(rx, 1850 - CURSOR_OFFSET - OVERLAY_WIDTH);
        assert_eq!(ry, 1080 - 420 - MONITOR_MARGIN);

        // HiDPI 1.5x scales MONITOR_MARGIN (18px), CURSOR_OFFSET (30px), and CURSOR_Y_OFFSET (54px).
        let qhd = MonitorRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let (hx, hy) = clamp_overlay_position((500, 400), (654, 500), qhd, 1.5);
        assert_eq!(hx, 500 + scale_logical_px(CURSOR_OFFSET, 1.5));
        assert_eq!(hy, 400 - scale_logical_px(CURSOR_Y_OFFSET, 1.5));
        let (h_right_x, h_bot_y) = clamp_overlay_position((2500, 1400), (654, 500), qhd, 1.5);
        assert_eq!(h_right_x, 2500 - scale_logical_px(CURSOR_OFFSET, 1.5) - 654);
        assert_eq!(h_bot_y, 1440 - 500 - scale_logical_px(MONITOR_MARGIN, 1.5));

        // Near right edge on a tight monitor flips left rather than clamping onto cursor.0.
        let tight = MonitorRect {
            x: 0,
            y: 0,
            width: 900,
            height: 720,
        };
        let (tx, _) = clamp_overlay_position((650, 300), (OVERLAY_WIDTH, 320), tight, 1.0);
        assert!(tx + OVERLAY_WIDTH <= 650);

        // Left secondary monitor (negative coordinates) clamps inside [-1908, -448].
        let picked_idx = pick_monitor_index_for_cursor((-100, 300), &[primary, left_monitor]);
        assert_eq!(picked_idx, Some(1));
        let (lx, _) = clamp_overlay_position((-100, 300), (OVERLAY_WIDTH, 420), left_monitor, 1.0);
        assert!(lx >= left_monitor.x + MONITOR_MARGIN);
        assert!(lx + OVERLAY_WIDTH <= left_monitor.x + left_monitor.width - MONITOR_MARGIN);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn estimates_compact_height_for_currency_and_taller_height_for_rares() {
        let currency = parse_item_text(
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20",
        )
        .unwrap();
        let rare = parse_item_text(
            "Item Class: Helmets\nRarity: Rare\nCrown\nHubris Circlet\n--------\nItem Level: 86\n--------\n+90 to maximum Life\n+45% to Fire Resistance\n+42% to Cold Resistance\n+40% to Lightning Resistance\n+50 to maximum Energy Shield",
        )
        .unwrap();
        let many_mod_rare = parse_item_text(
            "Item Class: Helmets\nRarity: Rare\nCrown\nHubris Circlet\n--------\nItem Level: 86\n--------\n+90 to maximum Life\n+45% to Fire Resistance\n+42% to Cold Resistance\n+40% to Lightning Resistance\n+50 to maximum Energy Shield\n+30 to Intelligence\n+25 to Dexterity",
        )
        .unwrap();

        let gem = parse_item_text(
            "Item Class: Skill Gems\nRarity: Gem\nLightning Arrow\n--------\nLevel: 21\nQuality: +20%\n--------\nCorrupted",
        )
        .unwrap();
        let plain = OverlayHeightHints::default();
        let rich_hints = OverlayHeightHints {
            has_exchange: true,
            has_hooks: true,
            has_danger_tags: false,
        };
        let h_cur = estimate_overlay_height(&currency, rich_hints);
        let h_gem = estimate_overlay_height(&gem, plain);
        let h_cur_plain = estimate_overlay_height(&currency, plain);
        let h_rare = estimate_overlay_height(&rare, plain);
        let h_rare_danger = estimate_overlay_height(
            &rare,
            OverlayHeightHints {
                has_danger_tags: true,
                ..plain
            },
        );
        let h_many = estimate_overlay_height(&many_mod_rare, plain);
        assert!((OVERLAY_MIN_HEIGHT..=340).contains(&h_cur));
        assert!(h_gem > h_cur_plain);
        assert!(h_rare > h_gem);
        assert!(h_rare > h_cur);
        // Zero phantom +180px unloaded listings keeps a 5-mod rare compact (<420px).
        assert!(h_rare < 420);
        // Danger tags add +24px, and >5 mods add the +28px fold button.
        assert_eq!(h_rare_danger - h_rare, 24);
        assert_eq!(h_many - h_rare, 28);
        assert!(h_rare <= OVERLAY_MAX_HEIGHT);

        // SidePanel docks a content-fitted window centered in PoE's Stash-to-Inventory
        // corridor while leaving both Stash and Inventory unobstructed.
        let qhd = MonitorRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let (sx, sy, sw, sh) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (200, 400),
            qhd,
            1.0,
            &rare,
            plain,
        );
        assert_eq!(sy, MONITOR_MARGIN);
        assert_eq!(
            sh,
            u32::try_from(estimate_side_panel_height(&rare, plain)).unwrap()
        );
        assert!(sh < 1440);
        assert_eq!(sw, u32::try_from(OVERLAY_PANEL_WIDTH).unwrap());
        // Clears Stash + expanded Tab List (~1058px) and Inventory (~1689px) on 1440p.
        assert!(sx > 1058);
        assert!(sx + i32::try_from(sw).unwrap() < 1689);

        // Cursor side does not shift horizontal corridor placement, and currency sizes compactly.
        let (cx, cy, cw, ch) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (2100, 400),
            qhd,
            1.0,
            &currency,
            rich_hints,
        );
        assert_eq!((cx, cy, cw), (sx, sy, sw));
        assert!(ch < sh);

        // On 1080p the corridor is narrower (~473px), so width narrows cleanly to clear both panels.
        let fhd = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let (fx, fy, fw, fh) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (200, 400),
            fhd,
            1.0,
            &rare,
            plain,
        );
        assert_eq!(fy, MONITOR_MARGIN);
        // 1080p corridor (<480px logical) activates compact height estimator automatically.
        assert_eq!(
            fh,
            u32::try_from(estimate_overlay_height(&rare, plain)).unwrap()
        );
        assert!(fw >= u32::try_from(OVERLAY_PANEL_MIN_WIDTH).unwrap());
        assert!(fx >= 794 + CORRIDOR_GAP);
        assert!(fx + i32::try_from(fw).unwrap() <= 1267 - CORRIDOR_GAP);

        // NearCursor placement and 1.5x HiDPI scaling scale CURSOR_OFFSET and MONITOR_MARGIN cleanly.
        let (nc_x, nc_y, nc_w, nc_h) = compute_overlay_rect(
            OverlayPlacement::NearCursor,
            (500, 400),
            qhd,
            1.5,
            &currency,
            plain,
        );
        assert_eq!(nc_x, 500 + scale_logical_px(CURSOR_OFFSET, 1.5));
        assert_eq!(nc_w, 654);
        assert!(nc_y >= scale_logical_px(MONITOR_MARGIN, 1.5));
        assert!(
            nc_y + i32::try_from(nc_h).unwrap()
                <= qhd.height - scale_logical_px(MONITOR_MARGIN, 1.5)
        );
    }

    #[test]
    fn side_panel_fits_content_across_aspect_ratios_and_negative_monitors() {
        let rich_unique = parse_item_text(
            "Item Class: Body Armours\nRarity: Unique\nLoreweave\nElegant Ringmail\n--------\nItem Level: 70\n--------\n+20 to all Attributes\n+48 to maximum Life\n+33 to maximum Mana\n+26% to Item Rarity\n+16 to maximum Energy Shield\n42% increased Global Critical Strike Chance\nHas 6 Sockets\n17% increased Elemental Damage\nAdds 8 to 25 Physical Damage to Attacks\nYour Maximum Resistances are 80%\n",
        )
        .unwrap();
        let plain = OverlayHeightHints::default();
        let rich_hints = OverlayHeightHints {
            has_exchange: true,
            has_hooks: true,
            has_danger_tags: false,
        };

        // 21:9 ultrawide centers cleanly inside the wide corridor at full 520px width.
        let ultrawide = MonitorRect {
            x: 0,
            y: 0,
            width: 3440,
            height: 1440,
        };
        let (ux, uy, uw, uh) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (300, 500),
            ultrawide,
            1.0,
            &rich_unique,
            rich_hints,
        );
        let rich_expected_h =
            u32::try_from(estimate_side_panel_height(&rich_unique, rich_hints)).unwrap();
        assert_eq!(uy, MONITOR_MARGIN);
        assert_eq!(uh, rich_expected_h);
        assert!(uh < 1440);
        assert_eq!(uw, u32::try_from(OVERLAY_PANEL_WIDTH).unwrap());
        assert!(ux > 1058);
        assert!(ux + i32::try_from(uw).unwrap() < 2569);

        // Secondary monitor with negative X/Y offsets preserves monitor.y + margin.
        let left_qhd = MonitorRect {
            x: -2560,
            y: -120,
            width: 2560,
            height: 1440,
        };
        let (lx, ly, lw, lh) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (-2200, 300),
            left_qhd,
            1.0,
            &rich_unique,
            plain,
        );
        assert_eq!(ly, -120 + MONITOR_MARGIN);
        assert_eq!(
            lh,
            u32::try_from(estimate_side_panel_height(&rich_unique, plain)).unwrap()
        );
        assert_eq!(lw, u32::try_from(OVERLAY_PANEL_WIDTH).unwrap());
        assert!(lx > left_qhd.x + 1058);
        assert!(lx + i32::try_from(lw).unwrap() < left_qhd.x + 1689);

        // Small 720p monitor falls back to compact OVERLAY_WIDTH (436px) centered, clamped inside margins.
        let small_mon = MonitorRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        let (small_x, small_y, small_w, small_h) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (200, 300),
            small_mon,
            1.0,
            &rich_unique,
            rich_hints,
        );
        assert_eq!(small_y, MONITOR_MARGIN);
        assert!(small_h <= u32::try_from(720 - MONITOR_MARGIN * 2).unwrap());
        assert_eq!(small_w, u32::try_from(OVERLAY_WIDTH).unwrap());
        assert_eq!(small_x, (1280 - OVERLAY_WIDTH) / 2);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn side_panel_scales_corridor_and_fallback_on_hidpi_monitors() {
        let item = parse_item_text(
            "Item Class: Body Armours\nRarity: Unique\nLoreweave\nElegant Ringmail\n--------\nItem Level: 70\n",
        )
        .unwrap();
        let plain = OverlayHeightHints::default();
        let base_h = estimate_side_panel_height(&item, plain);
        let compact_h = estimate_overlay_height(&item, plain);

        // 4K at 1.5x DPI (logical 2560x1440) scales to 780px physical inside the 945px corridor.
        let uhd = MonitorRect {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
        };
        let (x, y, w, h) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (400, 800),
            uhd,
            1.5,
            &item,
            plain,
        );
        let h_scale_150 = u32::try_from(scale_logical_px(base_h, 1.5)).unwrap();
        assert_eq!(
            (y, w, h),
            (scale_logical_px(MONITOR_MARGIN, 1.5), 780, h_scale_150)
        );
        assert!(x >= 1588 + 18);
        assert!(x + i32::try_from(w).unwrap() <= 2533 - 18);

        // 4K at 2.0x DPI (logical 1920x1080) narrows inside the 945px corridor (usable 897px = 448.5 logical).
        let (x, y, w, h) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (400, 800),
            uhd,
            2.0,
            &item,
            plain,
        );
        let h_compact_200 = u32::try_from(scale_logical_px(compact_h, 2.0)).unwrap();
        assert_eq!(
            (y, h),
            (scale_logical_px(MONITOR_MARGIN, 2.0), h_compact_200)
        );
        assert!(w >= 840);
        assert!(x >= 1588 + 24);
        assert!(x + i32::try_from(w).unwrap() <= 2533 - 24);

        // 1440p at 1.25x DPI fits inside the 631px corridor (usable 601px = 480.8 logical).
        let qhd = MonitorRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let (x, y, w, h) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (200, 400),
            qhd,
            1.25,
            &item,
            plain,
        );
        let h_scale_125 = u32::try_from(scale_logical_px(base_h, 1.25)).unwrap();
        assert_eq!(
            (y, w, h),
            (scale_logical_px(MONITOR_MARGIN, 1.25), 601, h_scale_125)
        );
        assert!(x >= 1058 + 15);
        assert!(x + i32::try_from(w).unwrap() <= 1689 - 15);

        // 1440p at 1.5x DPI (usable 595px = 396.7 logical >= 352) stays cleanly inside the corridor
        // instead of falling back to a 780px centered card overlapping Stash + Inventory.
        let (x, y, w, h) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (200, 400),
            qhd,
            1.5,
            &item,
            plain,
        );
        let h_compact_150 = u32::try_from(scale_logical_px(compact_h, 1.5)).unwrap();
        assert_eq!(
            (y, w, h),
            (scale_logical_px(MONITOR_MARGIN, 1.5), 595, h_compact_150)
        );
        assert!(x >= 1058 + 18);
        assert!(x + i32::try_from(w).unwrap() <= 1689 - 18);

        // 1080p at 1.25x DPI (usable 443px = 354.4 logical >= 352) stays cleanly inside the corridor
        // instead of falling back to a 650px centered card overlapping Stash + Inventory.
        let fhd = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let (x, y, w, h) = compute_overlay_rect(
            OverlayPlacement::SidePanel,
            (200, 400),
            fhd,
            1.25,
            &item,
            plain,
        );
        let h_compact_125 = u32::try_from(scale_logical_px(compact_h, 1.25)).unwrap();
        assert_eq!(
            (y, w, h),
            (scale_logical_px(MONITOR_MARGIN, 1.25), 443, h_compact_125)
        );
        assert!(x >= 794 + 15);
        assert!(x + i32::try_from(w).unwrap() <= 1267 - 15);
    }

    #[test]
    fn cursor_auto_dismiss_keeps_origin_and_corridor_and_dismisses_elsewhere() {
        let overlay = MonitorRect {
            x: 980,
            y: 140,
            width: 468,
            height: 760,
        };
        let origin = (400, 500);

        // Resting on or near the hovered item stays safe.
        assert_eq!(
            evaluate_cursor_auto_dismiss((400, 500), origin, overlay, 1.0),
            CursorDismissCheck::InSafeZone
        );
        assert_eq!(
            evaluate_cursor_auto_dismiss((470, 520), origin, overlay, 1.0),
            CursorDismissCheck::InSafeZone
        );

        // Moving directly across the travel corridor toward the overlay stays safe.
        assert_eq!(
            evaluate_cursor_auto_dismiss((720, 480), origin, overlay, 1.0),
            CursorDismissCheck::InSafeZone
        );

        // Entering the overlay locks it open.
        assert_eq!(
            evaluate_cursor_auto_dismiss((1020, 320), origin, overlay, 1.0),
            CursorDismissCheck::InsideOverlay
        );

        // Moving left away from the overlay or straight down/up to adjacent stash items dismisses.
        assert_eq!(
            evaluate_cursor_auto_dismiss((260, 500), origin, overlay, 1.0),
            CursorDismissCheck::Dismiss
        );
        assert_eq!(
            evaluate_cursor_auto_dismiss((400, 660), origin, overlay, 1.0),
            CursorDismissCheck::Dismiss
        );
        assert_eq!(
            evaluate_cursor_auto_dismiss((400, 320), origin, overlay, 1.0),
            CursorDismissCheck::Dismiss
        );
        // Overshooting past the far right side of the overlay also dismisses.
        assert_eq!(
            evaluate_cursor_auto_dismiss((1550, 500), origin, overlay, 1.0),
            CursorDismissCheck::Dismiss
        );

        // NearCursor right-of-cursor (18px gap) must still dismiss when moving
        // straight up/down or left away from the overlay.
        let near_overlay = MonitorRect {
            x: 518,
            y: 364,
            width: OVERLAY_WIDTH,
            height: 420,
        };
        let near_origin = (500, 400);
        assert_eq!(
            evaluate_cursor_auto_dismiss((510, 405), near_origin, near_overlay, 1.0),
            CursorDismissCheck::InSafeZone
        );
        assert_eq!(
            evaluate_cursor_auto_dismiss((530, 410), near_origin, near_overlay, 1.0),
            CursorDismissCheck::InsideOverlay
        );
        assert_eq!(
            evaluate_cursor_auto_dismiss((380, 400), near_origin, near_overlay, 1.0),
            CursorDismissCheck::Dismiss
        );
        assert_eq!(
            evaluate_cursor_auto_dismiss((480, 560), near_origin, near_overlay, 1.0),
            CursorDismissCheck::Dismiss
        );
        assert_eq!(
            evaluate_cursor_auto_dismiss((480, 240), near_origin, near_overlay, 1.0),
            CursorDismissCheck::Dismiss
        );

        // Left-side SidePanel at 1.5x HiDPI scales the origin deadzone cleanly.
        let left_overlay = MonitorRect {
            x: 700,
            y: 120,
            width: 702,
            height: 900,
        };
        let right_origin = (2000, 500);
        // 120px away is inside 96 * 1.5 = 144px scaled deadzone.
        assert_eq!(
            evaluate_cursor_auto_dismiss((2120, 500), right_origin, left_overlay, 1.5),
            CursorDismissCheck::InSafeZone
        );
        // 180px away to the right is outside the scaled deadzone and away from overlay.
        assert_eq!(
            evaluate_cursor_auto_dismiss((2180, 500), right_origin, left_overlay, 1.5),
            CursorDismissCheck::Dismiss
        );
        // Moving left toward the left-side overlay stays inside the corridor.
        assert_eq!(
            evaluate_cursor_auto_dismiss((1650, 500), right_origin, left_overlay, 1.5),
            CursorDismissCheck::InSafeZone
        );
    }

    #[test]
    fn classifies_tray_menu_ids_and_ignores_unrelated_menubar_ids() {
        assert_eq!(
            classify_tray_menu_id(
                "1001",
                Some("1001"),
                Some("1002"),
                Some("1004"),
                Some("1003")
            ),
            Some(TrayCommand::OpenApp)
        );
        assert_eq!(
            classify_tray_menu_id(
                "1002",
                Some("1001"),
                Some("1002"),
                Some("1004"),
                Some("1003")
            ),
            Some(TrayCommand::TogglePause)
        );
        assert_eq!(
            classify_tray_menu_id(
                "1004",
                Some("1001"),
                Some("1002"),
                Some("1004"),
                Some("1003")
            ),
            Some(TrayCommand::ToggleDnd)
        );
        assert_eq!(
            classify_tray_menu_id(
                "1003",
                Some("1001"),
                Some("1002"),
                Some("1004"),
                Some("1003")
            ),
            Some(TrayCommand::Quit)
        );
        assert_eq!(
            classify_tray_menu_id(
                "dioxus-float-top",
                Some("1001"),
                Some("1002"),
                Some("1004"),
                Some("1003")
            ),
            None
        );
        assert_eq!(
            classify_tray_menu_id(
                "dioxus-toggle-dev-tools",
                Some("1001"),
                Some("1002"),
                Some("1004"),
                Some("1003")
            ),
            None
        );
        assert_eq!(classify_tray_menu_id("1003", None, None, None, None), None);
    }

    #[test]
    fn restores_clipboard_only_when_captured_item_is_still_current() {
        let item = "Item Class: Currency\nRarity: Currency\nDivine Orb";
        assert!(should_restore_captured_clipboard(Some(item), item));
        assert!(!should_restore_captured_clipboard(None, item));
        assert!(!should_restore_captured_clipboard(
            Some("~b/o 140 chaos"),
            item
        ));
    }
}

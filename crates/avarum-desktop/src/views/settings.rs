//! Tabbed desktop settings view with explicit connection saving and instant-save preferences.

use avarum_core::Game;
use avarum_core::map_danger::{DangerModConfig, DangerModPreset};
use avarum_core::push::{
    DEFAULT_NTFY_BASE_URL, PushProviderKind, PushSeverity, TestPushRequest, generate_ntfy_topic,
    normalize_ntfy_base_url, normalize_ntfy_token, normalize_ntfy_topic,
};
use avarum_core::regex_builder::{MapRollFilters, build_map_rolling_regex};
use dioxus::prelude::*;

use crate::api::{ApiClient, ConnectionState};
use crate::client_log::ClientLogState;
use crate::config::{
    AppConfig, ClientLogConfig, DEFAULT_PRICE_CHECK_HOTKEY, DEFAULT_REMNANT_HOTKEY,
    DEFAULT_SERVER_URL, HudCorner, HudCustomPosition, HudDisplayPolicy, NotificationCategory,
    NotificationConfig, OverlayPlacement, PriceCheckConfig, PushDeliveryPolicy,
    PushNotificationConfig, RemnantPricerConfig, default_config_path, normalize_server_url,
    validate_api_token, validate_poe_session_id,
};
use crate::hotkey::{OverlayPreviewDraft, hotkeys_conflict, parse_hotkey_chord};
use crate::notifications::audio::TonePreset;
use crate::notifications::push::send_desktop_test_push;
use crate::notifications::system::{clipboard_error_alert, ephemeral_info};
use crate::notifications::{NotificationBus, NotificationPreviewOverrides};
use crate::remnant_ocr::ScanRegionFraction;
pub use crate::routes::SettingsTab;
use crate::routes::{SavedConnectionDraft, ViewMemoryHandle};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::copy_to_clipboard;
use crate::ui::primitives::{
    Checkbox, DEFAULT_EXIT_MS, FieldErrorBanner, SwitchToggle, Tip, use_presence_value,
};
use crate::views::about_licenses::AboutLicensesPanel;
use crate::views::regex_builder::format_copy_toast;

/// Returns the compact two-letter anchor code shown inside the 16:9 HUD monitor map.
pub const fn hud_corner_short_label(corner: HudCorner) -> &'static str {
    match corner {
        HudCorner::TopLeft => "TL",
        HudCorner::TopCenter => "TC",
        HudCorner::TopRight => "TR",
        HudCorner::MidLeft => "ML",
        HudCorner::MidRight => "MR",
        HudCorner::BottomLeft => "BL",
        HudCorner::BottomRight => "BR",
    }
}

/// Formats inline CSS custom properties for the compositor-only custom HUD marker.
pub fn hud_custom_marker_style(pos: &HudCustomPosition) -> String {
    let x = pos.x_pct();
    let y = pos.y_pct();
    format!("--hud-x: {x}%; --hud-y: {y}%;")
}

/// Formats a terse tooltip describing a saved custom HUD anchor position.
pub fn hud_custom_position_tooltip(pos: &HudCustomPosition) -> String {
    let x = pos.x_pct();
    let y = pos.y_pct();
    let dir = if pos.grow_upward {
        "cards stack upward"
    } else {
        "cards stack downward"
    };
    match pos.monitor_name.as_deref() {
        Some(mon) => format!("Custom position ({x}%, {y}%) on {mon} · {dir}"),
        None => format!("Custom position ({x}%, {y}%) · {dir}"),
    }
}

/// Sample notification preview triggered from the Settings Notifications tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationTestTrigger {
    /// Preview a passive click-through alert directly on the floating HUD.
    HudClickThrough(NotificationPreviewOverrides),
    /// Preview an interactive alert with clickable buttons directly on the floating HUD.
    HudInteractive(NotificationPreviewOverrides),
    /// Preview an alert on the in-app toast stack and History Drawer.
    InApp(NotificationPreviewOverrides),
    /// Play a sample synthesized chime at the current volume.
    Tone {
        /// Tone preset to play.
        preset: TonePreset,
        /// Master volume percentage (`0..=100`).
        volume_pct: u8,
    },
}

/// Result of a live server probe triggered from Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeOutcome {
    ok: bool,
    server_version: Option<String>,
    league_count: Option<usize>,
    message: String,
}

/// Which hotkey input field in Settings is currently recording a key chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingField {
    PriceCheck,
    Hideout,
    Remnant,
}

/// Formats a recorded keyboard press into a `parse_hotkey_chord`-compatible
/// chord string (e.g. `"Ctrl+D"`, `"Ctrl+Shift+1"`, `"F5"`). Uses physical
/// `Code` so shifted digit chords work across layouts, and returns `None` for
/// bare modifier keys or unsupported `Win`/`Meta` chords.
pub fn format_recorded_hotkey(mods: Modifiers, code: Code) -> Option<String> {
    if mods.meta() {
        return None;
    }
    let primary = match code {
        Code::KeyA => "A",
        Code::KeyB => "B",
        Code::KeyC => "C",
        Code::KeyD => "D",
        Code::KeyE => "E",
        Code::KeyF => "F",
        Code::KeyG => "G",
        Code::KeyH => "H",
        Code::KeyI => "I",
        Code::KeyJ => "J",
        Code::KeyK => "K",
        Code::KeyL => "L",
        Code::KeyM => "M",
        Code::KeyN => "N",
        Code::KeyO => "O",
        Code::KeyP => "P",
        Code::KeyQ => "Q",
        Code::KeyR => "R",
        Code::KeyS => "S",
        Code::KeyT => "T",
        Code::KeyU => "U",
        Code::KeyV => "V",
        Code::KeyW => "W",
        Code::KeyX => "X",
        Code::KeyY => "Y",
        Code::KeyZ => "Z",
        Code::Digit0 => "0",
        Code::Digit1 => "1",
        Code::Digit2 => "2",
        Code::Digit3 => "3",
        Code::Digit4 => "4",
        Code::Digit5 => "5",
        Code::Digit6 => "6",
        Code::Digit7 => "7",
        Code::Digit8 => "8",
        Code::Digit9 => "9",
        Code::F1 => "F1",
        Code::F2 => "F2",
        Code::F3 => "F3",
        Code::F4 => "F4",
        Code::F5 => "F5",
        Code::F6 => "F6",
        Code::F7 => "F7",
        Code::F8 => "F8",
        Code::F9 => "F9",
        Code::F10 => "F10",
        Code::F11 => "F11",
        Code::F12 => "F12",
        _ => return None,
    };
    let mut parts = Vec::with_capacity(4);
    if mods.ctrl() {
        parts.push("Ctrl");
    }
    if mods.alt() {
        parts.push("Alt");
    }
    if mods.shift() {
        parts.push("Shift");
    }
    parts.push(primary);
    Some(parts.join("+"))
}

/// Classifies a recorded key press during Settings hotkey capture:
/// - `Ok(None)` when the user is holding a bare modifier key (`Ctrl`, `Alt`, `Shift`)
/// - `Ok(Some(chord))` when the chord is valid and accepted by [`parse_hotkey_chord`]
/// - `Err(sentence)` when an unsupported key (`Win`/`Meta`, `Space`, punctuation, etc.)
///   or a reserved/modifierless chord is pressed.
///
/// # Errors
/// Returns a plain-sentence validation error suitable for inline display under
/// the Hotkey field.
pub fn classify_recorded_hotkey(mods: Modifiers, code: Code) -> Result<Option<String>, String> {
    if mods.meta() || matches!(code, Code::MetaLeft | Code::MetaRight) {
        return Err(
            "Windows key hotkeys are not supported. Use Ctrl, Alt, or Shift with A–Z, 0–9, or F1–F12."
                .to_owned(),
        );
    }
    if matches!(
        code,
        Code::ControlLeft
            | Code::ControlRight
            | Code::AltLeft
            | Code::AltRight
            | Code::ShiftLeft
            | Code::ShiftRight
    ) {
        return Ok(None);
    }
    let Some(chord) = format_recorded_hotkey(mods, code) else {
        return Err(
            "Unsupported hotkey key. Use Ctrl, Alt, or Shift with A–Z, 0–9, or F1–F12.".to_owned(),
        );
    };
    parse_hotkey_chord(&chord)?;
    Ok(Some(chord))
}

/// Validates and normalizes the Price Check hotkey chord against Hideout and Remnant bindings.
///
/// # Errors
/// Returns a plain-sentence validation error if the chord fails parsing or conflicts with
/// another active hotkey.
pub fn validate_price_check_hotkey(
    raw: &str,
    pc_enabled: bool,
    hideout_hotkey: &str,
    rem_enabled: bool,
    rem_hotkey: &str,
) -> Result<String, String> {
    let trimmed = raw.trim();
    let chord = if trimmed.is_empty() {
        DEFAULT_PRICE_CHECK_HOTKEY.to_owned()
    } else {
        trimmed.to_owned()
    };
    parse_hotkey_chord(&chord)?;
    if pc_enabled && rem_enabled && hotkeys_conflict(&chord, rem_hotkey) {
        return Err("Price Check hotkey must differ from the Remnant hotkey.".to_owned());
    }
    if pc_enabled && !hideout_hotkey.trim().is_empty() && hotkeys_conflict(&chord, hideout_hotkey) {
        return Err("Price Check hotkey must differ from the Hideout hotkey.".to_owned());
    }
    Ok(chord)
}

/// Validates and normalizes the optional Hideout hotkey chord (empty disables the shortcut).
///
/// # Errors
/// Returns a plain-sentence validation error if a non-empty chord fails parsing or conflicts
/// with an enabled Price Check or Remnant hotkey.
pub fn validate_hideout_hotkey(
    raw: &str,
    pc_enabled: bool,
    pc_hotkey: &str,
    rem_enabled: bool,
    rem_hotkey: &str,
) -> Result<String, String> {
    let chord = raw.trim().to_owned();
    if chord.is_empty() {
        return Ok(String::new());
    }
    parse_hotkey_chord(&chord)?;
    if pc_enabled && hotkeys_conflict(&chord, pc_hotkey) {
        return Err("Hideout hotkey must differ from the Price Check hotkey.".to_owned());
    }
    if rem_enabled && hotkeys_conflict(&chord, rem_hotkey) {
        return Err("Hideout hotkey must differ from the Remnant hotkey.".to_owned());
    }
    Ok(chord)
}

/// Validates and normalizes the PoE 2 Remnant OCR hotkey chord against Price Check and Hideout.
///
/// # Errors
/// Returns a plain-sentence validation error if the chord fails parsing or conflicts with
/// another active hotkey.
pub fn validate_remnant_hotkey(
    raw: &str,
    rem_enabled: bool,
    pc_enabled: bool,
    pc_hotkey: &str,
    hideout_hotkey: &str,
) -> Result<String, String> {
    let trimmed = raw.trim();
    let chord = if trimmed.is_empty() {
        DEFAULT_REMNANT_HOTKEY.to_owned()
    } else {
        trimmed.to_owned()
    };
    parse_hotkey_chord(&chord)?;
    if rem_enabled && pc_enabled && hotkeys_conflict(&chord, pc_hotkey) {
        return Err("Remnant hotkey must differ from the Price Check hotkey.".to_owned());
    }
    if rem_enabled && !hideout_hotkey.trim().is_empty() && hotkeys_conflict(&chord, hideout_hotkey)
    {
        return Err("Remnant hotkey must differ from the Hideout hotkey.".to_owned());
    }
    Ok(chord)
}

/// Validates a roll tolerance percentage string (`50..=100`).
///
/// # Errors
/// Returns a plain-sentence validation error if `raw` is not an integer in `50..=100`.
pub fn validate_roll_tolerance(raw: &str) -> Result<u8, String> {
    match raw.trim().parse::<u8>() {
        Ok(v) if (50..=100).contains(&v) => Ok(v),
        _ => Err("Roll tolerance must be a whole number from 50 to 100.".to_owned()),
    }
}

/// Validates custom Remnant OCR percentage scan bounds (`0..=100`).
///
/// # Errors
/// Returns a plain-sentence validation error if any bound is non-numeric or invalid.
pub fn validate_scan_region(
    x_raw: &str,
    y_raw: &str,
    w_raw: &str,
    h_raw: &str,
) -> Result<ScanRegionFraction, String> {
    let parsed = (
        x_raw.trim().parse::<u8>(),
        y_raw.trim().parse::<u8>(),
        w_raw.trim().parse::<u8>(),
        h_raw.trim().parse::<u8>(),
    );
    match parsed {
        (Ok(x), Ok(y), Ok(w), Ok(h)) => ScanRegionFraction::from_percentages(x, y, w, h),
        _ => Err("Scan region values must be whole percentages from 0 to 100.".to_owned()),
    }
}

/// Returns `[left_invalid, top_invalid, width_invalid, height_invalid]` for the custom scan region
/// inputs when `error` is present so only the offending bound(s) show `field-error` + `aria-invalid`,
/// matching [`ScanRegionFraction::from_percentages`] validation precedence.
#[must_use]
pub fn scan_region_invalid_fields(
    x_raw: &str,
    y_raw: &str,
    w_raw: &str,
    h_raw: &str,
    error: Option<&str>,
) -> [bool; 4] {
    let Some(err) = error else {
        return [false; 4];
    };
    let parse_pct = |raw: &str| raw.trim().parse::<u8>().ok().filter(|&v| v <= 100);
    let (px, py, pw, ph) = (
        parse_pct(x_raw),
        parse_pct(y_raw),
        parse_pct(w_raw),
        parse_pct(h_raw),
    );
    let bad = [px.is_none(), py.is_none(), pw.is_none(), ph.is_none()];
    if bad.iter().any(|&b| b) {
        return bad;
    }
    let (Some(x), Some(y), Some(w), Some(h)) = (px, py, pw, ph) else {
        return [true; 4];
    };
    // Match `ScanRegionFraction::from_percentages` precedence: min 10% width/height first,
    // then left + width > 100%, then top + height > 100%.
    if w < 10 || h < 10 {
        return [false, false, w < 10, h < 10];
    }
    if u16::from(x) + u16::from(w) > 100 {
        return [true, false, true, false];
    }
    if u16::from(y) + u16::from(h) > 100 {
        return [false, true, false, true];
    }
    let lower = err.to_ascii_lowercase();
    let flags = [
        lower.contains("left"),
        lower.contains("top"),
        lower.contains("width"),
        lower.contains("height"),
    ];
    if flags.iter().any(|&b| b) {
        flags
    } else {
        [true; 4]
    }
}

/// Result of validating the Settings Connection fields independently so all
/// field errors display simultaneously without short-circuiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionValidation {
    /// Normalized server URL when valid.
    pub server_url: Option<String>,
    /// Inline validation error for `#settings-server-url`.
    pub url_error: Option<String>,
    /// Validated API token when valid.
    pub api_token: Option<String>,
    /// Inline validation error for `#settings-api-token`.
    pub token_error: Option<String>,
    /// Validated `POESESSID` when checked and valid.
    pub poe_session_id: Option<String>,
    /// Inline validation error for `#settings-poesessid`.
    pub session_error: Option<String>,
}

impl ConnectionValidation {
    /// Returns the DOM ID of the first invalid input in visual order so submit
    /// or test can move keyboard focus straight to it.
    pub const fn first_invalid_field_id(&self) -> Option<&'static str> {
        if self.url_error.is_some() {
            Some("settings-server-url")
        } else if self.token_error.is_some() {
            Some("settings-api-token")
        } else if self.session_error.is_some() {
            Some("settings-poesessid")
        } else {
            None
        }
    }
}

/// Validates Server URL, API Token, and (when `check_session` is `true`)
/// `POESESSID` independently so every invalid field reports its error together.
pub fn validate_connection_fields(
    url_raw: &str,
    token_raw: &str,
    session_raw: &str,
    check_session: bool,
) -> ConnectionValidation {
    let (server_url, url_error) = match normalize_server_url(url_raw) {
        Ok(u) => (Some(u), None),
        Err(err) => (None, Some(err.user_message())),
    };
    let (api_token, token_error) = match validate_api_token(token_raw) {
        Ok(t) => (Some(t), None),
        Err(err) => (None, Some(err.user_message())),
    };
    let (poe_session_id, session_error) = if check_session {
        match validate_poe_session_id(session_raw) {
            Ok(s) => (Some(s), None),
            Err(err) => (None, Some(err.user_message())),
        }
    } else {
        (None, None)
    };
    ConnectionValidation {
        server_url,
        url_error,
        api_token,
        token_error,
        poe_session_id,
        session_error,
    }
}

/// Returns `true` when the Connection Save action should be enabled while idle.
///
/// Remains enabled when `needs_explicit_save` is set (for example after a startup
/// config load failure fell back to defaults) so the user can save without
/// artificially mutating an input.
pub const fn can_save_connection(
    is_configured: bool,
    conn_dirty: bool,
    needs_explicit_save: bool,
) -> bool {
    !is_configured || conn_dirty || needs_explicit_save
}

/// Returns `true` when `raw` differs from [`DEFAULT_SERVER_URL`] after trimming.
pub fn server_url_differs_from_default(raw: &str) -> bool {
    raw.trim() != DEFAULT_SERVER_URL
}

fn visible_notification_categories(
    authenticated: bool,
) -> impl Iterator<Item = NotificationCategory> {
    NotificationCategory::ALL
        .into_iter()
        .filter(move |&cat| authenticated || cat != NotificationCategory::Bosses)
}

/// Settings view organized into horizontal tabs with right-hand utility rails:
/// `Connection` saves explicitly; preferences on all tabs auto-save on change.
#[allow(clippy::too_many_lines)]
#[component]
pub fn SettingsView(
    config: AppConfig,
    connection_state: ConnectionState,
    #[props(default = false)] needs_explicit_save: bool,
    #[props(default = None)] focus_tab: Option<SettingsTab>,
    #[props(default = 0)] focus_tab_seq: u64,
    #[props(default = None)] on_tab_change: Option<EventHandler<SettingsTab>>,
    #[props(default = None)] on_reconnect_sse: Option<EventHandler<()>>,
    #[props(default = None)] on_open_regex: Option<EventHandler<()>>,
    onsave: EventHandler<AppConfig>,
    onsave_price_check: EventHandler<PriceCheckConfig>,
    onsave_notifications: EventHandler<NotificationConfig>,
    #[props(default = ClientLogState::default())] client_log_state: ClientLogState,
    onsave_client_log: EventHandler<ClientLogConfig>,
    ontest_overlay: EventHandler<OverlayPreviewDraft>,
    onsave_remnant_pricer: EventHandler<RemnantPricerConfig>,
    ontest_remnant_overlay: EventHandler<()>,
    ontest_notification: EventHandler<NotificationTestTrigger>,
    on_recording_hotkey: EventHandler<bool>,
) -> Element {
    let is_configured = config.is_configured();
    let notif_bus = try_use_context::<NotificationBus>();
    let view_mem = try_use_context::<ViewMemoryHandle>();
    let active_game = config.last_game;
    let initial_tab = focus_tab
        .or_else(|| view_mem.as_ref().map(ViewMemoryHandle::get_settings_tab))
        .unwrap_or(SettingsTab::Connection);
    let mut active_tab = use_signal(move || initial_tab);
    let mut last_focus_tab_seq = use_signal(move || focus_tab_seq);

    // Explicit-save drafts for Server & Credentials (restored from ViewMemoryHandle when dirty).
    let restored_draft = use_hook(|| {
        view_mem
            .as_ref()
            .and_then(ViewMemoryHandle::get_connection_draft)
    });
    let mut server_url = use_signal(|| {
        restored_draft
            .as_ref()
            .map_or_else(|| config.server_url.clone(), |d| d.server_url.clone())
    });
    let mut api_token = use_signal(|| {
        restored_draft
            .as_ref()
            .map_or_else(|| config.api_token.clone(), |d| d.api_token.clone())
    });
    let mut pc_session = use_signal(|| {
        restored_draft.as_ref().map_or_else(
            || config.price_check.poe_session_id.clone(),
            |d| d.poe_session_id.clone(),
        )
    });
    let mut synced_conn = use_signal(|| {
        (
            config.server_url.clone(),
            config.api_token.clone(),
            config.price_check.poe_session_id.clone(),
        )
    });
    let mut show_token = use_signal(|| false);
    let mut show_session = use_signal(|| false);
    let mut url_error = use_signal(|| Option::<String>::None);
    let mut token_error = use_signal(|| Option::<String>::None);
    let mut session_error = use_signal(|| Option::<String>::None);
    let mut testing = use_signal(|| false);
    let mut probe = use_signal(|| Option::<ProbeOutcome>::None);
    let mut probe_seq = use_signal(|| 0u64);

    // Latest persisted snapshots synced from props + local commits so rapid back-to-back
    // edits compose without losing updates while still honoring external config mutations.
    let mut pc_saved = use_signal(|| config.price_check.clone());
    let mut synced_pc = use_signal(|| config.price_check.clone());
    let mut rem_saved = use_signal(|| config.remnant_pricer.clone());
    let mut synced_rem = use_signal(|| config.remnant_pricer.clone());
    let mut notif_saved = use_signal(|| config.notifications.clone());
    let mut synced_notif = use_signal(|| config.notifications.clone());
    let mut client_log_saved = use_signal(|| config.client_log.clone());
    let mut synced_client_log = use_signal(|| config.client_log.clone());

    // Text/numeric drafts that commit on Enter, blur, Record, or Clear.
    let mut pc_hotkey = use_signal(|| config.price_check.hotkey.clone());
    let mut pc_hideout_hotkey = use_signal(|| config.price_check.hideout_hotkey.clone());
    let mut pc_tolerance = use_signal(|| config.price_check.roll_tolerance_pct.to_string());
    let mut pc_danger_custom =
        use_signal(|| config.price_check.danger_mods.format_custom_phrases());
    let mut rem_hotkey = use_signal(|| config.remnant_pricer.hotkey.clone());
    let (rem_x_init, rem_y_init, rem_w_init, rem_h_init) = config
        .remnant_pricer
        .custom_region
        .unwrap_or_default()
        .to_percentages();
    let mut rem_region_x = use_signal(|| rem_x_init.to_string());
    let mut rem_region_y = use_signal(|| rem_y_init.to_string());
    let mut rem_region_w = use_signal(|| rem_w_init.to_string());
    let mut rem_region_h = use_signal(|| rem_h_init.to_string());
    let mut notif_volume = use_signal(|| config.notifications.clamped_volume_pct());
    let mut push_base_url = use_signal(|| config.notifications.push.ntfy_base_url.clone());
    let mut push_topic = use_signal(|| config.notifications.push.ntfy_topic.clone());
    let mut push_token = use_signal(|| config.notifications.push.ntfy_token.clone());
    let mut show_push_token = use_signal(|| false);
    let mut push_url_error = use_signal(|| Option::<String>::None);
    let mut push_topic_error = use_signal(|| Option::<String>::None);
    let mut push_token_error = use_signal(|| Option::<String>::None);
    let mut push_test_busy = use_signal(|| false);
    let mut push_test_is_server = use_signal(|| false);
    let mut push_test_seq = use_signal(|| 0u64);
    let mut poe1_log_draft = use_signal(|| {
        config
            .client_log
            .path_override(Game::Poe1)
            .unwrap_or_default()
            .to_owned()
    });
    let mut poe2_log_draft = use_signal(|| {
        config
            .client_log
            .path_override(Game::Poe2)
            .unwrap_or_default()
            .to_owned()
    });
    let mut poe1_log_error = use_signal(|| Option::<String>::None);
    let mut poe2_log_error = use_signal(|| Option::<String>::None);

    let recording_field = use_signal(|| Option::<RecordingField>::None);
    let mut skip_blur_field = use_signal(|| Option::<RecordingField>::None);
    let mut hotkey_error = use_signal(|| Option::<String>::None);
    let mut hideout_hotkey_error = use_signal(|| Option::<String>::None);
    let mut tolerance_error = use_signal(|| Option::<String>::None);
    let mut rem_hotkey_error = use_signal(|| Option::<String>::None);
    let mut rem_region_error = use_signal(|| Option::<String>::None);

    // Sync external config updates and failed-save rollbacks field-by-field so unaffected
    // in-progress drafts stay intact while reverted or external fields stay in sync.
    let cur_persisted_conn = (
        config.server_url.clone(),
        config.api_token.clone(),
        config.price_check.poe_session_id.clone(),
    );
    if *synced_conn.peek() != cur_persisted_conn {
        let prev = synced_conn.peek().clone();
        if prev.0 != cur_persisted_conn.0 {
            server_url.set(cur_persisted_conn.0.clone());
        }
        if prev.1 != cur_persisted_conn.1 {
            api_token.set(cur_persisted_conn.1.clone());
        }
        if (prev.0 != cur_persisted_conn.0 || prev.1 != cur_persisted_conn.1)
            && *push_test_is_server.peek()
        {
            let next_seq = push_test_seq.peek().wrapping_add(1);
            push_test_seq.set(next_seq);
            push_test_busy.set(false);
            push_test_is_server.set(false);
        }
        if prev.2 != cur_persisted_conn.2 {
            pc_session.set(cur_persisted_conn.2.clone());
        }
        synced_conn.set(cur_persisted_conn);
        if server_url.peek().trim() == config.server_url.trim()
            && api_token.peek().trim() == config.api_token.trim()
            && pc_session.peek().trim() == config.price_check.poe_session_id.trim()
            && let Some(ref mem) = view_mem
        {
            mem.clear_connection_draft();
        }
    }
    if *synced_pc.peek() != config.price_check {
        let prev = synced_pc.peek().clone();
        if prev.hotkey != config.price_check.hotkey {
            pc_hotkey.set(config.price_check.hotkey.clone());
        }
        if prev.hideout_hotkey != config.price_check.hideout_hotkey {
            pc_hideout_hotkey.set(config.price_check.hideout_hotkey.clone());
        }
        if prev.roll_tolerance_pct != config.price_check.roll_tolerance_pct {
            pc_tolerance.set(config.price_check.roll_tolerance_pct.to_string());
        }
        if prev.danger_mods.custom_phrases != config.price_check.danger_mods.custom_phrases {
            pc_danger_custom.set(config.price_check.danger_mods.format_custom_phrases());
        }
        synced_pc.set(config.price_check.clone());
        pc_saved.set(config.price_check.clone());
    }
    if *synced_rem.peek() != config.remnant_pricer {
        let prev = synced_rem.peek().clone();
        if prev.hotkey != config.remnant_pricer.hotkey {
            rem_hotkey.set(config.remnant_pricer.hotkey.clone());
        }
        if prev.custom_region != config.remnant_pricer.custom_region {
            let (rx, ry, rw, rh) = config
                .remnant_pricer
                .custom_region
                .unwrap_or_default()
                .to_percentages();
            rem_region_x.set(rx.to_string());
            rem_region_y.set(ry.to_string());
            rem_region_w.set(rw.to_string());
            rem_region_h.set(rh.to_string());
        }
        synced_rem.set(config.remnant_pricer.clone());
        rem_saved.set(config.remnant_pricer.clone());
    }
    if *synced_notif.peek() != config.notifications {
        let prev = synced_notif.peek().clone();
        let prev_vol = prev.clamped_volume_pct();
        let next_vol = config.notifications.clamped_volume_pct();
        if prev_vol != next_vol {
            notif_volume.set(next_vol);
        }
        if prev.push.ntfy_base_url != config.notifications.push.ntfy_base_url {
            push_base_url.set(config.notifications.push.ntfy_base_url.clone());
        }
        if prev.push.ntfy_topic != config.notifications.push.ntfy_topic {
            push_topic.set(config.notifications.push.ntfy_topic.clone());
        }
        if prev.push.ntfy_token != config.notifications.push.ntfy_token {
            push_token.set(config.notifications.push.ntfy_token.clone());
        }
        synced_notif.set(config.notifications.clone());
        notif_saved.set(config.notifications.clone());
    }
    if *synced_client_log.peek() != config.client_log {
        let prev = synced_client_log.peek().clone();
        if prev.poe1_log_path != config.client_log.poe1_log_path {
            poe1_log_draft.set(
                config
                    .client_log
                    .path_override(Game::Poe1)
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
        if prev.poe2_log_path != config.client_log.poe2_log_path {
            poe2_log_draft.set(
                config
                    .client_log
                    .path_override(Game::Poe2)
                    .unwrap_or_default()
                    .to_owned(),
            );
        }
        synced_client_log.set(config.client_log.clone());
        client_log_saved.set(config.client_log.clone());
    }

    let revert_hotkey_draft = move |field: RecordingField| {
        let mut hk = pc_hotkey;
        let mut hk_err = hotkey_error;
        let mut ho = pc_hideout_hotkey;
        let mut ho_err = hideout_hotkey_error;
        let mut rem = rem_hotkey;
        let mut rem_err = rem_hotkey_error;
        match field {
            RecordingField::PriceCheck => {
                hk.set(pc_saved.peek().hotkey.clone());
                hk_err.set(None);
            }
            RecordingField::Hideout => {
                ho.set(pc_saved.peek().hideout_hotkey.clone());
                ho_err.set(None);
            }
            RecordingField::Remnant => {
                rem.set(rem_saved.peek().hotkey.clone());
                rem_err.set(None);
            }
        }
    };

    let set_recording = move |next: Option<RecordingField>, revert_prev: bool| {
        let mut rec = recording_field;
        let mut skip = skip_blur_field;
        let prev = *rec.peek();
        if prev.is_some() && next.is_some() && prev != next {
            skip.set(prev);
        }
        if revert_prev
            && let Some(prev_field) = prev
            && next != Some(prev_field)
        {
            revert_hotkey_draft(prev_field);
        }
        rec.set(next);
        on_recording_hotkey.call(next.is_some());
    };
    let recording_pc = recording_field() == Some(RecordingField::PriceCheck);
    let recording_hideout = recording_field() == Some(RecordingField::Hideout);
    let recording_remnant = recording_field() == Some(RecordingField::Remnant);
    let notif_bus_for_drop = notif_bus;
    use_drop(move || {
        on_recording_hotkey.call(false);
        if let Some(bus) = notif_bus_for_drop {
            bus.set_hud_reposition_mode(false);
        }
    });

    if focus_tab_seq != *last_focus_tab_seq.peek() {
        last_focus_tab_seq.set(focus_tab_seq);
        if let Some(target) = focus_tab {
            if *active_tab.peek() != target {
                set_recording(None, true);
                if target != SettingsTab::Notifications
                    && let Some(bus) = notif_bus
                {
                    bus.set_hud_reposition_mode(false);
                }
                active_tab.set(target);
                let _ = document::eval(
                    "const el = document.getElementById('settings-scroll-body'); if (el) el.scrollTop = 0;",
                );
            }
            if let Some(ref mem) = view_mem {
                mem.set_settings_tab(target);
            }
        }
    }

    let view_mem_for_tab = view_mem.clone();
    let switch_tab = use_callback(move |next_tab: SettingsTab| {
        if *active_tab.peek() != next_tab {
            set_recording(None, true);
            if next_tab != SettingsTab::Notifications
                && let Some(bus) = notif_bus
            {
                bus.set_hud_reposition_mode(false);
            }
            active_tab.set(next_tab);
            if let Some(ref mem) = view_mem_for_tab {
                mem.set_settings_tab(next_tab);
            }
            if let Some(cb) = on_tab_change {
                cb.call(next_tab);
            }
            let _ = document::eval(
                "const el = document.getElementById('settings-scroll-body'); if (el) el.scrollTop = 0;",
            );
        }
    });

    let saved_url_for_draft = config.server_url.clone();
    let saved_token_for_draft = config.api_token.clone();
    let saved_sess_for_draft = config.price_check.poe_session_id.clone();
    let view_mem_for_draft = view_mem.clone();
    let persist_conn_draft = move || {
        let Some(ref mem) = view_mem_for_draft else {
            return;
        };
        let u = server_url.peek().clone();
        let t = api_token.peek().clone();
        let s = pc_session.peek().clone();
        let dirty = u.trim() != saved_url_for_draft.trim()
            || t.trim() != saved_token_for_draft.trim()
            || s.trim() != saved_sess_for_draft.trim();
        if dirty {
            mem.set_connection_draft(SavedConnectionDraft {
                server_url: u,
                api_token: t,
                poe_session_id: s,
            });
        } else {
            mem.clear_connection_draft();
        }
    };

    let commit_pc = move |mutate: &dyn Fn(&mut PriceCheckConfig)| {
        let mut saved = pc_saved;
        let mut synced = synced_pc;
        let mut next = saved.peek().clone();
        mutate(&mut next);
        if next != *saved.peek() {
            saved.set(next.clone());
            synced.set(next.clone());
            onsave_price_check.call(next);
        }
    };

    let commit_rem = move |mutate: &dyn Fn(&mut RemnantPricerConfig)| {
        let mut saved = rem_saved;
        let mut synced = synced_rem;
        let mut next = saved.peek().clone();
        mutate(&mut next);
        if next != *saved.peek() {
            saved.set(next.clone());
            synced.set(next.clone());
            onsave_remnant_pricer.call(next);
        }
    };

    let commit_notif = move |mutate: &dyn Fn(&mut NotificationConfig)| {
        let mut saved = notif_saved;
        let mut synced = synced_notif;
        let mut next = saved.peek().clone();
        mutate(&mut next);
        if next != *saved.peek() {
            saved.set(next.clone());
            synced.set(next.clone());
            onsave_notifications.call(next);
        }
    };

    let sync_server_push = move |push_cfg: PushNotificationConfig, commit_enable_on_ok: bool| {
        if let Some(bus) = notif_bus {
            bus.sync_server_push(push_cfg, commit_enable_on_ok);
        }
    };

    let commit_push_endpoint = move |sync_server: bool| -> Option<PushNotificationConfig> {
        let mut base_url_sig = push_base_url;
        let mut topic_sig = push_topic;
        let mut token_sig = push_token;
        let mut url_err_sig = push_url_error;
        let mut topic_err_sig = push_topic_error;
        let mut token_err_sig = push_token_error;

        let raw_url = base_url_sig();
        let effective_url = if raw_url.trim().is_empty() {
            DEFAULT_NTFY_BASE_URL.to_owned()
        } else {
            raw_url
        };
        let url_res = normalize_ntfy_base_url(&effective_url);
        let raw_topic = topic_sig();
        let topic_res = if raw_topic.trim().is_empty() {
            Ok(String::new())
        } else {
            normalize_ntfy_topic(&raw_topic)
        };
        let token_res = normalize_ntfy_token(Some(&token_sig()));

        match &url_res {
            Ok(_) => url_err_sig.set(None),
            Err(err) => url_err_sig.set(Some(err.to_string())),
        }
        match &topic_res {
            Ok(_) => topic_err_sig.set(None),
            Err(err) => topic_err_sig.set(Some(err.to_string())),
        }
        match &token_res {
            Ok(_) => token_err_sig.set(None),
            Err(err) => token_err_sig.set(Some(err.to_string())),
        }

        let (Ok(norm_url), Ok(norm_topic), Ok(norm_token)) = (url_res, topic_res, token_res) else {
            return None;
        };

        base_url_sig.set(norm_url.clone());
        topic_sig.set(norm_topic.clone());
        let token_str = norm_token.unwrap_or_default();
        token_sig.set(token_str.clone());

        let prev_push = notif_saved.peek().push.clone();
        let cleared_token = !prev_push.ntfy_token.trim().is_empty() && token_str.is_empty();
        let mut next_push = prev_push.clone();
        next_push.ntfy_base_url = norm_url;
        next_push.ntfy_topic = norm_topic;
        next_push.ntfy_token = token_str;
        if !next_push.ntfy_token.is_empty() {
            next_push.ntfy_token_clear_pending = false;
        } else if cleared_token {
            next_push.ntfy_token_clear_pending = true;
        }

        // Clearing the topic while 24/7 server push is enabled disables and deletes
        // the remote channel so the Avarum server never keeps pushing to an old topic.
        let cleared_active_server_topic =
            next_push.server_24x7_enabled && !next_push.is_endpoint_configured();
        if cleared_active_server_topic {
            next_push.server_24x7_enabled = false;
        }

        commit_notif(&|n| {
            n.push.ntfy_base_url.clone_from(&next_push.ntfy_base_url);
            n.push.ntfy_topic.clone_from(&next_push.ntfy_topic);
            n.push.ntfy_token.clone_from(&next_push.ntfy_token);
            n.push.ntfy_token_clear_pending = next_push.ntfy_token_clear_pending;
            n.push.server_24x7_enabled = next_push.server_24x7_enabled;
        });

        if sync_server
            && notif_bus.is_some_and(|bus| bus.is_server_authenticated())
            && (cleared_active_server_topic
                || (next_push.server_24x7_enabled
                    && next_push.is_endpoint_configured()
                    && (next_push.ntfy_base_url != prev_push.ntfy_base_url
                        || next_push.ntfy_topic != prev_push.ntfy_topic
                        || next_push.ntfy_token != prev_push.ntfy_token
                        || next_push.ntfy_token_clear_pending)))
        {
            sync_server_push(next_push.clone(), false);
        }
        Some(next_push)
    };

    let commit_client_log = move |mutate: &dyn Fn(&mut ClientLogConfig)| {
        let mut saved = client_log_saved;
        let mut synced = synced_client_log;
        let mut next = saved.peek().clone();
        mutate(&mut next);
        let next = next.normalized();
        if next != *saved.peek() {
            saved.set(next.clone());
            synced.set(next.clone());
            onsave_client_log.call(next);
        }
    };

    let commit_log_override =
        move |game: Game, mut draft: Signal<String>, mut err_sig: Signal<Option<String>>| {
            let trimmed = draft.peek().trim().to_owned();
            draft.set(trimmed.clone());
            if !trimmed.is_empty()
                && let Err(err) = crate::local_path::validate_local_path_syntax(&trimmed)
            {
                err_sig.set(Some(err.to_string()));
                return;
            }
            err_sig.set(None);
            commit_client_log(&|c| c.set_path_override(game, &trimmed));
        };

    let revalidate_other_hotkey_errors = move |skip: RecordingField| {
        let mut hk_err = hotkey_error;
        let mut ho_err = hideout_hotkey_error;
        let mut rem_err = rem_hotkey_error;
        let pc_cur = pc_saved.peek().clone();
        let rem_cur = rem_saved.peek().clone();
        if skip != RecordingField::PriceCheck
            && hk_err.peek().is_some()
            && validate_price_check_hotkey(
                &pc_hotkey.peek(),
                pc_cur.enabled,
                &pc_cur.hideout_hotkey,
                rem_cur.enabled,
                &rem_cur.hotkey,
            )
            .is_ok()
        {
            hk_err.set(None);
        }
        if skip != RecordingField::Hideout
            && ho_err.peek().is_some()
            && validate_hideout_hotkey(
                &pc_hideout_hotkey.peek(),
                pc_cur.enabled,
                &pc_cur.hotkey,
                rem_cur.enabled,
                &rem_cur.hotkey,
            )
            .is_ok()
        {
            ho_err.set(None);
        }
        if skip != RecordingField::Remnant
            && rem_err.peek().is_some()
            && validate_remnant_hotkey(
                &rem_hotkey.peek(),
                rem_cur.enabled,
                pc_cur.enabled,
                &pc_cur.hotkey,
                &pc_cur.hideout_hotkey,
            )
            .is_ok()
        {
            rem_err.set(None);
        }
    };

    let mut commit_pc_hotkey_chord = move |raw: &str| {
        let pc_cur = pc_saved.peek().clone();
        let rem_cur = rem_saved.peek().clone();
        match validate_price_check_hotkey(
            raw,
            pc_cur.enabled,
            &pc_cur.hideout_hotkey,
            rem_cur.enabled,
            &rem_cur.hotkey,
        ) {
            Ok(chord) => {
                hotkey_error.set(None);
                pc_hotkey.set(chord.clone());
                commit_pc(&|pc| pc.hotkey.clone_from(&chord));
                revalidate_other_hotkey_errors(RecordingField::PriceCheck);
            }
            Err(err) => {
                hotkey_error.set(Some(err));
            }
        }
    };

    let mut commit_hideout_hotkey_chord = move |raw: &str| {
        let pc_cur = pc_saved.peek().clone();
        let rem_cur = rem_saved.peek().clone();
        match validate_hideout_hotkey(
            raw,
            pc_cur.enabled,
            &pc_cur.hotkey,
            rem_cur.enabled,
            &rem_cur.hotkey,
        ) {
            Ok(chord) => {
                hideout_hotkey_error.set(None);
                pc_hideout_hotkey.set(chord.clone());
                commit_pc(&|pc| pc.hideout_hotkey.clone_from(&chord));
                revalidate_other_hotkey_errors(RecordingField::Hideout);
            }
            Err(err) => {
                hideout_hotkey_error.set(Some(err));
            }
        }
    };

    let mut commit_rem_hotkey_chord = move |raw: &str| {
        let pc_cur = pc_saved.peek().clone();
        let rem_cur = rem_saved.peek().clone();
        match validate_remnant_hotkey(
            raw,
            rem_cur.enabled,
            pc_cur.enabled,
            &pc_cur.hotkey,
            &pc_cur.hideout_hotkey,
        ) {
            Ok(chord) => {
                rem_hotkey_error.set(None);
                rem_hotkey.set(chord.clone());
                commit_rem(&|rem| rem.hotkey.clone_from(&chord));
                revalidate_other_hotkey_errors(RecordingField::Remnant);
            }
            Err(err) => {
                rem_hotkey_error.set(Some(err));
            }
        }
    };

    let mut commit_roll_tolerance = move || match validate_roll_tolerance(&pc_tolerance()) {
        Ok(val) => {
            tolerance_error.set(None);
            pc_tolerance.set(val.to_string());
            commit_pc(&|pc| pc.roll_tolerance_pct = val);
        }
        Err(err) => {
            tolerance_error.set(Some(err));
        }
    };

    let mut commit_scan_region = move || match validate_scan_region(
        &rem_region_x(),
        &rem_region_y(),
        &rem_region_w(),
        &rem_region_h(),
    ) {
        Ok(frac) => {
            let (nx, ny, nw, nh) = frac.to_percentages();
            rem_region_error.set(None);
            rem_region_x.set(nx.to_string());
            rem_region_y.set(ny.to_string());
            rem_region_w.set(nw.to_string());
            rem_region_h.set(nh.to_string());
            commit_rem(&|rem| rem.custom_region = Some(frac));
        }
        Err(err) => {
            rem_region_error.set(Some(err));
        }
    };

    let mut commit_custom_danger_phrases = move || {
        let parsed = DangerModConfig::parse_custom_phrases(&pc_danger_custom());
        let formatted = DangerModConfig {
            enabled_presets: pc_saved.peek().danger_mods.enabled_presets.clone(),
            custom_phrases: parsed.clone(),
        }
        .format_custom_phrases();
        pc_danger_custom.set(formatted);
        commit_pc(&|pc| pc.danger_mods.custom_phrases.clone_from(&parsed));
    };

    let pc_cur = pc_saved();
    let rem_cur = rem_saved();
    let notif_cur = notif_saved();

    let conn_dirty = server_url().trim() != config.server_url.trim()
        || api_token().trim() != config.api_token.trim()
        || pc_session().trim() != pc_cur.poe_session_id.trim();

    let config_path_display = default_config_path().display().to_string();
    let (status_label, status_cls) =
        connection_state.status_display_for_config(config.is_configured());
    let last_error = match &connection_state {
        ConnectionState::Reconnecting { last_error, .. } => Some(last_error.clone()),
        ConnectionState::UpgradeRequired { message } => Some(message.clone()),
        _ => None,
    };

    let is_auth_paused =
        connection_state.is_auth_paused() || connection_state.is_upgrade_required();
    let saved_url_for_probe = config.server_url.clone();
    let saved_token_for_probe = config.api_token.clone();
    let on_test_connection = move |_| {
        let seq = probe_seq.peek().wrapping_add(1);
        probe_seq.set(seq);
        probe.set(None);
        let validation =
            validate_connection_fields(&server_url(), &api_token(), &pc_session(), false);
        url_error.set(validation.url_error.clone());
        token_error.set(validation.token_error.clone());
        if let Some(first_invalid) = validation.first_invalid_field_id() {
            testing.set(false);
            let _ = document::eval(&format!(
                "document.getElementById('{first_invalid}')?.focus();"
            ));
            return;
        }
        let (Some(url), Some(tok)) = (validation.server_url, validation.api_token) else {
            testing.set(false);
            return;
        };
        let matches_saved =
            url == saved_url_for_probe.trim() && tok == saved_token_for_probe.trim();
        let should_reconnect = is_auth_paused && matches_saved;
        let reconnect_cb = on_reconnect_sse;
        testing.set(true);
        spawn(async move {
            let outcome = match ApiClient::new(&url, &tok) {
                Ok(client) => match client.health().await {
                    Ok(health) => match client.leagues().await {
                        Ok(leagues) => {
                            let token_rejected = !tok.is_empty() && health.version.is_none();
                            ProbeOutcome {
                                ok: !token_rejected,
                                server_version: health.version,
                                league_count: Some(leagues.leagues.len()),
                                message: if token_rejected {
                                    "Server is reachable, but the API token was rejected."
                                        .to_owned()
                                } else if tok.is_empty() {
                                    "Server reachable.".to_owned()
                                } else {
                                    "Server reachable and token accepted.".to_owned()
                                },
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "connection test leagues fetch failed");
                            ProbeOutcome {
                                ok: false,
                                server_version: health.version,
                                league_count: None,
                                message: err.user_message(),
                            }
                        }
                    },
                    Err(err) => {
                        tracing::warn!(error = %err, "connection test health check failed");
                        ProbeOutcome {
                            ok: false,
                            server_version: None,
                            league_count: None,
                            message: err.user_message(),
                        }
                    }
                },
                Err(err) => {
                    tracing::warn!(error = %err, "connection test client init failed");
                    ProbeOutcome {
                        ok: false,
                        server_version: None,
                        league_count: None,
                        message: err.user_message(),
                    }
                }
            };
            if *probe_seq.peek() == seq {
                let probe_ok = outcome.ok;
                probe.set(Some(outcome));
                testing.set(false);
                if probe_ok
                    && should_reconnect
                    && let Some(cb) = reconnect_cb
                {
                    cb.call(());
                }
            }
        });
    };

    let config_for_save = config.clone();
    let on_connection_submit = move |ev: FormEvent| {
        ev.prevent_default();
        if *testing.peek() || !can_save_connection(is_configured, conn_dirty, needs_explicit_save) {
            return;
        }
        let validation =
            validate_connection_fields(&server_url(), &api_token(), &pc_session(), true);
        url_error.set(validation.url_error.clone());
        token_error.set(validation.token_error.clone());
        session_error.set(validation.session_error.clone());
        if let Some(first_invalid) = validation.first_invalid_field_id() {
            let _ = document::eval(&format!(
                "document.getElementById('{first_invalid}')?.focus();"
            ));
            return;
        }
        let (Some(url), Some(tok), Some(cleaned_sess)) = (
            validation.server_url,
            validation.api_token,
            validation.poe_session_id,
        ) else {
            return;
        };

        let seq = probe_seq.peek().wrapping_add(1);
        probe_seq.set(seq);
        probe.set(None);

        server_url.set(url.clone());
        api_token.set(tok.clone());
        pc_session.set(cleaned_sess.clone());

        let mut next_pc = pc_saved.peek().clone();
        next_pc.poe_session_id = cleaned_sess;

        let mut next = config_for_save.clone();
        next.server_url = url;
        next.api_token = tok;
        next.price_check = next_pc;
        next.remnant_pricer = rem_saved.peek().clone();
        next.notifications = notif_saved.peek().clone();
        next.client_log = client_log_saved.peek().clone();
        onsave.call(next);
    };

    let make_preview_overrides = move || {
        let cur = notif_saved.peek();
        NotificationPreviewOverrides {
            hud_corner: cur.hud_corner,
            hud_custom_position: cur.hud_custom_position.clone(),
            max_visible: cur.max_visible.clamp(1, 5),
            force_click_through: cur.force_click_through,
            sound_enabled: cur.sound_enabled,
            volume_pct: notif_volume().min(100),
        }
    };
    let repositioning_hud = notif_bus
        .as_ref()
        .is_some_and(NotificationBus::is_repositioning_hud);

    let present_probe = use_presence_value(probe(), DEFAULT_EXIT_MS);
    let current_tab = active_tab();

    rsx! {
        div { class: "flex min-h-0 flex-1 flex-col overflow-hidden bg-canvas",
            // Sticky header & horizontal tab bar
            div { class: "shrink-0 border-b border-line bg-canvas px-6 pt-5",
                div { class: "mx-auto max-w-[980px] space-y-2.5",
                    h1 { class: "title-page",
                        "Settings"
                    }
                    div {
                        class: "settings-tablist -mb-px flex items-center gap-1 overflow-x-auto",
                        role: "tablist",
                        aria_label: "Settings sections",
                        for tab in SettingsTab::ALL {
                            {
                                let selected = current_tab == tab;
                                rsx! {
                                    button {
                                        key: "{tab.key()}",
                                        id: "settings-tab-{tab.key()}",
                                        r#type: "button",
                                        role: "tab",
                                        class: "settings-tab",
                                        aria_selected: selected.to_string(),
                                        aria_controls: "settings-panel-{tab.key()}",
                                        tabindex: if selected { "0" } else { "-1" },
                                        onclick: move |_| switch_tab.call(tab),
                                        onkeydown: move |ev| {
                                            if !ev.modifiers().is_empty() {
                                                return;
                                            }
                                            let next = match ev.key() {
                                                Key::ArrowLeft => Some(tab.prev()),
                                                Key::ArrowRight => Some(tab.next()),
                                                Key::Home => Some(SettingsTab::Connection),
                                                Key::End => Some(SettingsTab::About),
                                                _ => None,
                                            };
                                            if let Some(target) = next {
                                                ev.prevent_default();
                                                switch_tab.call(target);
                                                let _ = document::eval(&format!(
                                                    "document.getElementById('settings-tab-{}')?.focus();",
                                                    target.key()
                                                ));
                                            }
                                        },
                                        "{tab.label()}"
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Scrollable tab workspace
            div {
                id: "settings-scroll-body",
                class: "min-h-0 flex-1 overflow-y-auto px-6 py-6",
                "data-scroll-restore": "true",
                div {
                    key: "{current_tab.key()}",
                    id: "settings-panel-{current_tab.key()}",
                    role: "tabpanel",
                    aria_labelledby: "settings-tab-{current_tab.key()}",
                    class: "tab-swap-settle mx-auto max-w-[980px]",

                    match current_tab {
                        SettingsTab::Connection => rsx! {
                            div { class: "grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1fr)_272px]",
                                div { class: "space-y-5",
                                    form {
                                        class: "panel-card overflow-hidden",
                                        novalidate: true,
                                        onsubmit: on_connection_submit,

                                        div { class: "flex items-center justify-between gap-3 border-b border-line px-4 py-3",
                                            h2 { class: "title-pane",
                                                "Server & Credentials"
                                            }
                                            if conn_dirty || needs_explicit_save {
                                                span { class: "label-sc text-xs text-warn", "Unsaved" }
                                            }
                                        }

                                        div { class: "space-y-4 p-4",
                                            div { class: "space-y-1.5",
                                                div { class: "flex items-center justify-between gap-2",
                                                    label {
                                                        r#for: "settings-server-url",
                                                        class: "label-sc block",
                                                        "Server URL"
                                                    }
                                                    if server_url_differs_from_default(&server_url()) {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn-ghost btn-sm",
                                                            title: format!("Reset to {DEFAULT_SERVER_URL}"),
                                                            onclick: {
                                                                let persist_conn_draft = persist_conn_draft.clone();
                                                                move |_| {
                                                                    server_url.set(DEFAULT_SERVER_URL.to_owned());
                                                                    persist_conn_draft();
                                                                    url_error.set(None);
                                                                    let seq = probe_seq.peek().wrapping_add(1);
                                                                    probe_seq.set(seq);
                                                                    probe.set(None);
                                                                    testing.set(false);
                                                                }
                                                            },
                                                            "Reset default"
                                                        }
                                                    }
                                                }
                                                input {
                                                    id: "settings-server-url",
                                                    r#type: "url",
                                                    spellcheck: "false",
                                                    class: if url_error().is_some() {
                                                        "field field-error w-full nums"
                                                    } else {
                                                        "field w-full nums"
                                                    },
                                                    aria_invalid: url_error().is_some().to_string(),
                                                    aria_describedby: if url_error().is_some() { Some("settings-server-url-err") } else { None },
                                                    placeholder: "https://api.avarum.io",
                                                    value: "{server_url}",
                                                    oninput: {
                                                        let persist_conn_draft = persist_conn_draft.clone();
                                                        move |ev| {
                                                            server_url.set(ev.value());
                                                            persist_conn_draft();
                                                            url_error.set(None);
                                                            let seq = probe_seq.peek().wrapping_add(1);
                                                            probe_seq.set(seq);
                                                            probe.set(None);
                                                            testing.set(false);
                                                        }
                                                    },
                                                }
                                                FieldErrorBanner {
                                                    id: Some("settings-server-url-err".to_owned()),
                                                    error: url_error(),
                                                }
                                            }

                                            div { class: "space-y-1.5",
                                                label {
                                                    r#for: "settings-api-token",
                                                    class: "label-sc block",
                                                    "API Token"
                                                }
                                                div { class: "flex gap-2",
                                                    input {
                                                        id: "settings-api-token",
                                                        r#type: if show_token() { "text" } else { "password" },
                                                        autocomplete: "off",
                                                        spellcheck: "false",
                                                        class: if token_error().is_some() {
                                                            "field field-error flex-1 font-mono text-sm"
                                                        } else {
                                                            "field flex-1 font-mono text-sm"
                                                        },
                                                        aria_invalid: token_error().is_some().to_string(),
                                                        aria_describedby: if token_error().is_some() { Some("settings-api-token-err") } else { None },
                                                        placeholder: "Optional bearer token",
                                                        value: "{api_token}",
                                                        oninput: {
                                                            let persist_conn_draft = persist_conn_draft.clone();
                                                            move |ev| {
                                                                api_token.set(ev.value());
                                                                persist_conn_draft();
                                                                token_error.set(None);
                                                                let seq = probe_seq.peek().wrapping_add(1);
                                                                probe_seq.set(seq);
                                                                probe.set(None);
                                                                testing.set(false);
                                                            }
                                                        },
                                                    }
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-ghost shrink-0",
                                                        aria_label: if show_token() { "Hide API token" } else { "Show API token" },
                                                        aria_pressed: show_token().to_string(),
                                                        onclick: move |_| show_token.toggle(),
                                                        if show_token() { "Hide" } else { "Show" }
                                                    }
                                                }
                                                FieldErrorBanner {
                                                    id: Some("settings-api-token-err".to_owned()),
                                                    error: token_error(),
                                                }
                                            }

                                            div { class: "space-y-1.5",
                                                div { class: "inline-flex items-center gap-1.5",
                                                    label {
                                                        r#for: "settings-poesessid",
                                                        class: "label-sc cursor-pointer",
                                                        "POESESSID"
                                                    }
                                                    Tip {
                                                        label: "About POESESSID".to_owned(),
                                                        icon: Some(GlyphKind::Info),
                                                        detail: "Optional browser session cookie sent directly to pathofexile.com to raise trade rate limits; never sent to the Avarum server.".to_owned(),
                                                    }
                                                }
                                                div { class: "flex gap-2",
                                                    input {
                                                        id: "settings-poesessid",
                                                        r#type: if show_session() { "text" } else { "password" },
                                                        autocomplete: "off",
                                                        spellcheck: "false",
                                                        class: if session_error().is_some() {
                                                            "field field-error flex-1 font-mono text-sm"
                                                        } else {
                                                            "field flex-1 font-mono text-sm"
                                                        },
                                                        aria_invalid: session_error().is_some().to_string(),
                                                        aria_describedby: if session_error().is_some() { Some("settings-poesessid-err") } else { None },
                                                        placeholder: "Optional trade session cookie",
                                                        value: "{pc_session}",
                                                        oninput: {
                                                            let persist_conn_draft = persist_conn_draft.clone();
                                                            move |ev| {
                                                                pc_session.set(ev.value());
                                                                persist_conn_draft();
                                                                session_error.set(None);
                                                            }
                                                        },
                                                    }
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-ghost shrink-0",
                                                        aria_label: if show_session() { "Hide POESESSID" } else { "Show POESESSID" },
                                                        aria_pressed: show_session().to_string(),
                                                        onclick: move |_| show_session.toggle(),
                                                        if show_session() { "Hide" } else { "Show" }
                                                    }
                                                }
                                                FieldErrorBanner {
                                                    id: Some("settings-poesessid-err".to_owned()),
                                                    error: session_error(),
                                                }
                                            }

                                            div { class: "flex flex-wrap items-center gap-2.5 pt-1",
                                                {
                                                    let can_save_idle = can_save_connection(
                                                        is_configured,
                                                        conn_dirty,
                                                        needs_explicit_save,
                                                    );
                                                    rsx! {
                                                        button {
                                                            r#type: "submit",
                                                            class: "btn-bronze",
                                                            disabled: testing() || !can_save_idle,
                                                            title: if testing() {
                                                                Some("Testing connection…")
                                                            } else if needs_explicit_save && !conn_dirty {
                                                                Some("Save to replace the unreadable config file")
                                                            } else if can_save_idle {
                                                                None
                                                            } else {
                                                                Some("No unsaved changes")
                                                            },
                                                            if is_configured { "Save Connection" } else { "Save & Connect" }
                                                        }
                                                    }
                                                }
                                                button {
                                                    r#type: "button",
                                                    class: "btn-steel",
                                                    disabled: testing(),
                                                    onclick: on_test_connection,
                                                    if testing() { "Testing…" } else { "Test Connection" }
                                                }
                                            }

                                            if let Some((res, probe_phase)) = present_probe {
                                                div {
                                                    class: "banner-slot",
                                                    style: "--banner-gap: 1rem;",
                                                    "data-state": probe_phase.data_state(),
                                                    aria_hidden: if probe_phase.is_exiting() { Some("true") } else { None },
                                                    div { class: "banner-slot-inner",
                                                        div {
                                                            role: if probe_phase.is_exiting() {
                                                                None
                                                            } else if res.ok {
                                                                Some("status")
                                                            } else {
                                                                Some("alert")
                                                            },
                                                            aria_live: if probe_phase.is_exiting() { None } else { Some("polite") },
                                                            class: if res.ok {
                                                                "banner-reveal flex flex-wrap items-center justify-between gap-3 rounded-sm border border-bronze-edge bg-open px-3.5 py-2.5 text-sm text-value"
                                                            } else {
                                                                "banner-reveal flex items-center gap-2.5 rounded-sm border border-danger-edge bg-sunken px-3.5 py-2.5 text-sm text-danger-text"
                                                            },
                                                            div { class: "flex items-center gap-2",
                                                                Glyph {
                                                                    kind: if res.ok { GlyphKind::Check } else { GlyphKind::Warn },
                                                                    size: 15,
                                                                    class: if res.ok { "text-profit".to_owned() } else { "text-danger-text".to_owned() },
                                                                }
                                                                span { "{res.message}" }
                                                            }
                                                            div { class: "flex items-center gap-2.5",
                                                                if let Some(count) = res.league_count {
                                                                    span { class: "nums text-xs text-muted",
                                                                        if let Some(ver) = res.server_version {
                                                                            "v{ver} · {count} leagues"
                                                                        } else {
                                                                            "{count} leagues"
                                                                        }
                                                                    }
                                                                }
                                                                if res.ok
                                                                    && can_save_connection(
                                                                        is_configured,
                                                                        conn_dirty,
                                                                        needs_explicit_save,
                                                                    )
                                                                {
                                                                    button {
                                                                        r#type: "submit",
                                                                        class: "btn-bronze btn-sm shrink-0",
                                                                        disabled: testing() || probe_phase.is_exiting(),
                                                                        if is_configured { "Save Connection" } else { "Save & Connect" }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    // Separate auto-saving Application preferences card
                                    div { class: "panel-card overflow-hidden",
                                        div { class: "flex items-center justify-between gap-3 border-b border-line px-4 py-3",
                                            h2 { class: "title-pane",
                                                "Application"
                                            }
                                        }
                                        div { class: "settings-row",
                                            label {
                                                r#for: "settings-close-tray",
                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                title: "Hide to the system tray instead of quitting when closing the window",
                                                "Close to Tray"
                                            }
                                            SwitchToggle {
                                                id: Some("settings-close-tray".to_owned()),
                                                label: String::new(),
                                                aria_label: Some("Close to Tray".to_owned()),
                                                checked: pc_cur.close_to_tray,
                                                title: Some("Hide to the system tray instead of quitting when closing the window".to_owned()),
                                                onchange: move |v| commit_pc(&|pc| pc.close_to_tray = v),
                                            }
                                        }
                                    }

                                    // Opt-in read-only Client Log Watcher panel (drives Sessions, Filter nudges, Ledger whispers, and notification batching)
                                    {
                                        let log_cur = client_log_saved();
                                        let log_enabled = log_cur.enabled;
                                        let log_summary = client_log_state.status_summary();
                                        let poe2_st = client_log_state.for_game(Game::Poe2).clone();
                                        let poe1_st = client_log_state.for_game(Game::Poe1).clone();
                                        let poe2_placeholder = poe2_st
                                            .resolved_path
                                            .as_ref()
                                            .map_or_else(
                                                || "Auto-detect LatestClient.txt".to_owned(),
                                                |p| p.display().to_string(),
                                            );
                                        let poe1_placeholder = poe1_st
                                            .resolved_path
                                            .as_ref()
                                            .map_or_else(
                                                || "Auto-detect Client.txt".to_owned(),
                                                |p| p.display().to_string(),
                                            );
                                        rsx! {
                                            div { id: "settings-client-log-card", class: "panel-card overflow-hidden",
                                                div { class: "flex items-center justify-between gap-3 border-b border-line px-4 py-3",
                                                    div { class: "flex flex-wrap items-center gap-2",
                                                        h2 { class: "title-pane",
                                                            "Client Log Watcher"
                                                        }
                                                        Tip {
                                                            label: "About Client Log Watcher".to_owned(),
                                                            detail: "Opt-in read-only watcher for PoE 1 Client.txt and PoE 2 LatestClient.txt. Reads local zone transitions, area level, AFK lines, and (when opted in) @From/@To trade whispers.".to_owned(),
                                                            icon: Some(GlyphKind::Info),
                                                        }
                                                        if let Some(summary) = log_summary {
                                                            span { class: "nums text-xs text-muted",
                                                                "{summary}"
                                                            }
                                                        }
                                                    }
                                                    SwitchToggle {
                                                        id: Some("settings-client-log-enabled".to_owned()),
                                                        label: String::new(),
                                                        aria_label: Some("Enable opt-in client log watcher".to_owned()),
                                                        checked: log_enabled,
                                                        title: Some("Opt in to read local PoE client logs for Sessions map counting, Filter area-level nudges, and notification batching".to_owned()),
                                                        onchange: move |v| commit_client_log(&|c| c.enabled = v),
                                                    }
                                                }

                                                div { class: "settings-row",
                                                    div { class: "inline-flex items-center gap-1.5",
                                                        label {
                                                            r#for: "settings-client-log-whispers",
                                                            class: "font-nums cursor-pointer text-[13px] text-value",
                                                            "Capture Trade Whispers"
                                                        }
                                                        Tip {
                                                            label: "About Capture Trade Whispers".to_owned(),
                                                            detail: "Read local @From and @To trade-site whispers to surface 1-click Log Sale / Log Buy shortcuts in Ledger. Non-trade chat is ignored.".to_owned(),
                                                            icon: Some(GlyphKind::Info),
                                                        }
                                                    }
                                                    SwitchToggle {
                                                        id: Some("settings-client-log-whispers".to_owned()),
                                                        label: String::new(),
                                                        aria_label: Some("Capture trade whispers for Ledger".to_owned()),
                                                        checked: log_cur.capture_trade_whispers,
                                                        disabled: !log_enabled,
                                                        title: Some("Surface 1-click trade whisper shortcuts in Ledger".to_owned()),
                                                        onchange: move |v| commit_client_log(&|c| c.capture_trade_whispers = v),
                                                    }
                                                }

                                                div { class: "space-y-3 border-t border-line px-4 py-3",
                                                    div { class: "space-y-1",
                                                        div { class: "flex items-center justify-between gap-2",
                                                            label {
                                                                r#for: "settings-client-log-poe2",
                                                                class: "label-sc shrink-0",
                                                                title: "Optional path override for PoE 2 LatestClient.txt (leave blank to auto-detect)",
                                                                "PoE 2 Log"
                                                            }
                                                            if let Some(err) = poe2_log_error() {
                                                                span {
                                                                    class: "min-w-0 truncate text-xs text-danger-text",
                                                                    title: "{err}",
                                                                    "{err}"
                                                                }
                                                            } else if log_enabled {
                                                                if let Some(ref err) = poe2_st.error {
                                                                    span {
                                                                        class: "min-w-0 truncate text-xs text-danger-text",
                                                                        title: "{err}",
                                                                        "{err}"
                                                                    }
                                                                } else if let Some(ref p) = poe2_st.resolved_path {
                                                                    span {
                                                                        class: "text-xs text-profit",
                                                                        title: "{p.display()}",
                                                                        "Watching"
                                                                    }
                                                                } else {
                                                                    span {
                                                                        class: "text-xs text-muted",
                                                                        title: "No standard PoE 2 LatestClient.txt found; enter path manually",
                                                                        "Not found"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        div { class: "flex items-center gap-2",
                                                            input {
                                                                id: "settings-client-log-poe2",
                                                                r#type: "text",
                                                                class: "field flex-1 font-mono text-xs",
                                                                disabled: !log_enabled,
                                                                placeholder: "{poe2_placeholder}",
                                                                value: "{poe2_log_draft}",
                                                                oninput: move |ev| {
                                                                    poe2_log_error.set(None);
                                                                    poe2_log_draft.set(ev.value());
                                                                },
                                                                onblur: move |_| {
                                                                    commit_log_override(Game::Poe2, poe2_log_draft, poe2_log_error);
                                                                },
                                                                onkeydown: move |ev| {
                                                                    if ev.key() == Key::Enter {
                                                                        ev.prevent_default();
                                                                        commit_log_override(Game::Poe2, poe2_log_draft, poe2_log_error);
                                                                    }
                                                                },
                                                            }
                                                            if !poe2_log_draft().trim().is_empty() {
                                                                button {
                                                                    r#type: "button",
                                                                    class: "btn-ghost btn-sm shrink-0",
                                                                    disabled: !log_enabled,
                                                                    onclick: move |_| {
                                                                        poe2_log_error.set(None);
                                                                        poe2_log_draft.set(String::new());
                                                                        commit_client_log(&|c| c.set_path_override(Game::Poe2, ""));
                                                                    },
                                                                    "Auto"
                                                                }
                                                            }
                                                        }
                                                    }

                                                    div { class: "space-y-1",
                                                        div { class: "flex items-center justify-between gap-2",
                                                            label {
                                                                r#for: "settings-client-log-poe1",
                                                                class: "label-sc shrink-0",
                                                                title: "Optional path override for PoE 1 Client.txt (leave blank to auto-detect)",
                                                                "PoE 1 Log"
                                                            }
                                                            if let Some(err) = poe1_log_error() {
                                                                span {
                                                                    class: "min-w-0 truncate text-xs text-danger-text",
                                                                    title: "{err}",
                                                                    "{err}"
                                                                }
                                                            } else if log_enabled {
                                                                if let Some(ref err) = poe1_st.error {
                                                                    span {
                                                                        class: "min-w-0 truncate text-xs text-danger-text",
                                                                        title: "{err}",
                                                                        "{err}"
                                                                    }
                                                                } else if let Some(ref p) = poe1_st.resolved_path {
                                                                    span {
                                                                        class: "text-xs text-profit",
                                                                        title: "{p.display()}",
                                                                        "Watching"
                                                                    }
                                                                } else {
                                                                    span {
                                                                        class: "text-xs text-muted",
                                                                        title: "No standard PoE 1 Client.txt found; enter path manually",
                                                                        "Not found"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        div { class: "flex items-center gap-2",
                                                            input {
                                                                id: "settings-client-log-poe1",
                                                                r#type: "text",
                                                                class: "field flex-1 font-mono text-xs",
                                                                disabled: !log_enabled,
                                                                placeholder: "{poe1_placeholder}",
                                                                value: "{poe1_log_draft}",
                                                                oninput: move |ev| {
                                                                    poe1_log_error.set(None);
                                                                    poe1_log_draft.set(ev.value());
                                                                },
                                                                onblur: move |_| {
                                                                    commit_log_override(Game::Poe1, poe1_log_draft, poe1_log_error);
                                                                },
                                                                onkeydown: move |ev| {
                                                                    if ev.key() == Key::Enter {
                                                                        ev.prevent_default();
                                                                        commit_log_override(Game::Poe1, poe1_log_draft, poe1_log_error);
                                                                    }
                                                                },
                                                            }
                                                            if !poe1_log_draft().trim().is_empty() {
                                                                button {
                                                                    r#type: "button",
                                                                    class: "btn-ghost btn-sm shrink-0",
                                                                    disabled: !log_enabled,
                                                                    onclick: move |_| {
                                                                        poe1_log_error.set(None);
                                                                        poe1_log_draft.set(String::new());
                                                                        commit_client_log(&|c| c.set_path_override(Game::Poe1, ""));
                                                                    },
                                                                    "Auto"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                // Right utility rail: Diagnostics
                                aside { class: "well overflow-hidden",
                                    div { class: "border-b border-line bg-raised px-4 py-2.5",
                                        span { class: "label-sc", "Diagnostics" }
                                    }
                                    div { class: "space-y-3 p-3.5 text-xs",
                                        div { class: "flex items-center justify-between gap-3",
                                            span { class: "label-sc", "Stream" }
                                            span { class: "nums font-medium {status_cls}", "{status_label}" }
                                        }
                                        if let Some(err) = last_error {
                                            div { class: "space-y-2 border-t border-line pt-2.5",
                                                div { class: "space-y-1",
                                                    span { class: "label-sc block", "Last Error" }
                                                    span { class: "block text-xs text-danger-text break-words",
                                                        "{err}"
                                                    }
                                                }
                                                if is_auth_paused && let Some(cb) = on_reconnect_sse {
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-steel btn-sm w-full",
                                                        onclick: move |_| cb.call(()),
                                                        "Reconnect"
                                                    }
                                                }
                                            }
                                        }
                                        div { class: "flex items-center justify-between gap-3",
                                            span { class: "label-sc", "Version" }
                                            span { class: "nums text-muted",
                                                "v{env!(\"CARGO_PKG_VERSION\")}"
                                            }
                                        }
                                        div { class: "space-y-1 border-t border-line pt-2.5",
                                            span { class: "label-sc block", "Config File" }
                                            span { class: "block font-mono text-xs text-faint break-all",
                                                "{config_path_display}"
                                            }
                                        }
                                    }
                                }
                            }
                        },

                        SettingsTab::Overlays => rsx! {
                            div { class: "grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1fr)_272px]",
                                div { class: "space-y-5",
                                    // Price Checker panel
                                    div { class: "panel-card overflow-hidden",
                                        div { class: "flex items-center justify-between gap-3 border-b border-line px-4 py-3",
                                            h2 { class: "title-pane",
                                                "Price Checker"
                                            }
                                            SwitchToggle {
                                                label: String::new(),
                                                aria_label: Some("Enable Price Checker overlay".to_owned()),
                                                checked: pc_cur.enabled,
                                                title: Some("Enable the global hotkey price-check overlay".to_owned()),
                                                onchange: move |v| {
                                                    if v {
                                                        let cur_pc = pc_saved.peek().clone();
                                                        let cur_rem = rem_saved.peek().clone();
                                                        if let Err(err) = validate_price_check_hotkey(
                                                            &cur_pc.hotkey,
                                                            true,
                                                            &cur_pc.hideout_hotkey,
                                                            cur_rem.enabled,
                                                            &cur_rem.hotkey,
                                                        ) {
                                                            hotkey_error.set(Some(err));
                                                            return;
                                                        }
                                                    }
                                                    commit_pc(&|pc| pc.enabled = v);
                                                    revalidate_other_hotkey_errors(RecordingField::Hideout);
                                                    revalidate_other_hotkey_errors(RecordingField::PriceCheck);
                                                },
                                            }
                                        }

                                        // Price Check Hotkey row
                                        div { class: "border-b border-hairline-row",
                                            div { class: "settings-row border-b-0",
                                                label {
                                                    r#for: "settings-pc-hotkey",
                                                    class: "font-nums text-[13px] text-value",
                                                    "Price Check Hotkey"
                                                }
                                                div { class: "flex items-center gap-2",
                                                    input {
                                                        id: "settings-pc-hotkey",
                                                        r#type: "text",
                                                        class: if hotkey_error().is_some() {
                                                            "field field-error w-[136px] text-center font-mono text-sm"
                                                        } else if recording_pc {
                                                            "field border-bronze-hi bg-open w-[136px] text-center font-mono text-sm"
                                                        } else {
                                                            "field w-[136px] text-center font-mono text-sm"
                                                        },
                                                        aria_invalid: hotkey_error().is_some().to_string(),
                                                        aria_describedby: if hotkey_error().is_some() { Some("settings-pc-hotkey-err") } else { None },
                                                        readonly: recording_pc,
                                                        placeholder: if recording_pc { "Press chord…" } else { "Ctrl+D" },
                                                        value: if recording_pc { String::new() } else { pc_hotkey() },
                                                        oninput: move |ev| {
                                                            if *recording_field.peek() != Some(RecordingField::PriceCheck) {
                                                                skip_blur_field.set(None);
                                                                pc_hotkey.set(ev.value());
                                                                hotkey_error.set(None);
                                                            }
                                                        },
                                                        onblur: move |_| {
                                                            if *skip_blur_field.peek() == Some(RecordingField::PriceCheck) {
                                                                skip_blur_field.set(None);
                                                                return;
                                                            }
                                                            if *recording_field.peek() == Some(RecordingField::PriceCheck) {
                                                                set_recording(None, true);
                                                            } else {
                                                                let raw = pc_hotkey.peek().clone();
                                                                commit_pc_hotkey_chord(&raw);
                                                            }
                                                        },
                                                        onkeydown: move |ev| {
                                                            if *recording_field.peek() != Some(RecordingField::PriceCheck) {
                                                                if ev.key() == Key::Enter {
                                                                    ev.prevent_default();
                                                                    let raw = pc_hotkey.peek().clone();
                                                                    commit_pc_hotkey_chord(&raw);
                                                                } else if ev.key() == Key::Escape
                                                                    && (pc_hotkey.peek().as_str() != pc_saved.peek().hotkey.as_str()
                                                                        || hotkey_error.peek().is_some())
                                                                {
                                                                    ev.prevent_default();
                                                                    ev.stop_propagation();
                                                                    revert_hotkey_draft(RecordingField::PriceCheck);
                                                                }
                                                                return;
                                                            }
                                                            if ev.key() == Key::Tab {
                                                                set_recording(None, true);
                                                                return;
                                                            }
                                                            ev.prevent_default();
                                                            ev.stop_propagation();
                                                            if ev.key() == Key::Escape {
                                                                set_recording(None, true);
                                                                return;
                                                            }
                                                            match classify_recorded_hotkey(ev.modifiers(), ev.code()) {
                                                                Ok(Some(chord)) => {
                                                                    set_recording(None, false);
                                                                    commit_pc_hotkey_chord(&chord);
                                                                }
                                                                Ok(None) => {}
                                                                Err(err) => {
                                                                    hotkey_error.set(Some(err));
                                                                }
                                                            }
                                                        },
                                                    }
                                                    button {
                                                        r#type: "button",
                                                        class: if recording_pc {
                                                            "btn-bronze btn-sm shrink-0"
                                                        } else {
                                                            "btn-ghost btn-sm shrink-0"
                                                        },
                                                        aria_pressed: recording_pc.to_string(),
                                                        title: "Record hotkey chord (Esc to cancel)",
                                                        onmousedown: move |ev| {
                                                            if recording_field.peek().is_some() {
                                                                ev.prevent_default();
                                                            }
                                                        },
                                                        onclick: move |_| {
                                                            let next = (*recording_field.peek() != Some(RecordingField::PriceCheck))
                                                                .then_some(RecordingField::PriceCheck);
                                                            set_recording(next, true);
                                                            hotkey_error.set(None);
                                                            if next.is_some() {
                                                                let _ = document::eval(
                                                                    "document.getElementById('settings-pc-hotkey')?.focus();",
                                                                );
                                                            }
                                                        },
                                                        if recording_pc { "Cancel" } else { "Record" }
                                                    }
                                                }
                                            }
                                            FieldErrorBanner {
                                                id: Some("settings-pc-hotkey-err".to_owned()),
                                                error: hotkey_error(),
                                                wrapper_class: Some("px-4 pb-2.5".to_owned()),
                                            }
                                        }

                                        // Hideout Hotkey row
                                        div { class: "border-b border-hairline-row",
                                            div { class: "settings-row border-b-0",
                                                label {
                                                    r#for: "settings-hideout-hotkey",
                                                    class: "font-nums text-[13px] text-value",
                                                    title: "Send /hideout in Path of Exile (leave blank to disable)",
                                                    "Hideout Hotkey"
                                                }
                                                div { class: "flex items-center gap-2",
                                                    input {
                                                        id: "settings-hideout-hotkey",
                                                        r#type: "text",
                                                        class: if hideout_hotkey_error().is_some() {
                                                            "field field-error w-[136px] text-center font-mono text-sm"
                                                        } else if recording_hideout {
                                                            "field border-bronze-hi bg-open w-[136px] text-center font-mono text-sm"
                                                        } else {
                                                            "field w-[136px] text-center font-mono text-sm"
                                                        },
                                                        aria_invalid: hideout_hotkey_error().is_some().to_string(),
                                                        aria_describedby: if hideout_hotkey_error().is_some() { Some("settings-hideout-hotkey-err") } else { None },
                                                        readonly: recording_hideout,
                                                        placeholder: if recording_hideout { "Press chord…" } else { "Off" },
                                                        value: if recording_hideout { String::new() } else { pc_hideout_hotkey() },
                                                        oninput: move |ev| {
                                                            if *recording_field.peek() != Some(RecordingField::Hideout) {
                                                                skip_blur_field.set(None);
                                                                pc_hideout_hotkey.set(ev.value());
                                                                hideout_hotkey_error.set(None);
                                                            }
                                                        },
                                                        onblur: move |_| {
                                                            if *skip_blur_field.peek() == Some(RecordingField::Hideout) {
                                                                skip_blur_field.set(None);
                                                                return;
                                                            }
                                                            if *recording_field.peek() == Some(RecordingField::Hideout) {
                                                                set_recording(None, true);
                                                            } else {
                                                                let raw = pc_hideout_hotkey.peek().clone();
                                                                commit_hideout_hotkey_chord(&raw);
                                                            }
                                                        },
                                                        onkeydown: move |ev| {
                                                            if *recording_field.peek() != Some(RecordingField::Hideout) {
                                                                if ev.key() == Key::Enter {
                                                                    ev.prevent_default();
                                                                    let raw = pc_hideout_hotkey.peek().clone();
                                                                    commit_hideout_hotkey_chord(&raw);
                                                                } else if ev.key() == Key::Escape
                                                                    && (pc_hideout_hotkey.peek().as_str()
                                                                        != pc_saved.peek().hideout_hotkey.as_str()
                                                                        || hideout_hotkey_error.peek().is_some())
                                                                {
                                                                    ev.prevent_default();
                                                                    ev.stop_propagation();
                                                                    revert_hotkey_draft(RecordingField::Hideout);
                                                                }
                                                                return;
                                                            }
                                                            if ev.key() == Key::Tab {
                                                                set_recording(None, true);
                                                                return;
                                                            }
                                                            ev.prevent_default();
                                                            ev.stop_propagation();
                                                            if ev.key() == Key::Escape {
                                                                set_recording(None, true);
                                                                return;
                                                            }
                                                            match classify_recorded_hotkey(ev.modifiers(), ev.code()) {
                                                                Ok(Some(chord)) => {
                                                                    set_recording(None, false);
                                                                    commit_hideout_hotkey_chord(&chord);
                                                                }
                                                                Ok(None) => {}
                                                                Err(err) => {
                                                                    hideout_hotkey_error.set(Some(err));
                                                                }
                                                            }
                                                        },
                                                    }
                                                    button {
                                                        r#type: "button",
                                                        class: if recording_hideout {
                                                            "btn-bronze btn-sm shrink-0"
                                                        } else {
                                                            "btn-ghost btn-sm shrink-0"
                                                        },
                                                        aria_pressed: recording_hideout.to_string(),
                                                        title: "Record hideout hotkey chord (Esc to cancel)",
                                                        onmousedown: move |ev| {
                                                            if recording_field.peek().is_some() {
                                                                ev.prevent_default();
                                                            }
                                                        },
                                                        onclick: move |_| {
                                                            let next = (*recording_field.peek() != Some(RecordingField::Hideout))
                                                                .then_some(RecordingField::Hideout);
                                                            set_recording(next, true);
                                                            hideout_hotkey_error.set(None);
                                                            if next.is_some() {
                                                                let _ = document::eval(
                                                                    "document.getElementById('settings-hideout-hotkey')?.focus();",
                                                                );
                                                            }
                                                        },
                                                        if recording_hideout { "Cancel" } else { "Record" }
                                                    }
                                                    if !recording_hideout && !pc_hideout_hotkey().trim().is_empty() {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn-ghost btn-sm shrink-0",
                                                            title: "Disable hideout hotkey",
                                                            onclick: move |_| commit_hideout_hotkey_chord(""),
                                                            "Clear"
                                                        }
                                                    }
                                                }
                                            }
                                            FieldErrorBanner {
                                                id: Some("settings-hideout-hotkey-err".to_owned()),
                                                error: hideout_hotkey_error(),
                                                wrapper_class: Some("px-4 pb-2.5".to_owned()),
                                            }
                                        }

                                        // Placement row
                                        div { class: "settings-row",
                                            span { class: "font-nums text-[13px] text-value", "Placement" }
                                            div { class: "seg", role: "group", aria_label: "Overlay placement",
                                                button {
                                                    r#type: "button",
                                                    class: "seg-btn",
                                                    aria_pressed: (pc_cur.placement == OverlayPlacement::SidePanel).to_string(),
                                                    onclick: move |_| commit_pc(&|pc| pc.placement = OverlayPlacement::SidePanel),
                                                    "Center Panel"
                                                }
                                                button {
                                                    r#type: "button",
                                                    class: "seg-btn",
                                                    aria_pressed: (pc_cur.placement == OverlayPlacement::NearCursor).to_string(),
                                                    onclick: move |_| commit_pc(&|pc| pc.placement = OverlayPlacement::NearCursor),
                                                    "Near Cursor"
                                                }
                                            }
                                        }

                                        // Roll Min % row
                                        div { class: "border-b border-hairline-row",
                                            div { class: "settings-row border-b-0",
                                                label {
                                                    r#for: "settings-pc-tolerance",
                                                    class: "font-nums text-[13px] text-value",
                                                    "Roll Min %"
                                                }
                                                input {
                                                    id: "settings-pc-tolerance",
                                                    r#type: "text",
                                                    inputmode: "numeric",
                                                    class: if tolerance_error().is_some() {
                                                        "field field-error nums w-20 text-right"
                                                    } else {
                                                        "field nums w-20 text-right"
                                                    },
                                                    aria_invalid: tolerance_error().is_some().to_string(),
                                                    aria_describedby: if tolerance_error().is_some() { Some("settings-pc-tolerance-err") } else { None },
                                                    value: "{pc_tolerance}",
                                                    oninput: move |ev| {
                                                        pc_tolerance.set(ev.value());
                                                        tolerance_error.set(None);
                                                    },
                                                    onblur: move |_| commit_roll_tolerance(),
                                                    onkeydown: move |ev| {
                                                        if ev.key() == Key::Enter {
                                                            ev.prevent_default();
                                                            commit_roll_tolerance();
                                                        }
                                                    },
                                                }
                                            }
                                            FieldErrorBanner {
                                                id: Some("settings-pc-tolerance-err".to_owned()),
                                                error: tolerance_error(),
                                                wrapper_class: Some("px-4 pb-2.5".to_owned()),
                                            }
                                        }

                                        // Price Checker toggles
                                        div { class: "settings-row",
                                            label {
                                                r#for: "settings-pc-auto-search",
                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                title: "Automatically query live trade listings for non-exchange items",
                                                "Auto-Search Trade"
                                            }
                                            SwitchToggle {
                                                id: Some("settings-pc-auto-search".to_owned()),
                                                label: String::new(),
                                                aria_label: Some("Auto-Search Trade".to_owned()),
                                                checked: pc_cur.auto_search_rares,
                                                title: Some("Automatically query live trade listings for non-exchange items".to_owned()),
                                                onchange: move |v| commit_pc(&|pc| pc.auto_search_rares = v),
                                            }
                                        }
                                        div { class: "settings-row",
                                            label {
                                                r#for: "settings-pc-poeprices",
                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                title: "Sends hovered identified PoE 1 rare item text to poeprices.info for instant ML estimates",
                                                "poeprices.info (PoE 1)"
                                            }
                                            SwitchToggle {
                                                id: Some("settings-pc-poeprices".to_owned()),
                                                label: String::new(),
                                                aria_label: Some("poeprices.info (PoE 1)".to_owned()),
                                                checked: pc_cur.poeprices_enabled,
                                                title: Some("Sends hovered identified PoE 1 rare item text to poeprices.info for instant ML estimates".to_owned()),
                                                onchange: move |v| commit_pc(&|pc| pc.poeprices_enabled = v),
                                            }
                                        }
                                        div { class: "settings-row",
                                            label {
                                                r#for: "settings-pc-auto-dismiss",
                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                title: "Close an untouched overlay when the cursor moves away",
                                                "Auto-Dismiss on Leave"
                                            }
                                            SwitchToggle {
                                                id: Some("settings-pc-auto-dismiss".to_owned()),
                                                label: String::new(),
                                                aria_label: Some("Auto-Dismiss on Leave".to_owned()),
                                                checked: pc_cur.auto_dismiss_on_leave,
                                                title: Some("Close an untouched overlay when the cursor moves away".to_owned()),
                                                onchange: move |v| commit_pc(&|pc| pc.auto_dismiss_on_leave = v),
                                            }
                                        }
                                        div { class: "settings-row",
                                            label {
                                                r#for: "settings-pc-outside-poe",
                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                title: "Allow the price-check hotkey to trigger outside Path of Exile",
                                                "Allow Outside PoE"
                                            }
                                            SwitchToggle {
                                                id: Some("settings-pc-outside-poe".to_owned()),
                                                label: String::new(),
                                                aria_label: Some("Allow Outside PoE".to_owned()),
                                                checked: pc_cur.allow_outside_poe,
                                                title: Some("Allow the price-check hotkey to trigger outside Path of Exile".to_owned()),
                                                onchange: move |v| commit_pc(&|pc| pc.allow_outside_poe = v),
                                            }
                                        }
                                    }

                                    // Remnant OCR (PoE 2) panel
                                    div { class: "panel-card overflow-hidden",
                                        div { class: "flex items-center justify-between gap-3 border-b border-line px-4 py-3",
                                            h2 { class: "title-pane",
                                                "Remnant OCR (PoE 2)"
                                            }
                                            SwitchToggle {
                                                label: String::new(),
                                                aria_label: Some("Enable Remnant OCR overlay".to_owned()),
                                                checked: rem_cur.enabled,
                                                title: Some("Enable the PoE 2 Remnant OCR hotkey overlay (Borderless Windowed)".to_owned()),
                                                onchange: move |v| {
                                                    if v {
                                                        let cur_pc = pc_saved.peek().clone();
                                                        let cur_rem = rem_saved.peek().clone();
                                                        if let Err(err) = validate_remnant_hotkey(
                                                            &cur_rem.hotkey,
                                                            true,
                                                            cur_pc.enabled,
                                                            &cur_pc.hotkey,
                                                            &cur_pc.hideout_hotkey,
                                                        ) {
                                                            rem_hotkey_error.set(Some(err));
                                                            return;
                                                        }
                                                    }
                                                    commit_rem(&|rem| rem.enabled = v);
                                                    revalidate_other_hotkey_errors(RecordingField::PriceCheck);
                                                    revalidate_other_hotkey_errors(RecordingField::Remnant);
                                                },
                                            }
                                        }

                                        // Remnant Hotkey row
                                        div { class: "border-b border-hairline-row",
                                            div { class: "settings-row border-b-0",
                                                label {
                                                    r#for: "settings-remnant-hotkey",
                                                    class: "font-nums text-[13px] text-value",
                                                    title: "Capture and rank open PoE 2 Remnant rewards via Windows OCR",
                                                    "Remnant Hotkey"
                                                }
                                                div { class: "flex items-center gap-2",
                                                    input {
                                                        id: "settings-remnant-hotkey",
                                                        r#type: "text",
                                                        class: if rem_hotkey_error().is_some() {
                                                            "field field-error w-[136px] text-center font-mono text-sm"
                                                        } else if recording_remnant {
                                                            "field border-bronze-hi bg-open w-[136px] text-center font-mono text-sm"
                                                        } else {
                                                            "field w-[136px] text-center font-mono text-sm"
                                                        },
                                                        aria_invalid: rem_hotkey_error().is_some().to_string(),
                                                        aria_describedby: if rem_hotkey_error().is_some() { Some("settings-remnant-hotkey-err") } else { None },
                                                        readonly: recording_remnant,
                                                        placeholder: if recording_remnant { "Press chord…" } else { "Alt+R" },
                                                        value: if recording_remnant { String::new() } else { rem_hotkey() },
                                                        oninput: move |ev| {
                                                            if *recording_field.peek() != Some(RecordingField::Remnant) {
                                                                skip_blur_field.set(None);
                                                                rem_hotkey.set(ev.value());
                                                                rem_hotkey_error.set(None);
                                                            }
                                                        },
                                                        onblur: move |_| {
                                                            if *skip_blur_field.peek() == Some(RecordingField::Remnant) {
                                                                skip_blur_field.set(None);
                                                                return;
                                                            }
                                                            if *recording_field.peek() == Some(RecordingField::Remnant) {
                                                                set_recording(None, true);
                                                            } else {
                                                                let raw = rem_hotkey.peek().clone();
                                                                commit_rem_hotkey_chord(&raw);
                                                            }
                                                        },
                                                        onkeydown: move |ev| {
                                                            if *recording_field.peek() != Some(RecordingField::Remnant) {
                                                                if ev.key() == Key::Enter {
                                                                    ev.prevent_default();
                                                                    let raw = rem_hotkey.peek().clone();
                                                                    commit_rem_hotkey_chord(&raw);
                                                                } else if ev.key() == Key::Escape
                                                                    && (rem_hotkey.peek().as_str() != rem_saved.peek().hotkey.as_str()
                                                                        || rem_hotkey_error.peek().is_some())
                                                                {
                                                                    ev.prevent_default();
                                                                    ev.stop_propagation();
                                                                    revert_hotkey_draft(RecordingField::Remnant);
                                                                }
                                                                return;
                                                            }
                                                            if ev.key() == Key::Tab {
                                                                set_recording(None, true);
                                                                return;
                                                            }
                                                            ev.prevent_default();
                                                            ev.stop_propagation();
                                                            if ev.key() == Key::Escape {
                                                                set_recording(None, true);
                                                                return;
                                                            }
                                                            match classify_recorded_hotkey(ev.modifiers(), ev.code()) {
                                                                Ok(Some(chord)) => {
                                                                    set_recording(None, false);
                                                                    commit_rem_hotkey_chord(&chord);
                                                                }
                                                                Ok(None) => {}
                                                                Err(err) => {
                                                                    rem_hotkey_error.set(Some(err));
                                                                }
                                                            }
                                                        },
                                                    }
                                                    button {
                                                        r#type: "button",
                                                        class: if recording_remnant {
                                                            "btn-bronze btn-sm shrink-0"
                                                        } else {
                                                            "btn-ghost btn-sm shrink-0"
                                                        },
                                                        aria_pressed: recording_remnant.to_string(),
                                                        title: "Record Remnant hotkey chord (Esc to cancel)",
                                                        onmousedown: move |ev| {
                                                            if recording_field.peek().is_some() {
                                                                ev.prevent_default();
                                                            }
                                                        },
                                                        onclick: move |_| {
                                                            let next = (*recording_field.peek() != Some(RecordingField::Remnant))
                                                                .then_some(RecordingField::Remnant);
                                                            set_recording(next, true);
                                                            rem_hotkey_error.set(None);
                                                            if next.is_some() {
                                                                let _ = document::eval(
                                                                    "document.getElementById('settings-remnant-hotkey')?.focus();",
                                                                );
                                                            }
                                                        },
                                                        if recording_remnant { "Cancel" } else { "Record" }
                                                    }
                                                }
                                            }
                                            FieldErrorBanner {
                                                id: Some("settings-remnant-hotkey-err".to_owned()),
                                                error: rem_hotkey_error(),
                                                wrapper_class: Some("px-4 pb-2.5".to_owned()),
                                            }
                                        }

                                        // Custom Scan Region row
                                        div { class: "settings-row",
                                            label {
                                                r#for: "settings-rem-custom-region",
                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                title: "Override the automatic left-panel PoE 2 window crop with percentage bounds",
                                                "Custom Scan Region"
                                            }
                                            div { class: "flex items-center gap-2.5",
                                                if rem_cur.custom_region.is_some() {
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-ghost btn-sm",
                                                        onclick: move |_| {
                                                            let def = ScanRegionFraction::default();
                                                            let (dx, dy, dw, dh) = def.to_percentages();
                                                            rem_region_x.set(dx.to_string());
                                                            rem_region_y.set(dy.to_string());
                                                            rem_region_w.set(dw.to_string());
                                                            rem_region_h.set(dh.to_string());
                                                            rem_region_error.set(None);
                                                            commit_rem(&|rem| rem.custom_region = Some(def));
                                                        },
                                                        "Reset"
                                                    }
                                                }
                                                SwitchToggle {
                                                    id: Some("settings-rem-custom-region".to_owned()),
                                                    label: String::new(),
                                                    aria_label: Some("Custom Scan Region".to_owned()),
                                                    checked: rem_cur.custom_region.is_some(),
                                                    title: Some("Override the automatic left-panel PoE 2 window crop with percentage bounds".to_owned()),
                                                    onchange: move |v| {
                                                        rem_region_error.set(None);
                                                        if v {
                                                            let frac = validate_scan_region(
                                                                &rem_region_x(),
                                                                &rem_region_y(),
                                                                &rem_region_w(),
                                                                &rem_region_h(),
                                                            )
                                                            .unwrap_or_default();
                                                            let (nx, ny, nw, nh) = frac.to_percentages();
                                                            rem_region_x.set(nx.to_string());
                                                            rem_region_y.set(ny.to_string());
                                                            rem_region_w.set(nw.to_string());
                                                            rem_region_h.set(nh.to_string());
                                                            commit_rem(&|rem| rem.custom_region = Some(frac));
                                                        } else {
                                                            commit_rem(&|rem| rem.custom_region = None);
                                                        }
                                                    },
                                                }
                                            }
                                        }

                                        if rem_cur.custom_region.is_some() {
                                            {
                                                let region_err = rem_region_error();
                                                let [rx_bad, ry_bad, rw_bad, rh_bad] = scan_region_invalid_fields(
                                                    &rem_region_x(),
                                                    &rem_region_y(),
                                                    &rem_region_w(),
                                                    &rem_region_h(),
                                                    region_err.as_deref(),
                                                );
                                                rsx! {
                                            div { class: "space-y-2 border-t border-line bg-sunken p-4",
                                                div { class: "grid grid-cols-2 gap-3 sm:grid-cols-4",
                                                    div { class: "space-y-1",
                                                        label { r#for: "settings-rem-x", class: "label-sc block", "Left %" }
                                                        input {
                                                            id: "settings-rem-x",
                                                            r#type: "text",
                                                            inputmode: "numeric",
                                                            class: if rx_bad { "field field-error nums w-full" } else { "field nums w-full" },
                                                            aria_invalid: rx_bad.to_string(),
                                                            aria_describedby: rx_bad.then_some("settings-rem-region-err"),
                                                            value: "{rem_region_x}",
                                                            oninput: move |ev| {
                                                                rem_region_x.set(ev.value());
                                                                rem_region_error.set(None);
                                                            },
                                                            onblur: move |_| commit_scan_region(),
                                                            onkeydown: move |ev| {
                                                                if ev.key() == Key::Enter {
                                                                    ev.prevent_default();
                                                                    commit_scan_region();
                                                                }
                                                            },
                                                        }
                                                    }
                                                    div { class: "space-y-1",
                                                        label { r#for: "settings-rem-y", class: "label-sc block", "Top %" }
                                                        input {
                                                            id: "settings-rem-y",
                                                            r#type: "text",
                                                            inputmode: "numeric",
                                                            class: if ry_bad { "field field-error nums w-full" } else { "field nums w-full" },
                                                            aria_invalid: ry_bad.to_string(),
                                                            aria_describedby: ry_bad.then_some("settings-rem-region-err"),
                                                            value: "{rem_region_y}",
                                                            oninput: move |ev| {
                                                                rem_region_y.set(ev.value());
                                                                rem_region_error.set(None);
                                                            },
                                                            onblur: move |_| commit_scan_region(),
                                                            onkeydown: move |ev| {
                                                                if ev.key() == Key::Enter {
                                                                    ev.prevent_default();
                                                                    commit_scan_region();
                                                                }
                                                            },
                                                        }
                                                    }
                                                    div { class: "space-y-1",
                                                        label { r#for: "settings-rem-w", class: "label-sc block", "Width %" }
                                                        input {
                                                            id: "settings-rem-w",
                                                            r#type: "text",
                                                            inputmode: "numeric",
                                                            class: if rw_bad { "field field-error nums w-full" } else { "field nums w-full" },
                                                            aria_invalid: rw_bad.to_string(),
                                                            aria_describedby: rw_bad.then_some("settings-rem-region-err"),
                                                            value: "{rem_region_w}",
                                                            oninput: move |ev| {
                                                                rem_region_w.set(ev.value());
                                                                rem_region_error.set(None);
                                                            },
                                                            onblur: move |_| commit_scan_region(),
                                                            onkeydown: move |ev| {
                                                                if ev.key() == Key::Enter {
                                                                    ev.prevent_default();
                                                                    commit_scan_region();
                                                                }
                                                            },
                                                        }
                                                    }
                                                    div { class: "space-y-1",
                                                        label { r#for: "settings-rem-h", class: "label-sc block", "Height %" }
                                                        input {
                                                            id: "settings-rem-h",
                                                            r#type: "text",
                                                            inputmode: "numeric",
                                                            class: if rh_bad { "field field-error nums w-full" } else { "field nums w-full" },
                                                            aria_invalid: rh_bad.to_string(),
                                                            aria_describedby: rh_bad.then_some("settings-rem-region-err"),
                                                            value: "{rem_region_h}",
                                                            oninput: move |ev| {
                                                                rem_region_h.set(ev.value());
                                                                rem_region_error.set(None);
                                                            },
                                                            onblur: move |_| commit_scan_region(),
                                                            onkeydown: move |ev| {
                                                                if ev.key() == Key::Enter {
                                                                    ev.prevent_default();
                                                                    commit_scan_region();
                                                                }
                                                            },
                                                        }
                                                    }
                                                }
                                                FieldErrorBanner {
                                                    id: Some("settings-rem-region-err".to_owned()),
                                                    error: region_err,
                                                }
                                            }
                                                }
                                            }
                                        }
                                    }
                                }

                                // Right utility rail: Active Bindings + Overlay Previews
                                aside { class: "space-y-4",
                                    div { class: "well overflow-hidden",
                                        div { class: "border-b border-line bg-raised px-4 py-2.5",
                                            span { class: "label-sc", "Active Bindings" }
                                        }
                                        div { class: "divide-y divide-hairline-row text-xs",
                                            div { class: "flex items-center justify-between gap-2 px-4 py-2.5",
                                                span { class: "font-nums text-muted", "Price Check" }
                                                kbd {
                                                    class: if pc_cur.enabled {
                                                        "font-mono text-value"
                                                    } else {
                                                        "font-mono text-faint"
                                                    },
                                                    if pc_cur.enabled { "{pc_cur.hotkey}" } else { "Off" }
                                                }
                                            }
                                            div { class: "flex items-center justify-between gap-2 px-4 py-2.5",
                                                span { class: "font-nums text-muted", "Hideout" }
                                                kbd {
                                                    class: if pc_cur.hideout_hotkey.trim().is_empty() {
                                                        "font-mono text-faint"
                                                    } else {
                                                        "font-mono text-value"
                                                    },
                                                    if pc_cur.hideout_hotkey.trim().is_empty() {
                                                        "Off"
                                                    } else {
                                                        "{pc_cur.hideout_hotkey}"
                                                    }
                                                }
                                            }
                                            div { class: "flex items-center justify-between gap-2 px-4 py-2.5",
                                                span { class: "font-nums text-muted", "Remnant OCR" }
                                                kbd {
                                                    class: if rem_cur.enabled {
                                                        "font-mono text-value"
                                                    } else {
                                                        "font-mono text-faint"
                                                    },
                                                    if rem_cur.enabled { "{rem_cur.hotkey}" } else { "Off" }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "well space-y-2 p-3.5",
                                        span { class: "label-sc block pb-1", "Preview" }
                                        button {
                                            r#type: "button",
                                            class: "btn-steel w-full",
                                            onclick: move |_| {
                                                let tol = match validate_roll_tolerance(&pc_tolerance()) {
                                                    Ok(v) => {
                                                        tolerance_error.set(None);
                                                        v
                                                    }
                                                    Err(err) => {
                                                        tolerance_error.set(Some(err));
                                                        return;
                                                    }
                                                };
                                                let cur = pc_saved.peek();
                                                let danger_mods = DangerModConfig {
                                                    enabled_presets: cur.danger_mods.enabled_presets.clone(),
                                                    custom_phrases: DangerModConfig::parse_custom_phrases(
                                                        &pc_danger_custom(),
                                                    ),
                                                };
                                                ontest_overlay.call(OverlayPreviewDraft {
                                                    placement: cur.placement,
                                                    roll_tolerance_pct: tol,
                                                    auto_search_rares: cur.auto_search_rares,
                                                    poeprices_enabled: cur.poeprices_enabled,
                                                    danger_mods,
                                                });
                                            },
                                            Glyph { kind: GlyphKind::PriceCheck, size: 13 }
                                            span { "Test Price Overlay" }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-steel w-full",
                                            onclick: move |_| ontest_remnant_overlay.call(()),
                                            Glyph { kind: GlyphKind::Stochastic, size: 13 }
                                            span { "Test Remnant Overlay" }
                                        }
                                    }
                                }
                            }
                        },

                        SettingsTab::DangerMods => rsx! {
                            div { class: "panel-card overflow-hidden",
                                div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3",
                                    h2 { class: "title-pane",
                                        "Map & Waystone Danger Mods"
                                    }
                                    div { class: "flex items-center gap-1.5",
                                        if let Some(open_regex) = on_open_regex {
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| open_regex.call(()),
                                                span { "Regex" }
                                                Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                                            }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost btn-sm",
                                            title: "Copy ! exclusion search regex for enabled danger mods",
                                            onclick: move |_| {
                                                let draft = DangerModConfig {
                                                    enabled_presets: pc_saved
                                                        .peek()
                                                        .danger_mods
                                                        .enabled_presets
                                                        .clone(),
                                                    custom_phrases: DangerModConfig::parse_custom_phrases(
                                                        &pc_danger_custom(),
                                                    ),
                                                };
                                                let built = build_map_rolling_regex(
                                                    active_game,
                                                    &draft,
                                                    MapRollFilters::default(),
                                                );
                                                if built.regex.is_empty() {
                                                    if let Some(bus) = notif_bus {
                                                        bus.emit(ephemeral_info("No danger mods selected."));
                                                    }
                                                } else if copy_to_clipboard(&built.regex) {
                                                    if let Some(bus) = notif_bus {
                                                        bus.emit(ephemeral_info(format_copy_toast(
                                                            "danger mod regex",
                                                            &built,
                                                            "rules",
                                                        )));
                                                    }
                                                } else if let Some(bus) = notif_bus {
                                                    bus.emit(clipboard_error_alert());
                                                }
                                            },
                                            Glyph { kind: GlyphKind::Copy, size: 12 }
                                            span { "Copy Regex" }
                                        }
                                    }
                                }

                                div { class: "space-y-4 p-4",
                                    div {
                                        class: "flex flex-wrap gap-1.5",
                                        role: "group",
                                        aria_label: "Map and Waystone danger modifier presets",
                                        for preset in DangerModPreset::ALL {
                                            {
                                                let active = pc_cur.danger_mods.is_enabled(preset);
                                                rsx! {
                                                    button {
                                                        key: "{preset.label()}",
                                                        r#type: "button",
                                                        class: "pill-toggle",
                                                        aria_pressed: active.to_string(),
                                                        title: "{preset.tooltip()}",
                                                        onclick: move |_| {
                                                            commit_pc(&|pc| {
                                                                pc.danger_mods = pc.danger_mods.with_toggled(preset);
                                                            });
                                                        },
                                                        "{preset.label()}"
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    div { class: "space-y-1.5 border-t border-line pt-4",
                                        label {
                                            r#for: "settings-danger-custom",
                                            class: "label-sc block",
                                            title: "Comma-separated case-insensitive substrings to flag on Maps and Waystones",
                                            "Custom Danger Phrases"
                                        }
                                        input {
                                            id: "settings-danger-custom",
                                            r#type: "text",
                                            class: "field w-full text-sm",
                                            placeholder: "hexproof, cannot be stunned",
                                            value: "{pc_danger_custom}",
                                            oninput: move |ev| pc_danger_custom.set(ev.value()),
                                            onblur: move |_| commit_custom_danger_phrases(),
                                            onkeydown: move |ev| {
                                                if ev.key() == Key::Enter {
                                                    ev.prevent_default();
                                                    commit_custom_danger_phrases();
                                                }
                                            },
                                        }
                                    }
                                }
                            }
                        },

                        SettingsTab::Notifications => rsx! {
                            div { class: "grid grid-cols-1 items-start gap-6 lg:grid-cols-[minmax(0,1fr)_272px]",
                                div { class: "space-y-5",
                                    // Delivery & Audio panel
                                    div { class: "panel-card overflow-hidden",
                                        div { class: "flex items-center justify-between gap-3 border-b border-line px-4 py-3",
                                            h2 { class: "title-pane",
                                                "Delivery & Audio"
                                            }
                                            SwitchToggle {
                                                label: String::new(),
                                                aria_label: Some("Enable notifications".to_owned()),
                                                checked: notif_cur.enabled,
                                                title: Some("Enable desktop and in-game notifications".to_owned()),
                                                onchange: move |v| commit_notif(&|n| n.enabled = v),
                                            }
                                        }

                                        div { class: "settings-row",
                                            span { class: "font-nums text-[13px] text-value", "In-Game HUD" }
                                            div { class: "seg", role: "group", aria_label: "In-game HUD policy",
                                                for policy in [
                                                    HudDisplayPolicy::AlwaysWhenAppUnfocused,
                                                    HudDisplayPolicy::OnlyWhenPoeForeground,
                                                    HudDisplayPolicy::Never,
                                                ] {
                                                    button {
                                                        key: "{policy.label()}",
                                                        r#type: "button",
                                                        class: "seg-btn",
                                                        aria_pressed: (notif_cur.hud_policy == policy).to_string(),
                                                        title: "{policy.tooltip()}",
                                                        onclick: move |_| commit_notif(&|n| n.hud_policy = policy),
                                                        "{policy.label()}"
                                                    }
                                                }
                                            }
                                        }

                                        div { class: "settings-row",
                                            span { class: "font-nums text-[13px] text-value", "Max Visible" }
                                            div { class: "seg", role: "group", aria_label: "Maximum visible notifications",
                                                for count in 1u8..=5u8 {
                                                    button {
                                                        key: "{count}",
                                                        r#type: "button",
                                                        class: "seg-btn nums",
                                                        aria_pressed: (notif_cur.max_visible.clamp(1, 5) == count).to_string(),
                                                        onclick: move |_| commit_notif(&|n| n.max_visible = count),
                                                        "{count}"
                                                    }
                                                }
                                            }
                                        }

                                        div { class: "settings-row",
                                            label {
                                                r#for: "settings-notif-dnd",
                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                title: "Suppress HUD popups and audio cues while keeping History",
                                                "Do Not Disturb"
                                            }
                                            SwitchToggle {
                                                id: Some("settings-notif-dnd".to_owned()),
                                                label: String::new(),
                                                aria_label: Some("Do Not Disturb".to_owned()),
                                                checked: notif_cur.dnd,
                                                title: Some("Suppress HUD popups and audio cues while keeping History".to_owned()),
                                                onchange: move |v| commit_notif(&|n| n.dnd = v),
                                            }
                                        }

                                        div { class: "settings-row",
                                            div { class: "inline-flex items-center gap-1.5",
                                                label {
                                                    r#for: "settings-notif-click-through",
                                                    class: "font-nums cursor-pointer text-[13px] text-value",
                                                    "Force Click-Through"
                                                }
                                                Tip {
                                                    label: "About Force Click-Through".to_owned(),
                                                    detail: "Overrides interactive HUD alerts so every click passes through to Path of Exile; buttons stay clickable in History.".to_owned(),
                                                    icon: Some(GlyphKind::Info),
                                                }
                                            }
                                            SwitchToggle {
                                                id: Some("settings-notif-click-through".to_owned()),
                                                label: String::new(),
                                                aria_label: Some("Force Click-Through".to_owned()),
                                                checked: notif_cur.force_click_through,
                                                title: Some("Pass all clicks through HUD alerts to Path of Exile".to_owned()),
                                                onchange: move |v| commit_notif(&|n| n.force_click_through = v),
                                            }
                                        }

                                        div { class: "settings-row",
                                            SwitchToggle {
                                                label: "Sound Cues".to_owned(),
                                                checked: notif_cur.sound_enabled,
                                                title: Some("Play subtle synthesized tones when alerts fire".to_owned()),
                                                onchange: move |v| commit_notif(&|n| n.sound_enabled = v),
                                            }
                                            div { class: "flex w-full max-w-[260px] items-center gap-3",
                                                input {
                                                    id: "settings-notif-volume",
                                                    r#type: "range",
                                                    min: "0",
                                                    max: "100",
                                                    step: "5",
                                                    aria_label: "Notification volume",
                                                    disabled: !notif_cur.sound_enabled,
                                                    class: "range-slider flex-1",
                                                    value: "{notif_volume()}",
                                                    oninput: move |ev| {
                                                        if let Ok(v) = ev.value().parse::<u8>() {
                                                            notif_volume.set(v.min(100));
                                                        }
                                                    },
                                                    onchange: move |ev| {
                                                        if let Ok(v) = ev.value().parse::<u8>() {
                                                            let clamped = v.min(100);
                                                            notif_volume.set(clamped);
                                                            commit_notif(&|n| n.volume_pct = clamped);
                                                        }
                                                    },
                                                }
                                                span { class: "nums w-9 text-right text-xs text-muted",
                                                    "{notif_volume()}%"
                                                }
                                            }
                                        }
                                    }

                                    // Zone-aware notification batching & AFK rules (backed by Connection -> Client Log Watcher)
                                    {
                                        let log_cur = client_log_saved();
                                        let log_enabled = log_cur.enabled;
                                        let has_server_auth = notif_bus
                                            .is_some_and(|bus| bus.is_server_authenticated());
                                        rsx! {
                                            div { class: "panel-card overflow-hidden",
                                                div { class: "flex flex-wrap items-center justify-between gap-3 border-b border-line px-4 py-3",
                                                    h2 { class: "title-pane",
                                                        "In-Game Pacing"
                                                    }
                                                    if !log_enabled {
                                                        button {
                                                            r#type: "button",
                                                            class: "btn-ghost btn-sm",
                                                            onclick: move |_| {
                                                                switch_tab.call(SettingsTab::Connection);
                                                                let _ = document::eval(
                                                                    "setTimeout(() => { const el = document.getElementById('settings-client-log-card'); if (el) { el.scrollIntoView({ behavior: 'smooth', block: 'center' }); } }, 40);",
                                                                );
                                                            },
                                                            "Enable Client Log Watcher"
                                                        }
                                                    }
                                                }

                                                div { class: "settings-row",
                                                    div { class: "inline-flex items-center gap-1.5",
                                                        label {
                                                            r#for: "settings-client-log-batch",
                                                            class: "font-nums cursor-pointer text-[13px] text-value",
                                                            "Batch While In Map"
                                                        }
                                                        Tip {
                                                            label: "About Batch While In Map".to_owned(),
                                                            detail: "Hold non-urgent Market, Filter, and System HUD/audio alerts during maps and bosses until returning to hideout or town. Critical, Watchlist, Orders, and Trade still break through.".to_owned(),
                                                            icon: Some(GlyphKind::Info),
                                                        }
                                                    }
                                                    SwitchToggle {
                                                        id: Some("settings-client-log-batch".to_owned()),
                                                        label: String::new(),
                                                        aria_label: Some("Batch non-urgent notifications while in map".to_owned()),
                                                        checked: log_cur.batch_in_map,
                                                        disabled: !log_enabled,
                                                        title: Some("Hold non-urgent alerts during maps and flush on hideout return".to_owned()),
                                                        onchange: move |v| commit_client_log(&|c| c.batch_in_map = v),
                                                    }
                                                }

                                                div { class: "settings-row",
                                                    div { class: "inline-flex items-center gap-1.5",
                                                        label {
                                                            r#for: "settings-client-log-afk",
                                                            class: "font-nums cursor-pointer text-[13px] text-value",
                                                            "Suppress While AFK"
                                                        }
                                                        Tip {
                                                            label: "About Suppress While AFK".to_owned(),
                                                            detail: "Mute HUD popups and audio cues while Path of Exile AFK mode is ON (alerts stay in History).".to_owned(),
                                                            icon: Some(GlyphKind::Info),
                                                        }
                                                    }
                                                    SwitchToggle {
                                                        id: Some("settings-client-log-afk".to_owned()),
                                                        label: String::new(),
                                                        aria_label: Some("Suppress HUD and audio while AFK".to_owned()),
                                                        checked: log_cur.suppress_when_afk,
                                                        disabled: !log_enabled,
                                                        title: Some("Mute HUD popups and audio cues while AFK".to_owned()),
                                                        onchange: move |v| commit_client_log(&|c| c.suppress_when_afk = v),
                                                    }
                                                }

                                                if has_server_auth {
                                                    div { class: "settings-row",
                                                        div { class: "inline-flex items-center gap-1.5",
                                                            label {
                                                                r#for: "settings-client-log-bosses",
                                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                                "Boss Drop Prompts"
                                                            }
                                                            Tip {
                                                                label: "About Boss Drop Prompts".to_owned(),
                                                                detail: "Auto-detect tracked boss arenas from Client.txt / LatestClient.txt and show an interactive drop-logging card when you leave.".to_owned(),
                                                                icon: Some(GlyphKind::Info),
                                                            }
                                                        }
                                                        SwitchToggle {
                                                            id: Some("settings-client-log-bosses".to_owned()),
                                                            label: String::new(),
                                                            aria_label: Some("Show interactive boss drop prompt on exit".to_owned()),
                                                            checked: log_cur.boss_drop_prompts,
                                                            disabled: !log_enabled,
                                                            title: Some("Prompt to log your drop when leaving a tracked boss arena".to_owned()),
                                                            onchange: move |v| commit_client_log(&|c| c.boss_drop_prompts = v),
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    // Mobile Push (ntfy) bridge until the native mobile app ships
                                    {
                                        let push_cur = notif_cur.push.clone();
                                        let log_enabled_for_push = client_log_saved().enabled;
                                        let has_server_auth = notif_bus
                                            .is_some_and(|bus| bus.is_server_authenticated());
                                        let push_sync_busy_now =
                                            notif_bus.is_some_and(|bus| bus.push_sync_busy());
                                        let push_test_busy_now = push_test_busy();
                                        let push_status_now =
                                            notif_bus.and_then(|bus| bus.push_sync_status());
                                        let push_url_err = push_url_error();
                                        let push_topic_err = push_topic_error();
                                        let push_token_err = push_token_error();
                                        let push_url_invalid = push_url_err.is_some();
                                        let push_topic_invalid = push_topic_err.is_some();
                                        let push_token_invalid = push_token_err.is_some();
                                        let can_test_push = !push_test_busy_now
                                            && !push_topic().trim().is_empty()
                                            && !push_url_invalid
                                            && !push_topic_invalid
                                            && !push_token_invalid;
                                        rsx! {
                                            div { class: "panel-card overflow-hidden",
                                                div { class: "flex flex-wrap items-center justify-between gap-3 border-b border-line px-4 py-3",
                                                    div { class: "inline-flex items-center gap-1.5",
                                                        h2 { class: "title-pane",
                                                            "Mobile Push (ntfy)"
                                                        }
                                                        Tip {
                                                            label: "About Mobile Push".to_owned(),
                                                            detail: "Sends iOS push notifications via ntfy (hosted ntfy.sh or self-hosted). Subscribe to the same topic in the ntfy iOS app.".to_owned(),
                                                            icon: Some(GlyphKind::Info),
                                                        }
                                                    }
                                                    SwitchToggle {
                                                        id: Some("settings-push-enabled".to_owned()),
                                                        label: String::new(),
                                                        aria_label: Some("Enable mobile push notifications".to_owned()),
                                                        checked: push_cur.enabled,
                                                        title: Some("Forward alerts from Avarum to your phone via ntfy".to_owned()),
                                                        onchange: move |v| commit_notif(&|n| n.push.enabled = v),
                                                    }
                                                }

                                                div { class: "space-y-3.5 p-4",
                                                    div { class: "grid grid-cols-1 gap-3.5 sm:grid-cols-2",
                                                        div { class: "space-y-1.5",
                                                            label {
                                                                r#for: "settings-push-url",
                                                                class: "label-sc block",
                                                                "Server URL"
                                                            }
                                                            input {
                                                                id: "settings-push-url",
                                                                r#type: "url",
                                                                disabled: push_sync_busy_now,
                                                                class: if push_url_invalid {
                                                                    "field field-error w-full font-nums text-sm"
                                                                } else {
                                                                    "field w-full font-nums text-sm"
                                                                },
                                                                aria_invalid: push_url_invalid.to_string(),
                                                                aria_describedby: if push_url_invalid {
                                                                    Some("settings-push-url-err")
                                                                } else {
                                                                    None
                                                                },
                                                                placeholder: "{DEFAULT_NTFY_BASE_URL}",
                                                                value: "{push_base_url}",
                                                                oninput: move |ev| {
                                                                    push_base_url.set(ev.value());
                                                                    push_url_error.set(None);
                                                                },
                                                                onblur: move |_| {
                                                                    let _ = commit_push_endpoint(true);
                                                                },
                                                                onkeydown: move |ev| {
                                                                    if ev.key() == Key::Enter {
                                                                        ev.prevent_default();
                                                                        let _ = commit_push_endpoint(true);
                                                                    }
                                                                },
                                                            }
                                                            FieldErrorBanner {
                                                                id: Some("settings-push-url-err".to_owned()),
                                                                error: push_url_err,
                                                            }
                                                        }

                                                        div { class: "space-y-1.5",
                                                            label {
                                                                r#for: "settings-push-topic",
                                                                class: "label-sc block",
                                                                "Topic"
                                                            }
                                                            div { class: "flex items-center gap-1.5",
                                                                input {
                                                                    id: "settings-push-topic",
                                                                    r#type: "text",
                                                                    disabled: push_sync_busy_now,
                                                                    class: if push_topic_invalid {
                                                                        "field field-error min-w-0 flex-1 font-nums text-sm"
                                                                    } else {
                                                                        "field min-w-0 flex-1 font-nums text-sm"
                                                                    },
                                                                    aria_invalid: push_topic_invalid.to_string(),
                                                                    aria_describedby: if push_topic_invalid {
                                                                        Some("settings-push-topic-err")
                                                                    } else {
                                                                        None
                                                                    },
                                                                    placeholder: "avarum-...",
                                                                    value: "{push_topic}",
                                                                    oninput: move |ev| {
                                                                        push_topic.set(ev.value());
                                                                        push_topic_error.set(None);
                                                                    },
                                                                    onblur: move |_| {
                                                                        let _ = commit_push_endpoint(true);
                                                                    },
                                                                    onkeydown: move |ev| {
                                                                        if ev.key() == Key::Enter {
                                                                            ev.prevent_default();
                                                                            let _ = commit_push_endpoint(true);
                                                                        }
                                                                    },
                                                                }
                                                                button {
                                                                    r#type: "button",
                                                                    class: "btn-ghost btn-sm shrink-0",
                                                                    disabled: push_sync_busy_now,
                                                                    title: "Generate a private high-entropy ntfy topic",
                                                                    onclick: move |_| {
                                                                        let topic = generate_ntfy_topic();
                                                                        push_topic.set(topic);
                                                                        push_topic_error.set(None);
                                                                        let _ = commit_push_endpoint(true);
                                                                    },
                                                                    Glyph { kind: GlyphKind::Refresh, size: 12 }
                                                                    span { "Generate" }
                                                                }
                                                                button {
                                                                    r#type: "button",
                                                                    class: "btn-ghost btn-sm shrink-0",
                                                                    disabled: push_topic().trim().is_empty(),
                                                                    title: "Copy topic for the ntfy iOS app",
                                                                    onclick: move |_| {
                                                                        let topic = push_topic().trim().to_owned();
                                                                        if topic.is_empty() {
                                                                            return;
                                                                        }
                                                                        if copy_to_clipboard(&topic) {
                                                                            if let Some(bus) = notif_bus {
                                                                                bus.emit(ephemeral_info("Topic copied to clipboard."));
                                                                            }
                                                                        } else if let Some(bus) = notif_bus {
                                                                            bus.emit(clipboard_error_alert());
                                                                        }
                                                                    },
                                                                    Glyph { kind: GlyphKind::Copy, size: 12 }
                                                                }
                                                            }
                                                            FieldErrorBanner {
                                                                id: Some("settings-push-topic-err".to_owned()),
                                                                error: push_topic_err,
                                                            }
                                                        }
                                                    }

                                                    div { class: "space-y-1.5",
                                                        div { class: "inline-flex items-center gap-1.5",
                                                            label {
                                                                r#for: "settings-push-token",
                                                                class: "label-sc block",
                                                                "Access Token (Optional)"
                                                            }
                                                            Tip {
                                                                label: "About Access Token".to_owned(),
                                                                detail: "Only needed for ntfy.sh Supporter reserved topics or authenticated self-hosted ntfy servers.".to_owned(),
                                                                icon: Some(GlyphKind::Info),
                                                            }
                                                        }
                                                        div { class: "flex items-center gap-1.5",
                                                            input {
                                                                id: "settings-push-token",
                                                                r#type: if show_push_token() { "text" } else { "password" },
                                                                disabled: push_sync_busy_now,
                                                                class: if push_token_invalid {
                                                                    "field field-error min-w-0 flex-1 font-nums text-sm"
                                                                } else {
                                                                    "field min-w-0 flex-1 font-nums text-sm"
                                                                },
                                                                aria_invalid: push_token_invalid.to_string(),
                                                                aria_describedby: if push_token_invalid {
                                                                    Some("settings-push-token-err")
                                                                } else {
                                                                    None
                                                                },
                                                                placeholder: "tk_...",
                                                                value: "{push_token}",
                                                                oninput: move |ev| {
                                                                    push_token.set(ev.value());
                                                                    push_token_error.set(None);
                                                                },
                                                                onblur: move |_| {
                                                                    let _ = commit_push_endpoint(true);
                                                                },
                                                                onkeydown: move |ev| {
                                                                    if ev.key() == Key::Enter {
                                                                        ev.prevent_default();
                                                                        let _ = commit_push_endpoint(true);
                                                                    }
                                                                },
                                                            }
                                                            button {
                                                                r#type: "button",
                                                                class: "btn-ghost btn-sm shrink-0",
                                                                onclick: move |_| show_push_token.toggle(),
                                                                if show_push_token() { "Hide" } else { "Show" }
                                                            }
                                                        }
                                                        FieldErrorBanner {
                                                            id: Some("settings-push-token-err".to_owned()),
                                                            error: push_token_err,
                                                        }
                                                    }
                                                }

                                                div { class: "settings-row",
                                                    span { class: "font-nums text-[13px] text-value", "Deliver" }
                                                    div { class: "seg", role: "group", aria_label: "Mobile push delivery policy",
                                                        for policy in PushDeliveryPolicy::ALL {
                                                            {
                                                                let afk_blocked = policy == PushDeliveryPolicy::WhenAfk && !log_enabled_for_push;
                                                                rsx! {
                                                                    button {
                                                                        key: "{policy.label()}",
                                                                        r#type: "button",
                                                                        class: "seg-btn",
                                                                        disabled: afk_blocked,
                                                                        aria_pressed: (push_cur.delivery_policy == policy).to_string(),
                                                                        title: "{policy.tooltip()}",
                                                                        onclick: move |_| commit_notif(&|n| n.push.delivery_policy = policy),
                                                                        "{policy.label()}"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }

                                                div { class: "settings-row",
                                                    span { class: "font-nums text-[13px] text-value", "Min Severity" }
                                                    div { class: "seg", role: "group", aria_label: "Minimum push severity",
                                                        for sev in PushSeverity::THRESHOLDS {
                                                            button {
                                                                key: "{sev.as_str()}",
                                                                r#type: "button",
                                                                class: "seg-btn",
                                                                aria_pressed: (push_cur.min_severity == sev).to_string(),
                                                                onclick: move |_| {
                                                                    commit_notif(&|n| n.push.min_severity = sev);
                                                                    let updated = notif_saved.peek().push.clone();
                                                                    if has_server_auth
                                                                        && updated.server_24x7_enabled
                                                                        && updated.is_endpoint_configured()
                                                                    {
                                                                        sync_server_push(updated, false);
                                                                    }
                                                                },
                                                                "{sev.label()}"
                                                            }
                                                        }
                                                    }
                                                }

                                                if has_server_auth {
                                                    div { class: "settings-row",
                                                        div { class: "inline-flex items-center gap-1.5",
                                                            label {
                                                                r#for: "settings-push-server-24x7",
                                                                class: "font-nums cursor-pointer text-[13px] text-value",
                                                                "24/7 Server Push"
                                                            }
                                                            Tip {
                                                                label: "About 24/7 Server Push".to_owned(),
                                                                detail: "Syncs this ntfy topic to the Avarum server so Market shocks, dumps, and new leagues still alert your phone when your PC is off (auto-dedupes desktop Market pushes while connected).".to_owned(),
                                                                icon: Some(GlyphKind::Info),
                                                            }
                                                        }
                                                        SwitchToggle {
                                                            id: Some("settings-push-server-24x7".to_owned()),
                                                            label: String::new(),
                                                            aria_label: Some("Enable 24/7 server market push".to_owned()),
                                                            checked: push_cur.server_24x7_enabled,
                                                            disabled: push_sync_busy_now,
                                                            title: Some("Dispatch Market shocks and new leagues directly from the Avarum server 24/7".to_owned()),
                                                            onchange: move |v| {
                                                                let committed = commit_push_endpoint(false);
                                                                if v {
                                                                    let Some(mut target) = committed.filter(PushNotificationConfig::is_endpoint_configured) else {
                                                                        push_topic_error.set(Some("Enter or generate an ntfy topic before enabling 24/7 server push.".to_owned()));
                                                                        return;
                                                                    };
                                                                    // Persist `server_24x7_enabled = true` only after the server confirms the PUT,
                                                                    // so a failed sync never silences desktop Market pushes.
                                                                    target.server_24x7_enabled = true;
                                                                    sync_server_push(target, true);
                                                                } else {
                                                                    commit_notif(&|n| n.push.server_24x7_enabled = false);
                                                                    let updated = notif_saved.peek().push.clone();
                                                                    sync_server_push(updated, false);
                                                                }
                                                            },
                                                        }
                                                    }
                                                }

                                                if has_server_auth && push_cur.server_24x7_enabled {
                                                    div { class: "settings-row flex-wrap gap-3",
                                                        span { class: "font-nums text-[13px] text-value", "Server Feeds" }
                                                        div { class: "flex flex-wrap items-center gap-4",
                                                            label { class: "inline-flex cursor-pointer items-center gap-1.5 text-xs text-body",
                                                                Checkbox {
                                                                    checked: push_cur.server_notify_shocks,
                                                                    aria_label: Some("24/7 server shocks and dumps".to_owned()),
                                                                    onchange: move |v| {
                                                                        commit_notif(&|n| n.push.server_notify_shocks = v);
                                                                        sync_server_push(notif_saved.peek().push.clone(), false);
                                                                    },
                                                                }
                                                                span { "Shocks & Dumps" }
                                                            }
                                                            label { class: "inline-flex cursor-pointer items-center gap-1.5 text-xs text-body",
                                                                Checkbox {
                                                                    checked: push_cur.server_notify_new_leagues,
                                                                    aria_label: Some("24/7 server new leagues".to_owned()),
                                                                    onchange: move |v| {
                                                                        commit_notif(&|n| n.push.server_notify_new_leagues = v);
                                                                        sync_server_push(notif_saved.peek().push.clone(), false);
                                                                    },
                                                                }
                                                                span { "New Leagues" }
                                                            }
                                                            for game in Game::ALL {
                                                                {
                                                                    let selected = push_cur.server_games.contains(&game);
                                                                    rsx! {
                                                                        label { key: "{game.as_str()}", class: "inline-flex cursor-pointer items-center gap-1.5 text-xs text-body",
                                                                            Checkbox {
                                                                                checked: selected,
                                                                                aria_label: Some(format!("Monitor {} on server push", game.label())),
                                                                                onchange: move |v| {
                                                                                    commit_notif(&|n| {
                                                                                        if v {
                                                                                            if !n.push.server_games.contains(&game) {
                                                                                                n.push.server_games.push(game);
                                                                                            }
                                                                                        } else if n.push.server_games.len() > 1 {
                                                                                            n.push.server_games.retain(|g| *g != game);
                                                                                        }
                                                                                    });
                                                                                    sync_server_push(notif_saved.peek().push.clone(), false);
                                                                                },
                                                                            }
                                                                            span { "{game.label()}" }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }

                                                div { class: "flex flex-wrap items-center justify-between gap-3 border-t border-line px-4 py-3",
                                                    div { class: "flex flex-wrap items-center gap-2",
                                                        button {
                                                            r#type: "button",
                                                            class: "btn-steel btn-sm",
                                                            disabled: !can_test_push,
                                                            onclick: move |_| {
                                                                let Some(draft) = commit_push_endpoint(false) else {
                                                                    return;
                                                                };
                                                                if !draft.is_endpoint_configured() {
                                                                    push_topic_error.set(Some("Enter or generate an ntfy topic first.".to_owned()));
                                                                    return;
                                                                }
                                                                let seq = push_test_seq.peek().wrapping_add(1);
                                                                push_test_seq.set(seq);
                                                                push_test_is_server.set(false);
                                                                push_test_busy.set(true);
                                                                if let Some(bus) = notif_bus {
                                                                    bus.set_push_sync_status(None);
                                                                }
                                                                spawn(async move {
                                                                    let res = send_desktop_test_push(&draft).await;
                                                                    if *push_test_seq.peek() == seq {
                                                                        push_test_busy.set(false);
                                                                        if let Some(bus) = notif_bus {
                                                                            bus.set_push_sync_status(Some(match res {
                                                                                Ok(msg) => (true, msg),
                                                                                Err(err) => (false, err),
                                                                            }));
                                                                        }
                                                                    }
                                                                });
                                                            },
                                                            Glyph { kind: GlyphKind::Bell, size: 12 }
                                                            span { "Test Desktop" }
                                                        }
                                                        if has_server_auth {
                                                            button {
                                                                r#type: "button",
                                                                class: "btn-ghost btn-sm",
                                                                disabled: !can_test_push,
                                                                title: "Send a test ntfy push from the Avarum server",
                                                                onclick: move |_| {
                                                                    let Some(api) = notif_bus
                                                                        .and_then(|bus| bus.api_client())
                                                                        .filter(ApiClient::is_authenticated)
                                                                    else {
                                                                        return;
                                                                    };
                                                                    let Some(draft) = commit_push_endpoint(false) else {
                                                                        return;
                                                                    };
                                                                    if !draft.is_endpoint_configured() {
                                                                        push_topic_error.set(Some("Enter or generate an ntfy topic first.".to_owned()));
                                                                        return;
                                                                    }
                                                                    let seq = push_test_seq.peek().wrapping_add(1);
                                                                    push_test_seq.set(seq);
                                                                    push_test_is_server.set(true);
                                                                    push_test_busy.set(true);
                                                                    if let Some(bus) = notif_bus {
                                                                        bus.set_push_sync_status(None);
                                                                    }
                                                                    let req = TestPushRequest {
                                                                        provider: PushProviderKind::Ntfy,
                                                                        base_url: Some(draft.ntfy_base_url),
                                                                        topic: Some(draft.ntfy_topic),
                                                                        token: (!draft.ntfy_token.trim().is_empty()).then_some(draft.ntfy_token),
                                                                    };
                                                                    spawn(async move {
                                                                        let outcome = match api.test_server_push(&req).await {
                                                                            Ok(resp) => (resp.ok, resp.message),
                                                                            Err(err) => (false, err.user_message()),
                                                                        };
                                                                        if *push_test_seq.peek() == seq {
                                                                            push_test_busy.set(false);
                                                                            push_test_is_server.set(false);
                                                                            if let Some(bus) = notif_bus
                                                                                && bus.peek_api_client().as_ref() == Some(&api)
                                                                            {
                                                                                bus.set_push_sync_status(Some(outcome));
                                                                            }
                                                                        }
                                                                    });
                                                                },
                                                                Glyph { kind: GlyphKind::Shock, size: 12 }
                                                                span { "Test Server" }
                                                            }
                                                        }
                                                    }
                                                    if let Some((ok, msg)) = push_status_now {
                                                        span {
                                                            class: if ok {
                                                                "font-nums text-xs text-profit"
                                                            } else {
                                                                "font-nums text-xs text-danger-text"
                                                            },
                                                            "{msg}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }

                                    // Categories routing table
                                    div { class: "space-y-2",
                                        span { class: "label-sc block px-0.5", "Categories" }
                                        div { class: "well overflow-hidden",
                                            table { class: "w-full border-collapse text-left",
                                                thead {
                                                    tr { class: "border-b border-line bg-raised",
                                                        th { class: "label-sc px-3 py-2 font-medium", "Category" }
                                                        th { class: "label-sc w-20 px-2 py-2 text-center font-medium", "Enabled" }
                                                        th { class: "label-sc w-20 px-2 py-2 text-center font-medium", "HUD" }
                                                        th { class: "label-sc w-20 px-2 py-2 text-center font-medium", "Sound" }
                                                        th { class: "label-sc w-20 px-2 py-2 text-center font-medium", "Push" }
                                                    }
                                                }
                                                tbody { class: "divide-y divide-hairline-row",
                                                    for cat in visible_notification_categories(
                                                        notif_bus.is_some_and(|bus| bus.is_server_authenticated()),
                                                    ) {
                                                        {
                                                            let prefs = notif_cur.category_prefs(cat);
                                                            let sound_on = notif_cur.sound_enabled;
                                                            let push_on = notif_cur.push.enabled;
                                                            rsx! {
                                                                tr { key: "{cat.label()}", class: "h-9",
                                                                    td { class: "font-nums px-3 text-sm text-body", "{cat.label()}" }
                                                                    td { class: "px-2 text-center",
                                                                        Checkbox {
                                                                            checked: prefs.enabled,
                                                                            aria_label: Some(format!("Enable {} notifications", cat.label())),
                                                                            onchange: move |v| {
                                                                                commit_notif(&|n| {
                                                                                    let mut next = n.category_prefs(cat);
                                                                                    next.enabled = v;
                                                                                    n.set_category_prefs(cat, next);
                                                                                });
                                                                            },
                                                                        }
                                                                    }
                                                                    td { class: "px-2 text-center",
                                                                        Checkbox {
                                                                            checked: prefs.hud,
                                                                            disabled: !prefs.enabled,
                                                                            aria_label: Some(format!("Show {} on in-game HUD", cat.label())),
                                                                            onchange: move |v| {
                                                                                commit_notif(&|n| {
                                                                                    let mut next = n.category_prefs(cat);
                                                                                    next.hud = v;
                                                                                    n.set_category_prefs(cat, next);
                                                                                });
                                                                            },
                                                                        }
                                                                    }
                                                                    td { class: "px-2 text-center",
                                                                        Checkbox {
                                                                            checked: prefs.sound,
                                                                            disabled: !prefs.enabled || !sound_on,
                                                                            aria_label: Some(format!("Play sound for {}", cat.label())),
                                                                            onchange: move |v| {
                                                                                commit_notif(&|n| {
                                                                                    let mut next = n.category_prefs(cat);
                                                                                    next.sound = v;
                                                                                    n.set_category_prefs(cat, next);
                                                                                });
                                                                            },
                                                                        }
                                                                    }
                                                                    td { class: "px-2 text-center",
                                                                        Checkbox {
                                                                            checked: prefs.push,
                                                                            disabled: !prefs.enabled || !push_on,
                                                                            aria_label: Some(format!("Send mobile push for {}", cat.label())),
                                                                            onchange: move |v| {
                                                                                commit_notif(&|n| {
                                                                                    let mut next = n.category_prefs(cat);
                                                                                    next.push = v;
                                                                                    n.set_category_prefs(cat, next);
                                                                                });
                                                                            },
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

                                // Right utility rail: 16:9 HUD Anchor Map + Test Alerts
                                aside { class: "space-y-4",
                                    div { class: "well space-y-2.5 p-3.5",
                                        div { class: "flex items-center justify-between gap-2",
                                            span { class: "label-sc", "HUD Anchor" }
                                            if let Some(ref custom) = notif_cur.hud_custom_position {
                                                span {
                                                    class: "nums text-xs text-value",
                                                    title: "{hud_custom_position_tooltip(custom)}",
                                                    "Custom · {custom.x_pct()}%, {custom.y_pct()}%"
                                                }
                                            } else {
                                                span { class: "font-nums text-xs text-value",
                                                    "{notif_cur.hud_corner.label()}"
                                                }
                                            }
                                        }
                                        div {
                                            class: "hud-monitor",
                                            role: "group",
                                            aria_label: "HUD screen position",
                                            for (idx, slot) in HudCorner::GRID_SLOTS.into_iter().enumerate() {
                                                if let Some(corner) = slot {
                                                    button {
                                                        key: "{idx}",
                                                        r#type: "button",
                                                        class: "hud-slot",
                                                        aria_pressed: (notif_cur.hud_custom_position.is_none() && notif_cur.hud_corner == corner).to_string(),
                                                        aria_label: "{corner.label()}",
                                                        title: "{corner.label()}",
                                                        onclick: move |_| commit_notif(&|n| {
                                                            n.hud_corner = corner;
                                                            n.hud_custom_position = None;
                                                        }),
                                                        "{hud_corner_short_label(corner)}"
                                                    }
                                                } else {
                                                    div {
                                                        key: "{idx}",
                                                        class: "hud-spacer",
                                                        "aria-hidden": "true",
                                                        "·"
                                                    }
                                                }
                                            }
                                            if let Some(ref custom) = notif_cur.hud_custom_position {
                                                div {
                                                    class: "hud-custom-layer",
                                                    "aria-hidden": "true",
                                                    style: "{hud_custom_marker_style(custom)}",
                                                    span { class: "hud-custom-track",
                                                        span { class: "hud-custom-marker" }
                                                    }
                                                }
                                            }
                                        }
                                        div { class: "flex items-center gap-2",
                                            button {
                                                r#type: "button",
                                                class: if repositioning_hud { "btn-bronze btn-sm flex-1" } else { "btn-steel btn-sm flex-1" },
                                                aria_pressed: repositioning_hud.to_string(),
                                                title: if repositioning_hud {
                                                    "Finish repositioning floating HUD"
                                                } else {
                                                    "Show draggable HUD handle to place anywhere"
                                                },
                                                onclick: move |_| {
                                                    if let Some(bus) = notif_bus {
                                                        bus.set_hud_reposition_mode(!bus.is_repositioning_hud());
                                                    }
                                                },
                                                Glyph {
                                                    kind: if repositioning_hud { GlyphKind::Check } else { GlyphKind::Move },
                                                    size: 13,
                                                }
                                                span {
                                                    if repositioning_hud { "Done" } else { "Move HUD" }
                                                }
                                            }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm shrink-0",
                                                disabled: !notif_cur.has_custom_or_non_default_hud_position(),
                                                title: "Reset HUD position to Mid Left",
                                                onclick: move |_| commit_notif(&NotificationConfig::reset_hud_position),
                                                Glyph { kind: GlyphKind::Refresh, size: 12 }
                                                span { "Reset" }
                                            }
                                        }
                                    }

                                    div { class: "well space-y-2 p-3.5",
                                        span { class: "label-sc block pb-1", "Test Alerts" }
                                        button {
                                            r#type: "button",
                                            class: "btn-steel w-full",
                                            onclick: move |_| {
                                                ontest_notification.call(
                                                    NotificationTestTrigger::HudClickThrough(
                                                        make_preview_overrides(),
                                                    ),
                                                );
                                            },
                                            Glyph { kind: GlyphKind::Bell, size: 13 }
                                            span { "Test Click-Through HUD" }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-steel w-full",
                                            onclick: move |_| {
                                                ontest_notification.call(
                                                    NotificationTestTrigger::HudInteractive(
                                                        make_preview_overrides(),
                                                    ),
                                                );
                                            },
                                            Glyph { kind: GlyphKind::Shock, size: 13 }
                                            span { "Test Interactive HUD" }
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost w-full",
                                            onclick: move |_| {
                                                ontest_notification.call(
                                                    NotificationTestTrigger::InApp(
                                                        make_preview_overrides(),
                                                    ),
                                                );
                                            },
                                            "Test In-App Toast"
                                        }
                                        button {
                                            r#type: "button",
                                            class: "btn-ghost w-full",
                                            disabled: !notif_cur.sound_enabled || notif_volume() == 0,
                                            onclick: move |_| {
                                                ontest_notification.call(
                                                    NotificationTestTrigger::Tone {
                                                        preset: TonePreset::Chime,
                                                        volume_pct: notif_volume().min(100),
                                                    },
                                                );
                                            },
                                            Glyph { kind: GlyphKind::Volume, size: 13 }
                                            span { "Test Tone" }
                                        }
                                    }
                                }
                            }
                        },

                        SettingsTab::About => rsx! {
                            AboutLicensesPanel {}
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

    #[test]
    fn formats_recorded_hotkeys_and_ignores_bare_modifiers() {
        assert_eq!(
            format_recorded_hotkey(Modifiers::CONTROL, Code::ControlLeft),
            None
        );
        assert_eq!(
            format_recorded_hotkey(Modifiers::CONTROL | Modifiers::META, Code::F5),
            None
        );
        assert_eq!(format_recorded_hotkey(Modifiers::META, Code::KeyD), None);
        assert_eq!(
            format_recorded_hotkey(Modifiers::CONTROL, Code::KeyD),
            Some("Ctrl+D".to_owned())
        );
        assert_eq!(
            format_recorded_hotkey(Modifiers::CONTROL | Modifiers::SHIFT, Code::Digit1),
            Some("Ctrl+Shift+1".to_owned())
        );
        assert_eq!(
            format_recorded_hotkey(
                Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT,
                Code::F5
            ),
            Some("Ctrl+Alt+Shift+F5".to_owned())
        );
        assert_eq!(
            format_recorded_hotkey(Modifiers::empty(), Code::F4),
            Some("F4".to_owned())
        );
        assert_eq!(
            format_recorded_hotkey(Modifiers::CONTROL, Code::Space),
            None
        );
        for chord in ["Ctrl+D", "Ctrl+Shift+1", "Ctrl+Alt+Shift+F5", "F4"] {
            assert!(
                parse_hotkey_chord(chord).is_ok(),
                "expected recorded chord {chord} to parse"
            );
        }
    }

    #[test]
    fn classify_recorded_hotkey_surfaces_plain_errors_for_invalid_keys() {
        assert_eq!(
            classify_recorded_hotkey(Modifiers::CONTROL, Code::ControlLeft),
            Ok(None)
        );
        assert_eq!(
            classify_recorded_hotkey(Modifiers::ALT, Code::AltRight),
            Ok(None)
        );
        assert_eq!(
            classify_recorded_hotkey(Modifiers::SHIFT, Code::ShiftLeft),
            Ok(None)
        );
        assert_eq!(
            classify_recorded_hotkey(Modifiers::CONTROL, Code::KeyD),
            Ok(Some("Ctrl+D".to_owned()))
        );
        assert_eq!(
            classify_recorded_hotkey(Modifiers::empty(), Code::F5),
            Ok(Some("F5".to_owned()))
        );
        assert_eq!(
            classify_recorded_hotkey(Modifiers::empty(), Code::F6),
            Ok(Some("F6".to_owned()))
        );
        let meta_err = classify_recorded_hotkey(Modifiers::META, Code::KeyD).unwrap_err();
        assert!(meta_err.contains("Windows key"));
        let bare_meta_err = classify_recorded_hotkey(Modifiers::META, Code::MetaLeft).unwrap_err();
        assert!(bare_meta_err.contains("Windows key"));
        let space_err = classify_recorded_hotkey(Modifiers::CONTROL, Code::Space).unwrap_err();
        assert!(space_err.contains("Unsupported hotkey key"));
        let bare_letter_err = classify_recorded_hotkey(Modifiers::empty(), Code::KeyD).unwrap_err();
        assert!(bare_letter_err.contains("Ctrl, Alt, or Shift"));
        let copy_err = classify_recorded_hotkey(Modifiers::CONTROL, Code::KeyC).unwrap_err();
        assert!(copy_err.contains("Ctrl+C"));
    }

    #[test]
    fn settings_tabs_cycle_cleanly_in_both_directions() {
        assert_eq!(SettingsTab::default(), SettingsTab::Connection);
        assert_eq!(SettingsTab::Connection.prev(), SettingsTab::About);
        assert_eq!(SettingsTab::About.next(), SettingsTab::Connection);
        let mut keys = std::collections::HashSet::new();
        let mut labels = std::collections::HashSet::new();
        for (idx, tab) in SettingsTab::ALL.iter().enumerate() {
            let expected_next = SettingsTab::ALL[(idx + 1) % SettingsTab::ALL.len()];
            let expected_prev =
                SettingsTab::ALL[(idx + SettingsTab::ALL.len() - 1) % SettingsTab::ALL.len()];
            assert_eq!(tab.next(), expected_next);
            assert_eq!(tab.prev(), expected_prev);
            assert_ne!(tab.key(), "");
            assert_ne!(tab.label(), "");
            assert!(keys.insert(tab.key()), "duplicate tab key {}", tab.key());
            assert!(
                labels.insert(tab.label()),
                "duplicate tab label {}",
                tab.label()
            );
        }
    }

    #[test]
    fn hud_corner_short_labels_are_unique_two_letter_codes() {
        let mut seen = std::collections::HashSet::new();
        for corner in HudCorner::ALL {
            let code = hud_corner_short_label(corner);
            assert_eq!(code.len(), 2);
            assert!(seen.insert(code), "duplicate short code {code}");
        }
    }

    #[test]
    fn hud_custom_marker_style_and_tooltip_format_bounds_and_metadata() {
        let pos = HudCustomPosition {
            x: 0.184,
            y: 0.862,
            grow_upward: true,
            monitor_name: Some("\\\\.\\DISPLAY2".to_owned()),
            monitor_origin: Some((-1920, 0)),
        };
        assert_eq!(hud_custom_marker_style(&pos), "--hud-x: 18%; --hud-y: 86%;");
        let tip = hud_custom_position_tooltip(&pos);
        assert!(tip.contains("18%, 86%"));
        assert!(tip.contains("\\\\.\\DISPLAY2"));
        assert!(tip.contains("upward"));

        let unnamed = HudCustomPosition {
            x: 0.0,
            y: 0.25,
            grow_upward: false,
            monitor_name: None,
            monitor_origin: None,
        };
        let unnamed_tip = hud_custom_position_tooltip(&unnamed);
        assert!(unnamed_tip.contains("0%, 25%"));
        assert!(unnamed_tip.contains("downward"));
        assert!(!unnamed_tip.contains(" on "));
    }

    #[test]
    fn hotkey_validators_apply_defaults_and_detect_active_conflicts() {
        assert_eq!(
            validate_price_check_hotkey("  ", true, "F5", true, "Alt+R").unwrap(),
            DEFAULT_PRICE_CHECK_HOTKEY
        );
        assert!(validate_price_check_hotkey("  ", true, "Ctrl+D", true, "Alt+R").is_err());
        assert!(validate_price_check_hotkey("Alt+R", true, "F5", true, "Alt+R").is_err());
        assert!(
            validate_price_check_hotkey("alt + ctrl + r", true, "F5", true, "Ctrl+Alt+R").is_err()
        );
        assert!(validate_price_check_hotkey("F5", true, "F5", true, "Alt+R").is_err());
        assert!(validate_price_check_hotkey("Alt+R", true, "F5", false, "Alt+R").is_ok());
        assert!(validate_price_check_hotkey("Ctrl+C", true, "F5", true, "Alt+R").is_err());
        assert!(validate_price_check_hotkey("NotAKey", true, "F5", true, "Alt+R").is_err());

        assert_eq!(
            validate_hideout_hotkey("   ", true, "Ctrl+D", true, "Alt+R").unwrap(),
            ""
        );
        assert!(validate_hideout_hotkey("Ctrl+D", true, "Ctrl+D", true, "Alt+R").is_err());
        assert!(validate_hideout_hotkey("Alt+R", false, "Ctrl+D", true, "Alt+R").is_err());
        assert!(validate_hideout_hotkey("Ctrl+C", true, "Ctrl+D", true, "Alt+R").is_err());
        assert_eq!(
            validate_hideout_hotkey(" F6 ", true, "Ctrl+D", true, "Alt+R").unwrap(),
            "F6"
        );

        assert_eq!(
            validate_remnant_hotkey("", true, true, "Ctrl+D", "F5").unwrap(),
            DEFAULT_REMNANT_HOTKEY
        );
        assert!(validate_remnant_hotkey(" ", true, true, "Ctrl+D", "Alt+R").is_err());
        assert!(validate_remnant_hotkey("Ctrl+D", true, true, "Ctrl+D", "F5").is_err());
        assert!(validate_remnant_hotkey("F5", true, true, "Ctrl+D", "F5").is_err());
        assert!(validate_remnant_hotkey("Ctrl+D", true, false, "Ctrl+D", "F5").is_ok());
        assert!(validate_remnant_hotkey("Ctrl+C", true, true, "Ctrl+D", "F5").is_err());
    }

    #[test]
    fn numeric_validators_enforce_roll_tolerance_and_scan_region_bounds() {
        assert_eq!(validate_roll_tolerance("50").unwrap(), 50);
        assert_eq!(validate_roll_tolerance(" 80 ").unwrap(), 80);
        assert_eq!(validate_roll_tolerance("100").unwrap(), 100);
        assert!(validate_roll_tolerance("49").is_err());
        assert!(validate_roll_tolerance("101").is_err());
        assert!(validate_roll_tolerance("abc").is_err());

        let frac = validate_scan_region("20", "15", "60", "70").unwrap();
        assert_eq!(frac.to_percentages(), (20, 15, 60, 70));
        assert!(validate_scan_region("0", "0", "10", "10").is_ok());
        assert!(validate_scan_region("0", "0", "9", "10").is_err());
        assert!(validate_scan_region("0", "0", "10", "9").is_err());
        assert!(validate_scan_region("abc", "15", "60", "70").is_err());
        assert!(validate_scan_region("80", "15", "40", "70").is_err());
        assert!(validate_scan_region("10", "51", "20", "50").is_err());
    }

    #[test]
    fn validate_connection_fields_reports_all_errors_simultaneously_and_focuses_first() {
        let all_bad =
            validate_connection_fields("not-a-url", "bad\ntoken", "bad cookie with spaces", true);
        assert!(all_bad.url_error.is_some());
        assert!(all_bad.token_error.is_some());
        assert!(all_bad.session_error.is_some());
        assert_eq!(
            all_bad.first_invalid_field_id(),
            Some("settings-server-url")
        );

        let token_and_session_bad = validate_connection_fields(
            "https://avarum.invalid/",
            "bad\x07token",
            "bad cookie",
            true,
        );
        assert_eq!(
            token_and_session_bad.server_url.as_deref(),
            Some("https://avarum.invalid")
        );
        assert!(token_and_session_bad.url_error.is_none());
        assert!(token_and_session_bad.token_error.is_some());
        assert!(token_and_session_bad.session_error.is_some());
        assert_eq!(
            token_and_session_bad.first_invalid_field_id(),
            Some("settings-api-token")
        );

        let session_only_bad =
            validate_connection_fields("https://avarum.invalid", "valid-token", "bad cookie", true);
        assert!(session_only_bad.url_error.is_none());
        assert!(session_only_bad.token_error.is_none());
        assert!(session_only_bad.session_error.is_some());
        assert_eq!(
            session_only_bad.first_invalid_field_id(),
            Some("settings-poesessid")
        );

        let test_probe = validate_connection_fields("ftp://bad", "bad\ntoken", "bad cookie", false);
        assert!(test_probe.url_error.is_some());
        assert!(test_probe.token_error.is_some());
        assert!(test_probe.session_error.is_none());
        assert_eq!(
            test_probe.first_invalid_field_id(),
            Some("settings-server-url")
        );

        let valid_tokenless =
            validate_connection_fields("https://avarum.invalid/", "   ", "", true);
        assert_eq!(
            valid_tokenless.server_url.as_deref(),
            Some("https://avarum.invalid")
        );
        assert_eq!(valid_tokenless.api_token.as_deref(), Some(""));
        assert_eq!(valid_tokenless.poe_session_id.as_deref(), Some(""));
        assert_eq!(valid_tokenless.first_invalid_field_id(), None);

        let valid = validate_connection_fields("https://avarum.invalid/", "valid-token", "", true);
        assert_eq!(valid.server_url.as_deref(), Some("https://avarum.invalid"));
        assert_eq!(valid.api_token.as_deref(), Some("valid-token"));
        assert_eq!(valid.poe_session_id.as_deref(), Some(""));
        assert_eq!(valid.first_invalid_field_id(), None);
    }

    #[test]
    fn can_save_connection_allows_explicit_save_on_clean_default_config() {
        // Configured, clean, no explicit save needed -> disabled.
        assert!(!can_save_connection(true, false, false));
        // Corrupt config startup fallback (configured default URL, clean inputs, explicit save required) -> enabled.
        assert!(can_save_connection(true, false, true));
        // Dirty form -> enabled.
        assert!(can_save_connection(true, true, false));
        // Unconfigured (e.g. empty server_url) -> enabled.
        assert!(can_save_connection(false, false, false));
    }

    #[test]
    fn server_url_differs_from_default_ignores_surrounding_whitespace() {
        assert!(!server_url_differs_from_default(DEFAULT_SERVER_URL));
        assert!(!server_url_differs_from_default(&format!(
            "  {DEFAULT_SERVER_URL}  "
        )));
        assert!(server_url_differs_from_default(""));
        assert!(server_url_differs_from_default("http://127.0.0.1:4000"));
        assert!(server_url_differs_from_default(
            "https://custom.avarum.invalid"
        ));
    }

    #[test]
    fn scan_region_invalid_fields_pinpoints_offending_bounds() {
        assert_eq!(
            scan_region_invalid_fields("10", "10", "50", "50", None),
            [false, false, false, false]
        );
        let err_parse_x = validate_scan_region("abc", "10", "50", "50").unwrap_err();
        assert_eq!(
            scan_region_invalid_fields("abc", "10", "50", "50", Some(&err_parse_x)),
            [true, false, false, false]
        );
        let err_parse_y = validate_scan_region("10", "120", "50", "50").unwrap_err();
        assert_eq!(
            scan_region_invalid_fields("10", "120", "50", "50", Some(&err_parse_y)),
            [false, true, false, false]
        );
        // Real 10% minimum width/height check must pinpoint only the <10% field(s)
        let err_min_w = validate_scan_region("10", "10", "5", "50").unwrap_err();
        assert_eq!(
            scan_region_invalid_fields("10", "10", "5", "50", Some(&err_min_w)),
            [false, false, true, false]
        );
        // Precedence: <10% width fires before top+height > 100%
        let err_min_before_sum = validate_scan_region("10", "10", "5", "95").unwrap_err();
        assert_eq!(
            scan_region_invalid_fields("10", "10", "5", "95", Some(&err_min_before_sum)),
            [false, false, true, false]
        );
        let err_horiz = validate_scan_region("70", "10", "50", "50").unwrap_err();
        assert_eq!(
            scan_region_invalid_fields("70", "10", "50", "50", Some(&err_horiz)),
            [true, false, true, false]
        );
        let err_vert = validate_scan_region("10", "70", "50", "50").unwrap_err();
        assert_eq!(
            scan_region_invalid_fields("10", "70", "50", "50", Some(&err_vert)),
            [false, true, false, true]
        );
    }

    #[test]
    fn visible_notification_categories_hides_bosses_when_logged_out() {
        let logged_out: Vec<NotificationCategory> =
            visible_notification_categories(false).collect();
        assert!(!logged_out.contains(&NotificationCategory::Bosses));
        assert_eq!(logged_out.len(), NotificationCategory::ALL.len() - 1);

        let logged_in: Vec<NotificationCategory> = visible_notification_categories(true).collect();
        assert_eq!(logged_in.as_slice(), NotificationCategory::ALL.as_slice());
    }
}

//! Custom frameless desktop window chrome: title bar, focus-aware 1px border,
//! native DWM shadow setup, and edge/corner resize handles.

use std::time::{Duration, Instant};

use avarum_core::Game;
use dioxus::desktop::tao::event::Event;
#[cfg(target_os = "windows")]
use dioxus::desktop::tao::platform::windows::WindowBuilderExtWindows;
use dioxus::desktop::tao::window::{ResizeDirection, Theme};
use dioxus::desktop::{
    Config as DesktopConfig, LogicalSize, WindowBuilder, WindowEvent, use_window,
    use_wry_event_handler,
};
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;

use crate::format::LeagueGroup;
use crate::ui::glyphs::{Glyph, GlyphKind, WordmarkDiamonds};

/// Default window width in logical pixels.
pub const DEFAULT_WINDOW_WIDTH: f64 = 1280.0;
/// Default window height in logical pixels.
pub const DEFAULT_WINDOW_HEIGHT: f64 = 820.0;
/// Minimum window width in logical pixels.
pub const MIN_WINDOW_WIDTH: f64 = 640.0;
/// Minimum window height in logical pixels.
pub const MIN_WINDOW_HEIGHT: f64 = 480.0;

/// Shared Windows WebView2 additional browser arguments applied identically to
/// every window (`main`, price-check overlay, comparison drawer, notification
/// HUD, and Remnant overlay) so every window sharing the default WebView2 User
/// Data Folder matches without `ERROR_INVALID_STATE` (`0x8007139F`), while
/// keeping `wry`'s default Edge OOUI/SmartScreen flags alongside Web Audio
/// autoplay.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const WINDOWS_WEBVIEW_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required";

/// Strict Content Security Policy injected into every WebView2 window `<head>`.
///
/// Permits Dioxus's local module bootstrap, `document::eval` (`new AsyncFunction`),
/// inline stylesheet/style attributes, base64-inlined fonts, HTTPS (and loopback
/// dev-server) item icons, and Dioxus's local loopback DOM-edit WebSocket
/// (`ws://127.0.0.1:*`), while blocking remote scripts, remote `fetch`/WebSocket
/// origins, iframes, plugins, and cleartext remote assets.
pub const WEBVIEW_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline' 'unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https: http://127.0.0.1:* http://localhost:* http://[::1]:*; font-src 'self' data:; connect-src 'self' ws://127.0.0.1:* ws://localhost:*; media-src 'self' data:; object-src 'none'; base-uri 'self'; form-action 'self'; frame-src 'none'";

/// Defense-in-depth window-level `keydown` capture guard preventing browser
/// navigation, reload, print, find, save, and view-source shortcuts across all
/// windows and platforms (reinforcing WebView2's native
/// `SetAreBrowserAcceleratorKeysEnabled(false)` setting). Respects Settings
/// hotkey recording (`window.__poeHotkeyRecording`) and leaves in-app shortcuts
/// (`Alt+Left`/`Alt+Right`, `Ctrl+K`, `Ctrl+Enter`, and standard clipboard/edit
/// chords) untouched.
fn browser_shortcut_guard_script(block_devtools: bool) -> &'static str {
    if block_devtools {
        concat!(
            "(function(){window.addEventListener(\"keydown\",function(e){",
            "if(window.__poeHotkeyRecording||e.isComposing)return;",
            "var k=typeof e.key===\"string\"?e.key.toLowerCase():\"\";",
            "if(!e.altKey&&(k===\"f5\"||k===\"f3\"||k===\"f7\"||k===\"f12\")){e.preventDefault();return;}",
            "if((e.ctrlKey||e.metaKey)&&!e.altKey){",
            "if(k===\"r\"||k===\"p\"||k===\"f\"||k===\"g\"||k===\"u\"||k===\"s\"||k===\"o\"){e.preventDefault();return;}",
            "if(e.shiftKey&&(k===\"i\"||k===\"j\"||k===\"c\")){e.preventDefault();return;}",
            "}},true);})();",
        )
    } else {
        concat!(
            "(function(){window.addEventListener(\"keydown\",function(e){",
            "if(window.__poeHotkeyRecording||e.isComposing)return;",
            "var k=typeof e.key===\"string\"?e.key.toLowerCase():\"\";",
            "if(!e.altKey&&(k===\"f5\"||k===\"f3\"||k===\"f7\")){e.preventDefault();return;}",
            "if((e.ctrlKey||e.metaKey)&&!e.altKey){",
            "if(k===\"r\"||k===\"p\"||k===\"f\"||k===\"g\"||k===\"u\"||k===\"s\"||k===\"o\"){e.preventDefault();return;}",
            "}},true);})();",
        )
    }
}

/// Wraps an embedded stylesheet in a `<head>` snippet with a responsive
/// viewport meta tag, [`WEBVIEW_CSP`], and a browser-shortcut capture guard so
/// every WebView2 window shares consistent DPI scaling and security boundaries.
pub fn custom_head_html(stylesheet: &str) -> String {
    let shortcut_guard = browser_shortcut_guard_script(!cfg!(debug_assertions));
    format!(
        r#"<meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="{WEBVIEW_CSP}"><script>{shortcut_guard}</script><style>{stylesheet}</style>"#
    )
}

/// Applies shared WebView2 security hardening to a Dioxus [`DesktopConfig`]:
/// - Sets `disable_context_menu` in release builds, which in `dioxus-desktop`
///   both suppresses the native context menu and omits `wry`'s `with_devtools(true)`
///   call so `DevTools` remain disabled outside debug builds.
/// - Relies on `dioxus-desktop`'s Windows WebView2 builder calling
///   `wry::WebViewBuilderExtWindows::with_browser_accelerator_keys(false)`
///   (`ICoreWebView2Settings3::SetAreBrowserAcceleratorKeysEnabled(false)`) on
///   every window, paired with the capture-phase shortcut guard injected by
///   [`custom_head_html`].
/// - Installs a deny-all fallback navigation handler rejecting custom-scheme,
///   `file://`, and `data:` navigations (note `dioxus-desktop` handles its own
///   `dioxus://` asset origin and external `http(s)://`/`mailto:` links before
///   invoking this fallback).
pub fn harden_desktop_config(cfg: DesktopConfig) -> DesktopConfig {
    cfg.with_disable_context_menu(!cfg!(debug_assertions))
        .with_navigation_handler(|_| false)
}

const DOUBLE_CLICK_MAX_GAP: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_MAX_DISTANCE: f64 = 6.0;

/// Builds the frameless `tao` [`WindowBuilder`] configured for dark-mode custom
/// chrome while keeping native Windows DWM drop shadow and Aero Snap intact.
pub fn build_window_builder() -> WindowBuilder {
    let builder = WindowBuilder::new()
        .with_title("Avarum")
        .with_window_icon(crate::app_icon::window_icon())
        .with_inner_size(LogicalSize::new(
            DEFAULT_WINDOW_WIDTH,
            DEFAULT_WINDOW_HEIGHT,
        ))
        .with_min_inner_size(LogicalSize::new(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT))
        .with_decorations(false)
        .with_resizable(true)
        .with_theme(Some(Theme::Dark));

    #[cfg(target_os = "windows")]
    let builder = builder
        .with_taskbar_icon(crate::app_icon::taskbar_icon())
        .with_undecorated_shadow(true);

    builder
}

/// Snapshot of the native window's maximized and focus states for frame and
/// title bar rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFrameState {
    /// Whether the native window is currently maximized.
    pub maximized: bool,
    /// Whether the native window currently holds OS focus.
    pub focused: bool,
}

/// Reactive window chrome state synchronized with native OS window events.
#[derive(Clone, Copy)]
pub struct WindowChromeState {
    /// Whether the native window is currently maximized.
    pub maximized: Signal<bool>,
    /// Whether the native window currently holds OS focus.
    pub focused: Signal<bool>,
}

impl WindowChromeState {
    /// Reads the current maximized and focus states as a [`WindowFrameState`].
    pub fn snapshot(self) -> WindowFrameState {
        WindowFrameState {
            maximized: (self.maximized)(),
            focused: (self.focused)(),
        }
    }
}

/// Subscribes to native window resize/move/focus events and keeps reactive
/// maximized and focus signals in sync.
pub fn use_window_chrome() -> WindowChromeState {
    let desktop = use_window();
    let mut maximized = use_signal(|| desktop.is_maximized());

    // On Windows WebView2, wry forwards focus to the child WebView2 HWND,
    // which causes tao's outer HWND to receive WM_KILLFOCUS and report
    // `is_focused() == false` while the app is active. Drive focus from DOM
    // `document.hasFocus()` + window focus/blur events on Windows instead.
    #[cfg(target_os = "windows")]
    let mut focused = use_signal(|| true);
    #[cfg(not(target_os = "windows"))]
    let mut focused = use_signal(|| desktop.is_focused());

    #[cfg(target_os = "windows")]
    use_future(move || async move {
        let mut eval = dioxus::document::eval(
            r#"
            const send = (active) => dioxus.send(Boolean(active));
            send(document.hasFocus());
            window.addEventListener("focus", () => send(true));
            window.addEventListener("blur", () => send(false));
            await new Promise(() => {});
            "#,
        );
        while let Ok(is_focused) = eval.recv::<bool>().await {
            if *focused.peek() != is_focused {
                focused.set(is_focused);
            }
        }
    });

    let win = desktop.clone();
    use_wry_event_handler(move |event, _| {
        if let Event::WindowEvent {
            window_id, event, ..
        } = event
            && *window_id == win.id()
        {
            match event {
                WindowEvent::Resized(_)
                | WindowEvent::Moved(_)
                | WindowEvent::ScaleFactorChanged { .. } => {
                    let is_max = win.is_maximized();
                    if *maximized.peek() != is_max {
                        maximized.set(is_max);
                    }
                }
                #[cfg(not(target_os = "windows"))]
                WindowEvent::Focused(is_focused) if *focused.peek() != *is_focused => {
                    focused.set(*is_focused);
                }
                _ => {}
            }
        }
    });

    WindowChromeState { maximized, focused }
}

/// Returns the outer window frame classes for the current maximized and focus
/// states (translucent 1px alpha hairline when focused, dimmed when unfocused,
/// flush when maximized).
pub const fn window_frame_classes(state: WindowFrameState) -> &'static str {
    if state.maximized {
        "window-frame window-frame-max"
    } else if state.focused {
        "window-frame window-frame-focused"
    } else {
        "window-frame window-frame-unfocused"
    }
}

/// Detects an in-place title bar double-click from consecutive primary-button
/// `mousedown` screen coordinates, even when native `drag_window()` consumes
/// the intervening `mouseup` event on Windows WebView2.
fn is_titlebar_double_click(
    previous: Option<(Instant, (f64, f64))>,
    now: Instant,
    pos: (f64, f64),
) -> bool {
    let Some((prev_time, (prev_x, prev_y))) = previous else {
        return false;
    };
    let Some(elapsed) = now.checked_duration_since(prev_time) else {
        return false;
    };
    if elapsed > DOUBLE_CLICK_MAX_GAP {
        return false;
    }
    let dx = (pos.0 - prev_x).abs();
    let dy = (pos.1 - prev_y).abs();
    dx <= DOUBLE_CLICK_MAX_DISTANCE && dy <= DOUBLE_CLICK_MAX_DISTANCE
}

/// Consolidated 36px custom desktop title bar with sidebar toggle, wordmark,
/// interactive desktop Game/League context (`>= md`), narrow read-only context
/// (`< md`), drag region, quiet connection status, and Windows caption controls.
#[component]
pub fn TitleBar(
    collapsed: bool,
    mobile_menu_open: bool,
    can_back: bool,
    can_forward: bool,
    game: Game,
    league: Option<String>,
    league_groups: Vec<LeagueGroup>,
    connected: bool,
    conn_label: &'static str,
    conn_cls: &'static str,
    conn_tooltip: &'static str,
    window_state: WindowFrameState,
    on_toggle_sidebar_desktop: EventHandler<()>,
    on_toggle_sidebar_mobile: EventHandler<()>,
    on_back: EventHandler<()>,
    on_forward: EventHandler<()>,
    on_home: EventHandler<()>,
    on_select_game: EventHandler<Game>,
    on_select_league: EventHandler<String>,
    on_open_settings: EventHandler<()>,
    #[props(default = false)] quick_switcher_open: bool,
    #[props(default = None)] on_toggle_quick_switcher: Option<EventHandler<()>>,
    #[props(default = false)] notif_open: bool,
    #[props(default = false)] notif_has_unread: bool,
    #[props(default = false)] notif_dnd: bool,
    #[props(default = None)] on_toggle_notifications: Option<EventHandler<()>>,
    #[props(default = None)] on_close: Option<EventHandler<()>>,
    #[props(default = false)] onboarding_mode: bool,
) -> Element {
    let desktop = use_window();
    let mut last_drag_down = use_signal(|| Option::<(Instant, (f64, f64))>::None);
    let WindowFrameState { maximized, focused } = window_state;
    let leagues_empty = league_groups.is_empty();
    let league_ctx = try_use_context::<crate::ui::primitives::LeagueSwitchHandle>();
    let leagues_loading = league_ctx.is_some_and(|h| (h.loading)());
    let leagues_failed = league_ctx.is_some_and(|h| (h.error)().is_some());

    let desktop_for_drag = desktop.clone();
    let desktop_for_min = desktop.clone();
    let desktop_for_max = desktop.clone();
    let desktop_for_close = desktop;

    rsx! {
        header {
            class: "titlebar relative z-[var(--z-chrome)] flex h-9 min-w-0 shrink-0 select-none items-center overflow-hidden",
            "data-focused": focused.to_string(),
            "data-modal-exempt": "true",
            aria_label: "Application title bar",

            // Left interactive cluster: sidebar toggle (aligned to 56px collapsed rail) + history + wordmark
            div {
                class: "flex h-full shrink-0 items-center gap-1 pl-2 sm:gap-1.5 sm:pl-3",
                onmousedown: move |ev| ev.stop_propagation(),

                if onboarding_mode {
                    div { class: "titlebar-brand pointer-events-none",
                        WordmarkDiamonds {}
                        span { class: "titlebar-brand-text font-display text-[15px] leading-none tracking-wider",
                            "Avarum"
                        }
                    }
                } else {
                    // Mobile drawer toggle (< md)
                    button {
                        id: "mobile-nav-toggle",
                        r#type: "button",
                        class: "titlebar-action md:hidden",
                        title: if mobile_menu_open { "Close navigation" } else { "Open navigation" },
                        aria_label: if mobile_menu_open { "Close navigation" } else { "Open navigation" },
                        aria_expanded: mobile_menu_open.to_string(),
                        onclick: move |_| on_toggle_sidebar_mobile.call(()),
                        Glyph { kind: GlyphKind::Menu, size: 14 }
                    }

                    // Desktop sidebar collapse toggle (>= md)
                    button {
                        r#type: "button",
                        class: "titlebar-action hidden md:inline-flex",
                        title: if collapsed { "Expand sidebar" } else { "Collapse sidebar" },
                        aria_label: if collapsed { "Expand sidebar" } else { "Collapse sidebar" },
                        aria_expanded: (!collapsed).to_string(),
                        onclick: move |_| on_toggle_sidebar_desktop.call(()),
                        Glyph { kind: GlyphKind::Menu, size: 14 }
                    }

                    // Back / Forward tool history navigation
                    div {
                        class: "flex items-center gap-0.5",
                        role: "group",
                        aria_label: "Navigation history",
                        button {
                            r#type: "button",
                            class: "titlebar-action",
                            disabled: !can_back,
                            title: "Back (Alt+Left)",
                            aria_label: "Back",
                            onclick: move |_| on_back.call(()),
                            Glyph { kind: GlyphKind::ChevronLeft, size: 14 }
                        }
                        button {
                            r#type: "button",
                            class: "titlebar-action",
                            disabled: !can_forward,
                            title: "Forward (Alt+Right)",
                            aria_label: "Forward",
                            onclick: move |_| on_forward.call(()),
                            Glyph { kind: GlyphKind::ChevronRight, size: 14 }
                        }
                    }

                    // Wordmark (home -> Invest; shows emblem-only at md 768-1023px so TitleBar never clips)
                    button {
                        r#type: "button",
                        class: "titlebar-brand",
                        title: "Avarum — Invest",
                        aria_label: "Go to Invest",
                        onclick: move |_| on_home.call(()),
                        WordmarkDiamonds {}
                        span { class: "titlebar-brand-text hidden font-display text-[15px] leading-none tracking-wider sm:inline md:hidden lg:inline",
                            "Avarum"
                        }
                    }
                }
            }

            // Interactive desktop global context (>= md): Game switcher + League picker
            if !onboarding_mode {
            div {
                class: "hidden h-full shrink-0 items-center gap-2 pl-2 md:flex",
                onmousedown: move |ev| ev.stop_propagation(),

                span { class: "h-4 w-px shrink-0 bg-line-strong", "aria-hidden": "true" }

                div {
                    class: "seg seg-sm titlebar-seg",
                    role: "group",
                    aria_label: "Game",
                    for g in Game::ALL {
                        {
                            let active = game == g;
                            rsx! {
                                button {
                                    r#type: "button",
                                    class: "seg-btn whitespace-nowrap",
                                    aria_pressed: active.to_string(),
                                    onclick: move |_| on_select_game.call(g),
                                    "{g.label()}"
                                }
                            }
                        }
                    }
                }

                div { class: "relative",
                    select {
                        id: "titlebar-league",
                        class: "field field-select titlebar-select w-[128px] lg:w-[192px]",
                        aria_label: "League",
                        title: league.clone().unwrap_or_else(|| "Active league".to_owned()),
                        disabled: leagues_empty,
                        value: league.clone().unwrap_or_default(),
                        onchange: move |ev| {
                            let picked = ev.value();
                            if !picked.is_empty() {
                                on_select_league.call(picked);
                            }
                        },
                        if leagues_empty {
                            option { value: "",
                                if !connected {
                                    "Not connected"
                                } else if leagues_loading {
                                    "Loading leagues…"
                                } else if leagues_failed {
                                    "Failed to load"
                                } else {
                                    "No leagues"
                                }
                            }
                        } else {
                            for group in &league_groups {
                                optgroup { label: "{group.label}",
                                    for item in &group.leagues {
                                        option {
                                            value: "{item.name}",
                                            selected: league.as_deref() == Some(item.name.as_str()),
                                            "{item.name}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    span {
                        class: "pointer-events-none absolute top-1/2 right-2 -translate-y-1/2 text-faint",
                        "aria-hidden": "true",
                        Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                    }
                }
            }
            }

            // Center drag region + quiet read-only context below md (< 768px)
            div {
                class: "flex h-full min-w-0 flex-1 items-center px-1.5 sm:px-2.5",
                onmousedown: move |ev| {
                    if ev.trigger_button() != Some(MouseButton::Primary) {
                        return;
                    }
                    let now = Instant::now();
                    let screen = ev.screen_coordinates();
                    let pos = (screen.x, screen.y);
                    if is_titlebar_double_click(*last_drag_down.peek(), now, pos) {
                        last_drag_down.set(None);
                        desktop_for_drag.toggle_maximized();
                    } else {
                        last_drag_down.set(Some((now, pos)));
                        desktop_for_drag.drag();
                    }
                },

                if !onboarding_mode {
                    div {
                        class: "pointer-events-none hidden min-w-0 flex-1 items-center gap-2 min-[480px]:flex md:hidden",
                        span { class: "h-3.5 w-px shrink-0 bg-line-strong", "aria-hidden": "true" }
                        span { class: "label-sc shrink-0",
                            "{game.label()}"
                        }
                        if let Some(ref lg) = league {
                            span { class: "shrink-0 text-faint", "aria-hidden": "true", "·" }
                            span { class: "nums truncate text-xs text-body", "{lg}" }
                        }
                    }
                }
            }

            // Right-aligned quiet connection status and utility triggers
            div {
                class: "flex h-full shrink-0 items-center",
                onmousedown: move |ev| ev.stop_propagation(),

                if !onboarding_mode {
                button {
                    r#type: "button",
                    class: "titlebar-status font-nums mr-0.5 inline-flex px-1.5 sm:mr-1 sm:px-2 {conn_cls} hover:text-value",
                    title: "{conn_tooltip}",
                    aria_label: "{conn_tooltip}",
                    onclick: move |_| on_open_settings.call(()),
                    "{conn_label}"
                }
                }

                if !onboarding_mode && let Some(cb) = on_toggle_quick_switcher {
                    button {
                        r#type: "button",
                        class: "titlebar-jump mr-1",
                        title: "Quick switcher (Ctrl+K)",
                        aria_label: "Quick switcher (Ctrl+K)",
                        aria_pressed: quick_switcher_open.to_string(),
                        aria_keyshortcuts: "Control+K",
                        onclick: move |_| cb.call(()),
                        Glyph { kind: GlyphKind::Search, size: 13, class: "shrink-0".to_owned() }
                        span { class: "hidden font-nums text-xs lg:inline",
                            "Jump…"
                        }
                        kbd { class: "titlebar-jump-kbd hidden lg:inline-flex",
                            "Ctrl+K"
                        }
                    }
                }

                if !onboarding_mode && let Some(cb) = on_toggle_notifications {
                    {
                        let bell_cls = if notif_dnd {
                            "titlebar-action mr-1 text-faint"
                        } else if notif_has_unread && !notif_open {
                            "titlebar-action titlebar-notif-unread mr-1"
                        } else {
                            "titlebar-action mr-1"
                        };
                        let bell_title = if notif_dnd {
                            "Notifications (Do Not Disturb)"
                        } else if notif_has_unread {
                            "Notifications (unread)"
                        } else {
                            "Notifications"
                        };
                        rsx! {
                            button {
                                r#type: "button",
                                class: "{bell_cls}",
                                title: "{bell_title}",
                                aria_label: "{bell_title}",
                                aria_pressed: notif_open.to_string(),
                                onclick: move |_| cb.call(()),
                                Glyph {
                                    kind: if notif_dnd { GlyphKind::BellOff } else { GlyphKind::Bell },
                                    size: 14,
                                }
                            }
                        }
                    }
                }
            }

            // Windows caption controls
            div {
                class: "flex h-full shrink-0 items-stretch",
                role: "group",
                aria_label: "Window controls",
                onmousedown: move |ev| ev.stop_propagation(),

                button {
                    r#type: "button",
                    class: "titlebar-btn",
                    title: "Minimize",
                    aria_label: "Minimize window",
                    onclick: move |_| desktop_for_min.set_minimized(true),
                    Glyph { kind: GlyphKind::WindowMinimize, size: 12 }
                }
                button {
                    r#type: "button",
                    class: "titlebar-btn",
                    title: if maximized { "Restore" } else { "Maximize" },
                    aria_label: if maximized { "Restore window" } else { "Maximize window" },
                    onclick: move |_| desktop_for_max.toggle_maximized(),
                    Glyph {
                        kind: if maximized {
                            GlyphKind::WindowRestore
                        } else {
                            GlyphKind::WindowMaximize
                        },
                        size: 12,
                    }
                }
                button {
                    r#type: "button",
                    class: "titlebar-btn titlebar-btn-close",
                    title: "Close",
                    aria_label: "Close window",
                    onclick: move |_| {
                        if let Some(cb) = &on_close {
                            cb.call(());
                        } else {
                            desktop_for_close.close();
                        }
                    },
                    Glyph { kind: GlyphKind::Close, size: 12 }
                }
            }
        }
    }
}

/// Invisible edge and corner resize hit strips rendered while unmaximized so
/// top-edge resizing (Windows) and all 8 directions (cross-platform) invoke
/// native OS drag-resizing smoothly.
#[component]
pub fn WindowResizeHandles(maximized: bool) -> Element {
    if maximized {
        return rsx! {};
    }

    let desktop = use_window();
    let handles: [(ResizeDirection, &'static str); 8] = [
        (
            ResizeDirection::North,
            "fixed top-0 right-[10px] left-[10px] z-[var(--z-popover)] h-[6px] cursor-ns-resize touch-none",
        ),
        (
            ResizeDirection::South,
            "fixed right-[10px] bottom-0 left-[10px] z-[var(--z-popover)] h-[6px] cursor-ns-resize touch-none",
        ),
        (
            ResizeDirection::West,
            "fixed top-[10px] bottom-[10px] left-0 z-[var(--z-popover)] w-[6px] cursor-ew-resize touch-none",
        ),
        (
            ResizeDirection::East,
            "fixed top-[10px] right-0 bottom-[10px] z-[var(--z-popover)] w-[6px] cursor-ew-resize touch-none",
        ),
        (
            ResizeDirection::NorthWest,
            "fixed top-0 left-0 z-[var(--z-resize-corner)] h-[10px] w-[10px] cursor-nwse-resize touch-none",
        ),
        (
            ResizeDirection::NorthEast,
            "fixed top-0 right-0 z-[var(--z-resize-corner)] h-[10px] w-[10px] cursor-nesw-resize touch-none",
        ),
        (
            ResizeDirection::SouthWest,
            "fixed bottom-0 left-0 z-[var(--z-resize-corner)] h-[10px] w-[10px] cursor-nesw-resize touch-none",
        ),
        (
            ResizeDirection::SouthEast,
            "fixed right-0 bottom-0 z-[var(--z-resize-corner)] h-[10px] w-[10px] cursor-nwse-resize touch-none",
        ),
    ];

    rsx! {
        for (dir, cls) in handles {
            {
                let win = desktop.clone();
                rsx! {
                    div {
                        class: "{cls}",
                        "aria-hidden": "true",
                        "data-modal-exempt": "true",
                        onmousedown: move |ev| {
                            if ev.trigger_button() == Some(MouseButton::Primary) {
                                ev.stop_propagation();
                                let _ = win.drag_resize_window(dir);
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
    use std::time::{Duration, Instant};

    use dioxus::desktop::tao::dpi::{LogicalSize, LogicalUnit, PixelUnit, Size};
    use dioxus::desktop::tao::window::Theme;

    use super::{
        DEFAULT_WINDOW_HEIGHT, DEFAULT_WINDOW_WIDTH, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
        WINDOWS_WEBVIEW_BROWSER_ARGS, WindowFrameState, build_window_builder,
        is_titlebar_double_click, window_frame_classes,
    };

    #[test]
    fn windows_webview_browser_args_preserves_wry_defaults_and_autoplay() {
        assert!(WINDOWS_WEBVIEW_BROWSER_ARGS.contains("msWebOOUI"));
        assert!(WINDOWS_WEBVIEW_BROWSER_ARGS.contains("msPdfOOUI"));
        assert!(WINDOWS_WEBVIEW_BROWSER_ARGS.contains("msSmartScreenProtection"));
        assert!(
            WINDOWS_WEBVIEW_BROWSER_ARGS.contains("--autoplay-policy=no-user-gesture-required")
        );
    }

    #[test]
    fn build_window_builder_configures_frameless_dark_window() {
        let builder = build_window_builder();
        let attrs = &builder.window;
        assert_eq!(attrs.title, "Avarum");
        assert!(attrs.window_icon.is_some());
        assert!(!attrs.decorations);
        assert!(attrs.resizable);
        assert_eq!(attrs.preferred_theme, Some(Theme::Dark));
        assert_eq!(
            attrs.inner_size,
            Some(Size::Logical(LogicalSize::new(
                DEFAULT_WINDOW_WIDTH,
                DEFAULT_WINDOW_HEIGHT,
            )))
        );
        assert_eq!(
            attrs.inner_size_constraints.min_width,
            Some(PixelUnit::Logical(LogicalUnit::new(MIN_WINDOW_WIDTH)))
        );
        assert_eq!(
            attrs.inner_size_constraints.min_height,
            Some(PixelUnit::Logical(LogicalUnit::new(MIN_WINDOW_HEIGHT)))
        );
    }

    #[test]
    fn frame_classes_reflect_maximized_and_focus_states() {
        assert_eq!(
            window_frame_classes(WindowFrameState {
                maximized: true,
                focused: true,
            }),
            "window-frame window-frame-max"
        );
        assert_eq!(
            window_frame_classes(WindowFrameState {
                maximized: true,
                focused: false,
            }),
            "window-frame window-frame-max"
        );
        assert_eq!(
            window_frame_classes(WindowFrameState {
                maximized: false,
                focused: true,
            }),
            "window-frame window-frame-focused"
        );
        assert_eq!(
            window_frame_classes(WindowFrameState {
                maximized: false,
                focused: false,
            }),
            "window-frame window-frame-unfocused"
        );
    }

    #[test]
    fn double_click_requires_short_gap_and_nearby_screen_point() {
        let t0 = Instant::now();
        assert!(!is_titlebar_double_click(None, t0, (400.0, 18.0)));

        // Rapid in-place second click (positive and negative deltas) triggers maximize toggle.
        assert!(is_titlebar_double_click(
            Some((t0, (400.0, 18.0))),
            t0 + Duration::from_millis(180),
            (404.0, 20.0),
        ));
        assert!(is_titlebar_double_click(
            Some((t0, (400.0, 18.0))),
            t0 + Duration::from_millis(180),
            (395.0, 13.0),
        ));

        // Exact inclusive boundaries (400ms, 6.0px) are accepted.
        assert!(is_titlebar_double_click(
            Some((t0, (400.0, 18.0))),
            t0 + Duration::from_millis(400),
            (406.0, 12.0),
        ));

        // Exceeding time gap or either axis threshold is treated as a fresh drag.
        assert!(!is_titlebar_double_click(
            Some((t0, (400.0, 18.0))),
            t0 + Duration::from_millis(401),
            (400.0, 18.0),
        ));
        assert!(!is_titlebar_double_click(
            Some((t0, (400.0, 18.0))),
            t0 + Duration::from_millis(150),
            (407.0, 18.0),
        ));
        assert!(!is_titlebar_double_click(
            Some((t0, (400.0, 18.0))),
            t0 + Duration::from_millis(150),
            (400.0, 25.0),
        ));
        assert!(!is_titlebar_double_click(
            Some((t0, (400.0, 18.0))),
            t0 + Duration::from_millis(150),
            (393.0, 18.0),
        ));

        // Non-monotonic timestamp (now < prev_time) never triggers a double-click.
        let later = t0 + Duration::from_millis(100);
        assert!(!is_titlebar_double_click(
            Some((later, (400.0, 18.0))),
            t0,
            (400.0, 18.0),
        ));
    }

    #[test]
    fn custom_head_html_prepends_viewport_meta_before_stylesheet() {
        let head = super::custom_head_html("body{color:red}");
        assert!(head.starts_with(
            r#"<meta name="viewport" content="width=device-width, initial-scale=1">"#
        ));
        assert!(head.contains(r#"<meta http-equiv="Content-Security-Policy" content=""#));
        assert!(head.contains("script-src 'self' 'unsafe-inline' 'unsafe-eval'"));
        assert!(head.contains("connect-src 'self' ws://127.0.0.1:* ws://localhost:*"));
        assert!(head.contains("object-src 'none'"));
        assert!(head.contains("frame-src 'none'"));
        assert!(head.contains("<script>"));
        assert!(head.contains("window.__poeHotkeyRecording"));
        assert!(head.ends_with("<style>body{color:red}</style>"));
    }

    #[test]
    fn browser_shortcut_guard_script_blocks_browser_chords_and_respects_devtools_flag() {
        let release_guard = super::browser_shortcut_guard_script(true);
        for expected in [
            "window.__poeHotkeyRecording",
            "\"f5\"",
            "\"f3\"",
            "\"f7\"",
            "\"f12\"",
            "\"r\"",
            "\"p\"",
            "\"f\"",
            "\"g\"",
            "\"u\"",
            "\"s\"",
            "\"o\"",
            "e.shiftKey",
            "\"i\"",
            "\"j\"",
            "\"c\"",
        ] {
            assert!(
                release_guard.contains(expected),
                "release guard missing {expected}"
            );
        }

        let debug_guard = super::browser_shortcut_guard_script(false);
        assert!(debug_guard.contains("\"f5\""));
        assert!(debug_guard.contains("\"r\""));
        assert!(debug_guard.contains("\"p\""));
        assert!(debug_guard.contains("\"f\""));
        assert!(!debug_guard.contains("\"f12\""));
        assert!(!debug_guard.contains("e.shiftKey"));
    }
}

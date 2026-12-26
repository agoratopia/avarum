//! Low-level global keyboard hook (`WH_KEYBOARD_LL`) for Windows hotkeys.
//!
//! Replaces `RegisterHotKey` so chords involving movement keys (such as
//! `Ctrl+D` with Path of Exile 2 WASD movement) are swallowed *before* Windows
//! updates `GetAsyncKeyState`, queues Raw Input (`WM_INPUT`), or dispatches
//! `WM_KEYDOWN`/`WM_KEYUP` - preventing accidental character movement that
//! closes Stash, Trade, and Vendor windows.
//!
//! The pure chord-packing and key-suppression state machine (`HookBindings`,
//! `HookStateMachine`) compiles and is unit-tested on all platforms without
//! `unsafe`. Only the isolated Windows FFI submodule (`platform`) uses
//! `#[allow(unsafe_code)]`.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use crate::hotkey::{HotkeyKey, ParsedHotkey};

/// Virtual-key codes used by the cross-platform hotkey state machine.
pub(crate) const VK_SHIFT_CODE: u32 = 0x10;
pub(crate) const VK_CONTROL_CODE: u32 = 0x11;
pub(crate) const VK_MENU_CODE: u32 = 0x12;
pub(crate) const VK_ESCAPE_CODE: u32 = 0x1B;
pub(crate) const VK_LWIN_CODE: u32 = 0x5B;
pub(crate) const VK_RWIN_CODE: u32 = 0x5C;
pub(crate) const VK_LSHIFT_CODE: u32 = 0xA0;
pub(crate) const VK_RSHIFT_CODE: u32 = 0xA1;
pub(crate) const VK_LCONTROL_CODE: u32 = 0xA2;
pub(crate) const VK_RCONTROL_CODE: u32 = 0xA3;
pub(crate) const VK_LMENU_CODE: u32 = 0xA4;
pub(crate) const VK_RMENU_CODE: u32 = 0xA5;

/// Windows mouse hook message constants mirrored cross-platform for unit testing.
pub(crate) const WM_LBUTTONUP_CODE: u32 = 0x0202;
pub(crate) const WM_MOUSEWHEEL_CODE: u32 = 0x020A;

/// Physical desktop rectangle monitored for scroll and tab-click activity while
/// the Remnant price rail is visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemnantWatchRect {
    /// Left physical desktop X coordinate.
    pub x: i32,
    /// Top physical desktop Y coordinate.
    pub y: i32,
    /// Physical rectangle width in pixels.
    pub width: i32,
    /// Physical rectangle height in pixels.
    pub height: i32,
}

impl RemnantWatchRect {
    /// Returns `true` when physical desktop `pt` lies inside `[x, x + width) * [y, y + height)`.
    #[must_use]
    pub const fn contains(self, pt: (i32, i32)) -> bool {
        self.width > 0
            && self.height > 0
            && pt.0 >= self.x
            && pt.0 < self.x.saturating_add(self.width)
            && pt.1 >= self.y
            && pt.1 < self.y.saturating_add(self.height)
    }

    /// Expands the left, top, and bottom edges by `pad` pixels while keeping the
    /// right edge flush so clicks/scrolls over the docked price rail never trigger rescans.
    #[must_use]
    pub const fn expand_left_panel(self, pad: i32) -> Self {
        let p = if pad > 0 { pad } else { 0 };
        Self {
            x: self.x.saturating_sub(p),
            y: self.y.saturating_sub(p),
            width: self.width.saturating_add(p),
            height: self.height.saturating_add(p.saturating_mul(2)),
        }
    }
}

/// Returns `true` when a passive low-level keyboard event should dismiss an open
/// Remnant price rail (never swallowing `Escape` so PoE 2 closes its panel too).
#[must_use]
pub const fn should_dismiss_remnant_on_key(ev: HookKeyEvent, remnant_watch_active: bool) -> bool {
    remnant_watch_active && ev.is_down && !ev.injected && ev.vk == VK_ESCAPE_CODE
}

/// Returns `true` when a passive low-level mouse event (`WM_MOUSEWHEEL` or
/// `WM_LBUTTONUP`) inside `watch` should schedule a debounced Remnant rescan.
#[must_use]
pub const fn should_trigger_remnant_rescan(
    msg: u32,
    pt: (i32, i32),
    watch: Option<RemnantWatchRect>,
) -> bool {
    let Some(rect) = watch else {
        return false;
    };
    matches!(msg, WM_MOUSEWHEEL_CODE | WM_LBUTTONUP_CODE) && rect.contains(pt)
}

/// Logical action triggered when a configured global hotkey chord is pressed
/// or passive Remnant rail watch activity is observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookAction {
    /// Trigger hovered-item clipboard capture and open the price-check overlay.
    PriceCheck,
    /// Send `/hideout` to the foreground Path of Exile window.
    Hideout,
    /// Trigger PoE 2 Remnant OCR pricer capture and overlay.
    Remnant,
    /// Passive `Escape` pressed while the Remnant price rail is visible (never swallowed).
    RemnantDismiss,
    /// Passive mouse wheel or left-click release observed inside the Remnant panel rect.
    RemnantPanelActivity,
}

/// Active global hotkey bindings evaluated synchronously by the keyboard hook.
///
/// Compactly packs into a single `u64` (`HookBindings::pack`) so the UI thread
/// can push live Settings updates into the hook callback via one lock-free
/// atomic store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HookBindings {
    /// Active price-check hotkey chord, if enabled, valid, and unpaused.
    pub price_check: Option<ParsedHotkey>,
    /// Whether Price Check and Remnant hotkeys also trigger outside Path of Exile.
    pub allow_outside_poe: bool,
    /// Active `/hideout` hotkey chord, if configured, valid, unpaused, and non-conflicting.
    pub hideout: Option<ParsedHotkey>,
    /// Active PoE 2 Remnant pricer hotkey chord, if enabled, valid, unpaused, and non-conflicting.
    pub remnant: Option<ParsedHotkey>,
}

impl HookBindings {
    /// Returns `true` when no global hotkey binding is active.
    pub const fn is_empty(self) -> bool {
        self.price_check.is_none() && self.hideout.is_none() && self.remnant.is_none()
    }

    /// Packs these bindings into a single lock-free `u64` bitfield.
    ///
    /// Returns `0` when all bindings are inactive.
    pub const fn pack(self) -> u64 {
        let mut bits: u64 = 0;
        if self.allow_outside_poe && (self.price_check.is_some() || self.remnant.is_some()) {
            bits |= 1 << 1;
        }
        if let Some(pc) = self.price_check {
            bits |= 1 << 0;
            if pc.ctrl {
                bits |= 1 << 2;
            }
            if pc.alt {
                bits |= 1 << 3;
            }
            if pc.shift {
                bits |= 1 << 4;
            }
            bits |= (hotkey_key_to_vk(pc.key) as u64) << 5;
        }
        if let Some(ho) = self.hideout {
            bits |= 1 << 16;
            if ho.ctrl {
                bits |= 1 << 17;
            }
            if ho.alt {
                bits |= 1 << 18;
            }
            if ho.shift {
                bits |= 1 << 19;
            }
            bits |= (hotkey_key_to_vk(ho.key) as u64) << 20;
        }
        if let Some(rem) = self.remnant {
            bits |= 1 << 32;
            if rem.ctrl {
                bits |= 1 << 33;
            }
            if rem.alt {
                bits |= 1 << 34;
            }
            if rem.shift {
                bits |= 1 << 35;
            }
            bits |= (hotkey_key_to_vk(rem.key) as u64) << 36;
        }
        bits
    }

    /// Unpacks a `u64` bitfield previously produced by [`Self::pack`].
    pub const fn unpack(bits: u64) -> Self {
        let price_check = if (bits & (1 << 0)) != 0 {
            let vk = ((bits >> 5) & 0xFF) as u8;
            match vk_to_hotkey_key(vk) {
                Some(key) => Some(ParsedHotkey {
                    ctrl: (bits & (1 << 2)) != 0,
                    alt: (bits & (1 << 3)) != 0,
                    shift: (bits & (1 << 4)) != 0,
                    key,
                }),
                None => None,
            }
        } else {
            None
        };

        let hideout = if (bits & (1 << 16)) != 0 {
            let vk = ((bits >> 20) & 0xFF) as u8;
            match vk_to_hotkey_key(vk) {
                Some(key) => Some(ParsedHotkey {
                    ctrl: (bits & (1 << 17)) != 0,
                    alt: (bits & (1 << 18)) != 0,
                    shift: (bits & (1 << 19)) != 0,
                    key,
                }),
                None => None,
            }
        } else {
            None
        };

        let remnant = if (bits & (1 << 32)) != 0 {
            let vk = ((bits >> 36) & 0xFF) as u8;
            match vk_to_hotkey_key(vk) {
                Some(key) => Some(ParsedHotkey {
                    ctrl: (bits & (1 << 33)) != 0,
                    alt: (bits & (1 << 34)) != 0,
                    shift: (bits & (1 << 35)) != 0,
                    key,
                }),
                None => None,
            }
        } else {
            None
        };

        let allow_outside_poe =
            (price_check.is_some() || remnant.is_some()) && (bits & (1 << 1)) != 0;

        Self {
            price_check,
            allow_outside_poe,
            hideout,
            remnant,
        }
    }

    /// Returns `true` when `vk` matches the primary key of any active binding.
    const fn matches_primary_vk(self, vk: u32) -> bool {
        if let Some(pc) = self.price_check
            && hotkey_key_to_vk(pc.key) as u32 == vk
        {
            return true;
        }
        if let Some(ho) = self.hideout
            && hotkey_key_to_vk(ho.key) as u32 == vk
        {
            return true;
        }
        if let Some(rem) = self.remnant
            && hotkey_key_to_vk(rem.key) as u32 == vk
        {
            return true;
        }
        false
    }
}

/// Converts a supported [`HotkeyKey`] into its Windows virtual-key code (`VK_*`).
pub const fn hotkey_key_to_vk(key: HotkeyKey) -> u8 {
    match key {
        HotkeyKey::Letter(ch) | HotkeyKey::Digit(ch) => ch as u8,
        // `VK_F1` is `0x70` .. `VK_F12` is `0x7B`.
        HotkeyKey::Function(n) => 0x6Fu8.saturating_add(n),
    }
}

/// Converts a Windows virtual-key code back into a supported [`HotkeyKey`].
pub const fn vk_to_hotkey_key(vk: u8) -> Option<HotkeyKey> {
    match vk {
        b'A'..=b'Z' => Some(HotkeyKey::Letter(vk as char)),
        b'0'..=b'9' => Some(HotkeyKey::Digit(vk as char)),
        0x70..=0x7B => Some(HotkeyKey::Function(vk - 0x6F)),
        _ => None,
    }
}

/// Normalized keyboard event fed into [`HookStateMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookKeyEvent {
    /// Windows virtual-key code (`KBDLLHOOKSTRUCT.vkCode`).
    pub vk: u32,
    /// `true` on `WM_KEYDOWN` / `WM_SYSKEYDOWN`; `false` on `WM_KEYUP` / `WM_SYSKEYUP`.
    pub is_down: bool,
    /// `true` when `LLKHF_INJECTED` is set (synthesized by `SendInput` / `keybd_event`).
    pub injected: bool,
}

/// Disposition returned by [`HookStateMachine::handle_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookDecision {
    /// When `true`, the hook returns non-zero (`1`) so Windows drops the key
    /// before updating `GetAsyncKeyState`, Raw Input, or window messages.
    pub swallow: bool,
    /// Action to dispatch asynchronously when a fresh chord press matched.
    pub trigger: Option<HookAction>,
}

impl HookDecision {
    const PASS: Self = Self {
        swallow: false,
        trigger: None,
    };
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ModifierFlags {
    lctrl: bool,
    rctrl: bool,
    generic_ctrl: bool,
    lalt: bool,
    ralt: bool,
    generic_alt: bool,
    lshift: bool,
    rshift: bool,
    generic_shift: bool,
    lwin: bool,
    rwin: bool,
}

impl ModifierFlags {
    const fn ctrl(self) -> bool {
        self.lctrl || self.rctrl || self.generic_ctrl
    }

    const fn alt(self) -> bool {
        self.lalt || self.ralt || self.generic_alt
    }

    const fn shift(self) -> bool {
        self.lshift || self.rshift || self.generic_shift
    }

    const fn win(self) -> bool {
        self.lwin || self.rwin
    }

    /// Updates the flag for `vk` if it is a modifier key, returning `true` when handled.
    const fn update_vk(&mut self, vk: u32, is_down: bool) -> bool {
        match vk {
            VK_LCONTROL_CODE => self.lctrl = is_down,
            VK_RCONTROL_CODE => self.rctrl = is_down,
            VK_CONTROL_CODE => self.generic_ctrl = is_down,
            VK_LMENU_CODE => self.lalt = is_down,
            VK_RMENU_CODE => self.ralt = is_down,
            VK_MENU_CODE => self.generic_alt = is_down,
            VK_LSHIFT_CODE => self.lshift = is_down,
            VK_RSHIFT_CODE => self.rshift = is_down,
            VK_SHIFT_CODE => self.generic_shift = is_down,
            VK_LWIN_CODE => self.lwin = is_down,
            VK_RWIN_CODE => self.rwin = is_down,
            _ => return false,
        }
        true
    }
}

/// Pure, lock-free keyboard hook state machine tracking physical vs. injected
/// modifiers, swallowed chord keys, and already-held passthrough keys.
///
/// Key invariants:
/// - Injected events (`SendInput` `Ctrl+Alt+C`, `/hideout`) always pass through
///   and never masquerade as physical modifiers during rapid back-to-back presses.
/// - Modifier keys always pass through so Path of Exile keeps `Ctrl+Click` and
///   `Ctrl+Alt+C` working.
/// - When a hotkey chord matches, both the key-down (plus any repeats) and the
///   matching key-up are swallowed - even if the user releases `Ctrl` before
///   releasing `D`, or changes focus while holding the key.
/// - If a key (such as `D` for WASD walking right) was *already* physically
///   held down before `Ctrl` was pressed, subsequent hardware repeats pass
///   through without triggering or trapping `D` in a stuck state.
#[derive(Debug, Clone)]
pub struct HookStateMachine {
    physical_mods: ModifierFlags,
    injected_mods: ModifierFlags,
    suppressed_keys: [bool; 256],
    passthrough_down_keys: [bool; 256],
}

impl Default for HookStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl HookStateMachine {
    /// Creates a clean hook state machine with no held or suppressed keys.
    pub const fn new() -> Self {
        Self {
            physical_mods: ModifierFlags {
                lctrl: false,
                rctrl: false,
                generic_ctrl: false,
                lalt: false,
                ralt: false,
                generic_alt: false,
                lshift: false,
                rshift: false,
                generic_shift: false,
                lwin: false,
                rwin: false,
            },
            injected_mods: ModifierFlags {
                lctrl: false,
                rctrl: false,
                generic_ctrl: false,
                lalt: false,
                ralt: false,
                generic_alt: false,
                lshift: false,
                rshift: false,
                generic_shift: false,
                lwin: false,
                rwin: false,
            },
            suppressed_keys: [false; 256],
            passthrough_down_keys: [false; 256],
        }
    }

    /// Evaluates one low-level keyboard event and decides whether to swallow it
    /// and/or trigger a hotkey action.
    ///
    /// - `is_key_down_os(vk)` queries the OS async key state (`GetAsyncKeyState(vk) < 0`),
    ///   which reflects the state *prior* to the current event inside `WH_KEYBOARD_LL`.
    /// - `is_poe_foreground()` is invoked lazily *only* when a fresh key-down matches
    ///   an active chord that requires Path of Exile (or our overlay) to be focused.
    pub fn handle_event<G, F>(
        &mut self,
        ev: HookKeyEvent,
        bindings: HookBindings,
        mut is_key_down_os: G,
        mut is_poe_foreground: F,
    ) -> HookDecision
    where
        G: FnMut(u32) -> bool,
        F: FnMut() -> bool,
    {
        if ev.injected {
            let _ = self.injected_mods.update_vk(ev.vk, ev.is_down);
            return HookDecision::PASS;
        }

        if self.physical_mods.update_vk(ev.vk, ev.is_down) {
            return HookDecision::PASS;
        }

        let Ok(vk_idx) = usize::try_from(ev.vk) else {
            return HookDecision::PASS;
        };
        if vk_idx >= self.suppressed_keys.len() {
            return HookDecision::PASS;
        }

        if !ev.is_down {
            self.passthrough_down_keys[vk_idx] = false;
            if self.suppressed_keys[vk_idx] {
                self.suppressed_keys[vk_idx] = false;
                return HookDecision {
                    swallow: true,
                    trigger: None,
                };
            }
            return HookDecision::PASS;
        }

        // Key-down for an already-suppressed key: swallow hardware auto-repeats
        // without re-firing duplicate actions.
        if self.suppressed_keys[vk_idx] {
            return HookDecision {
                swallow: true,
                trigger: None,
            };
        }

        // If this key was already physically down and passed through (e.g. holding
        // `D` to walk right, then tapping `Ctrl`), pass repeats straight through so
        // walking never triggers a price check or leaves movement stuck.
        if self.passthrough_down_keys[vk_idx] {
            if is_key_down_os(ev.vk) {
                return HookDecision::PASS;
            }
            // Missed key-up (for example across an elevated UAC window): treat as fresh.
            self.passthrough_down_keys[vk_idx] = false;
        }

        // Fast path: ignore non-binding keys with zero OS queries.
        if !bindings.matches_primary_vk(ev.vk) {
            self.passthrough_down_keys[vk_idx] = true;
            return HookDecision::PASS;
        }

        let (ctrl, alt, shift, win) = self.effective_modifiers(&mut is_key_down_os);
        if win {
            self.passthrough_down_keys[vk_idx] = true;
            return HookDecision::PASS;
        }

        if let Some(pc) = bindings.price_check
            && chord_matches(pc, ev.vk, ctrl, alt, shift)
            && (bindings.allow_outside_poe || is_poe_foreground())
        {
            self.suppressed_keys[vk_idx] = true;
            return HookDecision {
                swallow: true,
                trigger: Some(HookAction::PriceCheck),
            };
        }

        if let Some(ho) = bindings.hideout
            && chord_matches(ho, ev.vk, ctrl, alt, shift)
            && is_poe_foreground()
        {
            self.suppressed_keys[vk_idx] = true;
            return HookDecision {
                swallow: true,
                trigger: Some(HookAction::Hideout),
            };
        }

        if let Some(rem) = bindings.remnant
            && chord_matches(rem, ev.vk, ctrl, alt, shift)
            && (bindings.allow_outside_poe || is_poe_foreground())
        {
            self.suppressed_keys[vk_idx] = true;
            return HookDecision {
                swallow: true,
                trigger: Some(HookAction::Remnant),
            };
        }

        self.passthrough_down_keys[vk_idx] = true;
        HookDecision::PASS
    }

    /// Reconciles tracked physical and injected modifier flags against the OS
    /// async key state so releases missed across elevated/UAC windows never
    /// stick, while modifiers already held prior to hook startup still match
    /// unless currently held by our own synthetic `SendInput` stream.
    fn effective_modifiers<G>(&mut self, is_key_down_os: &mut G) -> (bool, bool, bool, bool)
    where
        G: FnMut(u32) -> bool,
    {
        let lctrl_os = is_key_down_os(VK_LCONTROL_CODE);
        let rctrl_os = is_key_down_os(VK_RCONTROL_CODE);
        let generic_ctrl_os = is_key_down_os(VK_CONTROL_CODE);
        let any_ctrl_os = lctrl_os || rctrl_os || generic_ctrl_os;
        if !lctrl_os {
            self.physical_mods.lctrl = false;
            self.injected_mods.lctrl = false;
        }
        if !rctrl_os {
            self.physical_mods.rctrl = false;
            self.injected_mods.rctrl = false;
        }
        if !any_ctrl_os {
            self.physical_mods.generic_ctrl = false;
            self.injected_mods.generic_ctrl = false;
        }
        let ctrl = self.physical_mods.ctrl() || (!self.injected_mods.ctrl() && any_ctrl_os);

        let lalt_os = is_key_down_os(VK_LMENU_CODE);
        let ralt_os = is_key_down_os(VK_RMENU_CODE);
        let generic_alt_os = is_key_down_os(VK_MENU_CODE);
        let any_alt_os = lalt_os || ralt_os || generic_alt_os;
        if !lalt_os {
            self.physical_mods.lalt = false;
            self.injected_mods.lalt = false;
        }
        if !ralt_os {
            self.physical_mods.ralt = false;
            self.injected_mods.ralt = false;
        }
        if !any_alt_os {
            self.physical_mods.generic_alt = false;
            self.injected_mods.generic_alt = false;
        }
        let alt = self.physical_mods.alt() || (!self.injected_mods.alt() && any_alt_os);

        let lshift_os = is_key_down_os(VK_LSHIFT_CODE);
        let rshift_os = is_key_down_os(VK_RSHIFT_CODE);
        let generic_shift_os = is_key_down_os(VK_SHIFT_CODE);
        let any_shift_os = lshift_os || rshift_os || generic_shift_os;
        if !lshift_os {
            self.physical_mods.lshift = false;
            self.injected_mods.lshift = false;
        }
        if !rshift_os {
            self.physical_mods.rshift = false;
            self.injected_mods.rshift = false;
        }
        if !any_shift_os {
            self.physical_mods.generic_shift = false;
            self.injected_mods.generic_shift = false;
        }
        let shift = self.physical_mods.shift() || (!self.injected_mods.shift() && any_shift_os);

        let lwin_os = is_key_down_os(VK_LWIN_CODE);
        let rwin_os = is_key_down_os(VK_RWIN_CODE);
        if !lwin_os {
            self.physical_mods.lwin = false;
            self.injected_mods.lwin = false;
        }
        if !rwin_os {
            self.physical_mods.rwin = false;
            self.injected_mods.rwin = false;
        }
        let win = self.physical_mods.win() || (!self.injected_mods.win() && (lwin_os || rwin_os));

        (ctrl, alt, shift, win)
    }
}

const fn chord_matches(chord: ParsedHotkey, vk: u32, ctrl: bool, alt: bool, shift: bool) -> bool {
    hotkey_key_to_vk(chord.key) as u32 == vk
        && chord.ctrl == ctrl
        && chord.alt == alt
        && chord.shift == shift
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod platform {
    use std::cell::RefCell;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc as std_mpsc;
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowTextW,
        GetWindowThreadProcessId, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
        MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SMTO_ABORTIFHUNG,
        SMTO_BLOCK, SendMessageTimeoutW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_GETTEXT, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
        WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use super::{
        HookAction, HookBindings, HookKeyEvent, HookStateMachine, RemnantWatchRect,
        should_dismiss_remnant_on_key, should_trigger_remnant_rescan,
    };
    use crate::hotkey::{detect_poe_game, is_overlay_window_title};

    /// Custom thread message posted to the hook pump to install or remove
    /// `WH_MOUSE_LL` and refresh the thread-local Remnant watch rectangle.
    const WM_REMNANT_WATCH_SYNC: u32 = WM_APP + 1;
    /// Maximum wait (ms) when querying a window title owned by our own process
    /// so `LowLevelKeyboardProc` can never deadlock with the UI thread.
    const OWN_WINDOW_TITLE_TIMEOUT_MS: u32 = 15;
    /// Signed `HC_ACTION` code (`0`) matching `LowLevelKeyboardProc`'s `n_code: i32`.
    const HC_ACTION_CODE: i32 = HC_ACTION.cast_signed();

    struct ForegroundCache {
        hwnd: isize,
        pid: u32,
        is_poe_or_overlay: bool,
    }

    struct HookThreadContext {
        bindings: Arc<AtomicU64>,
        remnant_visible: Arc<AtomicBool>,
        remnant_watch: Option<RemnantWatchRect>,
        state: HookStateMachine,
        fg_cache: Option<ForegroundCache>,
        on_action: Box<dyn FnMut(HookAction)>,
    }

    thread_local! {
        static HOOK_CTX: RefCell<Option<HookThreadContext>> = const { RefCell::new(None) };
    }

    /// Running Windows `WH_KEYBOARD_LL` (and on-demand `WH_MOUSE_LL`) hook thread handle.
    ///
    /// Live hotkey updates mutate the shared atomic bitfield without restarting
    /// the thread; `set_remnant_visible` toggles passive `Escape` dismissal for
    /// any visible Remnant rail, status pill, or preview; `set_remnant_watch`
    /// installs `WH_MOUSE_LL` only while a live panel is monitored and unhooks
    /// it immediately when cleared; dropping the handle posts `WM_QUIT`, unhooks
    /// cleanly, and joins the message-pump thread.
    pub struct KeyboardHookHandle {
        bindings: Arc<AtomicU64>,
        remnant_visible: Arc<AtomicBool>,
        pending_watch: Arc<Mutex<Option<RemnantWatchRect>>>,
        thread_id: u32,
        join_handle: Option<JoinHandle<()>>,
    }

    impl KeyboardHookHandle {
        /// Spawns the dedicated Win32 message-pump thread and installs the
        /// low-level keyboard hook with `initial_bindings`.
        ///
        /// # Errors
        /// Returns a user-facing error sentence if the hook thread cannot spawn
        /// or `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` fails.
        pub fn start<F>(initial_bindings: HookBindings, on_action: F) -> Result<Self, String>
        where
            F: FnMut(HookAction) + Send + 'static,
        {
            let bindings = Arc::new(AtomicU64::new(initial_bindings.pack()));
            let bindings_for_thread = Arc::clone(&bindings);
            let remnant_visible = Arc::new(AtomicBool::new(false));
            let visible_for_thread = Arc::clone(&remnant_visible);
            let pending_watch = Arc::new(Mutex::new(None));
            let watch_for_thread = Arc::clone(&pending_watch);
            let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<u32, String>>(1);

            let join_handle = thread::Builder::new()
                .name("poe-hotkey-hook".to_owned())
                .spawn(move || {
                    run_hook_thread(
                        bindings_for_thread,
                        visible_for_thread,
                        &watch_for_thread,
                        Box::new(on_action),
                        &ready_tx,
                    );
                })
                .map_err(|err| format!("Could not start keyboard hook thread: {err}"))?;

            match ready_rx.recv() {
                Ok(Ok(thread_id)) => Ok(Self {
                    bindings,
                    remnant_visible,
                    pending_watch,
                    thread_id,
                    join_handle: Some(join_handle),
                }),
                Ok(Err(msg)) => {
                    let _ = join_handle.join();
                    Err(msg)
                }
                Err(_) => {
                    let _ = join_handle.join();
                    Err("Keyboard hook thread exited unexpectedly during startup.".to_owned())
                }
            }
        }

        /// Atomically updates the active hotkey bindings without restarting the hook.
        pub fn update_bindings(&self, bindings: HookBindings) {
            self.bindings.store(bindings.pack(), Ordering::Release);
        }

        /// Atomically toggles passive `Escape` observation whenever any Remnant
        /// rail, empty/error status pill, or Settings preview is visible (never
        /// installing `WH_MOUSE_LL` on its own).
        pub fn set_remnant_visible(&self, visible: bool) {
            self.remnant_visible.store(visible, Ordering::Release);
        }

        /// Enables or disables passive scroll/tab-click (`WH_MOUSE_LL`) monitoring
        /// for an active live Remnant price rail.
        pub fn set_remnant_watch(&self, watch: Option<RemnantWatchRect>) {
            if let Ok(mut guard) = self.pending_watch.lock() {
                *guard = watch;
            }
            if self.join_handle.is_some() {
                // SAFETY: `self.join_handle.is_some()` guarantees `self.thread_id`
                // still owns the live Win32 message queue created before `start()` returned.
                unsafe {
                    PostThreadMessageW(self.thread_id, WM_REMNANT_WATCH_SYNC, 0, 0);
                }
            }
        }

        /// Disables interception immediately, unhooks active hooks, and joins the thread.
        pub fn stop(&mut self) {
            // Clear bindings, visibility, and watch first so any in-flight hook callback
            // returns immediately without querying same-process windows while we join.
            self.bindings.store(0, Ordering::Release);
            self.remnant_visible.store(false, Ordering::Release);
            if let Ok(mut guard) = self.pending_watch.lock() {
                *guard = None;
            }
            if let Some(handle) = self.join_handle.take() {
                // SAFETY: `self.thread_id` is the live Win32 thread ID whose message
                // queue was created via `PeekMessageW` before `start()` returned.
                unsafe {
                    PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
                }
                let _ = handle.join();
            }
        }
    }

    impl Drop for KeyboardHookHandle {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Dedicated Win32 message-pump thread entry point: creates the thread's
    /// message queue before signaling readiness, installs `WH_KEYBOARD_LL`,
    /// manages on-demand `WH_MOUSE_LL`, pumps until `WM_QUIT`, and guarantees
    /// unhooking before thread exit.
    fn run_hook_thread(
        bindings: Arc<AtomicU64>,
        remnant_visible: Arc<AtomicBool>,
        pending_watch: &Mutex<Option<RemnantWatchRect>>,
        on_action: Box<dyn FnMut(HookAction)>,
        ready_tx: &std_mpsc::SyncSender<Result<u32, String>>,
    ) {
        // SAFETY: `GetCurrentThreadId` and `PeekMessageW` with a valid `MSG` pointer
        // are safe thread-local Win32 calls that ensure a message queue exists before
        // `PostThreadMessageW` can ever target this thread.
        let thread_id = unsafe {
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(&raw mut msg, null_mut(), 0, 0, PM_NOREMOVE);
            GetCurrentThreadId()
        };

        HOOK_CTX.with(|cell| {
            *cell.borrow_mut() = Some(HookThreadContext {
                bindings,
                remnant_visible,
                remnant_watch: None,
                state: HookStateMachine::new(),
                fg_cache: None,
                on_action,
            });
        });

        // SAFETY: Installing a process-owned `WH_KEYBOARD_LL` hook on this thread
        // with our `extern "system"` callback and current executable module handle.
        let hook = unsafe {
            let hmod = GetModuleHandleW(null());
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hmod, 0)
        };

        if hook.is_null() {
            // SAFETY: `GetLastError` reads this thread's last Win32 error code.
            let code = unsafe { GetLastError() };
            HOOK_CTX.with(|cell| {
                *cell.borrow_mut() = None;
            });
            let _ = ready_tx.send(Err(format!(
                "Could not install Windows keyboard hook (Win32 error {code})."
            )));
            return;
        }

        let _ = ready_tx.send(Ok(thread_id));
        let mut mouse_hook: HHOOK = null_mut();

        // SAFETY: Standard Win32 message loop driving `WH_KEYBOARD_LL` and on-demand
        // `WH_MOUSE_LL` callbacks until `PostThreadMessageW(..., WM_QUIT, ...)`.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&raw mut msg, null_mut(), 0, 0) > 0 {
                if msg.hwnd.is_null() && msg.message == WM_REMNANT_WATCH_SYNC {
                    let desired = pending_watch.lock().ok().and_then(|g| *g);
                    sync_remnant_mouse_hook(desired, &mut mouse_hook);
                    continue;
                }
                TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
            if !mouse_hook.is_null() {
                UnhookWindowsHookEx(mouse_hook);
            }
            UnhookWindowsHookEx(hook);
        }

        HOOK_CTX.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }

    /// Updates the thread-local Remnant watch rectangle and installs/removes
    /// `WH_MOUSE_LL` so zero mouse hook is active while the rail is closed.
    unsafe fn sync_remnant_mouse_hook(desired: Option<RemnantWatchRect>, mouse_hook: &mut HHOOK) {
        HOOK_CTX.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut()
                && let Some(ctx) = guard.as_mut()
            {
                ctx.remnant_watch = desired;
            }
        });
        if desired.is_some() && mouse_hook.is_null() {
            // SAFETY: Installs a process-owned `WH_MOUSE_LL` hook on the active hook thread.
            let hmod = unsafe { GetModuleHandleW(null()) };
            *mouse_hook =
                unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hmod, 0) };
        } else if desired.is_none() && !mouse_hook.is_null() {
            // SAFETY: Unhooks the `WH_MOUSE_LL` handle installed on this thread.
            unsafe { UnhookWindowsHookEx(*mouse_hook) };
            *mouse_hook = null_mut();
        }
    }

    /// Passive Win32 `WH_MOUSE_LL` callback active only while the Remnant price
    /// rail is visible. Never swallows mouse events and performs zero blocking calls.
    unsafe extern "system" fn low_level_mouse_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if n_code == HC_ACTION_CODE && l_param != 0 {
                let msg_u32 = u32::try_from(w_param).unwrap_or(0);
                if matches!(
                    msg_u32,
                    super::WM_MOUSEWHEEL_CODE | super::WM_LBUTTONUP_CODE
                ) {
                    // SAFETY: When `n_code == HC_ACTION`, Windows guarantees `l_param` points
                    // to a valid `MSLLHOOKSTRUCT` for the duration of this callback.
                    let ms = unsafe { *(l_param as *const MSLLHOOKSTRUCT) };
                    let pt = (ms.pt.x, ms.pt.y);
                    HOOK_CTX.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut()
                            && let Some(ctx) = guard.as_mut()
                            && should_trigger_remnant_rescan(msg_u32, pt, ctx.remnant_watch)
                        {
                            (ctx.on_action)(HookAction::RemnantPanelActivity);
                        }
                    });
                }
            }
        }));
        // SAFETY: Always pass every mouse event untouched to the next hook in the chain.
        unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) }
    }

    /// Synchronous Win32 `WH_KEYBOARD_LL` callback executed on the hook thread.
    ///
    /// Must never block or unwind across FFI: non-matching events pass straight
    /// through with zero OS queries, any unexpected panic falls back to
    /// `CallNextHookEx`, and matched triggers forward asynchronously via an
    /// unbounded channel before returning `1` to swallow the event ahead of
    /// `GetAsyncKeyState`, Raw Input, and `WM_KEYDOWN`.
    unsafe extern "system" fn low_level_keyboard_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        let swallow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if n_code != HC_ACTION_CODE || l_param == 0 {
                return false;
            }

            let msg_u32 = u32::try_from(w_param).unwrap_or(0);
            let is_down = match msg_u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => true,
                WM_KEYUP | WM_SYSKEYUP => false,
                _ => return false,
            };

            // SAFETY: When `n_code >= 0` (`HC_ACTION`), Windows guarantees `l_param` points
            // to a valid `KBDLLHOOKSTRUCT` for the duration of this callback.
            let kb = unsafe { *(l_param as *const KBDLLHOOKSTRUCT) };
            let event = HookKeyEvent {
                vk: kb.vkCode,
                is_down,
                injected: (kb.flags & LLKHF_INJECTED) != 0,
            };

            HOOK_CTX.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                let Some(ctx) = guard.as_mut() else {
                    return false;
                };
                let raw_bits = ctx.bindings.load(Ordering::Acquire);
                let bindings = HookBindings::unpack(raw_bits);
                let remnant_active =
                    ctx.remnant_visible.load(Ordering::Acquire) || ctx.remnant_watch.is_some();
                if should_dismiss_remnant_on_key(event, remnant_active) {
                    (ctx.on_action)(HookAction::RemnantDismiss);
                }
                let decision = ctx.state.handle_event(event, bindings, is_vk_down_os, || {
                    is_foreground_poe_or_overlay_cached(&mut ctx.fg_cache)
                });
                if let Some(action) = decision.trigger {
                    (ctx.on_action)(action);
                }
                decision.swallow
            })
        }))
        .unwrap_or(false);

        if swallow {
            1
        } else {
            // SAFETY: Event was not swallowed (or a panic was caught); forward to the hook chain.
            unsafe { CallNextHookEx(null_mut(), n_code, w_param, l_param) }
        }
    }

    fn is_vk_down_os(vk: u32) -> bool {
        let Ok(vk_i32) = i32::try_from(vk) else {
            return false;
        };
        // SAFETY: `GetAsyncKeyState` is a pure Win32 key-state query; high bit indicates down.
        unsafe { GetAsyncKeyState(vk_i32) < 0 }
    }

    /// Checks whether the current foreground window belongs to Path of Exile or
    /// our own overlay/comparison drawer, caching by `(hwnd, pid)` to avoid
    /// repeated `OpenProcess` / title queries while staying in-game.
    ///
    /// Leaves `cache` untouched on transient failures (`pid == 0` or a same-process
    /// `SendMessageTimeoutW` timeout) so a brief UI stall never poisons the cache.
    fn is_foreground_poe_or_overlay_cached(cache: &mut Option<ForegroundCache>) -> bool {
        // SAFETY: `GetForegroundWindow` returns the current foreground HWND (or null).
        let hwnd: HWND = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            *cache = None;
            return false;
        }
        let mut pid: u32 = 0;
        // SAFETY: `hwnd` is non-null and `pid` is a valid out pointer.
        unsafe {
            GetWindowThreadProcessId(hwnd, &raw mut pid);
        }
        if pid == 0 {
            return false;
        }
        let hwnd_key = hwnd as isize;
        if let Some(entry) = cache.as_ref()
            && entry.hwnd == hwnd_key
            && entry.pid == pid
        {
            return entry.is_poe_or_overlay;
        }

        let current_pid = std::process::id();
        let is_match = if pid == current_pid {
            let Some(title) = read_own_window_title_nonblocking(hwnd) else {
                return false;
            };
            is_overlay_window_title(&title)
        } else {
            let proc_path = read_process_image_path(pid);
            if proc_path.is_empty() {
                false
            } else {
                let title = read_other_window_title(hwnd);
                detect_poe_game(&proc_path, &title).is_some()
            }
        };

        *cache = Some(ForegroundCache {
            hwnd: hwnd_key,
            pid,
            is_poe_or_overlay: is_match,
        });
        is_match
    }

    fn read_process_image_path(pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        // SAFETY: Opens target process strictly for `QueryFullProcessImageNameW`
        // and closes the handle unconditionally before returning.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return String::new();
            }
            let mut buf = [0u16; 1024];
            let mut len = u32::try_from(buf.len()).unwrap_or(1024);
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &raw mut len);
            CloseHandle(handle);
            if ok == 0 || len == 0 {
                return String::new();
            }
            let used = (len as usize).min(buf.len());
            String::from_utf16_lossy(&buf[..used])
        }
    }

    fn read_other_window_title(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let cap = i32::try_from(buf.len()).unwrap_or(256);
        // SAFETY: For windows owned by another process, `GetWindowTextW` reads the
        // caption directly from win32k without sending `WM_GETTEXT`.
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), cap) };
        if len <= 0 {
            return String::new();
        }
        let used = usize::try_from(len).unwrap_or(0).min(buf.len());
        String::from_utf16_lossy(&buf[..used])
    }

    /// Queries the caption of a window owned by this process with a bounded
    /// `SendMessageTimeoutW` (`OWN_WINDOW_TITLE_TIMEOUT_MS`), returning `None`
    /// on timeout or failure so callers avoid caching an indeterminate result.
    fn read_own_window_title_nonblocking(hwnd: HWND) -> Option<String> {
        let mut buf = [0u16; 256];
        let mut chars_copied: usize = 0;
        // SAFETY: Uses `SendMessageTimeoutW` with `SMTO_ABORTIFHUNG | SMTO_BLOCK` and
        // a 15ms cap so querying a same-process window title can never deadlock.
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETTEXT,
                buf.len(),
                buf.as_mut_ptr() as LPARAM,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                OWN_WINDOW_TITLE_TIMEOUT_MS,
                &raw mut chars_copied,
            )
        };
        if ok == 0 {
            return None;
        }
        let used = chars_copied.min(buf.len());
        Some(String::from_utf16_lossy(&buf[..used]))
    }
}

#[cfg(target_os = "windows")]
pub use platform::KeyboardHookHandle;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::parse_hotkey_chord;

    fn vk_of(ch: char) -> u32 {
        ch as u32
    }

    fn bindings_ctrl_d_and_f5(allow_outside_poe: bool) -> HookBindings {
        HookBindings {
            price_check: Some(parse_hotkey_chord("Ctrl+D").unwrap()),
            allow_outside_poe,
            hideout: Some(parse_hotkey_chord("F5").unwrap()),
            remnant: Some(parse_hotkey_chord("Alt+R").unwrap()),
        }
    }

    #[test]
    fn packs_and_unpacks_all_supported_keys_and_modifiers() {
        assert_eq!(HookBindings::default().pack(), 0);
        assert_eq!(HookBindings::unpack(0), HookBindings::default());

        let chords = [
            "Ctrl+A",
            "Ctrl+D",
            "Alt+Z",
            "Shift+0",
            "Ctrl+Alt+Shift+9",
            "F1",
            "F5",
            "Ctrl+F12",
        ];
        for (idx, raw) in chords.iter().enumerate() {
            let parsed = parse_hotkey_chord(raw).unwrap();
            let hideout_raw = chords[(idx + 3) % chords.len()];
            let hideout_parsed = parse_hotkey_chord(hideout_raw).unwrap();
            let remnant_raw = chords[(idx + 5) % chords.len()];
            let remnant_parsed = parse_hotkey_chord(remnant_raw).unwrap();
            for allow_outside_poe in [false, true] {
                let b = HookBindings {
                    price_check: Some(parsed),
                    allow_outside_poe,
                    hideout: Some(hideout_parsed),
                    remnant: Some(remnant_parsed),
                };
                assert_eq!(
                    HookBindings::unpack(b.pack()),
                    b,
                    "round-trip for pc={raw}, ho={hideout_raw}, rem={remnant_raw}"
                );
            }
        }

        // Remnant-only binding preserves allow_outside_poe even when Price Check is None.
        let rem_only = HookBindings {
            price_check: None,
            allow_outside_poe: true,
            hideout: None,
            remnant: Some(parse_hotkey_chord("Alt+R").unwrap()),
        };
        assert_eq!(HookBindings::unpack(rem_only.pack()), rem_only);
    }

    #[test]
    fn swallows_ctrl_d_down_repeat_and_up_in_poe_so_wasd_never_moves() {
        let mut sm = HookStateMachine::new();
        let bindings = bindings_ctrl_d_and_f5(false);
        let mut fg_calls = 0usize;

        // Press Left Ctrl -> passes through so PoE sees held Ctrl.
        let d_ctrl = sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || {
                fg_calls += 1;
                true
            },
        );
        assert_eq!(d_ctrl, HookDecision::PASS);
        assert_eq!(fg_calls, 0);

        // Press D while Ctrl is held in PoE -> swallowed & triggers PriceCheck.
        let d_down = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == VK_LCONTROL_CODE,
            || {
                fg_calls += 1;
                true
            },
        );
        assert_eq!(
            d_down,
            HookDecision {
                swallow: true,
                trigger: Some(HookAction::PriceCheck),
            }
        );
        assert_eq!(fg_calls, 1);

        // Hardware auto-repeat of D while held -> swallowed, no duplicate trigger.
        let d_repeat = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == VK_LCONTROL_CODE,
            || true,
        );
        assert_eq!(
            d_repeat,
            HookDecision {
                swallow: true,
                trigger: None,
            }
        );

        // Release Ctrl BEFORE releasing D -> Ctrl passes through, D key-up is STILL swallowed!
        let ctrl_up = sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: false,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(ctrl_up, HookDecision::PASS);

        let d_up = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: false,
                injected: false,
            },
            bindings,
            |_| false,
            || false,
        );
        assert_eq!(
            d_up,
            HookDecision {
                swallow: true,
                trigger: None,
            }
        );

        // Subsequent bare D press (WASD walking right) passes through untouched!
        let bare_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(bare_d, HookDecision::PASS);
    }

    #[test]
    fn passes_through_outside_poe_unless_allow_outside_poe_is_enabled() {
        let mut sm = HookStateMachine::new();
        let in_poe_only = bindings_ctrl_d_and_f5(false);

        sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: true,
                injected: false,
            },
            in_poe_only,
            |_| false,
            || false,
        );
        let outside_ctrl_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            in_poe_only,
            |vk| vk == VK_LCONTROL_CODE,
            || false,
        );
        assert_eq!(outside_ctrl_d, HookDecision::PASS);
        sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: false,
                injected: false,
            },
            in_poe_only,
            |vk| vk == VK_LCONTROL_CODE,
            || false,
        );

        // With allow_outside_poe=true, Ctrl+D triggers and swallows even outside PoE,
        // while F5 Hideout still stays strictly PoE-only.
        let allow_outside = bindings_ctrl_d_and_f5(true);
        let d_outside_allowed = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            allow_outside,
            |vk| vk == VK_LCONTROL_CODE,
            || false,
        );
        assert_eq!(
            d_outside_allowed,
            HookDecision {
                swallow: true,
                trigger: Some(HookAction::PriceCheck),
            }
        );
        sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: false,
                injected: false,
            },
            allow_outside,
            |vk| vk == VK_LCONTROL_CODE,
            || false,
        );
        sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: false,
                injected: false,
            },
            allow_outside,
            |_| false,
            || false,
        );

        let f5_outside = sm.handle_event(
            HookKeyEvent {
                vk: u32::from(hotkey_key_to_vk(HotkeyKey::Function(5))),
                is_down: true,
                injected: false,
            },
            allow_outside,
            |_| false,
            || false,
        );
        assert_eq!(f5_outside, HookDecision::PASS);
    }

    #[test]
    fn remnant_hotkey_honors_allow_outside_poe_flag() {
        let mut sm = HookStateMachine::new();
        let in_poe_only = bindings_ctrl_d_and_f5(false);
        let allow_outside = bindings_ctrl_d_and_f5(true);

        sm.handle_event(
            HookKeyEvent {
                vk: VK_LMENU_CODE,
                is_down: true,
                injected: false,
            },
            in_poe_only,
            |_| false,
            || false,
        );
        let rem_outside_blocked = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('R'),
                is_down: true,
                injected: false,
            },
            in_poe_only,
            |vk| vk == VK_LMENU_CODE,
            || false,
        );
        assert_eq!(rem_outside_blocked, HookDecision::PASS);
        sm.handle_event(
            HookKeyEvent {
                vk: vk_of('R'),
                is_down: false,
                injected: false,
            },
            in_poe_only,
            |vk| vk == VK_LMENU_CODE,
            || false,
        );
        let rem_outside_allowed = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('R'),
                is_down: true,
                injected: false,
            },
            allow_outside,
            |vk| vk == VK_LMENU_CODE,
            || false,
        );
        assert_eq!(
            rem_outside_allowed,
            HookDecision {
                swallow: true,
                trigger: Some(HookAction::Remnant),
            }
        );
    }

    #[test]
    fn rapid_ctrl_d_ignores_injected_alt_from_copy_chord() {
        let mut sm = HookStateMachine::new();
        let bindings = bindings_ctrl_d_and_f5(false);

        // User holds physical Ctrl, presses D, releases D.
        sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        // Synthetic Alt down from `SendInput` (`Ctrl+Alt+C`) arrives while user still holds Ctrl.
        let inj_alt = sm.handle_event(
            HookKeyEvent {
                vk: VK_LMENU_CODE,
                is_down: true,
                injected: true,
            },
            bindings,
            |_| true,
            || true,
        );
        assert_eq!(inj_alt, HookDecision::PASS);

        // User rapidly taps D again while synthetic Alt is held (`GetAsyncKeyState(LMENU)` is true!).
        let rapid_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == VK_LCONTROL_CODE || vk == VK_LMENU_CODE,
            || true,
        );
        assert_eq!(
            rapid_d,
            HookDecision {
                swallow: true,
                trigger: Some(HookAction::PriceCheck),
            }
        );

        // Synthetic Alt release passes through cleanly.
        let inj_alt_up = sm.handle_event(
            HookKeyEvent {
                vk: VK_LMENU_CODE,
                is_down: false,
                injected: true,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(inj_alt_up, HookDecision::PASS);
    }

    #[test]
    fn holding_d_to_walk_then_pressing_ctrl_never_triggers_or_sticks() {
        let mut sm = HookStateMachine::new();
        let bindings = bindings_ctrl_d_and_f5(false);

        // User holds D to walk right first.
        let walk_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(walk_d, HookDecision::PASS);

        // While walking right, user presses Ctrl.
        sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == vk_of('D'),
            || true,
        );

        // Hardware auto-repeat of D arrives while both D and Ctrl are down: must NOT swallow!
        let repeat_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == vk_of('D') || vk == VK_LCONTROL_CODE,
            || true,
        );
        assert_eq!(repeat_d, HookDecision::PASS);

        // Releasing D passes straight through so character stops moving cleanly.
        let release_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: false,
                injected: false,
            },
            bindings,
            |vk| vk == VK_LCONTROL_CODE,
            || true,
        );
        assert_eq!(release_d, HookDecision::PASS);
    }

    #[test]
    fn ignores_win_modifier_combos_and_recovers_stale_modifiers() {
        let mut sm = HookStateMachine::new();
        let bindings = bindings_ctrl_d_and_f5(true);

        // Ctrl+Win+D (Windows virtual desktop shortcut) must NEVER be swallowed.
        sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        sm.handle_event(
            HookKeyEvent {
                vk: VK_LWIN_CODE,
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == VK_LCONTROL_CODE,
            || true,
        );
        let win_combo = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == VK_LCONTROL_CODE || vk == VK_LWIN_CODE,
            || true,
        );
        assert_eq!(win_combo, HookDecision::PASS);

        // Simulate missed key-ups for Win + Ctrl (e.g. UAC focus loss): OS reports both up.
        sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: false,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        // Bare D press now sees OS Ctrl=up, Win=up -> stale flags clear and D passes through.
        let bare_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(bare_d, HookDecision::PASS);
    }

    #[test]
    fn hideout_f5_triggers_only_in_poe_and_swallows_up() {
        let mut sm = HookStateMachine::new();
        let bindings = bindings_ctrl_d_and_f5(false);
        let f5_vk = u32::from(hotkey_key_to_vk(HotkeyKey::Function(5)));

        let f5_down = sm.handle_event(
            HookKeyEvent {
                vk: f5_vk,
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(
            f5_down,
            HookDecision {
                swallow: true,
                trigger: Some(HookAction::Hideout),
            }
        );

        let f5_up = sm.handle_event(
            HookKeyEvent {
                vk: f5_vk,
                is_down: false,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(
            f5_up,
            HookDecision {
                swallow: true,
                trigger: None,
            }
        );
    }

    #[test]
    fn generic_modifier_vks_and_stale_injected_modifiers_reconcile_cleanly() {
        let mut sm = HookStateMachine::new();
        let bindings = bindings_ctrl_d_and_f5(false);

        // Generic VK_CONTROL (e.g. RDP/VM driver) down, OS reports only VK_CONTROL down.
        sm.handle_event(
            HookKeyEvent {
                vk: VK_CONTROL_CODE,
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        let d_generic_ctrl = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == VK_CONTROL_CODE,
            || true,
        );
        assert_eq!(
            d_generic_ctrl,
            HookDecision {
                swallow: true,
                trigger: Some(HookAction::PriceCheck),
            }
        );
        sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: false,
                injected: false,
            },
            bindings,
            |vk| vk == VK_CONTROL_CODE,
            || true,
        );
        sm.handle_event(
            HookKeyEvent {
                vk: VK_CONTROL_CODE,
                is_down: false,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );

        // Injected Ctrl down whose key-up was missed (e.g. UAC switch): once OS
        // reports Ctrl up, reconciling clears `injected_mods` so a subsequent
        // pre-held physical Ctrl detected via OS state still matches `Ctrl+D`.
        sm.handle_event(
            HookKeyEvent {
                vk: VK_LCONTROL_CODE,
                is_down: true,
                injected: true,
            },
            bindings,
            |_| false,
            || true,
        );
        // Any check while OS reports Ctrl up reconciles the stale injected flag.
        let bare_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        assert_eq!(bare_d, HookDecision::PASS);
        sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: false,
                injected: false,
            },
            bindings,
            |_| false,
            || true,
        );
        // Now user holds Ctrl from outside the hook (OS reports VK_LCONTROL down).
        let recovered_ctrl_d = sm.handle_event(
            HookKeyEvent {
                vk: vk_of('D'),
                is_down: true,
                injected: false,
            },
            bindings,
            |vk| vk == VK_LCONTROL_CODE,
            || true,
        );
        assert_eq!(
            recovered_ctrl_d,
            HookDecision {
                swallow: true,
                trigger: Some(HookAction::PriceCheck),
            }
        );
    }

    #[test]
    fn remnant_watch_helpers_gate_escape_and_mouse_activity() {
        let watch = RemnantWatchRect {
            x: 10,
            y: 50,
            width: 500,
            height: 800,
        };
        assert!(watch.contains((10, 50)));
        assert!(watch.contains((509, 849)));
        assert!(!watch.contains((510, 50)));
        assert!(!watch.contains((9, 50)));
        assert!(!watch.contains((100, 850)));

        let expanded = watch.expand_left_panel(12);
        assert_eq!(
            expanded,
            RemnantWatchRect {
                x: -2,
                y: 38,
                width: 512,
                height: 824,
            }
        );
        // Right edge stays flush (`-2 + 512 == 510 == 10 + 500`) so rail clicks never trigger rescan.
        assert!(!expanded.contains((510, 400)));

        // Passive Escape dismisses only on physical key-down while watch is active.
        let esc_down = HookKeyEvent {
            vk: VK_ESCAPE_CODE,
            is_down: true,
            injected: false,
        };
        assert!(should_dismiss_remnant_on_key(esc_down, true));
        assert!(!should_dismiss_remnant_on_key(esc_down, false));
        assert!(!should_dismiss_remnant_on_key(
            HookKeyEvent {
                injected: true,
                ..esc_down
            },
            true
        ));
        assert!(!should_dismiss_remnant_on_key(
            HookKeyEvent {
                is_down: false,
                ..esc_down
            },
            true
        ));

        // Mouse wheel and left-button release trigger rescan only inside the watch rect.
        assert!(should_trigger_remnant_rescan(
            WM_MOUSEWHEEL_CODE,
            (200, 400),
            Some(watch)
        ));
        assert!(should_trigger_remnant_rescan(
            WM_LBUTTONUP_CODE,
            (200, 400),
            Some(watch)
        ));
        assert!(!should_trigger_remnant_rescan(
            WM_MOUSEWHEEL_CODE,
            (900, 400),
            Some(watch)
        ));
        assert!(!should_trigger_remnant_rescan(
            0x0200, // WM_MOUSEMOVE
            (200, 400),
            Some(watch)
        ));
        assert!(!should_trigger_remnant_rescan(
            WM_MOUSEWHEEL_CODE,
            (200, 400),
            None
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_keyboard_hook_starts_updates_and_unhooks_cleanly() {
        let initial = bindings_ctrl_d_and_f5(false);
        let mut handle = KeyboardHookHandle::start(initial, |_| {})
            .expect("WH_KEYBOARD_LL should install cleanly in an interactive desktop session");
        handle.update_bindings(bindings_ctrl_d_and_f5(true));
        handle.set_remnant_visible(true);
        handle.set_remnant_watch(Some(RemnantWatchRect {
            x: 0,
            y: 50,
            width: 500,
            height: 800,
        }));
        handle.set_remnant_watch(None);
        handle.set_remnant_visible(false);
        handle.update_bindings(HookBindings::default());
        handle.stop();
        // Post-stop watch calls and duplicate stop() must be safe no-ops.
        handle.set_remnant_watch(None);
        handle.stop();
    }
}

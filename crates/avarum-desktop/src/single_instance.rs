//! Per-user single-instance lock and existing-window activation on Windows.
//!
//! Acquires a session-scoped Win32 named mutex (`Local\Avarum.SingleInstance.v1`)
//! before creating tray icons, low-level keyboard hooks, or WebView2 user-data
//! folders. When a second instance starts while an instance is already running,
//! the newcomer locates the existing main `Avarum` window, restores it from
//! minimized or tray-hidden state, brings it to the foreground, and exits cleanly.

/// Per-user Win32 named mutex scoping single-instance enforcement to the
/// current interactive logon session (`Local\`).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub const SINGLE_INSTANCE_MUTEX_NAME: &str = r"Local\Avarum.SingleInstance.v1";

/// Exact main window title set by [`crate::ui::chrome::build_window_builder`].
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub const MAIN_WINDOW_TITLE: &str = "Avarum";

/// Default Windows binary filename matched when `std::env::current_exe()` is unavailable.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const DEFAULT_WINDOWS_EXE_NAME: &str = "avarum.exe";

/// Win32 `ERROR_ACCESS_DENIED` (`5`), returned by `CreateMutexW` when a standard-user
/// launch collides with a session mutex created by an elevated (Administrator) instance.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const WIN32_ERROR_ACCESS_DENIED: u32 = 5;

/// Win32 `ERROR_ALREADY_EXISTS` (`183`), returned by `GetLastError` after `CreateMutexW`
/// opens a named mutex already held by another instance.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const WIN32_ERROR_ALREADY_EXISTS: u32 = 183;

/// Guard holding the OS single-instance lock alive for the process lifetime.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    inner: win_instance::MutexHandle,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.inner.close();
    }
}

/// Outcome of attempting to acquire the single-instance lock at startup.
pub enum SingleInstanceOutcome {
    /// This process is the primary instance and owns the lock guard.
    Primary(SingleInstanceGuard),
    /// Another instance is already running (and has been asked to restore/focus).
    #[cfg_attr(not(windows), allow(dead_code))]
    AlreadyRunning,
}

/// Action chosen to surface an existing instance's main window without
/// discarding its maximized state when unhiding from the system tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub enum WindowRestoreAction {
    /// Unhide or show the window in its existing normal/maximized state (`SW_SHOW`).
    Show,
    /// Un-minimize an iconic window back to its previous size (`SW_RESTORE`).
    Restore,
}

/// Acquires the per-user single-instance lock on Windows, or restores and
/// focuses the already-running instance and returns [`SingleInstanceOutcome::AlreadyRunning`].
///
/// On non-Windows targets, always returns [`SingleInstanceOutcome::Primary`].
pub fn acquire_or_focus_existing() -> SingleInstanceOutcome {
    #[cfg(windows)]
    {
        match win_instance::acquire_or_focus_existing() {
            Some(handle) => SingleInstanceOutcome::Primary(SingleInstanceGuard { inner: handle }),
            None => SingleInstanceOutcome::AlreadyRunning,
        }
    }
    #[cfg(not(windows))]
    {
        SingleInstanceOutcome::Primary(SingleInstanceGuard {})
    }
}

/// Encodes `text` as a NUL-terminated UTF-16 buffer for Win32 `*W` APIs.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[must_use]
pub fn encode_wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Returns `true` when a top-level window title exactly matches the main
/// `Avarum` window title (excluding secondary overlays such as price check or HUD).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[must_use]
pub fn matches_main_window_title(title: &str) -> bool {
    title == MAIN_WINDOW_TITLE
}

/// Returns `true` when `candidate_path`'s executable filename matches
/// `own_exe_name` (or `avarum.exe` by default), using ASCII case-insensitive comparison.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[must_use]
pub fn matches_process_image_name(candidate_path: &str, own_exe_name: Option<&str>) -> bool {
    let expected = own_exe_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_WINDOWS_EXE_NAME);
    let candidate_name = candidate_path
        .rsplit(['\\', '/'])
        .next()
        .map_or("", str::trim);
    !candidate_name.is_empty() && candidate_name.eq_ignore_ascii_case(expected)
}

/// Selects the Win32 `ShowWindow` verb that reveals a hidden or minimized window
/// without stripping maximized state from a tray-hidden window.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[must_use]
pub const fn choose_window_restore_action(is_iconic: bool) -> WindowRestoreAction {
    if is_iconic {
        WindowRestoreAction::Restore
    } else {
        WindowRestoreAction::Show
    }
}

/// Returns `true` when `CreateMutexW`'s handle status and `GetLastError()` code
/// indicate that another instance of Avarum already holds the session mutex
/// (either same-integrity `ERROR_ALREADY_EXISTS` or elevated-owner `ERROR_ACCESS_DENIED`).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[must_use]
pub const fn is_existing_instance_mutex_status(handle_is_null: bool, last_err: u32) -> bool {
    if handle_is_null {
        last_err == WIN32_ERROR_ACCESS_DENIED
    } else {
        last_err == WIN32_ERROR_ALREADY_EXISTS
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_instance {
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GW_OWNER, GetWindow,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, ShowWindow,
    };

    use super::{
        SINGLE_INSTANCE_MUTEX_NAME, WindowRestoreAction, choose_window_restore_action,
        encode_wide_nul, is_existing_instance_mutex_status, matches_main_window_title,
        matches_process_image_name,
    };

    const MAX_FOCUS_ATTEMPTS: usize = 3;
    const FOCUS_RETRY_DELAY: Duration = Duration::from_millis(100);

    pub(super) struct MutexHandle(HANDLE);

    impl MutexHandle {
        pub(super) fn close(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is a valid kernel mutex handle owned exclusively by this guard.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
                self.0 = null_mut();
            }
        }
    }

    struct EnumSearchState {
        self_pid: u32,
        own_exe_name: Option<String>,
        found: Option<(HWND, u32)>,
    }

    pub(super) fn acquire_or_focus_existing() -> Option<MutexHandle> {
        let name_wide = encode_wide_nul(SINGLE_INSTANCE_MUTEX_NAME);
        // SAFETY: `name_wide` is a valid NUL-terminated UTF-16 string and null
        // security attributes request default per-user session DACL.
        let handle = unsafe { CreateMutexW(null(), 0, name_wide.as_ptr()) };
        // SAFETY: Calling `GetLastError` immediately after `CreateMutexW` reports
        // whether the named mutex already existed (`ERROR_ALREADY_EXISTS`) or is
        // held by an elevated instance (`ERROR_ACCESS_DENIED`).
        let last_err = unsafe { GetLastError() };

        if handle.is_null() {
            if is_existing_instance_mutex_status(true, last_err) {
                focus_existing_window_with_retry();
                return None;
            }
            // Fail open on other unexpected OS mutex errors rather than blocking launch.
            return Some(MutexHandle(null_mut()));
        }

        if is_existing_instance_mutex_status(false, last_err) {
            // SAFETY: `handle` is valid and must be closed before exiting.
            unsafe {
                let _ = CloseHandle(handle);
            }
            focus_existing_window_with_retry();
            return None;
        }

        Some(MutexHandle(handle))
    }

    fn focus_existing_window_with_retry() {
        for attempt in 0..MAX_FOCUS_ATTEMPTS {
            if focus_existing_window_once() {
                return;
            }
            if attempt + 1 < MAX_FOCUS_ATTEMPTS {
                std::thread::sleep(FOCUS_RETRY_DELAY);
            }
        }
    }

    fn focus_existing_window_once() -> bool {
        // SAFETY: `GetCurrentProcessId` takes no pointers and always succeeds.
        let self_pid = unsafe { GetCurrentProcessId() };
        let own_exe_name = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));

        let mut state = EnumSearchState {
            self_pid,
            own_exe_name,
            found: None,
        };

        // SAFETY: `state` outlives `EnumWindows` and `enum_window_proc` only accesses
        // it synchronously on the calling thread.
        unsafe {
            let _ = EnumWindows(Some(enum_window_proc), (&raw mut state) as LPARAM);
        }

        let Some((hwnd, pid)) = state.found else {
            return false;
        };

        // SAFETY: `hwnd` and `pid` were discovered by `EnumWindows` for the existing
        // Avarum instance. Calling these user32 functions on an existing window is safe.
        unsafe {
            let _ = AllowSetForegroundWindow(pid);
            let is_iconic = IsIconic(hwnd) != 0;
            let show_cmd = match choose_window_restore_action(is_iconic) {
                WindowRestoreAction::Restore => SW_RESTORE,
                WindowRestoreAction::Show => SW_SHOW,
            };
            let _ = ShowWindow(hwnd, show_cmd);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
        true
    }

    unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if hwnd.is_null() || lparam == 0 {
                return 1;
            }
            // SAFETY: `lparam` points to the caller's stack-allocated `EnumSearchState`
            // for the synchronous duration of `EnumWindows`.
            let state = unsafe { &mut *(lparam as *mut EnumSearchState) };

            // Skip owned/child popup windows so we target only the primary top-level window.
            // SAFETY: `GetWindow` is safe to query for any valid `HWND`.
            let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
            if !owner.is_null() {
                return 1;
            }

            let mut pid: u32 = 0;
            // SAFETY: `pid` is a valid writable `u32`.
            unsafe {
                let _ = GetWindowThreadProcessId(hwnd, &raw mut pid);
            }
            if pid == 0 || pid == state.self_pid {
                return 1;
            }

            let mut title_buf = [0u16; 128];
            // SAFETY: `title_buf` has capacity 128 UTF-16 code units.
            let title_len = unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), 128) };
            if title_len <= 0 {
                return 1;
            }
            let Ok(len) = usize::try_from(title_len) else {
                return 1;
            };
            let title = String::from_utf16_lossy(&title_buf[..len.min(title_buf.len())]);
            if !matches_main_window_title(&title) {
                return 1;
            }

            let Some(image_path) = query_process_image_path(pid) else {
                return 1;
            };
            if !matches_process_image_name(&image_path, state.own_exe_name.as_deref()) {
                return 1;
            }

            state.found = Some((hwnd, pid));
            0
        }))
        .unwrap_or(1)
    }

    fn query_process_image_path(pid: u32) -> Option<String> {
        // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` returns null
        // on failure and a handle closed unconditionally before returning.
        let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if proc_handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut size = u32::try_from(buf.len()).unwrap_or(512);
        // SAFETY: `buf` has capacity `size` UTF-16 code units and `proc_handle` is valid.
        let ok =
            unsafe { QueryFullProcessImageNameW(proc_handle, 0, buf.as_mut_ptr(), &raw mut size) };
        // SAFETY: `proc_handle` was returned non-null by `OpenProcess`.
        unsafe {
            let _ = CloseHandle(proc_handle);
        }
        if ok == 0 || size == 0 {
            return None;
        }
        let len = usize::try_from(size).ok()?.min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_encoding_appends_nul_terminator() {
        let wide = encode_wide_nul("Avarum");
        assert_eq!(wide.last(), Some(&0));
        assert_eq!(
            String::from_utf16(&wide[..wide.len() - 1]).unwrap(),
            "Avarum"
        );
        assert_eq!(encode_wide_nul(""), vec![0]);
    }

    #[test]
    fn main_window_title_matcher_excludes_secondary_overlays() {
        assert!(matches_main_window_title("Avarum"));
        assert!(!matches_main_window_title("Avarum Price Check"));
        assert!(!matches_main_window_title("Avarum HUD"));
        assert!(!matches_main_window_title("Avarum Remnant"));
        assert!(!matches_main_window_title("avarum"));
        assert!(!matches_main_window_title(""));
    }

    #[test]
    fn process_image_name_matcher_compares_basename_case_insensitively() {
        assert!(matches_process_image_name(
            r"C:\Users\Alice\AppData\Local\Programs\Avarum\Avarum.EXE",
            Some("avarum.exe")
        ));
        assert!(matches_process_image_name(
            r"C:\Program Files\Avarum\avarum.exe",
            None
        ));
        assert!(matches_process_image_name(
            "/opt/avarum/avarum-custom.exe",
            Some("AVARUM-CUSTOM.EXE")
        ));
        assert!(!matches_process_image_name(
            r"C:\Windows\explorer.exe",
            Some("avarum.exe")
        ));
        assert!(!matches_process_image_name("", Some("avarum.exe")));
    }

    #[test]
    fn restore_action_preserves_maximized_state_for_non_iconic_windows() {
        assert_eq!(
            choose_window_restore_action(true),
            WindowRestoreAction::Restore
        );
        assert_eq!(
            choose_window_restore_action(false),
            WindowRestoreAction::Show
        );
    }

    #[test]
    fn mutex_name_uses_per_user_local_namespace() {
        assert!(SINGLE_INSTANCE_MUTEX_NAME.starts_with(r"Local\"));
        assert!(!SINGLE_INSTANCE_MUTEX_NAME.contains("Global\\"));
    }

    #[test]
    fn existing_instance_mutex_status_detects_same_and_elevated_owners() {
        assert!(is_existing_instance_mutex_status(
            false,
            WIN32_ERROR_ALREADY_EXISTS
        ));
        assert!(!is_existing_instance_mutex_status(false, 0));
        // Standard-user launch colliding with an elevated instance gets NULL + ERROR_ACCESS_DENIED.
        assert!(is_existing_instance_mutex_status(
            true,
            WIN32_ERROR_ACCESS_DENIED
        ));
        assert!(!is_existing_instance_mutex_status(true, 8));
    }
}

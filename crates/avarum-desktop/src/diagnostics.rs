//! Startup crash diagnostics, bounded rolling file logging with strict secret
//! redaction, panic hook reporting, and pre-launch WebView2 runtime checks.
//!
//! Because release Windows builds use `#![windows_subsystem = "windows"]`,
//! `stderr` is hidden from end users. This module ensures every log line and
//! panic report is redacted and persisted to a bounded rolling log under
//! `%APPDATA%\avarum\logs\avarum.log` (or `$XDG_CONFIG_HOME/avarum/logs/avarum.log`
//! on Unix) and surfaces actionable Win32 `MessageBoxW` dialogs if the
//! Microsoft Edge WebView2 runtime is missing or fails during startup.

use std::backtrace::Backtrace;
use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ThreadId;

use chrono::Utc;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

/// Primary diagnostic log filename inside [`default_log_dir`].
pub const LOG_FILE_NAME: &str = "avarum.log";

/// Maximum size in bytes of a single log file before rotation (1 MiB).
pub const MAX_LOG_FILE_BYTES: u64 = 1_024 * 1_024;

/// Maximum number of rotated backup files retained (`avarum.log.1`..`.3`).
pub const MAX_ROTATED_FILES: usize = 3;

/// Maximum length in bytes of a formatted panic report written to the log.
const MAX_PANIC_REPORT_BYTES: usize = 64 * 1024;

/// Placeholder substituted for redacted credential values in logs and crash reports.
pub const REDACTED_MARKER: &str = "[REDACTED]";

/// Official Microsoft download URL shown when WebView2 Runtime is missing.
const WEBVIEW2_DOWNLOAD_URL: &str =
    "https://developer.microsoft.com/en-us/microsoft-edge/webview2/";

static MAIN_THREAD_ID: OnceLock<ThreadId> = OnceLock::new();
static UI_LAUNCHED: AtomicBool = AtomicBool::new(false);
static CRASH_DIALOG_SHOWN: AtomicBool = AtomicBool::new(false);

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
    static IN_LOG_WRITE: Cell<bool> = const { Cell::new(false) };
}

struct ThreadFlagGuard(&'static std::thread::LocalKey<Cell<bool>>);

impl ThreadFlagGuard {
    fn try_enter(flag: &'static std::thread::LocalKey<Cell<bool>>) -> Option<Self> {
        let entered = flag.with(|cell| {
            if cell.get() {
                false
            } else {
                cell.set(true);
                true
            }
        });
        entered.then_some(Self(flag))
    }
}

impl Drop for ThreadFlagGuard {
    fn drop(&mut self) {
        self.0.with(|cell| cell.set(false));
    }
}

/// Handle returned by [`init_startup_diagnostics`] carrying the active log path.
#[derive(Debug, Clone)]
pub struct StartupDiagnostics {
    /// Full path to the active diagnostic log file.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub log_path: PathBuf,
    #[cfg_attr(not(windows), allow(dead_code))]
    log_writer: Option<RollingLogWriter>,
}

impl StartupDiagnostics {
    /// Writes a redacted diagnostic line directly to the rolling log file and
    /// flushes it to disk (used for pre-launch fatal checks before `exit(1)`).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn log_fatal_line(&self, line: &str) {
        if let Some(writer) = &self.log_writer {
            writer.write_redacted_and_sync(line);
        }
    }
}

/// Resolves the platform-standard diagnostic log directory under `AppData` / XDG config.
#[must_use]
pub fn default_log_dir() -> PathBuf {
    crate::db::default_data_dir().join("logs")
}

/// Records that the root Dioxus `App` component has mounted successfully.
pub fn mark_ui_launched() {
    UI_LAUNCHED.store(true, Ordering::Release);
}

/// Initializes the bounded rolling file logger (teeing redacted output to both
/// the rolling log file and `stderr`) and installs the crash-reporting panic hook.
pub fn init_startup_diagnostics() -> StartupDiagnostics {
    let _ = MAIN_THREAD_ID.set(std::thread::current().id());

    let log_dir = default_log_dir();
    let log_path = log_dir.join(LOG_FILE_NAME);
    let rolling = match RollingLogWriter::new(
        log_dir,
        LOG_FILE_NAME,
        MAX_LOG_FILE_BYTES,
        MAX_ROTATED_FILES,
    ) {
        Ok(writer) => Some(writer),
        Err(err) => {
            let _ = writeln!(
                io::stderr(),
                "warning: failed to initialize rolling log file at {}: {err}",
                log_path.display()
            );
            None
        }
    };

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("avarum=info,warn"));
    let tee = TeeMakeWriter {
        file: rolling.clone(),
        mirror_stderr: true,
    };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(tee)
        .try_init();

    install_panic_hook(rolling.clone(), log_path.clone());

    StartupDiagnostics {
        log_path,
        log_writer: rolling,
    }
}

/// Checks for the Microsoft Edge WebView2 runtime before launching Dioxus on
/// Windows, logging the failure and displaying a native Win32 `MessageBoxW`
/// dialog if the runtime is missing or unusable.
///
/// # Errors
/// Returns a redacted diagnostic description when WebView2 is unavailable.
#[cfg_attr(not(windows), allow(clippy::unnecessary_wraps))]
pub fn ensure_webview2_runtime(diagnostics: &StartupDiagnostics) -> Result<String, String> {
    #[cfg(windows)]
    {
        let raw = dioxus::desktop::wry::webview_version().map_err(|err| err.to_string());
        match validate_webview_version(raw) {
            Ok(version) => {
                tracing::info!(webview2_version = %version, "Microsoft Edge WebView2 runtime detected");
                Ok(version)
            }
            Err(detail) => {
                let redacted_detail = redact_secrets(&detail);
                let timestamp = Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
                diagnostics.log_fatal_line(&format!(
                    "{timestamp} ERROR webview2 runtime check failed: {redacted_detail}\n"
                ));
                let (title, body) =
                    format_webview2_missing_dialog(&redacted_detail, &diagnostics.log_path);
                show_native_error_dialog(&title, &body);
                Err(redacted_detail)
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = diagnostics;
        Ok("non-windows".to_owned())
    }
}

/// Validates a raw WebView2 version lookup result, rejecting errors and empty strings.
///
/// # Errors
/// Returns a concise error description when the runtime version is missing or empty.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn validate_webview_version(result: Result<String, String>) -> Result<String, String> {
    match result {
        Ok(version) => {
            let trimmed = version.trim();
            if trimmed.is_empty() {
                Err("Microsoft Edge WebView2 runtime returned an empty version string.".to_owned())
            } else {
                Ok(trimmed.to_owned())
            }
        }
        Err(err) => {
            let trimmed = err.trim();
            if trimmed.is_empty() {
                Err("Microsoft Edge WebView2 runtime was not detected.".to_owned())
            } else {
                Err(trimmed.to_owned())
            }
        }
    }
}

/// Formats the native dialog title and body shown when WebView2 Runtime is missing.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[must_use]
pub fn format_webview2_missing_dialog(detail: &str, log_path: &Path) -> (String, String) {
    let clean_detail = redact_secrets(detail);
    let title = "Avarum - WebView2 Runtime Required".to_owned();
    let body = format!(
        "Avarum requires the Microsoft Edge WebView2 Runtime to open its desktop window.\n\n\
         Install or repair the Evergreen WebView2 Runtime from:\n\
         {WEBVIEW2_DOWNLOAD_URL}\n\n\
         Details: {clean_detail}\n\
         Diagnostic log: {}",
        log_path.display()
    );
    (title, body)
}

/// Formats the native dialog title and body shown when a fatal startup or
/// main-thread panic occurs while stderr is hidden.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[must_use]
pub fn format_startup_crash_dialog(is_webview: bool, log_path: &Path) -> (String, String) {
    if is_webview {
        let title = "Avarum - WebView2 Initialization Failed".to_owned();
        let body = format!(
            "Avarum could not initialize the Microsoft Edge WebView2 window.\n\n\
             Make sure the Microsoft Edge WebView2 Runtime is installed and not blocked by security software:\n\
             {WEBVIEW2_DOWNLOAD_URL}\n\n\
             Crash details were written to:\n\
             {}",
            log_path.display()
        );
        (title, body)
    } else {
        let title = "Avarum - Unexpected Startup Error".to_owned();
        let body = format!(
            "Avarum encountered an unexpected error and had to close.\n\n\
             Diagnostic details (with credentials redacted) were written to:\n\
             {}",
            log_path.display()
        );
        (title, body)
    }
}

/// Returns `true` when a panic message or backtrace indicates a WebView2 / `wry`
/// initialization or runtime error.
#[must_use]
pub fn is_webview_related_message(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("webview2")
        || lower.contains("icorewebview2")
        || lower.contains("corewebview2")
        || lower.contains("0x8007139f")
        || lower.contains("wry::")
        || lower.contains("webviewbuilder")
}

/// Formats a crash report for the rolling log file, strictly redacting secrets
/// and capping total byte length so a single crash cannot bypass log bounds.
#[must_use]
pub fn format_panic_report(
    timestamp_utc: &str,
    thread_name: &str,
    location: Option<(&str, u32, u32)>,
    payload: &str,
    backtrace: &str,
) -> String {
    let loc_str = match location {
        Some((file, line, col)) => format!("{file}:{line}:{col}"),
        None => "<unknown location>".to_owned(),
    };
    let mut raw = format!(
        "{timestamp_utc} PANIC thread={thread_name} location={loc_str}\nmessage: {payload}\n"
    );
    let bt_trimmed = backtrace.trim();
    if !bt_trimmed.is_empty() && bt_trimmed != "disabled backtrace" {
        raw.push_str("backtrace:\n");
        raw.push_str(bt_trimmed);
        raw.push('\n');
    }
    let redacted = redact_secrets(&raw);
    truncate_utf8_with_marker(&redacted, MAX_PANIC_REPORT_BYTES)
}

fn install_panic_hook(log_writer: Option<RollingLogWriter>, log_path: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let Some(_reentrancy_guard) = ThreadFlagGuard::try_enter(&IN_PANIC_HOOK) else {
            let _ = writeln!(io::stderr(), "PANIC: reentrant panic inside crash hook");
            return;
        };

        let timestamp = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        let location = info
            .location()
            .map(|loc| (loc.file(), loc.line(), loc.column()));
        let payload = panic_payload_str(info);
        let backtrace = Backtrace::force_capture().to_string();
        let report = format_panic_report(&timestamp, thread_name, location, payload, &backtrace);

        if let Some(writer) = &log_writer {
            writer.write_redacted_and_sync(&report);
        }
        let _ = io::stderr().write_all(report.as_bytes());
        let _ = io::stderr().flush();

        let is_main = MAIN_THREAD_ID.get().is_some_and(|&id| id == thread.id());
        let is_webview = is_webview_related_message(&report);
        let before_ui = !UI_LAUNCHED.load(Ordering::Acquire);
        if (is_main || before_ui || is_webview) && !CRASH_DIALOG_SHOWN.swap(true, Ordering::AcqRel)
        {
            #[cfg(windows)]
            {
                let (title, body) = format_startup_crash_dialog(is_webview, &log_path);
                show_native_error_dialog(&title, &body);
            }
            #[cfg(not(windows))]
            let _ = &log_path;
        }

        // Preserve default hook behavior in debug/test runs without leaking unredacted secrets
        // onto disk; note the redacted report was already printed to stderr above.
        if cfg!(test) {
            previous(info);
        }
    }));
}

fn panic_payload_str<'a>(info: &'a std::panic::PanicHookInfo<'a>) -> &'a str {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.as_str()
    } else {
        "<non-string panic payload>"
    }
}

/// Strictly redacts credentials, tokens, cookies, DPAPI blobs, and auth headers
/// from arbitrary log lines, panic payloads, and diagnostic strings.
///
/// Redacts:
/// - `Authorization` headers and standalone `Bearer` / `Basic` tokens
/// - `Cookie` / `Set-Cookie` headers and `POESESSID` / `poe_session_id` values
/// - `API_TOKEN` / `api_token` / `x-api-token` / `x-api-key` values
/// - `ntfy_token`, `ntfy_topic`, and `tk_*` access tokens
/// - `dpapi:v1:<base64>` encrypted credential envelopes
/// - URL query parameters `auth=` / `token=`
#[must_use]
pub fn redact_secrets(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        // 1. DPAPI envelope prefix (`dpapi:v1:<base64>`)
        if starts_with_ignore_ascii_case(bytes, i, b"dpapi:v1:") {
            out.push_str("dpapi:v1:");
            let val_start = i + "dpapi:v1:".len();
            let val_end = scan_unquoted_token_end(bytes, val_start);
            if val_end > val_start {
                out.push_str(REDACTED_MARKER);
            }
            i = val_end;
            continue;
        }

        // 2. Standalone `Bearer <token>` or `Basic <token>` schemes
        if is_word_boundary_before(bytes, i)
            && let Some(scheme_len) = match_auth_scheme_prefix(bytes, i)
        {
            let token_start = skip_horizontal_ws(bytes, i + scheme_len);
            let token_end = scan_unquoted_token_end(bytes, token_start);
            if token_end > token_start {
                out.push_str(&input[i..token_start]);
                let raw_tok = &input[token_start..token_end];
                if is_already_safe_placeholder(raw_tok) {
                    out.push_str(raw_tok);
                } else {
                    out.push_str(REDACTED_MARKER);
                }
                i = token_end;
                continue;
            }
        }

        // 3. `ntfy` personal access tokens (`tk_<token>`)
        if is_word_boundary_before(bytes, i) && starts_with_exact(bytes, i, b"tk_") {
            let tok_end = scan_ntfy_tk_end(bytes, i + 3);
            if tok_end >= i + 7 {
                out.push_str(REDACTED_MARKER);
                i = tok_end;
                continue;
            }
        }

        // 4. URL query parameters `?auth=...`, `&auth=...`, `?token=...`, `&token=...`
        if (bytes[i] == b'?' || bytes[i] == b'&')
            && let Some((key_end, val_end)) = match_query_secret(bytes, i + 1)
        {
            out.push_str(&input[i..key_end]);
            let raw_val = &input[key_end..val_end];
            if is_already_safe_placeholder(raw_val) {
                out.push_str(raw_val);
            } else {
                out.push_str(REDACTED_MARKER);
            }
            i = val_end;
            continue;
        }

        // 5. Named secret keys (`POESESSID`, `API_TOKEN`, `ntfy_token`, `Authorization`, `Cookie`, etc.)
        if let Some(m) = match_secret_key_value(bytes, i) {
            out.push_str(&input[i..m.value_start]);
            let raw_val = &input[m.value_start..m.value_end];
            if raw_val.is_empty() || is_already_safe_placeholder(raw_val) {
                out.push_str(raw_val);
            } else {
                out.push_str(REDACTED_MARKER);
            }
            i = m.value_end;
            continue;
        }

        // Advance one UTF-8 character.
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

struct SecretKeyMatch {
    value_start: usize,
    value_end: usize,
}

const SECRET_KEYS: &[(&[u8], bool)] = &[
    // (lowercase ASCII key, capture_spaces_in_unquoted_header_value)
    (b"authorization", true),
    (b"set-cookie", true),
    (b"cookie", true),
    (b"poesessid", false),
    (b"poe_session_id", false),
    (b"poe-session-id", false),
    (b"api_token", false),
    (b"api-token", false),
    (b"x-api-token", false),
    (b"x-api-key", false),
    (b"ntfy_token", false),
    (b"ntfy-token", false),
    (b"ntfy_topic", false),
    (b"ntfy-topic", false),
    (b"x-auth", false),
];

#[derive(Clone, Copy)]
enum QuoteKind {
    Plain(u8),
    EscapedDouble,
}

fn match_secret_key_value(bytes: &[u8], start: usize) -> Option<SecretKeyMatch> {
    let mut pos = start;
    let key_quote = if starts_with_exact(bytes, pos, b"\\\"") {
        pos += 2;
        Some(QuoteKind::EscapedDouble)
    } else if pos < bytes.len() && matches!(bytes[pos], b'"' | b'\'') {
        let q = bytes[pos];
        pos += 1;
        Some(QuoteKind::Plain(q))
    } else {
        if !is_word_boundary_before(bytes, pos) {
            return None;
        }
        None
    };

    let (matched_len, is_header_line) = SECRET_KEYS.iter().find_map(|&(key, header_line)| {
        starts_with_ignore_ascii_case(bytes, pos, key).then_some((key.len(), header_line))
    })?;
    pos += matched_len;

    match key_quote {
        Some(QuoteKind::EscapedDouble) => {
            if !starts_with_exact(bytes, pos, b"\\\"") {
                return None;
            }
            pos += 2;
        }
        Some(QuoteKind::Plain(q)) => {
            if pos >= bytes.len() || bytes[pos] != q {
                return None;
            }
            pos += 1;
        }
        None => {
            if pos < bytes.len() && is_ident_byte(bytes[pos]) {
                return None;
            }
        }
    }

    pos = skip_horizontal_ws(bytes, pos);
    if pos >= bytes.len() || !matches!(bytes[pos], b'=' | b':') {
        return None;
    }
    let sep = bytes[pos];
    pos += 1;
    pos = skip_horizontal_ws(bytes, pos);
    if pos >= bytes.len() || matches!(bytes[pos], b'\r' | b'\n') {
        return None;
    }

    // Handle Rust Debug `Some(...)` wrappers (e.g. `api_token: Some("secret")`).
    if starts_with_exact(bytes, pos, b"Some(") {
        pos = skip_horizontal_ws(bytes, pos + "Some(".len());
        if pos >= bytes.len() || matches!(bytes[pos], b'\r' | b'\n') {
            return None;
        }
    }

    scan_secret_value_span(bytes, pos, sep, is_header_line)
}

fn scan_secret_value_span(
    bytes: &[u8],
    pos: usize,
    sep: u8,
    is_header_line: bool,
) -> Option<SecretKeyMatch> {
    // Escaped quoted value (`\"...\"`, for example inside `{:?}`-formatted JSON strings).
    if starts_with_exact(bytes, pos, b"\\\"") {
        let value_start = pos + 2;
        let mut cursor = value_start;
        while cursor < bytes.len() {
            if starts_with_exact(bytes, cursor, b"\\\"") || matches!(bytes[cursor], b'\r' | b'\n') {
                break;
            }
            cursor += 1;
        }
        return Some(SecretKeyMatch {
            value_start,
            value_end: cursor,
        });
    }

    // Quoted value (`"..."` or `'...'`): keep surrounding quotes and redact interior.
    if matches!(bytes[pos], b'"' | b'\'') {
        let quote = bytes[pos];
        let value_start = pos + 1;
        let mut cursor = value_start;
        while cursor < bytes.len() {
            let b = bytes[cursor];
            if b == b'\\' && cursor + 1 < bytes.len() {
                cursor += 2;
                continue;
            }
            if b == quote || b == b'\r' || b == b'\n' {
                break;
            }
            cursor += 1;
        }
        return Some(SecretKeyMatch {
            value_start,
            value_end: cursor,
        });
    }

    // Unquoted value: headers like `Authorization: Bearer ...` or `Cookie: a=b; POESESSID=...`
    // run until end-of-line or structured delimiter (`,`, `}`, `]`).
    let value_start = pos;
    let value_end = if is_header_line && sep == b':' {
        scan_header_value_end(bytes, value_start)
    } else {
        scan_unquoted_token_end(bytes, value_start)
    };
    (value_end > value_start).then_some(SecretKeyMatch {
        value_start,
        value_end,
    })
}

fn match_auth_scheme_prefix(bytes: &[u8], start: usize) -> Option<usize> {
    for prefix in [b"bearer ".as_slice(), b"basic ".as_slice()] {
        if starts_with_ignore_ascii_case(bytes, start, prefix) {
            return Some(prefix.len());
        }
    }
    None
}

fn match_query_secret(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    for key in [b"auth=".as_slice(), b"token=".as_slice()] {
        if starts_with_ignore_ascii_case(bytes, start, key) {
            let val_start = start + key.len();
            let val_end = scan_query_value_end(bytes, val_start);
            if val_end > val_start {
                return Some((val_start, val_end));
            }
        }
    }
    None
}

fn starts_with_exact(haystack: &[u8], offset: usize, needle: &[u8]) -> bool {
    haystack
        .get(offset..offset.saturating_add(needle.len()))
        .is_some_and(|slice| slice == needle)
}

fn starts_with_ignore_ascii_case(haystack: &[u8], offset: usize, needle_lower: &[u8]) -> bool {
    haystack
        .get(offset..offset.saturating_add(needle_lower.len()))
        .is_some_and(|slice| slice.eq_ignore_ascii_case(needle_lower))
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_word_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !is_ident_byte(bytes[idx - 1])
}

fn skip_horizontal_ws(bytes: &[u8], mut idx: usize) -> usize {
    while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t') {
        idx += 1;
    }
    idx
}

fn scan_unquoted_token_end(bytes: &[u8], idx: usize) -> usize {
    if starts_with_exact(bytes, idx, REDACTED_MARKER.as_bytes()) {
        return idx + REDACTED_MARKER.len();
    }
    scan_token_end(bytes, idx)
}

fn scan_token_end(bytes: &[u8], mut idx: usize) -> usize {
    while idx < bytes.len() {
        let b = bytes[idx];
        if b.is_ascii_whitespace()
            || matches!(b, b'"' | b'\'' | b',' | b';' | b'&' | b'}' | b']' | b')')
        {
            break;
        }
        idx += 1;
    }
    idx
}

fn scan_header_value_end(bytes: &[u8], mut idx: usize) -> usize {
    if starts_with_exact(bytes, idx, REDACTED_MARKER.as_bytes()) {
        return idx + REDACTED_MARKER.len();
    }
    while idx < bytes.len() {
        let b = bytes[idx];
        if matches!(b, b'\r' | b'\n' | b',' | b'}' | b']' | b'"' | b'\'') {
            break;
        }
        idx += 1;
    }
    while idx > 0 && matches!(bytes[idx - 1], b' ' | b'\t') {
        idx -= 1;
    }
    idx
}

fn scan_query_value_end(bytes: &[u8], mut idx: usize) -> usize {
    if starts_with_exact(bytes, idx, REDACTED_MARKER.as_bytes()) {
        return idx + REDACTED_MARKER.len();
    }
    while idx < bytes.len() {
        let b = bytes[idx];
        if b.is_ascii_whitespace()
            || matches!(b, b'&' | b'#' | b'"' | b'\'' | b')' | b']' | b'}' | b',')
        {
            break;
        }
        idx += 1;
    }
    idx
}

fn scan_ntfy_tk_end(bytes: &[u8], mut idx: usize) -> usize {
    while idx < bytes.len() {
        let b = bytes[idx];
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.') {
            idx += 1;
        } else {
            break;
        }
    }
    idx
}

fn is_already_safe_placeholder(val: &str) -> bool {
    let trimmed = val.trim();
    trimmed.is_empty()
        || trimmed == REDACTED_MARKER
        || trimmed.eq_ignore_ascii_case("<redacted>")
        || trimmed.eq_ignore_ascii_case("<empty>")
        || trimmed.eq_ignore_ascii_case("none")
}

fn truncate_utf8_with_marker(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let suffix = "\n... [truncated]\n";
    if max_bytes <= suffix.len() {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_owned();
    }
    let mut cut = max_bytes - suffix.len();
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = String::with_capacity(max_bytes);
    out.push_str(&text[..cut]);
    out.push_str(suffix);
    out
}

/// Thread-safe bounded rolling file logger that rotates `avarum.log` ->
/// `avarum.log.1` .. `avarum.log.N` and strictly redacts secrets before writing.
#[derive(Debug, Clone)]
pub struct RollingLogWriter {
    state: Arc<Mutex<RollingLogState>>,
}

#[derive(Debug)]
struct RollingLogState {
    dir: PathBuf,
    file_name: String,
    max_file_bytes: u64,
    max_rotated_files: usize,
    current_size: u64,
    file: Option<File>,
}

impl RollingLogWriter {
    /// Creates or opens a bounded rolling log file at `dir/<file_name>`.
    ///
    /// # Errors
    /// Returns [`io::Error`] if the log directory cannot be created or the active
    /// log file cannot be opened for append.
    pub fn new(
        dir: PathBuf,
        file_name: impl Into<String>,
        max_file_bytes: u64,
        max_rotated_files: usize,
    ) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let file_name = file_name.into();
        let active_path = dir.join(&file_name);
        let file = open_private_append_file(&active_path)?;
        let current_size = file.metadata().map_or(0, |m| m.len());
        let state = RollingLogState {
            dir,
            file_name,
            max_file_bytes: max_file_bytes.max(64),
            max_rotated_files,
            current_size,
            file: Some(file),
        };
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
        })
    }

    /// Writes `text` (after running [`redact_secrets`]) into the rolling log,
    /// rotating beforehand if needed.
    #[cfg(test)]
    pub fn write_redacted(&self, text: &str) {
        let redacted = redact_secrets(text);
        self.write_already_redacted(&redacted, false);
    }

    /// Writes `text` (after running [`redact_secrets`]) and calls `sync_all()`
    /// immediately so panic/fatal records survive abrupt process termination.
    pub fn write_redacted_and_sync(&self, text: &str) {
        let redacted = redact_secrets(text);
        self.write_already_redacted(&redacted, true);
    }

    fn write_already_redacted(&self, redacted: &str, sync: bool) {
        let Some(_reentrancy_guard) = ThreadFlagGuard::try_enter(&IN_LOG_WRITE) else {
            return;
        };
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = guard.write_bytes(redacted, sync);
    }
}

impl RollingLogState {
    fn active_path(&self) -> PathBuf {
        self.dir.join(&self.file_name)
    }

    fn rotated_path(&self, index: usize) -> PathBuf {
        self.dir.join(format!("{}.{index}", self.file_name))
    }

    fn write_bytes(&mut self, text: &str, sync: bool) -> io::Result<()> {
        let max_len = usize::try_from(self.max_file_bytes).unwrap_or(usize::MAX);
        let bounded = truncate_utf8_with_marker(text, max_len);
        let incoming = u64::try_from(bounded.len()).unwrap_or(u64::MAX);

        if self.current_size > 0 && self.current_size.saturating_add(incoming) > self.max_file_bytes
        {
            self.rotate()?;
        }

        if self.file.is_none() {
            let file = open_private_append_file(&self.active_path())?;
            self.current_size = file.metadata().map_or(0, |m| m.len());
            self.file = Some(file);
        }

        if let Some(file) = self.file.as_mut() {
            file.write_all(bounded.as_bytes())?;
            file.flush()?;
            if sync {
                let _ = file.sync_all();
            }
            self.current_size = self.current_size.saturating_add(incoming);
        }
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Drop the active handle before renaming so Windows permits rotation.
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }

        let active = self.active_path();
        if self.max_rotated_files == 0 {
            let _ = fs::remove_file(&active);
        } else {
            let oldest = self.rotated_path(self.max_rotated_files);
            if oldest.exists() {
                let _ = fs::remove_file(&oldest);
            }
            for idx in (1..self.max_rotated_files).rev() {
                let from = self.rotated_path(idx);
                if from.exists() {
                    let to = self.rotated_path(idx + 1);
                    let _ = crate::local_path::rename_replacing_with_retry(&from, &to);
                }
            }
            if active.exists() {
                let first_backup = self.rotated_path(1);
                if crate::local_path::rename_replacing_with_retry(&active, &first_backup).is_err()
                    && fs::remove_file(&active).is_err()
                {
                    // External exclusive lock prevented both rename and removal; try
                    // truncating in place so the log stays bounded, or skip the write.
                    let truncated = OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(&active)?;
                    self.current_size = 0;
                    self.file = Some(truncated);
                    return Ok(());
                }
            }
        }

        let fresh = open_private_append_file(&active)?;
        self.current_size = fresh.metadata().map_or(0, |m| m.len());
        self.file = Some(fresh);
        Ok(())
    }
}

fn open_private_append_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// `tracing_subscriber::fmt::MakeWriter` implementation that buffers each
/// formatted event, redacts secrets once, and writes to both [`RollingLogWriter`]
/// and optionally `stderr`.
#[derive(Clone)]
struct TeeMakeWriter {
    file: Option<RollingLogWriter>,
    mirror_stderr: bool,
}

impl<'a> MakeWriter<'a> for TeeMakeWriter {
    type Writer = RedactingEventWriter;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingEventWriter {
            buf: Vec::with_capacity(256),
            file: self.file.clone(),
            mirror_stderr: self.mirror_stderr,
        }
    }
}

struct RedactingEventWriter {
    buf: Vec<u8>,
    file: Option<RollingLogWriter>,
    mirror_stderr: bool,
}

impl RedactingEventWriter {
    fn commit(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let raw = String::from_utf8_lossy(&self.buf);
        let redacted = redact_secrets(&raw);
        if let Some(writer) = &self.file {
            writer.write_already_redacted(&redacted, false);
        }
        if self.mirror_stderr {
            let _ = io::stderr().write_all(redacted.as_bytes());
        }
        self.buf.clear();
    }
}

impl io::Write for RedactingEventWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.commit();
        Ok(())
    }
}

impl Drop for RedactingEventWriter {
    fn drop(&mut self) {
        self.commit();
    }
}

#[cfg(windows)]
fn show_native_error_dialog(title: &str, body: &str) {
    win_dialog::show_error_box(title, body);
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_dialog {
    use std::ptr::null_mut;

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
    };

    use crate::single_instance::encode_wide_nul;

    pub(super) fn show_error_box(title: &str, body: &str) {
        let title_wide = encode_wide_nul(title);
        let body_wide = encode_wide_nul(body);
        // SAFETY: Both `body_wide` and `title_wide` are valid NUL-terminated UTF-16
        // strings and `null_mut()` requests an unowned top-level Win32 message box.
        unsafe {
            let _ = MessageBoxW(
                null_mut(),
                body_wide.as_ptr(),
                title_wide.as_ptr(),
                MB_OK | MB_ICONERROR | MB_TOPMOST | MB_SETFOREGROUND,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log_dir(name: &str) -> PathBuf {
        let suffix = crate::local_path::random_temp_suffix_hex().unwrap();
        std::env::temp_dir().join(format!("avarum-diag-{name}-{suffix}"))
    }

    #[test]
    fn redacts_all_supported_secret_formats_and_preserves_safe_context() {
        let sample = concat!(
            "HTTP request failed Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret.sig\n",
            "Retry https://api.avarum.io/events?auth=querySecret123&token=anotherSecret456&league=Settlers\n",
            "Cookie: cf_clearance=abc; POESESSID=0123456789abcdef0123456789abcdef\n",
            "env API_TOKEN=super_secret_api_tok_999\n",
            "json {\"api_token\": \"tok-json-secret\", \"poe_session_id\": \"sess-json-secret\", ",
            "\"ntfy_token\": \"tk_live_abcdef12345\", \"ntfy_topic\": \"avarum-private-topic-99\", ",
            "\"server_url\": \"https://api.avarum.io\"}\n",
            "standalone tk_standalone987654321 and Basic dXNlcjpwYXNz\n",
            "blob dpapi:v1:QUFBQkJCQ0ND==\n",
            "debug api_token: Some(\"debug_secret_token_77\"), poe_session_id: Some(\"debug_sess_88\")\n",
            "escaped {\\\"api_token\\\":\\\"escaped_api_99\\\", \\\"ntfy_token\\\":\\\"escaped_ntfy_11\\\"}\n",
            "safe api_token=\"\" poe_session_id=<empty> ntfy_token=[REDACTED] league=Standard"
        );

        let redacted = redact_secrets(sample);

        for secret in [
            "eyJhbGciOiJIUzI1NiJ9.secret.sig",
            "querySecret123",
            "anotherSecret456",
            "0123456789abcdef0123456789abcdef",
            "cf_clearance=abc",
            "super_secret_api_tok_999",
            "tok-json-secret",
            "sess-json-secret",
            "tk_live_abcdef12345",
            "avarum-private-topic-99",
            "tk_standalone987654321",
            "dXNlcjpwYXNz",
            "QUFBQkJCQ0ND==",
            "debug_secret_token_77",
            "debug_sess_88",
            "escaped_api_99",
            "escaped_ntfy_11",
        ] {
            assert!(
                !redacted.contains(secret),
                "expected secret `{secret}` to be redacted, got:\n{redacted}"
            );
        }

        // Non-secret diagnostic structure stays intact.
        assert!(redacted.contains("https://api.avarum.io"));
        assert!(redacted.contains("&league=Settlers"));
        assert!(redacted.contains("league=Standard"));
        assert!(redacted.contains("api_token=\"\""));
        assert!(redacted.contains("poe_session_id=<empty>"));
        assert!(redacted.contains("ntfy_token=[REDACTED] league=Standard"));
        assert!(redacted.contains("api_token: Some(\"[REDACTED]\")"));
        assert!(redacted.contains("\\\"api_token\\\":\\\"[REDACTED]\\\""));
        assert!(redacted.contains("dpapi:v1:[REDACTED]"));
        assert!(redacted.contains("Authorization: [REDACTED]"));
        // Redaction is strictly idempotent.
        assert_eq!(redact_secrets(&redacted), redacted);
    }

    #[test]
    fn rolling_log_enforces_size_and_backup_bounds_and_redacts_on_disk() {
        let dir = temp_log_dir("rolling-bounds");
        let writer = RollingLogWriter::new(dir.clone(), LOG_FILE_NAME, 120, 2).unwrap();

        for idx in 0..10 {
            writer.write_redacted(&format!(
                "line {idx:02} POESESSID=secret{idx:02} Authorization: Bearer tok{idx:02} ok\n"
            ));
        }

        let active = dir.join(LOG_FILE_NAME);
        let bak1 = dir.join(format!("{LOG_FILE_NAME}.1"));
        let bak2 = dir.join(format!("{LOG_FILE_NAME}.2"));
        let bak3 = dir.join(format!("{LOG_FILE_NAME}.3"));

        assert!(active.exists());
        assert!(bak1.exists());
        assert!(bak2.exists());
        assert!(
            !bak3.exists(),
            "rotated backup count must stay bounded at max_rotated_files"
        );

        for path in [&active, &bak1, &bak2] {
            let meta = fs::metadata(path).unwrap();
            assert!(
                meta.len() <= 120,
                "log file {} exceeded 120-byte bound ({} bytes)",
                path.display(),
                meta.len()
            );
            let content = fs::read_to_string(path).unwrap();
            assert!(!content.contains("secret0"));
            assert!(!content.contains("tok0"));
            assert!(content.contains(REDACTED_MARKER));
        }

        // Oversized single entry is truncated to fit within the file size bound.
        let huge = format!("oversized {}", "A".repeat(400));
        writer.write_redacted_and_sync(&huge);
        let active_meta = fs::metadata(&active).unwrap();
        assert!(active_meta.len() <= 120);
        let active_text = fs::read_to_string(&active).unwrap();
        assert!(active_text.contains("[truncated]"));

        // Reopening after closing the prior writer preserves existing size tracking
        // so bounds stay enforced across process restarts (and releases handles on Windows).
        drop(writer);
        let reopened = RollingLogWriter::new(dir.clone(), LOG_FILE_NAME, 120, 2).unwrap();
        reopened.write_redacted("post-restart entry with API_TOKEN=restart_secret_999\n");
        let after_restart = fs::read_to_string(&active).unwrap();
        assert!(!after_restart.contains("restart_secret_999"));
        assert!(fs::metadata(&active).unwrap().len() <= 120);

        drop(reopened);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tee_writer_buffers_split_writes_before_redacting() {
        let dir = temp_log_dir("split-writes");
        let rolling = RollingLogWriter::new(dir.clone(), LOG_FILE_NAME, 4096, 1).unwrap();
        let tee = TeeMakeWriter {
            file: Some(rolling),
            mirror_stderr: false,
        };

        {
            let mut w = tee.make_writer();
            w.write_all(b"failed with Authoriz").unwrap();
            w.write_all(b"ation: Bearer split_secret_token_42\n")
                .unwrap();
        }
        drop(tee);

        let content = fs::read_to_string(dir.join(LOG_FILE_NAME)).unwrap();
        assert!(!content.contains("split_secret_token_42"));
        assert!(content.contains("Authorization: [REDACTED]"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn panic_report_redacts_secrets_and_detects_webview_errors() {
        let report = format_panic_report(
            "2026-01-01T00:00:00Z",
            "main",
            Some(("crates/avarum-desktop/src/main.rs", 42, 9)),
            "WebView2Error(0x8007139F) with POESESSID=panic_cookie_xyz and ntfy_token=tk_panic_12345",
            "0: wry::webview2::InnerWebView::new\n1: main",
        );

        assert!(!report.contains("panic_cookie_xyz"));
        assert!(!report.contains("tk_panic_12345"));
        assert!(report.contains("PANIC thread=main"));
        assert!(report.contains("crates/avarum-desktop/src/main.rs:42:9"));
        assert!(is_webview_related_message(&report));
        assert!(!is_webview_related_message("ordinary index out of bounds"));
    }

    #[test]
    fn webview_version_validation_and_dialogs_are_actionable() {
        assert_eq!(
            validate_webview_version(Ok(" 132.0.2957.115 ".to_owned())),
            Ok("132.0.2957.115".to_owned())
        );
        assert!(validate_webview_version(Ok("   ".to_owned())).is_err());
        assert!(validate_webview_version(Err("WebView2 runtime not found".to_owned())).is_err());

        let log_path = Path::new(r"C:\Users\Exile\AppData\Roaming\avarum\logs\avarum.log");
        let (title, body) = format_webview2_missing_dialog(
            "missing runtime Authorization: Bearer secret_in_err",
            log_path,
        );
        assert!(title.contains("WebView2"));
        assert!(body.contains(WEBVIEW2_DOWNLOAD_URL));
        assert!(body.contains("avarum.log"));
        assert!(!body.contains("secret_in_err"));

        let (wv_title, wv_body) = format_startup_crash_dialog(true, log_path);
        assert!(wv_title.contains("WebView2"));
        assert!(wv_body.contains("avarum.log"));

        let (gen_title, gen_body) = format_startup_crash_dialog(false, log_path);
        assert!(gen_title.contains("Startup Error"));
        assert!(gen_body.contains("avarum.log"));
    }
}

//! Local filesystem path validation and safe atomic temporary file writes.
//!
//! Protects user-configurable path overrides (`output_dir_override`, `poe1_log_path`,
//! `poe2_log_path`) against Windows UNC/SMB Net-NTLMv2 leaks, device paths, parent
//! directory traversal, mapped network drives, and symlink/junction redirection,
//! while using `OpenOptions::create_new(true)` with OS CSPRNG suffixes for atomic
//! file updates.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use thiserror::Error;

/// Maximum attempts to create a collision-free temporary file with `create_new(true)`.
const MAX_TEMP_CREATE_ATTEMPTS: usize = 8;

/// Maximum attempts for retrying a transient Windows file-lock error during atomic rename.
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_RENAME_ATTEMPTS: usize = 4;

/// Base backoff duration between transient atomic rename retries on Windows.
#[cfg_attr(not(windows), allow(dead_code))]
const RENAME_RETRY_BASE_DELAY: std::time::Duration = std::time::Duration::from_millis(25);

/// Validation failures for local override paths.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LocalPathError {
    /// Path string was empty after trimming.
    #[error("Path cannot be empty.")]
    Empty,
    /// Path contains NUL bytes or ASCII control characters.
    #[error("Path contains invalid control characters.")]
    ControlChar,
    /// Path uses a UNC, network, device, or extended-length prefix.
    #[error("Network (UNC) and device paths are not allowed. Choose a local drive path.")]
    NetworkOrDevicePath,
    /// Path is relative or lacks a local root prefix.
    #[error("Path must be a full local path (for example, C:\\Games\\Path of Exile).")]
    NotAbsoluteLocal,
    /// Path contains `..` parent traversal segments.
    #[error("Path must not contain parent-directory (..) segments.")]
    ParentTraversal,
    /// Path contains a colon outside a Windows drive prefix (for example an ADS stream).
    #[error("Path contains an unsupported colon or stream syntax.")]
    UnsupportedColon,
    /// Path segment matches a reserved Windows DOS device name (`CON`, `NUL`, `COM1`, etc.).
    #[error("Path uses a reserved Windows device name. Choose a normal file or folder name.")]
    ReservedDeviceName,
    /// Windows drive root is a mapped network drive or unsupported volume type.
    #[cfg(windows)]
    #[error("Path must be on a local drive, not a network or mapped share.")]
    NonLocalDrive,
    /// Target or an ancestor directory is a symlink, junction, or disallowed reparse point.
    #[error("Path must not traverse or target a symlink or directory junction.")]
    ReparseOrSymlink,
    /// Existing target has the wrong filesystem object kind.
    #[error("{0}")]
    WrongTargetKind(&'static str),
}

/// Validates the syntax of a user-supplied local path override without touching disk.
///
/// Rejects empty strings, NUL/control characters, UNC/network prefixes (`\\`, `//`,
/// `\\?\UNC\`), Windows device/verbatim prefixes (`\\.\`, `\\?\`), relative paths,
/// `..` parent traversal, and Windows alternate data stream (`:`) syntax before any
/// filesystem or Win32 API is ever invoked.
///
/// # Errors
/// Returns [`LocalPathError`] if `raw` is not a clean absolute local path.
pub fn validate_local_path_syntax(raw: &str) -> Result<PathBuf, LocalPathError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LocalPathError::Empty);
    }
    if trimmed.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(LocalPathError::ControlChar);
    }

    // Reject UNC, mixed-slash network, extended-length, NT, and device prefixes
    // before touching the OS.
    if trimmed.starts_with("\\\\")
        || trimmed.starts_with("//")
        || trimmed.starts_with("\\/")
        || trimmed.starts_with("/\\")
        || trimmed.starts_with("\\?")
        || trimmed.starts_with("\\.")
        || trimmed.starts_with("/?")
        || trimmed.starts_with("/.")
    {
        return Err(LocalPathError::NetworkOrDevicePath);
    }

    let drive_abs = is_windows_drive_absolute(trimmed);
    let colon_check_slice = if drive_abs { &trimmed[2..] } else { trimmed };
    if colon_check_slice.contains(':') {
        return Err(LocalPathError::UnsupportedColon);
    }

    if has_parent_traversal(trimmed) {
        return Err(LocalPathError::ParentTraversal);
    }
    if has_windows_reserved_device_name(trimmed) {
        return Err(LocalPathError::ReservedDeviceName);
    }

    #[cfg(windows)]
    if !drive_abs {
        return Err(LocalPathError::NotAbsoluteLocal);
    }

    #[cfg(not(windows))]
    {
        let unix_abs = trimmed.starts_with('/') && !trimmed.starts_with("//");
        if !unix_abs && !drive_abs {
            return Err(LocalPathError::NotAbsoluteLocal);
        }
    }

    let path = PathBuf::from(trimmed);
    verify_path_components(&path)?;
    Ok(path)
}

/// Validates a target directory path both lexically and against the live filesystem.
///
/// Checks lexical rules, verifies the Windows drive root is local (rejecting mapped
/// SMB drives), ensures no existing ancestor or target component is a symlink or
/// disallowed reparse point, and rejects an existing non-directory target.
///
/// # Errors
/// Returns [`LocalPathError`] if the path is unsafe or points to a non-directory file.
pub fn verify_local_dir_target(path: &Path) -> Result<(), LocalPathError> {
    verify_local_path_common(path)?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.is_dir()
    {
        return Err(LocalPathError::WrongTargetKind(
            "Filter folder path points to a file instead of a directory.",
        ));
    }
    Ok(())
}

/// Validates a filter output file path (its parent directory and, if present, the
/// file itself) before creating directories or writing `avarum.filter`.
///
/// # Errors
/// Returns [`LocalPathError`] if either the parent folder or target file is unsafe.
pub fn verify_local_filter_output_file(target_file: &Path) -> Result<(), LocalPathError> {
    verify_local_path_common(target_file)?;
    if let Some(parent) = target_file.parent().filter(|p| !p.as_os_str().is_empty()) {
        verify_local_dir_target(parent)?;
    }
    if let Ok(meta) = fs::symlink_metadata(target_file)
        && meta.is_dir()
    {
        return Err(LocalPathError::WrongTargetKind(
            "Filter target path points to a directory instead of a file.",
        ));
    }
    Ok(())
}

/// Validates a client log file path both lexically and against the live filesystem
/// before opening it for read-only tailing.
///
/// # Errors
/// Returns [`LocalPathError`] if the path is unsafe or points to a directory.
pub fn verify_local_file_target(path: &Path) -> Result<(), LocalPathError> {
    verify_local_path_common(path)?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.is_dir()
    {
        return Err(LocalPathError::WrongTargetKind(
            "Log path points to a directory instead of a log file.",
        ));
    }
    Ok(())
}

/// Generates a 64-bit OS CSPRNG lowercase hex suffix for temporary file names.
///
/// # Errors
/// Returns an [`io::Error`] if the OS random number generator fails.
pub fn random_temp_suffix_hex() -> io::Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|err| io::Error::other(format!("OS CSPRNG unavailable: {err}")))?;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Builds a unique sibling `.tmp` path next to `target` incorporating PID, sequence,
/// and random hex entropy.
#[must_use]
pub fn build_temp_sibling_path(
    target: &Path,
    fallback_name: &str,
    seq: u64,
    rand_hex: &str,
) -> PathBuf {
    let mut name = target.file_name().map_or_else(
        || OsString::from(fallback_name),
        std::ffi::OsStr::to_os_string,
    );
    name.push(format!(".{}.{seq}.{rand_hex}.tmp", std::process::id()));
    target.with_file_name(name)
}

/// Returns the default per-user local cache directory (`%LOCALAPPDATA%\avarum`
/// on Windows, `$XDG_CACHE_HOME/avarum` or `$HOME/.cache/avarum` on Unix).
#[must_use]
pub fn default_local_cache_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir).join("avarum");
        }
        if let Some(dir) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir).join("avarum");
        }
        PathBuf::from("avarum")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir).join("avarum");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home).join(".cache").join("avarum");
        }
        std::env::temp_dir().join("avarum-cache")
    }
}

/// Returns the local directory used to stage verified update installers
/// (`%LOCALAPPDATA%\avarum\updates` on Windows).
#[must_use]
pub fn updates_staging_dir() -> PathBuf {
    default_local_cache_dir().join("updates")
}

/// Creates a brand-new unique file inside `dir` using `OpenOptions::create_new(true)`
/// with PID, sequence, and OS CSPRNG hex entropy, returning its path and open handle.
///
/// # Errors
/// Returns an [`io::Error`] if creating the file fails or exhausts unique naming attempts.
pub fn create_unique_temp_file(
    dir: &Path,
    prefix: &str,
    suffix: &str,
    seq_counter: &AtomicU64,
) -> io::Result<(PathBuf, fs::File)> {
    for attempt in 0..MAX_TEMP_CREATE_ATTEMPTS {
        let seq = seq_counter.fetch_add(1, Ordering::Relaxed);
        let rand_hex = random_temp_suffix_hex()?;
        let candidate = dir.join(format!(
            "{prefix}.{}.{seq}.{rand_hex}{suffix}",
            std::process::id()
        ));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        match opts.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(err)
                if err.kind() == io::ErrorKind::AlreadyExists
                    && attempt + 1 < MAX_TEMP_CREATE_ATTEMPTS => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique temporary file",
    ))
}

/// Creates a brand-new sibling temporary file using `OpenOptions::create_new(true)`
/// with a CSPRNG random suffix, writes `bytes`, flushes via `sync_all`, and returns
/// the created temp path.
///
/// When `private_mode` is `true`, Unix builds set mode `0o600` at creation time.
/// On write or sync failure, any created temporary file is removed before returning.
///
/// # Errors
/// Returns an [`io::Error`] if creating, writing, or syncing the temporary file fails.
pub fn create_and_write_unique_temp(
    target: &Path,
    fallback_name: &str,
    seq_counter: &AtomicU64,
    bytes: &[u8],
    private_mode: bool,
) -> io::Result<PathBuf> {
    for attempt in 0..MAX_TEMP_CREATE_ATTEMPTS {
        let seq = seq_counter.fetch_add(1, Ordering::Relaxed);
        let rand_hex = random_temp_suffix_hex()?;
        let tmp_path = build_temp_sibling_path(target, fallback_name, seq, &rand_hex);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);

        #[cfg(unix)]
        if private_mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private_mode;

        match opts.open(&tmp_path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
                return Ok(tmp_path);
            }
            Err(err)
                if err.kind() == io::ErrorKind::AlreadyExists
                    && attempt + 1 < MAX_TEMP_CREATE_ATTEMPTS => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique temporary file",
    ))
}

/// Returns `true` when `err` represents a transient Windows file-lock or
/// antivirus-scanner sharing error that warrants retrying an atomic rename.
#[must_use]
pub fn is_retryable_rename_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied || matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn rename_with_retry_impl<F>(
    max_attempts: usize,
    base_backoff: std::time::Duration,
    mut rename_fn: F,
) -> io::Result<()>
where
    F: FnMut() -> io::Result<()>,
{
    let attempts = max_attempts.max(1);
    for attempt in 0..attempts {
        match rename_fn() {
            Ok(()) => return Ok(()),
            Err(err) if attempt + 1 < attempts && is_retryable_rename_error(&err) => {
                let multiplier = u32::try_from(attempt + 1).unwrap_or(u32::MAX);
                std::thread::sleep(base_backoff.saturating_mul(multiplier));
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("retry loop always returns on the final attempt")
}

/// Atomically renames `src` over `dst`, retrying transient Windows file-lock
/// errors (`ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`)
/// with bounded linear backoff.
///
/// # Errors
/// Returns the underlying [`io::Error`] if renaming fails permanently or exhausts
/// all retry attempts.
pub fn rename_replacing_with_retry(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        rename_with_retry_impl(MAX_RENAME_ATTEMPTS, RENAME_RETRY_BASE_DELAY, || {
            fs::rename(src, dst)
        })
    }
    #[cfg(not(windows))]
    {
        fs::rename(src, dst)
    }
}

fn verify_local_path_common(path: &Path) -> Result<(), LocalPathError> {
    if let Some(as_str) = path.to_str() {
        if as_str != as_str.trim() {
            return Err(LocalPathError::NotAbsoluteLocal);
        }
        let _ = validate_local_path_syntax(as_str)?;
    } else {
        if !path.is_absolute() {
            return Err(LocalPathError::NotAbsoluteLocal);
        }
        let lossy = path.to_string_lossy();
        if lossy.chars().any(|c| c == '\0' || c.is_control()) {
            return Err(LocalPathError::ControlChar);
        }
        let drive_abs = is_windows_drive_absolute(&lossy);
        let colon_slice = if drive_abs { &lossy[2..] } else { &lossy };
        if colon_slice.contains(':') {
            return Err(LocalPathError::UnsupportedColon);
        }
        if has_windows_reserved_device_name(&lossy) {
            return Err(LocalPathError::ReservedDeviceName);
        }
        verify_path_components(path)?;
    }

    #[cfg(windows)]
    win_fs::verify_local_drive(path)?;

    check_ancestors_and_target_for_reparse(path)
}

fn is_windows_drive_absolute(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn has_parent_traversal(s: &str) -> bool {
    s.split(['\\', '/']).any(|seg| seg == "..")
}

fn has_windows_reserved_device_name(s: &str) -> bool {
    s.split(['\\', '/']).any(|seg| {
        let stripped = seg.trim_end_matches([' ', '.']);
        let stem = stripped.split('.').next().unwrap_or("");
        matches!(
            stem.to_ascii_lowercase().as_str(),
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "conin$"
                | "conout$"
                | "com1"
                | "com2"
                | "com3"
                | "com4"
                | "com5"
                | "com6"
                | "com7"
                | "com8"
                | "com9"
                | "lpt1"
                | "lpt2"
                | "lpt3"
                | "lpt4"
                | "lpt5"
                | "lpt6"
                | "lpt7"
                | "lpt8"
                | "lpt9"
        )
    })
}

fn verify_path_components(path: &Path) -> Result<(), LocalPathError> {
    #[cfg(windows)]
    {
        let mut saw_disk_prefix = false;
        let mut saw_root = false;
        for comp in path.components() {
            match comp {
                Component::ParentDir => return Err(LocalPathError::ParentTraversal),
                Component::Prefix(prefix) => {
                    if matches!(prefix.kind(), std::path::Prefix::Disk(_)) {
                        saw_disk_prefix = true;
                    } else {
                        return Err(LocalPathError::NetworkOrDevicePath);
                    }
                }
                Component::RootDir => saw_root = true,
                Component::CurDir | Component::Normal(_) => {}
            }
        }
        if !saw_disk_prefix || !saw_root {
            return Err(LocalPathError::NotAbsoluteLocal);
        }
    }

    #[cfg(not(windows))]
    {
        for comp in path.components() {
            if matches!(comp, Component::ParentDir) {
                return Err(LocalPathError::ParentTraversal);
            }
        }
    }

    Ok(())
}

fn check_ancestors_and_target_for_reparse(path: &Path) -> Result<(), LocalPathError> {
    let mut current = PathBuf::new();
    for comp in path.components() {
        current.push(comp.as_os_str());
        if matches!(
            comp,
            Component::Prefix(_) | Component::RootDir | Component::CurDir
        ) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(LocalPathError::ReparseOrSymlink);
                }
                #[cfg(windows)]
                if win_fs::is_disallowed_reparse_point(&current, &meta) {
                    return Err(LocalPathError::ReparseOrSymlink);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => break,
            Err(_) => {
                // Continue inspecting descendant components (including the target) even
                // if an intermediate ancestor returns `PermissionDenied` under Windows
                // bypass-traverse (`SeChangeNotifyPrivilege`).
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_fs {
    use std::fs::Metadata;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Path, Prefix};

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstFileW, GetDriveTypeW, WIN32_FIND_DATAW,
    };

    use super::LocalPathError;

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_RAMDISK: u32 = 6;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
    const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0x0000_F000;

    pub(super) fn verify_local_drive(path: &Path) -> Result<(), LocalPathError> {
        let drive_byte = match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(letter) => letter.to_ascii_uppercase(),
                _ => return Err(LocalPathError::NetworkOrDevicePath),
            },
            _ => return Err(LocalPathError::NotAbsoluteLocal),
        };
        let root_wide: [u16; 4] = [u16::from(drive_byte), u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: `root_wide` is a valid NUL-terminated UTF-16 drive root string (`X:\`).
        let drive_type = unsafe { GetDriveTypeW(root_wide.as_ptr()) };
        if matches!(drive_type, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
            Ok(())
        } else {
            Err(LocalPathError::NonLocalDrive)
        }
    }

    pub(super) fn is_disallowed_reparse_point(path: &Path, meta: &Metadata) -> bool {
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
            return false;
        }
        // Allow OneDrive / Windows Cloud Files placeholders, which are local synced
        // folders rather than path-redirecting symlinks or NTFS junctions.
        !read_reparse_tag(path).is_some_and(is_cloud_files_reparse_tag)
    }

    const fn is_cloud_files_reparse_tag(tag: u32) -> bool {
        (tag & !IO_REPARSE_TAG_CLOUD_MASK) == IO_REPARSE_TAG_CLOUD
    }

    fn read_reparse_tag(path: &Path) -> Option<u32> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        while wide
            .last()
            .is_some_and(|&c| c == u16::from(b'\\') || c == u16::from(b'/'))
        {
            wide.pop();
        }
        wide.push(0);
        // SAFETY: `WIN32_FIND_DATAW` is a plain-old-data Win32 struct and `wide` is
        // NUL-terminated UTF-16. `FindFirstFileW` inspects the directory entry without
        // following symlinks or junctions; we close valid handles unconditionally.
        unsafe {
            let mut data: WIN32_FIND_DATAW = std::mem::zeroed();
            let handle = FindFirstFileW(wide.as_ptr(), &raw mut data);
            if handle == INVALID_HANDLE_VALUE {
                return None;
            }
            let _ = FindClose(handle);
            if (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                Some(data.dwReserved0)
            } else {
                None
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cloud_files_reparse_tag_matches_only_cloud_tags() {
            assert!(is_cloud_files_reparse_tag(0x9000_001A));
            assert!(is_cloud_files_reparse_tag(0x9000_101A));
            assert!(is_cloud_files_reparse_tag(0x9000_F01A));
            // Symlink and NTFS mount point / junction tags must always be rejected.
            assert!(!is_cloud_files_reparse_tag(0xA000_000C));
            assert!(!is_cloud_files_reparse_tag(0xA000_0003));
            assert!(!is_cloud_files_reparse_tag(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unc_device_traversal_nul_and_relative_paths() {
        for bad in [
            "",
            "   ",
            r"\\evil\share\filter",
            r"//evil/share/filter",
            r"\/evil\share\filter",
            r"/\evil/share/filter",
            r"\\?\UNC\evil\share\filter",
            r"\\?\C:\Users\Public",
            r"\\.\PhysicalDrive0",
            r"\\.\pipe\something",
            r"\?\C:\Users",
            r"\.\COM1",
            r"C:\Games\CON",
            r"C:\Games\COM1.txt",
            r"C:\Games\nul.log",
            r"C:\Games\LPT9 ",
            r"C:\Games\..\Windows\System32",
            r"C:/Games/../Windows",
            "C:\\Games\\PoE\0\\Client.txt",
            "C:\\Games\\PoE\n\\Client.txt",
            r"C:\Games\Client.txt:evilstream",
            r"relative\path\Client.txt",
            r"C:relative\Client.txt",
            r"\drive\relative\path",
            "file:///C:/Games/Client.txt",
        ] {
            assert!(
                validate_local_path_syntax(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn accepts_clean_local_windows_drive_paths() {
        assert_eq!(
            validate_local_path_syntax(r"  C:\Games\PoE\logs\Client.txt  ").unwrap(),
            PathBuf::from(r"C:\Games\PoE\logs\Client.txt")
        );
        assert_eq!(
            validate_local_path_syntax(r"D:\CustomFilters").unwrap(),
            PathBuf::from(r"D:\CustomFilters")
        );
        assert_eq!(
            validate_local_path_syntax("C:/Games/PoE2/logs/LatestClient.txt").unwrap(),
            PathBuf::from("C:/Games/PoE2/logs/LatestClient.txt")
        );
    }

    #[test]
    fn verify_local_targets_accept_real_temp_paths() {
        let dir = std::env::temp_dir().join(format!(
            "avarum-local-path-test-{}",
            random_temp_suffix_hex().unwrap()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Client.txt");
        fs::write(&file, b"hello").unwrap();

        assert!(verify_local_dir_target(&dir).is_ok());
        assert!(verify_local_file_target(&file).is_ok());
        assert!(verify_local_filter_output_file(&dir.join("avarum.filter")).is_ok());

        // Mismatched kinds fail closed.
        assert!(verify_local_dir_target(&file).is_err());
        assert!(verify_local_file_target(&dir).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_temp_creation_uses_create_new_and_random_suffixes() {
        let dir = std::env::temp_dir().join(format!(
            "avarum-temp-create-test-{}",
            random_temp_suffix_hex().unwrap()
        ));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("config.json");
        let seq = AtomicU64::new(0);

        let first =
            create_and_write_unique_temp(&target, "config.json", &seq, b"one", true).unwrap();
        let second =
            create_and_write_unique_temp(&target, "config.json", &seq, b"two", true).unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), b"one");
        assert_eq!(fs::read(&second).unwrap(), b"two");
        assert!(
            first
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_retry_classifies_transient_errors_and_retries_bounded() {
        assert!(is_retryable_rename_error(&io::Error::new(
            io::ErrorKind::PermissionDenied,
            "denied"
        )));
        assert!(is_retryable_rename_error(&io::Error::from_raw_os_error(5)));
        assert!(is_retryable_rename_error(&io::Error::from_raw_os_error(32)));
        assert!(is_retryable_rename_error(&io::Error::from_raw_os_error(33)));
        assert!(!is_retryable_rename_error(&io::Error::new(
            io::ErrorKind::NotFound,
            "missing"
        )));

        // Transient permission errors succeed once the lock clears.
        let mut attempts = 0usize;
        rename_with_retry_impl(4, std::time::Duration::ZERO, || {
            attempts += 1;
            if attempts < 3 {
                Err(io::Error::from_raw_os_error(32))
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(attempts, 3);

        // Non-retryable errors abort immediately without extra attempts.
        let mut non_retryable_attempts = 0usize;
        let err = rename_with_retry_impl(4, std::time::Duration::ZERO, || {
            non_retryable_attempts += 1;
            Err(io::Error::new(io::ErrorKind::NotFound, "missing"))
        })
        .unwrap_err();
        assert_eq!(non_retryable_attempts, 1);
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        // Exhausted retries stop at `max_attempts` and surface the last error.
        let mut exhausted_attempts = 0usize;
        let err = rename_with_retry_impl(3, std::time::Duration::ZERO, || {
            exhausted_attempts += 1;
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked"))
        })
        .unwrap_err();
        assert_eq!(exhausted_attempts, 3);
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn rename_replacing_with_retry_atomically_replaces_existing_file() {
        let dir = std::env::temp_dir().join(format!(
            "avarum-rename-replace-test-{}",
            random_temp_suffix_hex().unwrap()
        ));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        fs::write(&target, b"old-content").unwrap();

        let seq = AtomicU64::new(0);
        let tmp =
            create_and_write_unique_temp(&target, "settings.json", &seq, b"new-content", true)
                .unwrap();
        rename_replacing_with_retry(&tmp, &target).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"new-content");
        assert!(!tmp.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_ancestor_and_target() {
        use std::os::unix::fs::symlink;

        let dir = std::env::temp_dir().join(format!(
            "avarum-symlink-test-{}",
            random_temp_suffix_hex().unwrap()
        ));
        let real_sub = dir.join("real");
        fs::create_dir_all(&real_sub).unwrap();
        let real_file = real_sub.join("Client.txt");
        fs::write(&real_file, b"log").unwrap();

        let link_dir = dir.join("link_dir");
        symlink(&real_sub, &link_dir).unwrap();
        assert_eq!(
            verify_local_dir_target(&link_dir),
            Err(LocalPathError::ReparseOrSymlink)
        );
        assert_eq!(
            verify_local_file_target(&link_dir.join("Client.txt")),
            Err(LocalPathError::ReparseOrSymlink)
        );

        let link_file = dir.join("link_file.txt");
        symlink(&real_file, &link_file).unwrap();
        assert_eq!(
            verify_local_file_target(&link_file),
            Err(LocalPathError::ReparseOrSymlink)
        );

        let _ = fs::remove_dir_all(&dir);
    }
}

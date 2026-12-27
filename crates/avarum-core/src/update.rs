//! Signed release manifest schema, Ed25519 verification, and update policy.
//!
//! All checks in this module are pure and deterministic (zero network or
//! filesystem I/O) so release CI and the desktop client share identical
//! verification rules.

use std::cmp::Ordering;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{compare_semver, normalize_semver, parse_semver_core};

/// Current `latest.json` manifest schema version.
pub const RELEASE_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Maximum accepted byte length for `latest.json` before verification.
pub const MAX_RELEASE_MANIFEST_BYTES: usize = 64 * 1024;

/// Maximum accepted byte length for `latest.json.sig` before decoding.
pub const MAX_RELEASE_SIGNATURE_BYTES: usize = 256;

/// Hard upper bound for a Windows installer download size (512 MiB).
pub const MAX_INSTALLER_SIZE_BYTES: u64 = 512 * 1024 * 1024;

/// GitHub repository owner hosting official Avarum releases.
pub const GITHUB_REPO_OWNER: &str = "agoratopia";

/// GitHub repository name hosting official Avarum releases.
pub const GITHUB_REPO_NAME: &str = "avarum";

/// Canonical HTTPS URL for the latest signed release manifest.
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/agoratopia/avarum/releases/latest/download/latest.json";

/// Canonical HTTPS URL for the detached Ed25519 signature of `latest.json`.
pub const LATEST_SIGNATURE_URL: &str =
    "https://github.com/agoratopia/avarum/releases/latest/download/latest.json.sig";

/// An embedded Ed25519 public key trusted to sign official release manifests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedUpdateKey {
    /// Human-readable identifier for key rotation and diagnostics.
    pub id: &'static str,
    /// Raw 32-byte compressed Ed25519 verifying key.
    pub public_key_bytes: [u8; 32],
}

/// Embedded Ed25519 public keys trusted by Avarum release verification.
///
/// Keeping a slice allows seamless key rotation by overlapping the outgoing
/// and incoming public keys across a release cycle.
pub const TRUSTED_UPDATE_KEYS: &[TrustedUpdateKey] = &[TrustedUpdateKey {
    id: "2026-primary",
    public_key_bytes: [
        0xcc, 0xea, 0xad, 0xf0, 0x34, 0x3f, 0x78, 0x7d, 0xce, 0x55, 0x2a, 0x5c, 0x10, 0x83, 0xed,
        0x40, 0xac, 0xe9, 0x95, 0xb2, 0x3c, 0x7f, 0x92, 0xee, 0xa8, 0xad, 0x88, 0xbd, 0x4d, 0xb6,
        0x5b, 0xee,
    ],
}];

/// Platform-specific installer asset metadata in `latest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    /// Direct GitHub Releases HTTPS download URL for the installer.
    pub url: String,
    /// Lowercase 64-character hexadecimal SHA-256 digest of the installer.
    pub sha256: String,
    /// Exact installer file size in bytes.
    pub size: u64,
}

/// Signed release manifest published as `latest.json` alongside each release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    /// Manifest format version (must equal [`RELEASE_MANIFEST_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Canonical semver release version without a leading `v` (for example `"0.3.0"`).
    pub version: String,
    /// UTC RFC 3339 publication timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub published_at: String,
    /// GitHub Release page URL for this version.
    pub release_notes_url: String,
    /// Windows x64 Inno Setup installer asset metadata.
    pub windows_x64: ReleaseAsset,
}

/// Result of comparing a verified manifest against the running client version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// Running version is already up to date (equal to or newer than manifest).
    UpToDate,
    /// Manifest describes a prerelease while running a stable version.
    PrereleaseSkipped {
        /// Prerelease version advertised in the manifest.
        version: String,
    },
    /// A strictly newer compatible update is available.
    UpdateAvailable(ReleaseManifest),
}

/// Errors produced while verifying, parsing, or validating a release manifest.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum UpdateManifestError {
    /// Manifest payload is empty or exceeds [`MAX_RELEASE_MANIFEST_BYTES`].
    #[error("release manifest payload size is invalid ({len} bytes)")]
    InvalidManifestSize {
        /// Observed byte length.
        len: usize,
    },
    /// Detached signature payload exceeds [`MAX_RELEASE_SIGNATURE_BYTES`] or is not valid base64.
    #[error("release manifest signature encoding is invalid")]
    InvalidSignatureEncoding,
    /// No embedded public keys were provided for verification.
    #[error("no trusted update signing keys are configured")]
    NoTrustedKeys,
    /// Detached Ed25519 signature did not verify under any trusted public key.
    #[error("release manifest signature verification failed")]
    InvalidSignature,
    /// Verified manifest bytes could not be decoded as JSON.
    #[error("release manifest JSON is invalid: {0}")]
    InvalidJson(String),
    /// Manifest `schema_version` is not supported by this client.
    #[error("unsupported release manifest schema version {found} (expected {expected})")]
    UnsupportedSchemaVersion {
        /// Schema version found in the manifest.
        found: u32,
        /// Schema version expected by this client.
        expected: u32,
    },
    /// Manifest `version` is missing or not canonical semver.
    #[error("release manifest version '{0}' is not valid canonical semver")]
    InvalidVersion(String),
    /// Running client version passed to comparison is not valid semver.
    #[error("current client version '{0}' is not valid semver")]
    InvalidCurrentVersion(String),
    /// Manifest `published_at` is not a valid UTC `YYYY-MM-DDTHH:MM:SSZ` timestamp.
    #[error("release manifest published_at '{0}' is invalid")]
    InvalidPublishedAt(String),
    /// Manifest `release_notes_url` does not match the official GitHub Release tag URL.
    #[error("release manifest release_notes_url '{0}' is not allowed")]
    InvalidReleaseNotesUrl(String),
    /// Manifest installer URL does not match the official GitHub Releases download path.
    #[error("release manifest installer URL '{0}' is not allowed")]
    InvalidInstallerUrl(String),
    /// Manifest installer `sha256` is not 64 lowercase hexadecimal characters.
    #[error("release manifest installer sha256 digest is invalid")]
    InvalidSha256,
    /// Manifest installer `size` is zero or exceeds [`MAX_INSTALLER_SIZE_BYTES`].
    #[error("release manifest installer size ({size} bytes) is out of bounds")]
    InvalidInstallerSize {
        /// Declared installer size in bytes.
        size: u64,
    },
}

/// Returns the canonical GitHub Release tag URL for a validated semver `version`.
#[must_use]
pub fn expected_release_notes_url(version: &str) -> String {
    format!("https://github.com/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases/tag/v{version}")
}

/// Returns the canonical GitHub Releases download URL prefix for `version`.
#[must_use]
pub fn expected_installer_url_prefix(version: &str) -> String {
    format!(
        "https://github.com/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases/download/v{version}/"
    )
}

/// Returns the canonical Windows x64 installer filename for `version`.
#[must_use]
pub fn expected_windows_installer_filename(version: &str) -> String {
    format!("avarum-v{version}-windows-x64-setup.exe")
}

/// Returns `true` when `raw` is a canonical official GitHub Release notes URL.
#[must_use]
pub fn is_allowed_release_notes_url(raw: &str) -> bool {
    let prefix =
        format!("https://github.com/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases/tag/v");
    let Some(version) = raw.strip_prefix(&prefix) else {
        return false;
    };
    is_canonical_release_version(version)
}

/// Verifies `signature_text` against `manifest_bytes` using the official embedded
/// [`TRUSTED_UPDATE_KEYS`] before parsing and validating the manifest JSON.
///
/// # Errors
///
/// Returns [`UpdateManifestError`] if the signature is invalid, no keys are
/// configured, the payload is malformed, or any field fails validation.
pub fn verify_and_parse_official_manifest(
    manifest_bytes: &[u8],
    signature_text: &str,
) -> Result<ReleaseManifest, UpdateManifestError> {
    verify_and_parse_manifest(manifest_bytes, signature_text, TRUSTED_UPDATE_KEYS)
}

/// Verifies `signature_text` against `manifest_bytes` using `trusted_keys`
/// strictly *before* parsing JSON, then validates all manifest fields.
///
/// # Errors
///
/// Returns [`UpdateManifestError`] if size limits are exceeded, the detached
/// Ed25519 signature fails strict verification, JSON deserialization fails, or
/// any manifest field violates schema/URL/digest invariants.
pub fn verify_and_parse_manifest(
    manifest_bytes: &[u8],
    signature_text: &str,
    trusted_keys: &[TrustedUpdateKey],
) -> Result<ReleaseManifest, UpdateManifestError> {
    if manifest_bytes.is_empty() || manifest_bytes.len() > MAX_RELEASE_MANIFEST_BYTES {
        return Err(UpdateManifestError::InvalidManifestSize {
            len: manifest_bytes.len(),
        });
    }
    if signature_text.len() > MAX_RELEASE_SIGNATURE_BYTES {
        return Err(UpdateManifestError::InvalidSignatureEncoding);
    }
    if trusted_keys.is_empty() {
        return Err(UpdateManifestError::NoTrustedKeys);
    }

    let trimmed_sig = signature_text.trim();
    if trimmed_sig.is_empty() {
        return Err(UpdateManifestError::InvalidSignatureEncoding);
    }
    let sig_bytes = BASE64_STANDARD
        .decode(trimmed_sig)
        .map_err(|_| UpdateManifestError::InvalidSignatureEncoding)?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| UpdateManifestError::InvalidSignatureEncoding)?;
    let signature = Signature::from_bytes(&sig_array);

    let verified = trusted_keys.iter().any(|key| {
        VerifyingKey::from_bytes(&key.public_key_bytes)
            .is_ok_and(|vk| vk.verify_strict(manifest_bytes, &signature).is_ok())
    });
    if !verified {
        return Err(UpdateManifestError::InvalidSignature);
    }

    let manifest: ReleaseManifest = serde_json::from_slice(manifest_bytes)
        .map_err(|err| UpdateManifestError::InvalidJson(err.to_string()))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// Validates schema version, semver syntax, URLs, SHA-256 format, and size bounds
/// for a decoded [`ReleaseManifest`].
///
/// # Errors
///
/// Returns [`UpdateManifestError`] if any field fails validation.
pub fn validate_manifest(manifest: &ReleaseManifest) -> Result<(), UpdateManifestError> {
    if manifest.schema_version != RELEASE_MANIFEST_SCHEMA_VERSION {
        return Err(UpdateManifestError::UnsupportedSchemaVersion {
            found: manifest.schema_version,
            expected: RELEASE_MANIFEST_SCHEMA_VERSION,
        });
    }
    if !is_canonical_release_version(&manifest.version) {
        return Err(UpdateManifestError::InvalidVersion(
            manifest.version.clone(),
        ));
    }
    if !is_valid_utc_rfc3339(&manifest.published_at) {
        return Err(UpdateManifestError::InvalidPublishedAt(
            manifest.published_at.clone(),
        ));
    }

    let expected_notes = expected_release_notes_url(&manifest.version);
    if manifest.release_notes_url != expected_notes {
        return Err(UpdateManifestError::InvalidReleaseNotesUrl(
            manifest.release_notes_url.clone(),
        ));
    }

    validate_installer_url(&manifest.version, &manifest.windows_x64.url)?;

    if !is_valid_sha256_hex(&manifest.windows_x64.sha256) {
        return Err(UpdateManifestError::InvalidSha256);
    }
    if manifest.windows_x64.size == 0 || manifest.windows_x64.size > MAX_INSTALLER_SIZE_BYTES {
        return Err(UpdateManifestError::InvalidInstallerSize {
            size: manifest.windows_x64.size,
        });
    }
    Ok(())
}

/// Evaluates whether a verified `manifest` should be offered as an update for
/// `current_version`, enforcing strict anti-downgrade and stable-only rules.
///
/// # Errors
///
/// Returns [`UpdateManifestError`] if `current_version` or `manifest` is invalid.
pub fn evaluate_manifest_update(
    current_version: &str,
    manifest: &ReleaseManifest,
) -> Result<UpdateCheckOutcome, UpdateManifestError> {
    validate_manifest(manifest)?;
    let Some((_, _, _, current_is_prerelease)) = parse_semver_core(current_version) else {
        return Err(UpdateManifestError::InvalidCurrentVersion(
            current_version.to_owned(),
        ));
    };
    let Some((_, _, _, manifest_is_prerelease)) = parse_semver_core(&manifest.version) else {
        return Err(UpdateManifestError::InvalidVersion(
            manifest.version.clone(),
        ));
    };

    let Some(ordering) = compare_semver(&manifest.version, current_version) else {
        return Err(UpdateManifestError::InvalidVersion(
            manifest.version.clone(),
        ));
    };

    match ordering {
        Ordering::Less | Ordering::Equal => Ok(UpdateCheckOutcome::UpToDate),
        Ordering::Greater => {
            if manifest_is_prerelease && !current_is_prerelease {
                return Ok(UpdateCheckOutcome::PrereleaseSkipped {
                    version: manifest.version.clone(),
                });
            }
            Ok(UpdateCheckOutcome::UpdateAvailable(manifest.clone()))
        }
    }
}

/// Returns `true` if `raw` is a 64-character lowercase hexadecimal SHA-256 string.
#[must_use]
pub fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Returns `true` when `raw` is a canonical release semver string without a
/// leading `v`, surrounding whitespace, or `+build` metadata.
#[must_use]
pub fn is_canonical_release_version(raw: &str) -> bool {
    !raw.contains('+') && normalize_semver(raw).is_some_and(|normalized| normalized == raw)
}

fn is_valid_utc_rfc3339(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return false;
    }
    let Some(year) = parse_fixed_u32(&raw[0..4]) else {
        return false;
    };
    let Some(month) = parse_fixed_u32(&raw[5..7]) else {
        return false;
    };
    let Some(day) = parse_fixed_u32(&raw[8..10]) else {
        return false;
    };
    let Some(hour) = parse_fixed_u32(&raw[11..13]) else {
        return false;
    };
    let Some(minute) = parse_fixed_u32(&raw[14..16]) else {
        return false;
    };
    let Some(second) = parse_fixed_u32(&raw[17..19]) else {
        return false;
    };
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

fn parse_fixed_u32(slice: &str) -> Option<u32> {
    if !slice.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    slice.parse::<u32>().ok()
}

fn validate_installer_url(version: &str, url: &str) -> Result<(), UpdateManifestError> {
    let prefix = expected_installer_url_prefix(version);
    let Some(filename) = url.strip_prefix(&prefix) else {
        return Err(UpdateManifestError::InvalidInstallerUrl(url.to_owned()));
    };
    if filename.is_empty()
        || filename.starts_with('.')
        || filename.contains("..")
        || filename.strip_suffix(".exe").is_none()
        || !filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(UpdateManifestError::InvalidInstallerUrl(url.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    fn test_keypair(seed_byte: u8) -> (SigningKey, TrustedUpdateKey) {
        let signing_key = SigningKey::from_bytes(&[seed_byte; 32]);
        let verifying_key = signing_key.verifying_key();
        let trusted = TrustedUpdateKey {
            id: "test-key",
            public_key_bytes: verifying_key.to_bytes(),
        };
        (signing_key, trusted)
    }

    fn sample_manifest(version: &str) -> ReleaseManifest {
        ReleaseManifest {
            schema_version: RELEASE_MANIFEST_SCHEMA_VERSION,
            version: version.to_owned(),
            published_at: "2026-12-27T12:00:00Z".to_owned(),
            release_notes_url: expected_release_notes_url(version),
            windows_x64: ReleaseAsset {
                url: format!(
                    "{}{}",
                    expected_installer_url_prefix(version),
                    expected_windows_installer_filename(version)
                ),
                sha256: "a".repeat(64),
                size: 12_345_678,
            },
        }
    }

    fn sign_bytes(signing_key: &SigningKey, payload: &[u8]) -> String {
        let sig = signing_key.sign(payload);
        format!("{}\n", BASE64_STANDARD.encode(sig.to_bytes()))
    }

    #[test]
    fn trusted_update_keys_are_configured_and_valid() {
        assert_ne!(TRUSTED_UPDATE_KEYS, []);
        for key in TRUSTED_UPDATE_KEYS {
            assert_ne!(key.id, "");
            let vk = VerifyingKey::from_bytes(&key.public_key_bytes)
                .expect("embedded public key must be a valid Ed25519 point");
            assert!(!vk.is_weak(), "embedded public key must not be weak");
        }
    }

    #[test]
    fn verify_and_parse_manifest_round_trips_valid_signed_payload() {
        let (signing_key, trusted) = test_keypair(0x11);
        let manifest = sample_manifest("0.3.0");
        let bytes = serde_json::to_vec_pretty(&manifest).expect("serialize");
        let sig = sign_bytes(&signing_key, &bytes);

        let verified = verify_and_parse_manifest(&bytes, &sig, &[trusted]).expect("verify");
        assert_eq!(verified, manifest);
    }

    #[test]
    fn verify_and_parse_manifest_checks_signature_before_json_parsing() {
        let (signing_key, trusted) = test_keypair(0x22);
        let garbage = b"{not valid json at all";
        let wrong_sig = sign_bytes(&signing_key, b"different bytes");

        let err = verify_and_parse_manifest(garbage, &wrong_sig, &[trusted]).unwrap_err();
        assert_eq!(err, UpdateManifestError::InvalidSignature);

        let valid_sig_on_garbage = sign_bytes(&signing_key, garbage);
        assert!(matches!(
            verify_and_parse_manifest(garbage, &valid_sig_on_garbage, &[trusted]),
            Err(UpdateManifestError::InvalidJson(_))
        ));

        let manifest_bytes = serde_json::to_vec(&sample_manifest("0.3.0")).expect("serialize");
        let untrusted_sig = sign_bytes(&signing_key, &manifest_bytes);
        assert_eq!(
            verify_and_parse_official_manifest(&manifest_bytes, &untrusted_sig).unwrap_err(),
            UpdateManifestError::InvalidSignature
        );
    }

    #[test]
    fn verify_and_parse_manifest_supports_key_rotation_list() {
        let (_old_sk, old_key) = test_keypair(0x01);
        let (new_sk, new_key) = test_keypair(0x02);
        let manifest = sample_manifest("0.4.0");
        let bytes = serde_json::to_vec(&manifest).expect("serialize");
        let sig = sign_bytes(&new_sk, &bytes);

        let verified =
            verify_and_parse_manifest(&bytes, &sig, &[old_key, new_key]).expect("rotation verify");
        assert_eq!(verified.version, "0.4.0");
    }

    #[test]
    fn verify_and_parse_manifest_rejects_tampered_bytes_wrong_key_and_size_caps() {
        let (signing_key, trusted) = test_keypair(0x33);
        let (_other_sk, other_trusted) = test_keypair(0x44);
        let manifest = sample_manifest("0.3.0");
        let mut bytes = serde_json::to_vec(&manifest).expect("serialize");
        let sig = sign_bytes(&signing_key, &bytes);

        assert_eq!(
            verify_and_parse_manifest(&bytes, &sig, &[other_trusted]).unwrap_err(),
            UpdateManifestError::InvalidSignature
        );
        assert_eq!(
            verify_and_parse_manifest(&bytes, &sig, &[]).unwrap_err(),
            UpdateManifestError::NoTrustedKeys
        );

        bytes.push(b' ');
        assert_eq!(
            verify_and_parse_manifest(&bytes, &sig, &[trusted]).unwrap_err(),
            UpdateManifestError::InvalidSignature
        );

        let huge = vec![b'x'; MAX_RELEASE_MANIFEST_BYTES + 1];
        assert_eq!(
            verify_and_parse_manifest(&huge, &sig, &[trusted]).unwrap_err(),
            UpdateManifestError::InvalidManifestSize {
                len: MAX_RELEASE_MANIFEST_BYTES + 1
            }
        );

        let huge_sig = "A".repeat(MAX_RELEASE_SIGNATURE_BYTES + 1);
        assert_eq!(
            verify_and_parse_manifest(b"{}", &huge_sig, &[trusted]).unwrap_err(),
            UpdateManifestError::InvalidSignatureEncoding
        );
    }

    #[test]
    fn validate_manifest_rejects_bad_urls_digests_and_bounds() {
        let mut bad_schema = sample_manifest("0.3.0");
        bad_schema.schema_version = 2;
        assert!(matches!(
            validate_manifest(&bad_schema),
            Err(UpdateManifestError::UnsupportedSchemaVersion {
                found: 2,
                expected: 1
            })
        ));

        let mut bad_version = sample_manifest("0.3.0");
        bad_version.version = "v0.3.0".to_owned();
        assert!(matches!(
            validate_manifest(&bad_version),
            Err(UpdateManifestError::InvalidVersion(_))
        ));
        bad_version.version = "0.3.0+build.1".to_owned();
        assert!(matches!(
            validate_manifest(&bad_version),
            Err(UpdateManifestError::InvalidVersion(_))
        ));

        let mut bad_timestamp = sample_manifest("0.3.0");
        bad_timestamp.published_at = "9999-99-99T99:99:99Z".to_owned();
        assert!(matches!(
            validate_manifest(&bad_timestamp),
            Err(UpdateManifestError::InvalidPublishedAt(_))
        ));
        bad_timestamp.published_at = "2026-02-29T00:00:00Z".to_owned();
        assert!(matches!(
            validate_manifest(&bad_timestamp),
            Err(UpdateManifestError::InvalidPublishedAt(_))
        ));
        bad_timestamp.published_at = "2024-02-29T23:59:59Z".to_owned();
        assert!(validate_manifest(&bad_timestamp).is_ok());

        let mut bad_notes = sample_manifest("0.3.0");
        bad_notes.release_notes_url = "https://evil.example/releases/tag/v0.3.0".to_owned();
        assert!(matches!(
            validate_manifest(&bad_notes),
            Err(UpdateManifestError::InvalidReleaseNotesUrl(_))
        ));

        let mut bad_installer = sample_manifest("0.3.0");
        bad_installer.windows_x64.url =
            "https://github.com/agoratopia/avarum/releases/download/v0.3.0/../evil.exe".to_owned();
        assert!(matches!(
            validate_manifest(&bad_installer),
            Err(UpdateManifestError::InvalidInstallerUrl(_))
        ));

        let mut uppercase_hash = sample_manifest("0.3.0");
        uppercase_hash.windows_x64.sha256 = "A".repeat(64);
        assert_eq!(
            validate_manifest(&uppercase_hash),
            Err(UpdateManifestError::InvalidSha256)
        );

        let mut zero_size = sample_manifest("0.3.0");
        zero_size.windows_x64.size = 0;
        assert_eq!(
            validate_manifest(&zero_size),
            Err(UpdateManifestError::InvalidInstallerSize { size: 0 })
        );

        let mut oversized = sample_manifest("0.3.0");
        oversized.windows_x64.size = MAX_INSTALLER_SIZE_BYTES + 1;
        assert_eq!(
            validate_manifest(&oversized),
            Err(UpdateManifestError::InvalidInstallerSize {
                size: MAX_INSTALLER_SIZE_BYTES + 1
            })
        );
    }

    #[test]
    fn evaluate_manifest_update_enforces_anti_downgrade_and_prerelease_policy() {
        let v030 = sample_manifest("0.3.0");
        assert_eq!(
            evaluate_manifest_update("0.2.0", &v030).expect("eval"),
            UpdateCheckOutcome::UpdateAvailable(v030.clone())
        );
        assert_eq!(
            evaluate_manifest_update("0.3.0", &v030).expect("eval"),
            UpdateCheckOutcome::UpToDate
        );
        assert_eq!(
            evaluate_manifest_update("0.3.1", &v030).expect("eval"),
            UpdateCheckOutcome::UpToDate
        );

        let rc = sample_manifest("0.4.0-rc.1");
        assert_eq!(
            evaluate_manifest_update("0.3.0", &rc).expect("eval"),
            UpdateCheckOutcome::PrereleaseSkipped {
                version: "0.4.0-rc.1".to_owned()
            }
        );
        assert_eq!(
            evaluate_manifest_update("0.4.0", &rc).expect("eval"),
            UpdateCheckOutcome::UpToDate
        );
        assert_eq!(
            evaluate_manifest_update("0.4.0-rc.0", &rc).expect("eval"),
            UpdateCheckOutcome::UpdateAvailable(rc)
        );
        let v040 = sample_manifest("0.4.0");
        assert_eq!(
            evaluate_manifest_update("0.4.0-rc.1", &v040).expect("eval"),
            UpdateCheckOutcome::UpdateAvailable(v040)
        );
    }

    #[test]
    fn allowed_release_notes_url_rejects_queries_fragments_and_foreign_hosts() {
        assert!(is_allowed_release_notes_url(
            "https://github.com/agoratopia/avarum/releases/tag/v0.3.0"
        ));
        assert!(!is_allowed_release_notes_url(
            "https://github.com/agoratopia/avarum/releases/tag/v0.3.0?foo=bar"
        ));
        assert!(!is_allowed_release_notes_url(
            "https://github.com/other/avarum/releases/tag/v0.3.0"
        ));
        assert!(!is_allowed_release_notes_url(
            "https://github.com/agoratopia/avarum/releases/tag/v0.3.0+build.1"
        ));
        assert!(!is_allowed_release_notes_url(
            "http://github.com/agoratopia/avarum/releases/tag/v0.3.0"
        ));
    }
}

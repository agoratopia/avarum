//! Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) credential
//! encryption at rest for secrets stored in `config.json`.
//!
//! Secrets are wrapped in a versioned `dpapi:v1:<base64>` envelope scoped to
//! the current Windows user account (`CRYPTPROTECT_UI_FORBIDDEN`, no machine
//! scope). Non-Windows targets keep plaintext strings in memory/disk (relying
//! on `0o600` file permissions) and reject DPAPI envelopes if copied from a
//! Windows host.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use thiserror::Error;

/// Versioned prefix identifying a Windows DPAPI-protected secret in `config.json`.
pub const DPAPI_V1_PREFIX: &str = "dpapi:v1:";

/// Failures returned while protecting or unprotecting a credential envelope.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DpapiError {
    /// Stored value starts with [`DPAPI_V1_PREFIX`] but has an empty or malformed body.
    #[error("Malformed encrypted credential envelope: {0}")]
    InvalidEnvelope(&'static str),
    /// Stored DPAPI payload is not valid standard base64.
    #[error("Encrypted credential payload is not valid base64.")]
    InvalidBase64,
    /// Decrypted bytes were not valid UTF-8.
    #[cfg(target_os = "windows")]
    #[error("Decrypted credential is not valid UTF-8.")]
    InvalidUtf8,
    /// Input secret exceeded the Win32 `u32` blob length limit.
    #[cfg(target_os = "windows")]
    #[error("Credential exceeds maximum supported byte length.")]
    PayloadTooLarge,
    /// `CryptProtectData` returned `FALSE` with the given Win32 error code.
    #[cfg(target_os = "windows")]
    #[error("Windows DPAPI failed to encrypt credential (error {0}).")]
    ProtectFailed(u32),
    /// `CryptUnprotectData` returned `FALSE` with the given Win32 error code.
    #[cfg(target_os = "windows")]
    #[error("Windows DPAPI failed to decrypt credential (error {0}).")]
    UnprotectFailed(u32),
    /// A `dpapi:v1:` envelope cannot be decrypted on non-Windows platforms.
    #[cfg(not(target_os = "windows"))]
    #[error("Windows DPAPI credentials cannot be decrypted on this platform.")]
    UnsupportedPlatform,
}

/// Returns `true` when `stored` carries the [`DPAPI_V1_PREFIX`] envelope prefix.
#[cfg(test)]
pub fn is_encrypted_secret(stored: &str) -> bool {
    stored.starts_with(DPAPI_V1_PREFIX)
}

/// Encrypts `plaintext` into a `dpapi:v1:<base64>` envelope on Windows.
///
/// Empty strings remain empty so unset optional credentials stay `""` in JSON.
/// On non-Windows targets, the plaintext string is returned unchanged.
///
/// # Errors
/// Returns [`DpapiError`] if Windows DPAPI encryption fails.
#[cfg_attr(not(target_os = "windows"), allow(clippy::unnecessary_wraps))]
pub fn encrypt_secret(plaintext: &str) -> Result<String, DpapiError> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }

    #[cfg(target_os = "windows")]
    {
        let ciphertext = platform::protect(plaintext.as_bytes())?;
        Ok(format!(
            "{DPAPI_V1_PREFIX}{}",
            BASE64_STANDARD.encode(ciphertext)
        ))
    }

    #[cfg(not(target_os = "windows"))]
    {
        Ok(plaintext.to_owned())
    }
}

/// Decrypts a stored credential field, returning `(plaintext, was_legacy_plaintext)`.
///
/// - Empty strings return `("", false)`.
/// - Values starting with [`DPAPI_V1_PREFIX`] are base64-decoded and decrypted
///   via Windows DPAPI, returning `(plaintext, false)`.
/// - Values without the envelope prefix are accepted as legacy plaintext so
///   existing configs migrate transparently, returning `(stored, true)`.
///
/// # Errors
/// Returns [`DpapiError`] if a `dpapi:v1:` envelope is malformed, corrupted, or
/// was encrypted for a different Windows user account.
pub fn decrypt_secret(stored: &str) -> Result<(String, bool), DpapiError> {
    if stored.is_empty() {
        return Ok((String::new(), false));
    }

    let Some(encoded) = stored.strip_prefix(DPAPI_V1_PREFIX) else {
        return Ok((stored.to_owned(), true));
    };

    if encoded.is_empty() {
        return Err(DpapiError::InvalidEnvelope("empty payload"));
    }

    let ciphertext = BASE64_STANDARD
        .decode(encoded)
        .map_err(|_| DpapiError::InvalidBase64)?;
    if ciphertext.is_empty() {
        return Err(DpapiError::InvalidEnvelope("empty decoded blob"));
    }

    #[cfg(target_os = "windows")]
    {
        let plain_bytes = platform::unprotect(&ciphertext)?;
        let plaintext = String::from_utf8(plain_bytes).map_err(|_| DpapiError::InvalidUtf8)?;
        Ok((plaintext, false))
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = ciphertext;
        Err(DpapiError::UnsupportedPlatform)
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod platform {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    use super::DpapiError;

    struct LocalBlobGuard {
        ptr: *mut u8,
        len: usize,
        zero_on_drop: bool,
    }

    impl Drop for LocalBlobGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `ptr` was allocated by `CryptProtectData`/`CryptUnprotectData`
                // with `len` valid writable bytes and must be freed via `LocalFree`.
                unsafe {
                    if self.zero_on_drop {
                        for i in 0..self.len {
                            self.ptr.add(i).write_volatile(0);
                        }
                    }
                    let _ = LocalFree(self.ptr.cast::<c_void>());
                }
            }
        }
    }

    pub(super) fn protect(plaintext: &[u8]) -> Result<Vec<u8>, DpapiError> {
        let len = u32::try_from(plaintext.len()).map_err(|_| DpapiError::PayloadTooLarge)?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: len,
            pbData: plaintext.as_ptr().cast_mut(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };

        // SAFETY: `in_blob` points to `plaintext` for the duration of the call,
        // optional pointers are null, and `out_blob` is owned by us on success
        // and freed by `LocalBlobGuard`.
        let ok = unsafe {
            CryptProtectData(
                &raw const in_blob,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_blob,
            )
        };
        if ok == 0 {
            // SAFETY: Calling `GetLastError` immediately after a failed Win32 call is safe.
            let code = unsafe { GetLastError() };
            return Err(DpapiError::ProtectFailed(code));
        }

        let out_len = out_blob.cbData as usize;
        let _guard = LocalBlobGuard {
            ptr: out_blob.pbData,
            len: out_len,
            zero_on_drop: false,
        };
        if out_blob.pbData.is_null() || out_len == 0 {
            return Err(DpapiError::ProtectFailed(0));
        }
        // SAFETY: `CryptProtectData` succeeded and returned `out_len` initialized bytes.
        let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_len) }.to_vec();
        Ok(bytes)
    }

    pub(super) fn unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, DpapiError> {
        let len = u32::try_from(ciphertext.len()).map_err(|_| DpapiError::PayloadTooLarge)?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: len,
            pbData: ciphertext.as_ptr().cast_mut(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };

        // SAFETY: `in_blob` points to `ciphertext` for the duration of the call,
        // `ppszDataDescr` is null (we do not request a description allocation),
        // and `out_blob` is zeroed and freed by `LocalBlobGuard`.
        let ok = unsafe {
            CryptUnprotectData(
                &raw const in_blob,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_blob,
            )
        };
        if ok == 0 {
            // SAFETY: Calling `GetLastError` immediately after a failed Win32 call is safe.
            let code = unsafe { GetLastError() };
            return Err(DpapiError::UnprotectFailed(code));
        }

        let out_len = out_blob.cbData as usize;
        let _guard = LocalBlobGuard {
            ptr: out_blob.pbData,
            len: out_len,
            zero_on_drop: true,
        };
        if out_blob.pbData.is_null() {
            if out_len > 0 {
                return Err(DpapiError::UnprotectFailed(0));
            }
            return Ok(Vec::new());
        }
        // SAFETY: `CryptUnprotectData` succeeded and returned `out_len` initialized bytes.
        let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_len) }.to_vec();
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_secret_round_trips_as_empty() {
        assert_eq!(encrypt_secret("").unwrap(), "");
        assert_eq!(decrypt_secret("").unwrap(), (String::new(), false));
    }

    #[test]
    fn legacy_plaintext_passes_through_and_flags_migration() {
        let (plain, legacy) = decrypt_secret("plain-api-token-123").unwrap();
        assert_eq!(plain, "plain-api-token-123");
        assert!(legacy);
        assert!(!is_encrypted_secret("plain-api-token-123"));
    }

    #[test]
    fn invalid_envelopes_are_rejected() {
        assert_eq!(
            decrypt_secret("dpapi:v1:"),
            Err(DpapiError::InvalidEnvelope("empty payload"))
        );
        assert_eq!(
            decrypt_secret("dpapi:v1:!!!not-base64!!!"),
            Err(DpapiError::InvalidBase64)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_dpapi_round_trip_and_tamper_detection() {
        let secret = "poesessid-0123456789abcdef-utf8-\u{2014}";
        let enc_a = encrypt_secret(secret).unwrap();
        let enc_b = encrypt_secret(secret).unwrap();

        assert!(is_encrypted_secret(&enc_a));
        assert!(!enc_a.contains(secret));
        assert_ne!(enc_a, enc_b, "DPAPI encryption should use fresh randomness");

        let (dec, legacy) = decrypt_secret(&enc_a).unwrap();
        assert_eq!(dec, secret);
        assert!(!legacy);

        // Corrupted / non-DPAPI blob must fail cleanly.
        assert!(matches!(
            decrypt_secret("dpapi:v1:AAAA"),
            Err(DpapiError::UnprotectFailed(_))
        ));

        // Tampering with a valid ciphertext byte must fail decryption.
        let mut raw = BASE64_STANDARD
            .decode(enc_a.strip_prefix(DPAPI_V1_PREFIX).unwrap())
            .unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        let tampered = format!("{DPAPI_V1_PREFIX}{}", BASE64_STANDARD.encode(raw));
        assert!(matches!(
            decrypt_secret(&tampered),
            Err(DpapiError::UnprotectFailed(_))
        ));
    }
}

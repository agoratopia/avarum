//! Release manifest keygen, signing, and verification CLI for Avarum releases.

use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use avarum_core::update::{
    MAX_RELEASE_MANIFEST_BYTES, MAX_RELEASE_SIGNATURE_BYTES, RELEASE_MANIFEST_SCHEMA_VERSION,
    ReleaseAsset, ReleaseManifest, TRUSTED_UPDATE_KEYS, TrustedUpdateKey,
    expected_installer_url_prefix, expected_release_notes_url, expected_windows_installer_filename,
    is_canonical_release_version, verify_and_parse_manifest,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::Utc;
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest as _, Sha256};

const SIGNING_KEY_ENV: &str = "AVARUM_UPDATE_SIGNING_KEY";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    let rest = &args[1..];
    match cmd {
        "keygen" => {
            if !rest.is_empty() {
                return Err(format!("unexpected arguments for keygen\n{}", usage()));
            }
            cmd_keygen()
        }
        "sign-manifest" => cmd_sign_manifest(rest),
        "verify-manifest" => cmd_verify_manifest(rest),
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown subcommand '{other}'\n{}", usage())),
    }
}

fn usage() -> String {
    [
        "Usage:",
        "  avarum-release-tool keygen",
        "  avarum-release-tool sign-manifest --version <X.Y.Z> --installer <path> --out-manifest <path> --out-sig <path> [--published-at <YYYY-MM-DDTHH:MM:SSZ>]",
        "  avarum-release-tool verify-manifest --version <X.Y.Z> --installer <path> --manifest <path> --sig <path>",
    ]
    .join("\n")
}

fn cmd_keygen() -> Result<(), String> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|err| format!("failed to read OS randomness: {err}"))?;
    let signing_key = SigningKey::from_bytes(&seed);
    let public_bytes = signing_key.verifying_key().to_bytes();
    let private_b64 = BASE64_STANDARD.encode(seed);
    let public_b64 = BASE64_STANDARD.encode(public_bytes);

    println!(
        "Private seed (base64, store in GitHub Environment secret {SIGNING_KEY_ENV} and password manager):"
    );
    println!("{private_b64}");
    println!();
    println!("Public key (base64):");
    println!("{public_b64}");
    println!();
    println!(
        "Public key (Rust [u8; 32] for TRUSTED_UPDATE_KEYS in crates/avarum-core/src/update.rs):"
    );
    println!("{}", format_rust_byte_array(&public_bytes));
    Ok(())
}

fn format_rust_byte_array(bytes: &[u8; 32]) -> String {
    let mut out = String::from("[\n");
    for chunk in bytes.chunks(8) {
        out.push_str("    ");
        for (idx, byte) in chunk.iter().enumerate() {
            if idx > 0 {
                out.push(' ');
            }
            let _ = write!(out, "0x{byte:02x},");
        }
        out.push('\n');
    }
    out.push(']');
    out
}

fn cmd_sign_manifest(args: &[String]) -> Result<(), String> {
    let parsed = parse_flags(
        args,
        &["--version", "--installer", "--out-manifest", "--out-sig"],
        &["--published-at"],
    )?;
    let version = required_flag(&parsed, "--version")?;
    let installer = PathBuf::from(required_flag(&parsed, "--installer")?);
    let out_manifest = PathBuf::from(required_flag(&parsed, "--out-manifest")?);
    let out_sig = PathBuf::from(required_flag(&parsed, "--out-sig")?);
    let published_at = parsed
        .get("--published-at")
        .cloned()
        .unwrap_or_else(|| Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string());

    let raw_key = env::var(SIGNING_KEY_ENV)
        .map_err(|_| format!("environment variable {SIGNING_KEY_ENV} is not set"))?;
    let signing_key = parse_signing_key(&raw_key)?;

    sign_manifest_to_files(
        version,
        &installer,
        &out_manifest,
        &out_sig,
        &published_at,
        &signing_key,
        TRUSTED_UPDATE_KEYS,
    )?;
    println!(
        "Signed release manifest for v{version}: {} and {}",
        out_manifest.display(),
        out_sig.display()
    );
    Ok(())
}

fn cmd_verify_manifest(args: &[String]) -> Result<(), String> {
    let parsed = parse_flags(
        args,
        &["--version", "--installer", "--manifest", "--sig"],
        &[],
    )?;
    let version = required_flag(&parsed, "--version")?;
    let installer = PathBuf::from(required_flag(&parsed, "--installer")?);
    let manifest_path = PathBuf::from(required_flag(&parsed, "--manifest")?);
    let sig_path = PathBuf::from(required_flag(&parsed, "--sig")?);

    verify_manifest_files(
        version,
        &installer,
        &manifest_path,
        &sig_path,
        TRUSTED_UPDATE_KEYS,
    )?;
    println!(
        "Verified release manifest for v{version}: {} matches {}",
        manifest_path.display(),
        installer.display()
    );
    Ok(())
}

fn parse_signing_key(raw: &str) -> Result<SigningKey, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{SIGNING_KEY_ENV} is empty"));
    }
    let decoded = BASE64_STANDARD
        .decode(trimmed)
        .map_err(|err| format!("{SIGNING_KEY_ENV} is not valid base64: {err}"))?;
    let seed: [u8; 32] = decoded
        .try_into()
        .map_err(|_| format!("{SIGNING_KEY_ENV} must decode to a 32-byte Ed25519 private seed"))?;
    Ok(SigningKey::from_bytes(&seed))
}

fn sign_manifest_to_files(
    version: &str,
    installer_path: &Path,
    out_manifest: &Path,
    out_sig: &Path,
    published_at: &str,
    signing_key: &SigningKey,
    trusted_keys: &[TrustedUpdateKey],
) -> Result<(), String> {
    validate_canonical_version(version)?;
    let expected_name = expected_windows_installer_filename(version);
    validate_installer_filename(installer_path, &expected_name)?;

    let (sha256, size) = hash_and_size_file(installer_path)?;
    let manifest = ReleaseManifest {
        schema_version: RELEASE_MANIFEST_SCHEMA_VERSION,
        version: version.to_owned(),
        published_at: published_at.to_owned(),
        release_notes_url: expected_release_notes_url(version),
        windows_x64: ReleaseAsset {
            url: format!(
                "{}{}",
                expected_installer_url_prefix(version),
                expected_name
            ),
            sha256,
            size,
        },
    };

    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| format!("failed to serialize release manifest: {err}"))?;
    manifest_bytes.push(b'\n');

    let signature = signing_key.sign(&manifest_bytes);
    let sig_text = format!("{}\n", BASE64_STANDARD.encode(signature.to_bytes()));

    verify_and_parse_manifest(&manifest_bytes, &sig_text, trusted_keys).map_err(|err| {
        format!("newly signed manifest failed verification against embedded trusted keys: {err}")
    })?;

    write_file_creating_parents(out_manifest, &manifest_bytes)?;
    write_file_creating_parents(out_sig, sig_text.as_bytes())?;
    Ok(())
}

fn verify_manifest_files(
    version: &str,
    installer_path: &Path,
    manifest_path: &Path,
    sig_path: &Path,
    trusted_keys: &[TrustedUpdateKey],
) -> Result<(), String> {
    validate_canonical_version(version)?;
    let manifest_bytes = read_bounded_bytes(manifest_path, MAX_RELEASE_MANIFEST_BYTES)?;
    let sig_bytes = read_bounded_bytes(sig_path, MAX_RELEASE_SIGNATURE_BYTES)?;
    let sig_text = String::from_utf8(sig_bytes)
        .map_err(|_| format!("{} is not valid UTF-8", sig_path.display()))?;

    let manifest = verify_and_parse_manifest(&manifest_bytes, &sig_text, trusted_keys)
        .map_err(|err| format!("manifest verification failed: {err}"))?;

    if manifest.version != version {
        return Err(format!(
            "manifest version '{}' does not match expected version '{version}'",
            manifest.version
        ));
    }

    let expected_name = expected_windows_installer_filename(version);
    validate_installer_filename(installer_path, &expected_name)?;
    let expected_url = format!(
        "{}{}",
        expected_installer_url_prefix(version),
        expected_name
    );
    if manifest.windows_x64.url != expected_url {
        return Err(format!(
            "manifest installer URL '{}' does not match expected '{expected_url}'",
            manifest.windows_x64.url
        ));
    }

    let (actual_sha256, actual_size) = hash_and_size_file(installer_path)?;
    if actual_size != manifest.windows_x64.size {
        return Err(format!(
            "installer size mismatch: manifest declares {} bytes, file is {actual_size} bytes",
            manifest.windows_x64.size
        ));
    }
    if actual_sha256 != manifest.windows_x64.sha256 {
        return Err(format!(
            "installer SHA-256 mismatch: manifest declares {}, file is {actual_sha256}",
            manifest.windows_x64.sha256
        ));
    }
    Ok(())
}

fn validate_canonical_version(version: &str) -> Result<(), String> {
    if !is_canonical_release_version(version) {
        return Err(format!(
            "version '{version}' must be canonical semver without a leading 'v' or build metadata"
        ));
    }
    Ok(())
}

fn validate_installer_filename(path: &Path, expected_name: &str) -> Result<(), String> {
    let actual_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("invalid installer path: {}", path.display()))?;
    if actual_name != expected_name {
        return Err(format!(
            "installer filename '{actual_name}' does not match expected '{expected_name}'"
        ));
    }
    Ok(())
}

fn hash_and_size_file(path: &Path) -> Result<(String, u64), String> {
    let mut file =
        File::open(path).map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        total = total
            .checked_add(u64::try_from(read).map_err(|_| "file size overflow".to_owned())?)
            .ok_or_else(|| "file size overflow".to_owned())?;
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok((hex, total))
}

fn read_bounded_bytes(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let file =
        File::open(path).map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let mut out = Vec::new();
    let limit = u64::try_from(max_bytes)
        .map_err(|_| "size limit overflow".to_owned())?
        .saturating_add(1);
    file.take(limit)
        .read_to_end(&mut out)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    if out.len() > max_bytes {
        return Err(format!(
            "{} exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    Ok(out)
}

fn write_file_creating_parents(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create directory {}: {err}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

fn parse_flags(
    args: &[String],
    required: &[&str],
    optional: &[&str],
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut map = std::collections::BTreeMap::new();
    let mut idx = 0;
    while idx < args.len() {
        let flag = args[idx].as_str();
        if !required.contains(&flag) && !optional.contains(&flag) {
            return Err(format!("unknown flag '{flag}'\n{}", usage()));
        }
        let value = args
            .get(idx + 1)
            .ok_or_else(|| format!("missing value for flag '{flag}'\n{}", usage()))?;
        if map.insert(flag.to_owned(), value.clone()).is_some() {
            return Err(format!("duplicate flag '{flag}'"));
        }
        idx += 2;
    }
    for req in required {
        if !map.contains_key(*req) {
            return Err(format!("missing required flag '{req}'\n{}", usage()));
        }
    }
    Ok(map)
}

fn required_flag<'a>(
    parsed: &'a std::collections::BTreeMap<String, String>,
    name: &str,
) -> Result<&'a str, String> {
    parsed
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("missing required flag '{name}'"))
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "avarum-release-tool-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn test_key(seed_byte: u8) -> (SigningKey, TrustedUpdateKey) {
        let sk = SigningKey::from_bytes(&[seed_byte; 32]);
        let trusted = TrustedUpdateKey {
            id: "test",
            public_key_bytes: sk.verifying_key().to_bytes(),
        };
        (sk, trusted)
    }

    #[test]
    fn sign_and_verify_manifest_round_trip_and_detects_tampering() {
        let dir = unique_temp_dir("roundtrip");
        let installer = dir.join("avarum-v0.3.0-windows-x64-setup.exe");
        let manifest_path = dir.join("latest.json");
        let sig_path = dir.join("latest.json.sig");
        fs::write(&installer, b"fake-inno-installer-payload").expect("write installer");

        let (sk, trusted) = test_key(0x5a);
        sign_manifest_to_files(
            "0.3.0",
            &installer,
            &manifest_path,
            &sig_path,
            "2026-12-27T12:00:00Z",
            &sk,
            &[trusted],
        )
        .expect("sign manifest");

        verify_manifest_files("0.3.0", &installer, &manifest_path, &sig_path, &[trusted])
            .expect("verify manifest");

        let wrong_version =
            verify_manifest_files("0.3.1", &installer, &manifest_path, &sig_path, &[trusted])
                .unwrap_err();
        assert!(
            wrong_version.contains("does not match expected version"),
            "unexpected error: {wrong_version}"
        );

        fs::write(&installer, b"FAKE-inno-installer-payload").expect("tamper same-size installer");
        let tampered_hash =
            verify_manifest_files("0.3.0", &installer, &manifest_path, &sig_path, &[trusted])
                .unwrap_err();
        assert!(
            tampered_hash.contains("SHA-256 mismatch"),
            "unexpected error: {tampered_hash}"
        );

        fs::write(&installer, b"tampered-installer-payload!extra")
            .expect("tamper different-size installer");
        let tampered_size =
            verify_manifest_files("0.3.0", &installer, &manifest_path, &sig_path, &[trusted])
                .unwrap_err();
        assert!(
            tampered_size.contains("installer size mismatch"),
            "unexpected error: {tampered_size}"
        );

        fs::write(&installer, b"fake-inno-installer-payload").expect("restore installer");
        let mut manifest_bytes = fs::read(&manifest_path).expect("read manifest");
        manifest_bytes.push(b' ');
        fs::write(&manifest_path, manifest_bytes).expect("tamper manifest");
        let tampered_manifest =
            verify_manifest_files("0.3.0", &installer, &manifest_path, &sig_path, &[trusted])
                .unwrap_err();
        assert!(
            tampered_manifest.contains("signature verification failed"),
            "unexpected error: {tampered_manifest}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_manifest_fails_when_key_not_in_trusted_list() {
        let dir = unique_temp_dir("untrusted");
        let installer = dir.join("avarum-v0.3.0-windows-x64-setup.exe");
        let manifest_path = dir.join("latest.json");
        let sig_path = dir.join("latest.json.sig");
        fs::write(&installer, b"payload").expect("write installer");

        let (sk, _trusted) = test_key(0x11);
        let (_other_sk, other_trusted) = test_key(0x22);
        let err = sign_manifest_to_files(
            "0.3.0",
            &installer,
            &manifest_path,
            &sig_path,
            "2026-12-27T12:00:00Z",
            &sk,
            &[other_trusted],
        )
        .unwrap_err();
        assert!(err.contains("embedded trusted keys"));
        assert!(!manifest_path.exists());
        assert!(!sig_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_signing_key_validates_base64_and_length() {
        let valid = BASE64_STANDARD.encode([0x42u8; 32]);
        assert!(parse_signing_key(&valid).is_ok());
        assert!(parse_signing_key("").is_err());
        assert!(parse_signing_key("not-base64!!!").is_err());
        assert!(parse_signing_key(&BASE64_STANDARD.encode([0u8; 16])).is_err());
    }
}

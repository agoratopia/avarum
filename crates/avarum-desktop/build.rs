//! Build script for `avarum-desktop` that embeds `assets/icon.ico` and Win32
//! `VS_VERSIONINFO` metadata into the Windows MSVC executable as standard
//! `RT_GROUP_ICON` / `RT_ICON` / `RT_VERSION` resources without external build
//! dependencies or `rc.exe`.

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const LANG_EN_US: u16 = 0x0409;
const CODEPAGE_UNICODE: u16 = 0x04B0;
const MEM_FLAGS_ICON: u16 = 0x1010;
const MEM_FLAGS_GROUP_ICON: u16 = 0x1030;
const MEM_FLAGS_VERSION: u16 = 0x0030;
const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;
const VS_FFI_STRUCVERSION: u32 = 0x0001_0000;
const VS_FFI_FILEFLAGSMASK: u32 = 0x0000_003F;
const VS_FF_PRERELEASE: u32 = 0x0000_0002;
const VOS_NT_WINDOWS32: u32 = 0x0004_0004;
const VFT_APP: u32 = 0x0000_0001;

/// Package metadata embedded into the Windows `RT_VERSION` resource.
struct VersionMeta {
    major: u16,
    minor: u16,
    patch: u16,
    prerelease: bool,
    product_version: String,
    file_version: String,
}

impl VersionMeta {
    fn from_cargo_env() -> Result<Self, String> {
        let product_version = env::var("CARGO_PKG_VERSION")
            .map_err(|_| "CARGO_PKG_VERSION must be set".to_owned())?;
        let major = parse_cargo_u16("CARGO_PKG_VERSION_MAJOR")?;
        let minor = parse_cargo_u16("CARGO_PKG_VERSION_MINOR")?;
        let patch = parse_cargo_u16("CARGO_PKG_VERSION_PATCH")?;
        let prerelease = !env::var("CARGO_PKG_VERSION_PRE")
            .unwrap_or_default()
            .is_empty();
        let file_version = format!("{major}.{minor}.{patch}.0");
        Ok(Self {
            major,
            minor,
            patch,
            prerelease,
            product_version,
            file_version,
        })
    }

    fn string_entries(&self) -> [(&'static str, &str); 8] {
        [
            ("CompanyName", "agoratopia"),
            ("FileDescription", "Avarum"),
            ("FileVersion", self.file_version.as_str()),
            ("InternalName", "avarum"),
            ("LegalCopyright", "Copyright (c) 2026 agoratopia"),
            ("OriginalFilename", "avarum.exe"),
            ("ProductName", "Avarum"),
            ("ProductVersion", self.product_version.as_str()),
        ]
    }
}

fn parse_cargo_u16(var: &str) -> Result<u16, String> {
    let raw = env::var(var).map_err(|_| format!("{var} must be set"))?;
    raw.parse::<u16>()
        .map_err(|err| format!("invalid {var}='{raw}': {err}"))
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    let ico_bytes =
        fs::read(&ico_path).expect("failed to read crates/avarum-desktop/assets/icon.ico");
    let version_meta = VersionMeta::from_cargo_env().expect("invalid Cargo package version");

    // Validate and build the Win32 resource payload on every platform so Linux CI
    // exercises the generator too, then write and link only on Windows MSVC.
    let res_bytes =
        build_win32_res(&ico_bytes, &version_meta).expect("failed to build Win32 resources");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let res_path = out_dir.join("avarum_desktop.res");
    fs::write(&res_path, res_bytes).expect("failed to write compiled Win32 resource");

    println!("cargo:rustc-link-arg-bin=avarum={}", res_path.display());
}

/// Builds a 32-bit Win32 `.res` binary containing `RT_ICON` frames,
/// `RT_GROUP_ICON` directory at ID 1, and `RT_VERSION` (`VS_VERSION_INFO`) at ID 1.
fn build_win32_res(ico: &[u8], version: &VersionMeta) -> Result<Vec<u8>, String> {
    let mut res = Vec::with_capacity(ico.len() + 2048);
    // Standard 32-byte null header marking a 32-bit Win32 .res file.
    append_resource_record(&mut res, 0, 0, 0, 0, &[]);
    append_icon_resources(&mut res, ico)?;

    let version_payload = build_version_info(version)?;
    verify_version_info(&version_payload, version)?;
    // Also exercise an even-length prerelease string so inter-block 4-byte
    // padding before VarFileInfo and VS_FF_PRERELEASE are always validated.
    let prerelease_probe = VersionMeta {
        major: 0,
        minor: 1,
        patch: 10,
        prerelease: true,
        product_version: "0.1.10-rc1".to_owned(),
        file_version: "0.1.10.0".to_owned(),
    };
    let probe_payload = build_version_info(&prerelease_probe)?;
    verify_version_info(&probe_payload, &prerelease_probe)?;
    append_resource_record(
        &mut res,
        RT_VERSION,
        1,
        MEM_FLAGS_VERSION,
        LANG_EN_US,
        &version_payload,
    );

    Ok(res)
}

/// Appends one `RT_ICON` record per image frame and an `RT_GROUP_ICON`
/// directory at ID 1 from a Windows `.ico` payload.
fn append_icon_resources(res: &mut Vec<u8>, ico: &[u8]) -> Result<(), String> {
    if ico.len() < 6 {
        return Err("ICO file shorter than 6-byte ICONDIR header".to_owned());
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if reserved != 0 || ico_type != 1 || count == 0 {
        return Err(format!(
            "unexpected ICONDIR header (reserved={reserved}, type={ico_type}, count={count})"
        ));
    }
    let dir_end = 6usize
        .checked_add(count.saturating_mul(16))
        .ok_or_else(|| "ICO directory overflow".to_owned())?;
    if ico.len() < dir_end {
        return Err("ICO file truncated in ICONDIRENTRY table".to_owned());
    }

    let mut group_payload = Vec::with_capacity(6 + count * 14);
    group_payload.extend_from_slice(&0u16.to_le_bytes());
    group_payload.extend_from_slice(&1u16.to_le_bytes());
    let count_u16 = u16::try_from(count).map_err(|_| "too many ICO frames".to_owned())?;
    group_payload.extend_from_slice(&count_u16.to_le_bytes());

    for idx in 0..count {
        let off = 6 + idx * 16;
        let width = ico[off];
        let height = ico[off + 1];
        let color_count = ico[off + 2];
        let entry_reserved = ico[off + 3];
        let raw_planes = u16::from_le_bytes([ico[off + 4], ico[off + 5]]);
        let raw_bpp = u16::from_le_bytes([ico[off + 6], ico[off + 7]]);
        let bytes_in_res =
            u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]]);
        let image_offset =
            u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]]);

        let start =
            usize::try_from(image_offset).map_err(|_| "image offset overflow".to_owned())?;
        let len = usize::try_from(bytes_in_res).map_err(|_| "image length overflow".to_owned())?;
        if len == 0 {
            return Err(format!("ICO frame {idx} has zero length"));
        }
        if start < dir_end {
            return Err(format!(
                "ICO frame {idx} overlaps ICONDIR/ICONDIRENTRY header"
            ));
        }
        let end = start
            .checked_add(len)
            .ok_or_else(|| "image slice overflow".to_owned())?;
        let frame = ico
            .get(start..end)
            .ok_or_else(|| format!("ICO frame {idx} out of bounds"))?;

        let icon_id = u16::try_from(idx + 1).map_err(|_| "icon resource ID overflow".to_owned())?;
        append_resource_record(res, RT_ICON, icon_id, MEM_FLAGS_ICON, LANG_EN_US, frame);

        let planes = if raw_planes == 0 { 1 } else { raw_planes };
        let bpp = if raw_bpp != 0 {
            raw_bpp
        } else if !frame.starts_with(b"\x89PNG\r\n\x1a\n") && frame.len() >= 16 {
            u16::from_le_bytes([frame[14], frame[15]])
        } else {
            32
        };
        group_payload.push(width);
        group_payload.push(height);
        group_payload.push(color_count);
        group_payload.push(entry_reserved);
        group_payload.extend_from_slice(&planes.to_le_bytes());
        group_payload.extend_from_slice(&bpp.to_le_bytes());
        group_payload.extend_from_slice(&bytes_in_res.to_le_bytes());
        group_payload.extend_from_slice(&icon_id.to_le_bytes());
    }

    append_resource_record(
        res,
        RT_GROUP_ICON,
        1,
        MEM_FLAGS_GROUP_ICON,
        LANG_EN_US,
        &group_payload,
    );
    Ok(())
}

/// Encodes a Win32 Unicode `VS_VERSIONINFO` block containing `VS_FIXEDFILEINFO`,
/// an en-US Unicode `StringFileInfo` table, and matching `VarFileInfo` translation.
fn build_version_info(version: &VersionMeta) -> Result<Vec<u8>, String> {
    let entries = version.string_entries();
    let string_table = build_string_table("040904B0", &entries)?;
    let string_file_info = build_container_block("StringFileInfo", 1, &[&string_table])?;
    let var_entry = build_var_entry(LANG_EN_US, CODEPAGE_UNICODE)?;
    let var_file_info = build_container_block("VarFileInfo", 1, &[&var_entry])?;

    let mut out = Vec::with_capacity(1024);
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength (patched below)
    out.extend_from_slice(&52u16.to_le_bytes()); // wValueLength = sizeof(VS_FIXEDFILEINFO)
    out.extend_from_slice(&0u16.to_le_bytes()); // wType = binary
    push_utf16_nul(&mut out, "VS_VERSION_INFO");
    pad_to_4(&mut out);

    // VS_FIXEDFILEINFO (13 DWORDs = 52 bytes)
    let version_high = (u32::from(version.major) << 16) | u32::from(version.minor);
    let version_low = u32::from(version.patch) << 16;
    let file_flags = if version.prerelease {
        VS_FF_PRERELEASE
    } else {
        0
    };
    for word in [
        VS_FFI_SIGNATURE,
        VS_FFI_STRUCVERSION,
        version_high,
        version_low,
        version_high,
        version_low,
        VS_FFI_FILEFLAGSMASK,
        file_flags,
        VOS_NT_WINDOWS32,
        VFT_APP,
        0,
        0,
        0,
    ] {
        out.extend_from_slice(&word.to_le_bytes());
    }

    pad_to_4(&mut out);
    out.extend_from_slice(&string_file_info);
    pad_to_4(&mut out);
    out.extend_from_slice(&var_file_info);

    patch_block_length(&mut out)?;
    Ok(out)
}

fn build_string_table(lang_codepage: &str, entries: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    let mut children = Vec::with_capacity(entries.len());
    for &(key, value) in entries {
        children.push(build_string_entry(key, value)?);
    }
    let child_refs: Vec<&[u8]> = children.iter().map(Vec::as_slice).collect();
    build_container_block(lang_codepage, 1, &child_refs)
}

fn build_string_entry(key: &str, value: &str) -> Result<Vec<u8>, String> {
    let value_units = value
        .encode_utf16()
        .count()
        .checked_add(1)
        .ok_or_else(|| "string value length overflow".to_owned())?;
    let value_units_u16 =
        u16::try_from(value_units).map_err(|_| "string value exceeds u16 words".to_owned())?;

    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength (patched below)
    out.extend_from_slice(&value_units_u16.to_le_bytes()); // wValueLength in UTF-16 words
    out.extend_from_slice(&1u16.to_le_bytes()); // wType = text
    push_utf16_nul(&mut out, key);
    pad_to_4(&mut out);
    push_utf16_nul(&mut out, value);

    patch_block_length(&mut out)?;
    Ok(out)
}

fn build_var_entry(lang_id: u16, codepage: u16) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(40);
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength (patched below)
    out.extend_from_slice(&4u16.to_le_bytes()); // wValueLength in bytes
    out.extend_from_slice(&0u16.to_le_bytes()); // wType = binary
    push_utf16_nul(&mut out, "Translation");
    pad_to_4(&mut out);
    out.extend_from_slice(&lang_id.to_le_bytes());
    out.extend_from_slice(&codepage.to_le_bytes());

    patch_block_length(&mut out)?;
    Ok(out)
}

fn build_container_block(
    key: &str,
    block_type: u16,
    children: &[&[u8]],
) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength (patched below)
    out.extend_from_slice(&0u16.to_le_bytes()); // wValueLength = 0
    out.extend_from_slice(&block_type.to_le_bytes());
    push_utf16_nul(&mut out, key);
    pad_to_4(&mut out);
    for (idx, child) in children.iter().enumerate() {
        if idx > 0 {
            pad_to_4(&mut out);
        }
        out.extend_from_slice(child);
    }

    patch_block_length(&mut out)?;
    Ok(out)
}

fn patch_block_length(buf: &mut [u8]) -> Result<(), String> {
    let len =
        u16::try_from(buf.len()).map_err(|_| "VS_VERSIONINFO block exceeds 64 KiB".to_owned())?;
    buf[0..2].copy_from_slice(&len.to_le_bytes());
    Ok(())
}

fn push_utf16_nul(out: &mut Vec<u8>, text: &str) {
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
}

fn pad_to_4(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// Walks the encoded `VS_VERSIONINFO` binary tree using Win32 4-byte block
/// alignment rules so layout errors fail builds on every OS.
fn verify_version_info(payload: &[u8], version: &VersionMeta) -> Result<(), String> {
    let (root_len, root_val_len, root_type, root_key, mut pos) = parse_block_header(payload, 0)?;
    if root_len != payload.len() {
        return Err(format!(
            "VS_VERSIONINFO wLength={root_len} != payload len {}",
            payload.len()
        ));
    }
    if root_key != "VS_VERSION_INFO" || root_type != 0 || root_val_len != 52 {
        return Err(format!(
            "unexpected VS_VERSIONINFO header (key={root_key}, type={root_type}, val_len={root_val_len})"
        ));
    }
    verify_fixed_file_info(payload, pos, version)?;
    pos = align4(pos + 52);

    let mut found_strings = Vec::new();
    let mut found_translation = None;
    while pos < root_len {
        let (child_len, _, _, child_key, child_body) = parse_block_header(payload, pos)?;
        if child_len == 0 {
            return Err(format!("child block '{child_key}' has zero wLength"));
        }
        let child_end = pos + child_len;
        if child_end > root_len {
            return Err(format!("child block '{child_key}' extends past root"));
        }
        match child_key.as_str() {
            "StringFileInfo" => {
                found_strings = parse_string_file_info(payload, child_body, child_end)?;
            }
            "VarFileInfo" => {
                found_translation = Some(parse_var_file_info(payload, child_body)?);
            }
            other => return Err(format!("unexpected VS_VERSIONINFO child '{other}'")),
        }
        pos = align4(child_end);
    }

    let expected: Vec<(String, String)> = version
        .string_entries()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    if found_strings != expected {
        return Err("StringFileInfo entries did not round-trip".to_owned());
    }
    if found_translation != Some((LANG_EN_US, CODEPAGE_UNICODE)) {
        return Err("VarFileInfo Translation entry did not round-trip".to_owned());
    }
    Ok(())
}

fn verify_fixed_file_info(payload: &[u8], pos: usize, version: &VersionMeta) -> Result<(), String> {
    let sig = read_u32(payload, pos)?;
    if sig != VS_FFI_SIGNATURE {
        return Err(format!("unexpected VS_FIXEDFILEINFO signature {sig:#x}"));
    }
    let expected_high = (u32::from(version.major) << 16) | u32::from(version.minor);
    let expected_low = u32::from(version.patch) << 16;
    if read_u32(payload, pos + 8)? != expected_high || read_u32(payload, pos + 12)? != expected_low
    {
        return Err("VS_FIXEDFILEINFO file version mismatch".to_owned());
    }
    if read_u32(payload, pos + 16)? != expected_high || read_u32(payload, pos + 20)? != expected_low
    {
        return Err("VS_FIXEDFILEINFO product version mismatch".to_owned());
    }
    let expected_flags = if version.prerelease {
        VS_FF_PRERELEASE
    } else {
        0
    };
    if read_u32(payload, pos + 28)? != expected_flags {
        return Err("VS_FIXEDFILEINFO file flags mismatch".to_owned());
    }
    Ok(())
}

fn parse_string_file_info(
    payload: &[u8],
    child_body: usize,
    child_end: usize,
) -> Result<Vec<(String, String)>, String> {
    let (tbl_len, _, _, tbl_key, mut tbl_pos) = parse_block_header(payload, child_body)?;
    if tbl_key != "040904B0" {
        return Err(format!("unexpected StringTable key '{tbl_key}'"));
    }
    let tbl_end = child_body + tbl_len;
    if tbl_len == 0 || tbl_end > child_end {
        return Err("StringTable wLength out of bounds".to_owned());
    }
    let mut entries = Vec::new();
    while tbl_pos < tbl_end {
        let (str_len, val_words, str_type, str_key, val_pos) =
            parse_block_header(payload, tbl_pos)?;
        if str_len == 0 {
            return Err(format!("String '{str_key}' has zero wLength"));
        }
        if str_type != 1 {
            return Err(format!("String '{str_key}' must have wType=1"));
        }
        let (val_str, val_end) = read_utf16_nul(payload, val_pos)?;
        let expected_bytes = usize::from(val_words) * 2;
        if val_end - val_pos != expected_bytes {
            return Err(format!(
                "String '{str_key}' wValueLength={val_words} words != {} bytes",
                val_end - val_pos
            ));
        }
        if val_end != tbl_pos + str_len {
            return Err(format!("String '{str_key}' wLength mismatch"));
        }
        entries.push((str_key, val_str));
        tbl_pos = align4(tbl_pos + str_len);
    }
    Ok(entries)
}

fn parse_var_file_info(payload: &[u8], child_body: usize) -> Result<(u16, u16), String> {
    let (var_len, var_val_len, var_type, var_key, var_val_pos) =
        parse_block_header(payload, child_body)?;
    if var_key != "Translation" || var_type != 0 || var_val_len != 4 {
        return Err("unexpected Translation Var entry".to_owned());
    }
    if var_val_pos + 4 != child_body + var_len {
        return Err("Translation Var wLength mismatch".to_owned());
    }
    let lang = read_u16(payload, var_val_pos)?;
    let cp = read_u16(payload, var_val_pos + 2)?;
    Ok((lang, cp))
}

fn parse_block_header(
    data: &[u8],
    start: usize,
) -> Result<(usize, u16, u16, String, usize), String> {
    let w_length = usize::from(read_u16(data, start)?);
    let w_value_length = read_u16(data, start + 2)?;
    let w_type = read_u16(data, start + 4)?;
    let (key, after_key) = read_utf16_nul(data, start + 6)?;
    let body_start = align4(after_key);
    Ok((w_length, w_value_length, w_type, key, body_start))
}

fn read_u16(data: &[u8], offset: usize) -> Result<u16, String> {
    let bytes = data
        .get(offset..offset + 2)
        .ok_or_else(|| format!("unexpected EOF reading u16 at {offset}"))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32, String> {
    let bytes = data
        .get(offset..offset + 4)
        .ok_or_else(|| format!("unexpected EOF reading u32 at {offset}"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_utf16_nul(data: &[u8], mut offset: usize) -> Result<(String, usize), String> {
    let mut units = Vec::new();
    loop {
        let unit = read_u16(data, offset)?;
        offset += 2;
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    let text = String::from_utf16(&units).map_err(|err| format!("invalid UTF-16: {err}"))?;
    Ok((text, offset))
}

fn align4(offset: usize) -> usize {
    (offset + 3) & !3
}

fn append_resource_record(
    out: &mut Vec<u8>,
    type_id: u16,
    name_id: u16,
    mem_flags: u16,
    lang_id: u16,
    data: &[u8],
) {
    let data_size = u32::try_from(data.len()).expect("resource payload fits in u32");
    out.extend_from_slice(&data_size.to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // TYPE ordinal marker
    out.extend_from_slice(&type_id.to_le_bytes()); // TYPE id
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // NAME ordinal marker
    out.extend_from_slice(&name_id.to_le_bytes()); // NAME id
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&mem_flags.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&lang_id.to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

//! Build script for `avarum-desktop` that embeds `assets/icon.ico` into the
//! Windows MSVC executable as standard `RT_GROUP_ICON` / `RT_ICON` Win32
//! resources without external build dependencies or `rc.exe`.

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANG_EN_US: u16 = 0x0409;
const MEM_FLAGS_ICON: u16 = 0x1010;
const MEM_FLAGS_GROUP_ICON: u16 = 0x1030;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    let ico_bytes =
        fs::read(&ico_path).expect("failed to read crates/avarum-desktop/assets/icon.ico");

    // Validate and build the Win32 resource payload on every platform so Linux CI
    // exercises the converter too, then write and link only on Windows MSVC.
    let res_bytes = build_win32_icon_res(&ico_bytes).expect("invalid assets/icon.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let res_path = out_dir.join("avarum_desktop_icon.res");
    fs::write(&res_path, res_bytes).expect("failed to write compiled Win32 icon resource");

    println!("cargo:rustc-link-arg-bin=avarum={}", res_path.display());
}

/// Converts a Windows `.ico` payload into a 32-bit Win32 `.res` binary containing
/// one `RT_ICON` record per image frame and an `RT_GROUP_ICON` directory at ID 1.
fn build_win32_icon_res(ico: &[u8]) -> Result<Vec<u8>, String> {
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

    let mut res = Vec::with_capacity(ico.len() + 512);
    // Standard 32-byte null header marking a 32-bit Win32 .res file.
    append_resource_record(&mut res, 0, 0, 0, 0, &[]);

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
        append_resource_record(
            &mut res,
            RT_ICON,
            icon_id,
            MEM_FLAGS_ICON,
            LANG_EN_US,
            frame,
        );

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
        &mut res,
        RT_GROUP_ICON,
        1,
        MEM_FLAGS_GROUP_ICON,
        LANG_EN_US,
        &group_payload,
    );

    Ok(res)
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

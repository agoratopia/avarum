//! Embedded multi-resolution application icon decoding for window chrome,
//! Windows taskbar, and the Windows system tray.
//!
//! Reads uncompressed 32-bit BGRA DIB frames directly out of the bundled
//! `assets/icon.ico` (the same asset compiled into `avarum.exe`'s Win32
//! resource table by `build.rs`), keeping a single source of truth with zero
//! extra runtime dependencies.

use dioxus::desktop::tao::window::Icon as WindowIcon;

/// Multi-resolution Windows `.ico` containing optically tuned frames from
/// `16x16` through `256x256` (`16..=64` stored as 32-bit BGRA DIBs).
const APP_ICON_ICO: &[u8] = include_bytes!("../assets/icon.ico");
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Target icon dimension (px) for the small window icon (`ICON_SMALL`).
pub const WINDOW_ICON_SIZE: u32 = 32;
/// Target icon dimension (px) for the Windows taskbar / Alt+Tab icon (`ICON_BIG`).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const TASKBAR_ICON_SIZE: u32 = 64;
/// Target icon dimension (px) for the Windows system tray icon.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const TRAY_ICON_SIZE: u32 = 32;

/// Decodes the best-matching uncompressed 32-bit BGRA DIB frame from `ico`
/// for `target_size`, returning top-down `(rgba, width, height)`.
///
/// Prefers an exact `target_size * target_size` match and otherwise selects the
/// closest uncompressed 32-bit DIB frame by width. PNG-compressed ICO frames
/// (such as `256x256` Vista+ entries) and malformed/truncated entries are
/// skipped safely.
pub fn decode_ico_rgba(ico: &[u8], target_size: u32) -> Option<(Vec<u8>, u32, u32)> {
    if ico.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if reserved != 0 || ico_type != 1 || count == 0 {
        return None;
    }
    let dir_end = 6usize.checked_add(count.checked_mul(16)?)?;
    if ico.len() < dir_end {
        return None;
    }

    let mut best: Option<(u64, &[u8], u32, u32)> = None;
    for idx in 0..count {
        let off = 6 + idx * 16;
        let width = match u32::from(ico[off]) {
            0 => 256,
            w => w,
        };
        let height = match u32::from(ico[off + 1]) {
            0 => 256,
            h => h,
        };
        let Ok(bytes_in_res) = usize::try_from(u32::from_le_bytes([
            ico[off + 8],
            ico[off + 9],
            ico[off + 10],
            ico[off + 11],
        ])) else {
            continue;
        };
        let Ok(image_offset) = usize::try_from(u32::from_le_bytes([
            ico[off + 12],
            ico[off + 13],
            ico[off + 14],
            ico[off + 15],
        ])) else {
            continue;
        };
        let Some(end) = image_offset.checked_add(bytes_in_res) else {
            continue;
        };
        let Some(payload) = ico.get(image_offset..end) else {
            continue;
        };
        if !is_uncompressed_32bpp_dib(payload, width, height) {
            continue;
        }
        let distance =
            u64::from(width.abs_diff(target_size)) + u64::from(height.abs_diff(target_size));
        let replace = best.is_none_or(|(best_dist, _, _, _)| distance < best_dist);
        if replace {
            best = Some((distance, payload, width, height));
            if distance == 0 {
                break;
            }
        }
    }

    let (_, payload, width, height) = best?;
    decode_32bpp_dib_rgba(payload, width, height).map(|rgba| (rgba, width, height))
}

fn is_uncompressed_32bpp_dib(payload: &[u8], expected_w: u32, expected_h: u32) -> bool {
    if payload.len() < 40 || payload.starts_with(PNG_SIGNATURE) {
        return false;
    }
    let header_size = usize::try_from(u32::from_le_bytes([
        payload[0], payload[1], payload[2], payload[3],
    ]))
    .unwrap_or(0);
    if header_size < 40 || header_size > payload.len() {
        return false;
    }
    let bi_width = i32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let bi_height = i32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
    let bi_bit_count = u16::from_le_bytes([payload[14], payload[15]]);
    let bi_compression = u32::from_le_bytes([payload[16], payload[17], payload[18], payload[19]]);
    if bi_bit_count != 32 || bi_compression != 0 || bi_width <= 0 || bi_height == 0 {
        return false;
    }
    let w = bi_width.unsigned_abs();
    let abs_h = bi_height.unsigned_abs();
    if w != expected_w || (abs_h != expected_h && abs_h != expected_h.saturating_mul(2)) {
        return false;
    }
    let Some(pixel_bytes) = usize::try_from(expected_w)
        .ok()
        .and_then(|pw| {
            usize::try_from(expected_h)
                .ok()
                .and_then(|ph| pw.checked_mul(ph))
        })
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    payload.len().saturating_sub(header_size) >= pixel_bytes
}

fn decode_32bpp_dib_rgba(payload: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let header_size = usize::try_from(u32::from_le_bytes([
        payload[0], payload[1], payload[2], payload[3],
    ]))
    .ok()?;
    let bi_height = i32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
    let bottom_up = bi_height > 0;

    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    let row_bytes = w.checked_mul(4)?;
    let total_bytes = row_bytes.checked_mul(h)?;
    let pixels = payload.get(header_size..header_size.checked_add(total_bytes)?)?;

    let mut rgba = vec![0u8; total_bytes];
    for dst_y in 0..h {
        let src_y = if bottom_up { h - 1 - dst_y } else { dst_y };
        let src_row = &pixels[src_y * row_bytes..(src_y + 1) * row_bytes];
        let dst_row = &mut rgba[dst_y * row_bytes..(dst_y + 1) * row_bytes];
        for (src_px, dst_px) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
        {
            dst_px[0] = src_px[2]; // R
            dst_px[1] = src_px[1]; // G
            dst_px[2] = src_px[0]; // B
            dst_px[3] = src_px[3]; // A
        }
    }
    Some(rgba)
}

/// Returns the `32x32` top-down RGBA bitmap for the Windows system tray icon,
/// or `None` if no exact `32x32` uncompressed 32-bit DIB frame is available.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn tray_icon_rgba() -> Option<Vec<u8>> {
    decode_ico_rgba(APP_ICON_ICO, TRAY_ICON_SIZE)
        .filter(|(_, w, h)| *w == TRAY_ICON_SIZE && *h == TRAY_ICON_SIZE)
        .map(|(rgba, _, _)| rgba)
}

/// Builds the `tao` small window icon (`32x32`) from the embedded app icon.
pub fn window_icon() -> Option<WindowIcon> {
    let (rgba, width, height) = decode_ico_rgba(APP_ICON_ICO, WINDOW_ICON_SIZE)?;
    WindowIcon::from_rgba(rgba, width, height).ok()
}

/// Builds the `tao` Windows taskbar / Alt+Tab icon (`64x64`) from the embedded app icon.
#[cfg(target_os = "windows")]
pub fn taskbar_icon() -> Option<WindowIcon> {
    let (rgba, width, height) = decode_ico_rgba(APP_ICON_ICO, TASKBAR_ICON_SIZE)?;
    WindowIcon::from_rgba(rgba, width, height).ok()
}

#[cfg(test)]
mod tests {
    use super::{
        APP_ICON_ICO, TASKBAR_ICON_SIZE, TRAY_ICON_SIZE, WINDOW_ICON_SIZE, decode_ico_rgba,
        tray_icon_rgba, window_icon,
    };

    fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = (y * width + x) as usize * 4;
        [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
    }

    /// Builds a minimal synthetic 32-bit DIB payload (width * height) for testing.
    fn make_32bpp_dib(
        width: u32,
        height: u32,
        top_down: bool,
        compression: u32,
        bit_count: u16,
        bgra_pixels: &[u8],
    ) -> Vec<u8> {
        let mut buf = Vec::with_capacity(40 + bgra_pixels.len());
        buf.extend_from_slice(&40u32.to_le_bytes()); // biSize
        buf.extend_from_slice(&i32::try_from(width).unwrap().to_le_bytes());
        let bi_height = if top_down {
            -i32::try_from(height).unwrap()
        } else {
            i32::try_from(height * 2).unwrap()
        };
        buf.extend_from_slice(&bi_height.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        buf.extend_from_slice(&bit_count.to_le_bytes());
        buf.extend_from_slice(&compression.to_le_bytes());
        buf.extend_from_slice(&u32::try_from(bgra_pixels.len()).unwrap().to_le_bytes());
        buf.extend_from_slice(&[0u8; 16]);
        buf.extend_from_slice(bgra_pixels);
        buf
    }

    #[test]
    fn embedded_ico_decodes_all_uncompressed_sizes_with_correct_orientation() {
        for size in [16, 24, 32, 48, 64] {
            let (rgba, w, h) = decode_ico_rgba(APP_ICON_ICO, size)
                .unwrap_or_else(|| panic!("expected {size}x{size} frame in assets/icon.ico"));
            assert_eq!((w, h), (size, size));
            assert_eq!(rgba.len(), (size * size * 4) as usize);

            // Outer top-left corner is transparent (rounded plate silhouette).
            assert_eq!(
                pixel_at(&rgba, size, 0, 0)[3],
                0,
                "corner pixel at {size}px should be transparent"
            );

            // Center pixel sits in the opaque obsidian channel between the two hooks.
            let mid = pixel_at(&rgba, size, size / 2, size / 2);
            assert_eq!(mid[3], 255, "center pixel at {size}px should be opaque");
            assert!(
                mid[0] < 40 && mid[1] < 40 && mid[2] < 40,
                "center obsidian channel at {size}px should be dark, got {mid:?}"
            );

            // Top and bottom apexes sit on the warm profit-gold interlocking hooks (R > B).
            let apex_y = (size * 24 + 50) / 100;
            let top_gold = pixel_at(&rgba, size, size / 2, apex_y);
            let bot_gold = pixel_at(&rgba, size, size / 2, size - 1 - apex_y);
            assert_eq!(top_gold[3], 255);
            assert_eq!(bot_gold[3], 255);
            assert!(
                top_gold[0] > top_gold[2] && top_gold[0] > 180,
                "top gold hook at {size}px should be bright warm gold, got {top_gold:?}"
            );
            assert!(
                bot_gold[0] > bot_gold[2] && bot_gold[0] > 180,
                "bottom gold hook at {size}px should be bright warm gold, got {bot_gold:?}"
            );

            // Orientation & BGRA->RGBA order: top-right facet is cool pewter (B > R),
            // bottom-left facet is warm copper (R > B).
            let buy_x = (size * 74 + 50) / 100;
            let buy_y = (size * 45 + 50) / 100;
            let buy = pixel_at(&rgba, size, buy_x, buy_y);
            let sell = pixel_at(&rgba, size, size - 1 - buy_x, size - 1 - buy_y);
            assert_eq!(buy[3], 255);
            assert_eq!(sell[3], 255);
            assert!(
                buy[2] > buy[0],
                "top-right buy facet at {size}px should be cool pewter (B > R), got {buy:?}"
            );
            assert!(
                sell[0] > sell[2],
                "bottom-left sell facet at {size}px should be warm copper (R > B), got {sell:?}"
            );

            // Vertical orientation: top bronze bezel catches light (brighter than bottom bezel).
            let bezel_y_top = (0..size / 3)
                .find(|&y| pixel_at(&rgba, size, size / 2, y)[3] > 200)
                .expect("top bezel pixel");
            let bezel_y_bot = (size * 2 / 3..size)
                .rev()
                .find(|&y| pixel_at(&rgba, size, size / 2, y)[3] > 200)
                .expect("bottom bezel pixel");
            let top_px = pixel_at(&rgba, size, size / 2, bezel_y_top);
            let bot_px = pixel_at(&rgba, size, size / 2, bezel_y_bot);
            let top_luma = u16::from(top_px[0]) + u16::from(top_px[1]) + u16::from(top_px[2]);
            let bot_luma = u16::from(bot_px[0]) + u16::from(bot_px[1]) + u16::from(bot_px[2]);
            assert!(
                top_luma > bot_luma,
                "top bezel ({top_px:?}) at {size}px should be brighter than bottom bezel ({bot_px:?})"
            );
        }
    }

    #[test]
    fn tray_and_window_icons_construct_cleanly() {
        let tray = tray_icon_rgba().expect("embedded 32x32 tray icon");
        assert_eq!(tray.len(), (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize);
        assert!(tray.as_chunks::<4>().0.iter().any(|px| px[3] == 255));

        assert!(window_icon().is_some());
        let (_, w, h) = decode_ico_rgba(APP_ICON_ICO, WINDOW_ICON_SIZE).unwrap();
        assert_eq!((w, h), (WINDOW_ICON_SIZE, WINDOW_ICON_SIZE));

        let (_, tw, th) = decode_ico_rgba(APP_ICON_ICO, TASKBAR_ICON_SIZE).unwrap();
        assert_eq!((tw, th), (TASKBAR_ICON_SIZE, TASKBAR_ICON_SIZE));

        #[cfg(target_os = "windows")]
        assert!(super::taskbar_icon().is_some());
    }

    #[test]
    fn decode_ico_rgba_falls_back_to_nearest_dib_and_handles_large_target_size() {
        // 256px frame is PNG-compressed in assets/icon.ico, so requesting 256 or u32::MAX
        // falls back cleanly to the largest uncompressed DIB (64px) without overflow.
        let (_, w, h) = decode_ico_rgba(APP_ICON_ICO, 256).unwrap();
        assert_eq!((w, h), (64, 64));

        let (_, w_max, h_max) = decode_ico_rgba(APP_ICON_ICO, u32::MAX).unwrap();
        assert_eq!((w_max, h_max), (64, 64));
    }

    #[test]
    fn decode_ico_rgba_skips_malformed_entries_and_decodes_top_down_dib() {
        // Synthetic 2x2 top-down DIB: row 0 = [Red, Green], row 1 = [Blue, White] in BGRA.
        let bgra_top_down = [
            0x00, 0x00, 0xFF, 0xFF, // (0,0) red
            0x00, 0xFF, 0x00, 0xFF, // (1,0) green
            0xFF, 0x00, 0x00, 0xFF, // (0,1) blue
            0xFF, 0xFF, 0xFF, 0x80, // (1,1) semi-transparent white
        ];
        let png_payload = b"\x89PNG\r\n\x1a\nfake-png-payload";
        let non_32bpp = make_32bpp_dib(2, 2, true, 0, 24, &bgra_top_down);
        let compressed = make_32bpp_dib(2, 2, true, 1, 32, &bgra_top_down);
        let valid_top_down = make_32bpp_dib(2, 2, true, 0, 32, &bgra_top_down);

        // 5 entries: overflowing offset, PNG, non-32bpp, compressed, and finally valid 2x2 top-down DIB.
        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&5u16.to_le_bytes());

        let header_end = 6 + 5 * 16;
        let off_png = u32::try_from(header_end).unwrap();
        let off_24 = off_png + u32::try_from(png_payload.len()).unwrap();
        let off_comp = off_24 + u32::try_from(non_32bpp.len()).unwrap();
        let off_valid = off_comp + u32::try_from(compressed.len()).unwrap();

        let push_dir = |buf: &mut Vec<u8>, w: u8, h: u8, len: u32, off: u32| {
            buf.extend_from_slice(&[w, h, 0, 0]);
            buf.extend_from_slice(&1u16.to_le_bytes());
            buf.extend_from_slice(&32u16.to_le_bytes());
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(&off.to_le_bytes());
        };
        // Entry 0: offset + length overflows u32 / out of bounds
        push_dir(&mut ico, 2, 2, u32::MAX, u32::MAX);
        // Entry 1: PNG entry
        push_dir(
            &mut ico,
            2,
            2,
            u32::try_from(png_payload.len()).unwrap(),
            off_png,
        );
        // Entry 2: 24-bpp DIB
        push_dir(
            &mut ico,
            2,
            2,
            u32::try_from(non_32bpp.len()).unwrap(),
            off_24,
        );
        // Entry 3: compressed DIB (biCompression = 1)
        push_dir(
            &mut ico,
            2,
            2,
            u32::try_from(compressed.len()).unwrap(),
            off_comp,
        );
        // Entry 4: valid 2x2 top-down 32-bpp DIB
        push_dir(
            &mut ico,
            2,
            2,
            u32::try_from(valid_top_down.len()).unwrap(),
            off_valid,
        );

        ico.extend_from_slice(png_payload);
        ico.extend_from_slice(&non_32bpp);
        ico.extend_from_slice(&compressed);
        ico.extend_from_slice(&valid_top_down);

        let (rgba, w, h) = decode_ico_rgba(&ico, 2).expect("valid entry after malformed ones");
        assert_eq!((w, h), (2, 2));
        assert_eq!(pixel_at(&rgba, 2, 0, 0), [0xFF, 0x00, 0x00, 0xFF]);
        assert_eq!(pixel_at(&rgba, 2, 1, 0), [0x00, 0xFF, 0x00, 0xFF]);
        assert_eq!(pixel_at(&rgba, 2, 0, 1), [0x00, 0x00, 0xFF, 0xFF]);
        assert_eq!(pixel_at(&rgba, 2, 1, 1), [0xFF, 0xFF, 0xFF, 0x80]);
    }

    #[test]
    fn decode_ico_rgba_rejects_malformed_and_truncated_buffers() {
        assert!(decode_ico_rgba(&[], 32).is_none());
        assert!(decode_ico_rgba(&[0, 0, 1, 0, 0, 0], 32).is_none());
        assert!(decode_ico_rgba(&[0, 0, 2, 0, 1, 0], 32).is_none());
        // Valid header claiming 1 entry, but directory is truncated.
        assert!(decode_ico_rgba(&[0, 0, 1, 0, 1, 0, 32, 32], 32).is_none());
    }
}

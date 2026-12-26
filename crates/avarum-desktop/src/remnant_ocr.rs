//! Windows-native screen-region capture (`xcap`), Fontin OCR preprocessing,
//! and `WinRT` `Windows.Media.Ocr` text extraction for PoE 2 Remnants.
//!
//! All coordinate clamping, region validation, and image preprocessing helpers
//! are pure Rust compiled and unit-tested on every platform. Native window
//! capture and `WinRT` OCR calls compile on Windows only while keeping
//! `unsafe_code = "deny"` workspace-wide.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::time::Instant;

use avarum_core::remnant_pricer::OcrTextLine;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default horizontal inset (`0%` from left edge) for custom percentage scan regions.
pub const DEFAULT_REGION_X: f32 = 0.0;
/// Default vertical inset (`5%` from top edge) for custom percentage scan regions.
pub const DEFAULT_REGION_Y: f32 = 0.05;
/// Default fractional width (`34%`, ~16:9 left Runeshape panel) for custom percentage scan regions.
pub const DEFAULT_REGION_WIDTH: f32 = 0.34;
/// Default fractional height (`86%`) for custom percentage scan regions.
pub const DEFAULT_REGION_HEIGHT: f32 = 0.86;
/// Minimum valid fractional extent along either axis (`10%`).
pub const MIN_REGION_EXTENT: f32 = 0.10;

/// Automatic left-panel top inset as a fraction of PoE 2 window height.
pub const DEFAULT_PANEL_TOP_RATIO: f64 = 0.05;
/// Automatic left-panel capture height as a fraction of PoE 2 window height.
pub const DEFAULT_PANEL_HEIGHT_RATIO: f64 = 0.86;
/// Automatic left-panel capture width as a fraction of PoE 2 window height
/// (height-scaled so 16:9, 21:9, and 32:9 monitors isolate the left-anchored
/// Runeshape Combinations book without sweeping across center ground loot).
pub const DEFAULT_PANEL_WIDTH_HEIGHT_RATIO: f64 = 0.56;

/// Normalized sub-region of the foreground Path of Exile 2 window (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScanRegionFraction {
    /// Left offset as a fraction of window width (`0.0..=0.90`).
    pub x: f32,
    /// Top offset as a fraction of window height (`0.0..=0.90`).
    pub y: f32,
    /// Capture width as a fraction of window width (`0.10..=1.0`).
    pub width: f32,
    /// Capture height as a fraction of window height (`0.10..=1.0`).
    pub height: f32,
}

impl Default for ScanRegionFraction {
    fn default() -> Self {
        Self {
            x: DEFAULT_REGION_X,
            y: DEFAULT_REGION_Y,
            width: DEFAULT_REGION_WIDTH,
            height: DEFAULT_REGION_HEIGHT,
        }
    }
}

impl Eq for ScanRegionFraction {}

impl ScanRegionFraction {
    /// Clamps coordinates into a valid non-empty sub-rectangle inside `[0.0, 1.0]`.
    #[must_use]
    pub fn normalized(self) -> Self {
        let x = if self.x.is_finite() {
            self.x.clamp(0.0, 1.0 - MIN_REGION_EXTENT)
        } else {
            DEFAULT_REGION_X
        };
        let y = if self.y.is_finite() {
            self.y.clamp(0.0, 1.0 - MIN_REGION_EXTENT)
        } else {
            DEFAULT_REGION_Y
        };
        let max_w = (1.0 - x).max(MIN_REGION_EXTENT);
        let max_h = (1.0 - y).max(MIN_REGION_EXTENT);
        let width = if self.width.is_finite() {
            self.width.clamp(MIN_REGION_EXTENT, max_w)
        } else {
            DEFAULT_REGION_WIDTH.min(max_w)
        };
        let height = if self.height.is_finite() {
            self.height.clamp(MIN_REGION_EXTENT, max_h)
        } else {
            DEFAULT_REGION_HEIGHT.min(max_h)
        };
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Parses four integer percentages (`0..=100`) into a validated [`ScanRegionFraction`].
    ///
    /// # Errors
    /// Returns a plain-sentence validation error when percentages fall out of bounds
    /// or exceed `100%` along either axis.
    pub fn from_percentages(x: u8, y: u8, width: u8, height: u8) -> Result<Self, String> {
        if width < 10 || height < 10 {
            return Err("Scan region width and height must each be at least 10%.".to_owned());
        }
        if u16::from(x) + u16::from(width) > 100 {
            return Err("Scan region left offset plus width cannot exceed 100%.".to_owned());
        }
        if u16::from(y) + u16::from(height) > 100 {
            return Err("Scan region top offset plus height cannot exceed 100%.".to_owned());
        }
        Ok(Self {
            x: f32::from(x) / 100.0,
            y: f32::from(y) / 100.0,
            width: f32::from(width) / 100.0,
            height: f32::from(height) / 100.0,
        })
    }

    /// Converts this normalized region back into rounded integer percentages `(x, y, w, h)`.
    #[must_use]
    pub fn to_percentages(self) -> (u8, u8, u8, u8) {
        let n = self.normalized();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pct = |v: f32| (v * 100.0).round().clamp(0.0, 100.0) as u8;
        (pct(n.x), pct(n.y), pct(n.width), pct(n.height))
    }
}

/// Physical screen rectangle of the target window in desktop coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowBounds {
    /// Left X coordinate (may be negative on left-side secondary monitors).
    pub x: i32,
    /// Top Y coordinate (may be negative on upper secondary monitors).
    pub y: i32,
    /// Physical window width in pixels.
    pub width: u32,
    /// Physical window height in pixels.
    pub height: u32,
}

/// Computes the physical capture rectangle `(x, y, width, height)` inside `window`
/// for an explicit user-configured [`ScanRegionFraction`].
#[must_use]
pub fn compute_capture_rect(
    window: WindowBounds,
    region: ScanRegionFraction,
) -> (i32, i32, u32, u32) {
    let r = region.normalized();
    let wf = f64::from(window.width.max(1));
    let hf = f64::from(window.height.max(1));

    #[allow(clippy::cast_possible_truncation)]
    let off_x = (wf * f64::from(r.x)).floor() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let off_y = (hf * f64::from(r.y)).floor() as i32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cap_w = ((wf * f64::from(r.width)).round() as u32)
        .max(1)
        .min(window.width.saturating_sub(off_x.unsigned_abs()).max(1));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cap_h = ((hf * f64::from(r.height)).round() as u32)
        .max(1)
        .min(window.height.saturating_sub(off_y.unsigned_abs()).max(1));

    (
        window.x.saturating_add(off_x),
        window.y.saturating_add(off_y),
        cap_w,
        cap_h,
    )
}

/// Computes the automatic left-anchored, height-scaled physical capture rectangle
/// `(x, y, width, height)` for PoE 2's left-docked Runeshape Combinations panel.
///
/// Scaling width by `window.height` rather than `window.width` keeps the capture
/// tight to the left panel on 16:9, 21:9, and 32:9 displays without sweeping
/// across center-screen ground loot.
#[must_use]
pub fn compute_default_panel_capture_rect(window: WindowBounds) -> (i32, i32, u32, u32) {
    let wf = f64::from(window.width.max(1));
    let hf = f64::from(window.height.max(1));

    #[allow(clippy::cast_possible_truncation)]
    let off_y = (hf * DEFAULT_PANEL_TOP_RATIO).floor() as i32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cap_w = ((hf * DEFAULT_PANEL_WIDTH_HEIGHT_RATIO).round().min(wf) as u32)
        .max(1)
        .min(window.width.max(1));
    let remaining_h = window.height.saturating_sub(off_y.unsigned_abs()).max(1);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cap_h = ((hf * DEFAULT_PANEL_HEIGHT_RATIO).round() as u32)
        .max(1)
        .min(remaining_h);

    (window.x, window.y.saturating_add(off_y), cap_w, cap_h)
}

/// Detected warm parchment rectangle inside a captured left-panel RGBA image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParchmentBounds {
    /// Left offset in captured-image pixels.
    pub x: u32,
    /// Top offset in captured-image pixels.
    pub y: u32,
    /// Detected parchment width in pixels.
    pub width: u32,
    /// Detected parchment height in pixels.
    pub height: u32,
}

/// Text/background contrast polarity for OCR preprocessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrPolarity {
    /// Dark ink over a light background (e.g. PoE 2 Runeshape Combinations parchment book).
    DarkOnLight,
    /// Light text over a dark charcoal background (standard PoE dark UI panels).
    LightOnDark,
}

#[inline]
fn bt709_luma(r: u8, g: u8, b: u8) -> u8 {
    #[allow(clippy::cast_possible_truncation)]
    let v = ((u16::from(r) * 54 + u16::from(g) * 183 + u16::from(b) * 19) >> 8) as u8;
    v
}

/// Returns `true` when `(r, g, b)` matches PoE 2's warm light parchment tone
/// (rejecting dark game world pixels, neutral/cool snow or white UI, and
/// hyper-saturated glows).
#[inline]
fn is_parchment_pixel(r: u8, g: u8, b: u8) -> bool {
    let luma = bt709_luma(r, g, b);
    luma >= 110 && (8..=135).contains(&r.saturating_sub(b)) && u16::from(r) + 12 >= u16::from(g)
}

/// Finds the longest contiguous run of `true` flags, bridging gaps up to `max_gap`
/// elements and optionally requiring the run to start at or before `max_start`.
fn longest_bridged_run(
    flags: &[bool],
    max_gap: usize,
    max_start: Option<usize>,
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    let mut run_start: Option<usize> = None;
    let mut last_true = 0usize;

    for (idx, &active) in flags.iter().enumerate() {
        if active {
            if run_start.is_none() {
                run_start = Some(idx);
            }
            last_true = idx;
        } else if let Some(start) = run_start
            && idx.saturating_sub(last_true) > max_gap
        {
            if max_start.is_none_or(|limit| start <= limit) {
                let len = last_true - start + 1;
                if best.is_none_or(|(bs, be)| len > be - bs + 1) {
                    best = Some((start, last_true));
                }
            }
            run_start = None;
        }
    }
    if let Some(start) = run_start
        && max_start.is_none_or(|limit| start <= limit)
    {
        let len = last_true - start + 1;
        if best.is_none_or(|(bs, be)| len > be - bs + 1) {
            best = Some((start, last_true));
        }
    }
    best
}

/// Detects the warm light parchment interior of PoE 2's left-anchored Runeshape
/// Combinations panel inside a captured RGBA8 frame.
///
/// Cropping OCR to the detected parchment bounds excludes any ground loot or
/// playfield clutter that sits outside the book frame and supplies the exact
/// right edge for docking overlays.
#[must_use]
pub fn detect_parchment_bounds(width: u32, height: u32, rgba: &[u8]) -> Option<ParchmentBounds> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || rgba.len() < w.saturating_mul(h).saturating_mul(4) {
        return None;
    }

    let mut col_counts = vec![0usize; w];
    for y in 0..h {
        let row_off = y * w * 4;
        for (x, col_cnt) in col_counts.iter_mut().enumerate() {
            let idx = row_off + x * 4;
            if is_parchment_pixel(rgba[idx], rgba[idx + 1], rgba[idx + 2]) {
                *col_cnt += 1;
            }
        }
    }

    let col_thresh = (h * 22).div_ceil(100).max(1);
    let active_cols: Vec<bool> = col_counts.iter().map(|&c| c >= col_thresh).collect();
    let col_gap = (w / 32).clamp(2, 24);
    let max_col_start = (w * 55) / 100;
    let (left, right) = longest_bridged_run(&active_cols, col_gap, Some(max_col_start))?;
    let box_w = right - left + 1;
    if box_w < (w / 5).max(1) {
        return None;
    }

    let mut row_flags = vec![false; h];
    let row_thresh = (box_w * 25).div_ceil(100).max(1);
    for (y, flag) in row_flags.iter_mut().enumerate() {
        let row_off = y * w * 4;
        let mut cnt = 0usize;
        for x in left..=right {
            let idx = row_off + x * 4;
            if is_parchment_pixel(rgba[idx], rgba[idx + 1], rgba[idx + 2]) {
                cnt += 1;
            }
        }
        *flag = cnt >= row_thresh;
    }

    let row_gap = (h / 28).clamp(2, 24);
    let (top, bottom) = longest_bridged_run(&row_flags, row_gap, None)?;
    let box_h = bottom - top + 1;
    if box_h < (h / 4).max(1) {
        return None;
    }

    Some(ParchmentBounds {
        x: u32::try_from(left).ok()?,
        y: u32::try_from(top).ok()?,
        width: u32::try_from(box_w).ok()?,
        height: u32::try_from(box_h).ok()?,
    })
}

/// Extracts a sub-rectangle `bounds` from an RGBA8 image buffer.
#[must_use]
pub fn crop_rgba_region(width: u32, height: u32, rgba: &[u8], bounds: ParchmentBounds) -> Vec<u8> {
    let src_w = width as usize;
    let src_h = height as usize;
    let x0 = (bounds.x as usize).min(src_w);
    let y0 = (bounds.y as usize).min(src_h);
    let cw = (bounds.width as usize).min(src_w.saturating_sub(x0));
    let ch = (bounds.height as usize).min(src_h.saturating_sub(y0));
    if cw == 0 || ch == 0 || rgba.len() < src_w.saturating_mul(src_h).saturating_mul(4) {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(cw * ch * 4);
    for row in y0..(y0 + ch) {
        let start = (row * src_w + x0) * 4;
        out.extend_from_slice(&rgba[start..start + cw * 4]);
    }
    out
}

/// Classifies whether an RGBA8 capture has dark text on a light background
/// (median BT.709 luminance `>= 120`, such as PoE 2's parchment book) or light
/// text on a dark charcoal panel.
#[must_use]
pub fn detect_ocr_polarity(width: u32, height: u32, rgba: &[u8]) -> OcrPolarity {
    let pixel_count = (width as usize).saturating_mul(height as usize);
    if pixel_count == 0 || rgba.len() < pixel_count.saturating_mul(4) {
        return OcrPolarity::LightOnDark;
    }
    let mut hist = [0usize; 256];
    for px in rgba[..pixel_count * 4].as_chunks::<4>().0 {
        hist[usize::from(bt709_luma(px[0], px[1], px[2]))] += 1;
    }
    let median = histogram_percentile(&hist, pixel_count, 50);
    if median >= 120 {
        OcrPolarity::DarkOnLight
    } else {
        OcrPolarity::LightOnDark
    }
}

fn histogram_percentile(hist: &[usize; 256], total: usize, pct: usize) -> u8 {
    histogram_permille(hist, total, pct.saturating_mul(10))
}

fn histogram_permille(hist: &[usize; 256], total: usize, permille: usize) -> u8 {
    if total == 0 {
        return 0;
    }
    let target = (total.saturating_mul(permille)) / 1000;
    let mut acc = 0usize;
    for (val, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if acc > target {
            #[allow(clippy::cast_possible_truncation)]
            return val as u8;
        }
    }
    255
}

/// Clamps an anchor point strictly inside the half-open monitor rectangle
/// `[mon_x, mon_x + mon_w) * [mon_y, mon_y + mon_h)` so right-edge anchors
/// never spill into an adjacent display on multi-monitor setups.
#[must_use]
pub fn clamp_anchor_to_monitor(
    anchor: (i32, i32),
    mon_origin: (i32, i32),
    mon_size: (u32, u32),
) -> (i32, i32) {
    if mon_size.0 == 0 || mon_size.1 == 0 {
        return anchor;
    }
    let max_x = i32::try_from(i64::from(mon_origin.0) + i64::from(mon_size.0).saturating_sub(1))
        .unwrap_or(i32::MAX);
    let max_y = i32::try_from(i64::from(mon_origin.1) + i64::from(mon_size.1).saturating_sub(1))
        .unwrap_or(i32::MAX);
    (
        anchor.0.clamp(mon_origin.0, max_x.max(mon_origin.0)),
        anchor.1.clamp(mon_origin.1, max_y.max(mon_origin.1)),
    )
}

/// Clamps an absolute physical capture rectangle into monitor-relative `(x, y, w, h)`
/// coordinates expected by `xcap::Monitor::capture_region`.
#[must_use]
pub fn clamp_to_monitor_relative(
    capture: (i32, i32, u32, u32),
    mon_origin: (i32, i32),
    mon_size: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    if mon_size.0 == 0 || mon_size.1 == 0 {
        return None;
    }
    let mon_right = i64::from(mon_origin.0) + i64::from(mon_size.0);
    let mon_bottom = i64::from(mon_origin.1) + i64::from(mon_size.1);

    let x0 = i64::from(capture.0).clamp(i64::from(mon_origin.0), mon_right);
    let y0 = i64::from(capture.1).clamp(i64::from(mon_origin.1), mon_bottom);
    let x1 = (i64::from(capture.0) + i64::from(capture.2)).clamp(x0, mon_right);
    let y1 = (i64::from(capture.1) + i64::from(capture.3)).clamp(y0, mon_bottom);

    let rel_w = u32::try_from(x1 - x0).ok()?;
    let rel_h = u32::try_from(y1 - y0).ok()?;
    if rel_w == 0 || rel_h == 0 {
        return None;
    }
    let rel_x = u32::try_from(x0 - i64::from(mon_origin.0)).ok()?;
    let rel_y = u32::try_from(y0 - i64::from(mon_origin.1)).ok()?;
    Some((rel_x, rel_y, rel_w, rel_h))
}

/// Fallback upper bound for `WinRT` `OcrEngine::MaxImageDimension()` when a
/// platform or test does not supply a live engine limit.
pub const DEFAULT_OCR_MAX_DIMENSION: u32 = 4096;

/// Computes target preprocessed bitmap dimensions: upscales `2x` when both axes
/// stay within `max_dim`, or scales down uniformly to fit inside `max_dim`
/// while preserving aspect ratio (preventing `WinRT` `MaxImageDimension` errors
/// on 4K and ultrawide captures).
#[must_use]
pub fn compute_preprocess_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_dim == 0 {
        return (0, 0);
    }
    let doubled_w = width.saturating_mul(2);
    let doubled_h = height.saturating_mul(2);
    if doubled_w <= max_dim && doubled_h <= max_dim {
        return (doubled_w, doubled_h);
    }
    let scale = (f64::from(max_dim) / f64::from(width.max(height))).min(2.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let out_w = (f64::from(width) * scale)
        .floor()
        .clamp(1.0, f64::from(max_dim)) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let out_h = (f64::from(height) * scale)
        .floor()
        .clamp(1.0, f64::from(max_dim)) as u32;
    (out_w, out_h)
}

/// Rescales OCR line bounding boxes from preprocessed pixel coordinates back to
/// the original captured-region physical pixel space.
pub fn rescale_ocr_lines(
    lines: &mut [OcrTextLine],
    src_width: u32,
    src_height: u32,
    pre_width: u32,
    pre_height: u32,
) {
    if src_width == 0 || src_height == 0 || pre_width == 0 || pre_height == 0 {
        return;
    }
    #[allow(clippy::cast_possible_truncation)]
    let scale_x = (f64::from(src_width) / f64::from(pre_width)) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let scale_y = (f64::from(src_height) / f64::from(pre_height)) as f32;
    for line in lines {
        line.x *= scale_x;
        line.y *= scale_y;
        line.width *= scale_x;
        line.height *= scale_y;
    }
}

/// Preprocesses an RGBA8 game-screen crop into an upscaled (up to `2x`, capped
/// to `max_dim`), high-contrast, dark-text-on-light-background BGRA8 bitmap
/// tuned for Windows `WinRT` OCR, automatically detecting parchment (dark-on-light)
/// vs dark-panel (light-on-dark) polarity.
///
/// Returns `(out_width, out_height, bgra8_bytes)`.
#[must_use]
pub fn preprocess_rgba_for_ocr(
    width: u32,
    height: u32,
    rgba: &[u8],
    max_dim: u32,
) -> (u32, u32, Vec<u8>) {
    let polarity = detect_ocr_polarity(width, height, rgba);
    preprocess_rgba_for_ocr_with_polarity(width, height, rgba, max_dim, polarity)
}

/// Preprocesses an RGBA8 crop into a dark-ink-on-white-paper BGRA8 bitmap using
/// an explicit [`OcrPolarity`].
///
/// - [`OcrPolarity::DarkOnLight`] (PoE 2 Runeshape parchment): emphasizes dark
///   and colored ink via `midpoint(bt709, min_channel)` and stretches the
///   parchment background directly to pure white (`255`) **without inverting**.
/// - [`OcrPolarity::LightOnDark`] (dark PoE panels): preserves bright colored
///   text via `midpoint(bt709, max_channel)`, suppresses dark background noise,
///   and inverts into dark ink on white paper.
///
/// Returns `(out_width, out_height, bgra8_bytes)`.
#[must_use]
pub fn preprocess_rgba_for_ocr_with_polarity(
    width: u32,
    height: u32,
    rgba: &[u8],
    max_dim: u32,
    polarity: OcrPolarity,
) -> (u32, u32, Vec<u8>) {
    let src_w = width as usize;
    let src_h = height as usize;
    if src_w == 0 || src_h == 0 || rgba.len() < src_w.saturating_mul(src_h).saturating_mul(4) {
        return (0, 0, Vec::new());
    }
    let (target_w, target_h) = compute_preprocess_dimensions(width, height, max_dim);
    if target_w == 0 || target_h == 0 {
        return (0, 0, Vec::new());
    }

    let pixel_count = src_w * src_h;
    let gray = match polarity {
        OcrPolarity::DarkOnLight => {
            // 1. Blend BT.709 luma with min-channel so dark brown, teal gem, and rust
            //    unique ink stay dark against warm light parchment paper.
            let mut luma = Vec::with_capacity(pixel_count);
            let mut hist = [0usize; 256];
            for px in rgba[..pixel_count * 4].as_chunks::<4>().0 {
                let red = u16::from(px[0]);
                let green = u16::from(px[1]);
                let blue = u16::from(px[2]);
                let bt709 = (red * 54 + green * 183 + blue * 19) >> 8;
                let trough = red.min(green).min(blue);
                #[allow(clippy::cast_possible_truncation)]
                let lum = u16::midpoint(bt709, trough) as u8;
                hist[usize::from(lum)] += 1;
                luma.push(lum);
            }

            // 2. Stretch [p0.1%..paper_cut] directly to [0..255] without inverting,
            //    keeping sparse Fontin ink (<1% of pixels) dark while pushing warm
            //    parchment grain cleanly to pure white (255).
            let ink_floor = histogram_permille(&hist, pixel_count, 1);
            let paper_tone = histogram_percentile(&hist, pixel_count, 70);
            let paper_cut = paper_tone.saturating_sub(14);
            let span = u16::from(paper_cut.saturating_sub(ink_floor));

            let mut out = vec![255u8; pixel_count];
            if span >= 24 {
                for (dst, &src) in out.iter_mut().zip(&luma) {
                    if src >= paper_cut {
                        *dst = 255;
                    } else if src <= ink_floor {
                        *dst = 0;
                    } else {
                        #[allow(clippy::cast_possible_truncation)]
                        let stretched =
                            (u16::from(src.saturating_sub(ink_floor)) * 255 / span).min(255) as u8;
                        *dst = stretched;
                    }
                }
            } else {
                out.copy_from_slice(&luma);
            }
            out
        }
        OcrPolarity::LightOnDark => {
            // 1. Convert to perceptual luma while preserving bright colored text (gold/unique/gem/currency).
            let mut luma = Vec::with_capacity(pixel_count);
            let mut min_v = 255u8;
            let mut max_v = 0u8;
            for px in rgba[..pixel_count * 4].as_chunks::<4>().0 {
                let red = u16::from(px[0]);
                let green = u16::from(px[1]);
                let blue = u16::from(px[2]);
                let bt709 = (red * 54 + green * 183 + blue * 19) >> 8;
                let peak = red.max(green).max(blue);
                #[allow(clippy::cast_possible_truncation)]
                let lum = u16::midpoint(bt709, peak) as u8;
                min_v = min_v.min(lum);
                max_v = max_v.max(lum);
                luma.push(lum);
            }

            // 2. Contrast stretch + invert (light PoE text -> dark ink on clean light paper for WinRT OCR).
            let span = u16::from(max_v.saturating_sub(min_v));
            let mut inv_gray = vec![255u8; pixel_count];
            if span >= 12 {
                for (dst, &src) in inv_gray.iter_mut().zip(&luma) {
                    let stretched = u16::from(src.saturating_sub(min_v)) * 255 / span;
                    // Suppress low-luminance dark game background noise to pure white after inversion.
                    let boosted = if stretched < 70 {
                        0
                    } else {
                        ((stretched - 70) * 255 / 185).min(255)
                    };
                    #[allow(clippy::cast_possible_truncation)]
                    {
                        *dst = 255 - (boosted as u8);
                    }
                }
            } else {
                for (dst, &src) in inv_gray.iter_mut().zip(&luma) {
                    *dst = 255 - src;
                }
            }
            inv_gray
        }
    };

    // 3. Bilinear scale (exact 2x when within `max_dim`, capped otherwise) into BGRA8 (opaque alpha = 255).
    let bgra = scale_gray_to_bgra8(&gray, width, height, target_w, target_h);
    (target_w, target_h, bgra)
}

/// Bilinearly resamples an inverted grayscale buffer into opaque BGRA8,
/// using an integer fast path for exact `2x` upscaling and floating-point
/// interpolation when capped to `WinRT` `MaxImageDimension`.
fn scale_gray_to_bgra8(
    inv_gray: &[u8],
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
) -> Vec<u8> {
    let src_w = src_width as usize;
    let src_h = src_height as usize;
    let out_w = dst_width as usize;
    let out_h = dst_height as usize;
    let mut bgra = vec![255u8; out_w * out_h * 4];

    if out_w == src_w * 2 && out_h == src_h * 2 {
        for oy in 0..out_h {
            let sy0 = oy / 2;
            let sy1 = (sy0 + 1).min(src_h - 1);
            let fy = oy & 1;
            let row0 = sy0 * src_w;
            let row1 = sy1 * src_w;

            for ox in 0..out_w {
                let sx0 = ox / 2;
                let sx1 = (sx0 + 1).min(src_w - 1);
                let fx = ox & 1;

                let p00 = u16::from(inv_gray[row0 + sx0]);
                let p10 = u16::from(inv_gray[row0 + sx1]);
                let p01 = u16::from(inv_gray[row1 + sx0]);
                let p11 = u16::from(inv_gray[row1 + sx1]);

                let top = if fx == 0 {
                    p00
                } else {
                    u16::midpoint(p00, p10)
                };
                let bot = if fx == 0 {
                    p01
                } else {
                    u16::midpoint(p01, p11)
                };
                #[allow(clippy::cast_possible_truncation)]
                let val = if fy == 0 {
                    top
                } else {
                    u16::midpoint(top, bot)
                } as u8;

                let idx = (oy * out_w + ox) * 4;
                bgra[idx] = val;
                bgra[idx + 1] = val;
                bgra[idx + 2] = val;
                bgra[idx + 3] = 255;
            }
        }
    } else {
        let col_step = f64::from(src_width) / f64::from(dst_width);
        let row_step = f64::from(src_height) / f64::from(dst_height);
        for oy in 0..out_h {
            #[allow(clippy::cast_precision_loss)]
            let src_row_f = oy as f64 * row_step;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let sy0 = (src_row_f.floor() as usize).min(src_h - 1);
            let sy1 = (sy0 + 1).min(src_h - 1);
            #[allow(clippy::cast_precision_loss)]
            let wy = src_row_f - sy0 as f64;
            let row0 = sy0 * src_w;
            let row1 = sy1 * src_w;

            for ox in 0..out_w {
                #[allow(clippy::cast_precision_loss)]
                let src_col_f = ox as f64 * col_step;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let sx0 = (src_col_f.floor() as usize).min(src_w - 1);
                let sx1 = (sx0 + 1).min(src_w - 1);
                #[allow(clippy::cast_precision_loss)]
                let wx = src_col_f - sx0 as f64;

                let p00 = f64::from(inv_gray[row0 + sx0]);
                let p10 = f64::from(inv_gray[row0 + sx1]);
                let p01 = f64::from(inv_gray[row1 + sx0]);
                let p11 = f64::from(inv_gray[row1 + sx1]);

                let top = p00 + (p10 - p00) * wx;
                let bot = p01 + (p11 - p01) * wx;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let val = (top + (bot - top) * wy).round().clamp(0.0, 255.0) as u8;

                let idx = (oy * out_w + ox) * 4;
                bgra[idx] = val;
                bgra[idx + 1] = val;
                bgra[idx + 2] = val;
                bgra[idx + 3] = 255;
            }
        }
    }

    bgra
}

/// Outcome of one screen capture + `WinRT` OCR pass over a PoE 2 Remnant panel.
#[derive(Debug, Clone, PartialEq)]
pub struct RemnantCaptureResult {
    /// Recognized OCR lines scaled back to captured-region physical pixels.
    pub lines: Vec<OcrTextLine>,
    /// Physical desktop origin `(x, y)` of the captured region (`capture_origin + line.(x, y)`
    /// maps OCR coordinates into physical desktop space).
    pub capture_origin: (i32, i32),
    /// Physical dimensions `(width, height)` of the captured region.
    pub capture_size: (u32, u32),
    /// Detected Runeshape parchment panel bounds in physical desktop coordinates, when found.
    pub panel_bounds: Option<WindowBounds>,
    /// Physical anchor coordinate `(x, y)` used to position the floating rail.
    pub anchor_point: (i32, i32),
    /// Total capture + preprocess + OCR latency in milliseconds.
    pub elapsed_ms: u32,
}

/// Errors returned by [`capture_and_ocr_remnant_window`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RemnantCaptureError {
    /// Foreground window is not Path of Exile 2 (and outside-PoE capture is disabled).
    #[error("Focus Path of Exile 2 before triggering the Remnant pricer.")]
    NotInPoe2,
    /// Windows OCR language pack could not be initialized.
    #[error(
        "Windows English OCR language pack is unavailable. Install English (US) OCR in Windows Settings."
    )]
    LanguagePackMissing,
    /// Screen capture failed (for example, exclusive fullscreen or invalid window bounds).
    #[error(
        "Could not capture the game window ({0}). Ensure Path of Exile 2 runs in Borderless Windowed or Windowed mode."
    )]
    CaptureFailed(String),
    /// `WinRT` OCR invocation failed.
    #[error("Windows OCR failed to read the Remnant panel: {0}")]
    OcrFailed(String),
    /// Non-Windows platform stub error.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    #[error("In-game Remnant OCR capture is only supported on Windows.")]
    UnsupportedPlatform,
}

impl RemnantCaptureError {
    /// Returns a plain, actionable human-readable sentence suitable for UI
    /// banners without exposing OS capture or `WinRT` internals.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            Self::NotInPoe2 => {
                "Focus Path of Exile 2 before triggering the Remnant pricer.".to_owned()
            }
            Self::LanguagePackMissing => {
                "Windows English OCR language pack is unavailable. Install English (US) OCR in Windows Settings."
                    .to_owned()
            }
            Self::CaptureFailed(_) => {
                "Could not capture the game window. Ensure Path of Exile 2 runs in Borderless Windowed or Windowed mode."
                    .to_owned()
            }
            Self::OcrFailed(_) => {
                "Windows OCR could not read the Remnant panel. Try triggering again.".to_owned()
            }
            Self::UnsupportedPlatform => {
                "In-game Remnant OCR capture is only supported on Windows.".to_owned()
            }
        }
    }
}

/// Captures the foreground Path of Exile 2 window (or active window when
/// `allow_outside_poe` is enabled) and extracts text lines via Windows `WinRT` OCR.
///
/// When `just_hid_overlay` is true, polls briefly for Windows to return focus
/// off our own overlay window and waits a frame for DWM recomposition before
/// grabbing screen pixels.
///
/// # Errors
/// Returns [`RemnantCaptureError`] with a plain-sentence explanation on
/// non-PoE2 focus, fullscreen capture failure, or missing OCR language pack.
#[cfg(target_os = "windows")]
pub fn capture_and_ocr_remnant_window(
    allow_outside_poe: bool,
    custom_region: Option<ScanRegionFraction>,
    just_hid_overlay: bool,
) -> Result<RemnantCaptureResult, RemnantCaptureError> {
    use active_win_pos_rs::get_active_window;
    use avarum_core::Game;
    use windows::Media::Ocr::OcrEngine;

    use crate::hotkey::detect_poe_game;

    let started = Instant::now();
    if just_hid_overlay {
        wait_for_overlay_focus_return();
    }

    let active = get_active_window()
        .map_err(|()| RemnantCaptureError::CaptureFailed("no foreground window".to_owned()))?;
    let proc_path = active.process_path.to_string_lossy();
    let detected = detect_poe_game(&proc_path, &active.title);
    if detected != Some(Game::Poe2) && !allow_outside_poe {
        return Err(RemnantCaptureError::NotInPoe2);
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let win_bounds = WindowBounds {
        x: active.position.x.round() as i32,
        y: active.position.y.round() as i32,
        width: active.position.width.max(1.0).round() as u32,
        height: active.position.height.max(1.0).round() as u32,
    };

    let cap_rect = match custom_region {
        Some(region) => compute_capture_rect(win_bounds, region.normalized()),
        None => compute_default_panel_capture_rect(win_bounds),
    };
    #[allow(clippy::cast_possible_wrap)]
    let center_x = cap_rect.0.saturating_add((cap_rect.2 as i32) / 2);
    #[allow(clippy::cast_possible_wrap)]
    let center_y = cap_rect.1.saturating_add((cap_rect.3 as i32) / 2);

    let monitor = xcap::Monitor::from_point(center_x, center_y)
        .map_err(|e| RemnantCaptureError::CaptureFailed(e.to_string()))?;
    let mon_x = monitor
        .x()
        .map_err(|e| RemnantCaptureError::CaptureFailed(e.to_string()))?;
    let mon_y = monitor
        .y()
        .map_err(|e| RemnantCaptureError::CaptureFailed(e.to_string()))?;
    let mon_w = monitor
        .width()
        .map_err(|e| RemnantCaptureError::CaptureFailed(e.to_string()))?;
    let mon_h = monitor
        .height()
        .map_err(|e| RemnantCaptureError::CaptureFailed(e.to_string()))?;

    let (rel_x, rel_y, rel_w, rel_h) =
        clamp_to_monitor_relative(cap_rect, (mon_x, mon_y), (mon_w, mon_h)).ok_or_else(|| {
            RemnantCaptureError::CaptureFailed("capture region fell outside monitor".to_owned())
        })?;

    let captured = monitor
        .capture_region(rel_x, rel_y, rel_w, rel_h)
        .map_err(|e| RemnantCaptureError::CaptureFailed(e.to_string()))?;

    let (img_w, img_h) = captured.dimensions();
    let max_dim = OcrEngine::MaxImageDimension()
        .ok()
        .filter(|&d| d > 0)
        .unwrap_or(DEFAULT_OCR_MAX_DIMENSION);
    let capture_origin = (
        mon_x.saturating_add(i32::try_from(rel_x).unwrap_or(0)),
        mon_y.saturating_add(i32::try_from(rel_y).unwrap_or(0)),
    );

    let (lines, panel_bounds) = ocr_captured_rgba(
        img_w,
        img_h,
        captured.as_raw(),
        capture_origin,
        custom_region.is_none(),
        max_dim,
    )?;

    // Anchor the overlay cleanly to the right of the detected panel (or left capture edge),
    // clamped inside the captured monitor's half-open rectangle so multi-monitor edges never
    // place the overlay on an adjacent display.
    let raw_anchor = if let Some(pb) = panel_bounds {
        #[allow(clippy::cast_possible_wrap)]
        (pb.x.saturating_add(pb.width as i32), pb.y)
    } else {
        #[allow(clippy::cast_possible_wrap)]
        (
            capture_origin.0.saturating_add(img_w as i32),
            capture_origin.1.saturating_add(24),
        )
    };
    let anchor_point = clamp_anchor_to_monitor(raw_anchor, (mon_x, mon_y), (mon_w, mon_h));
    #[allow(clippy::cast_possible_truncation)]
    let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;

    Ok(RemnantCaptureResult {
        lines,
        capture_origin,
        capture_size: (img_w, img_h),
        panel_bounds,
        anchor_point,
        elapsed_ms,
    })
}

/// Polls briefly for Windows to return foreground focus off our own overlay
/// window after hiding it, then yields one frame for DWM recomposition.
#[cfg(target_os = "windows")]
fn wait_for_overlay_focus_return() {
    use std::time::Duration;

    use active_win_pos_rs::get_active_window;

    use crate::hotkey::is_overlay_window_title;

    const FOCUS_POLL_MAX: Duration = Duration::from_millis(120);
    const FOCUS_POLL_STEP: Duration = Duration::from_millis(12);
    const DWM_SETTLE: Duration = Duration::from_millis(24);

    let own_pid = u64::from(std::process::id());
    let poll_start = Instant::now();
    while poll_start.elapsed() < FOCUS_POLL_MAX {
        let still_overlay = get_active_window()
            .is_ok_and(|w| w.process_id == own_pid && is_overlay_window_title(&w.title));
        if !still_overlay {
            break;
        }
        std::thread::sleep(FOCUS_POLL_STEP);
    }
    std::thread::sleep(DWM_SETTLE);
}

/// Detects optional Runeshape parchment bounds inside `rgba`, crops & preprocesses
/// with matching polarity, runs `WinRT` OCR, and maps line bounds back into
/// captured-region physical coordinates.
#[cfg(target_os = "windows")]
fn ocr_captured_rgba(
    img_w: u32,
    img_h: u32,
    rgba: &[u8],
    capture_origin: (i32, i32),
    detect_parchment: bool,
    max_dim: u32,
) -> Result<(Vec<OcrTextLine>, Option<WindowBounds>), RemnantCaptureError> {
    let parchment = if detect_parchment {
        detect_parchment_bounds(img_w, img_h, rgba)
    } else {
        None
    };

    if let Some(pb) = parchment {
        let cropped = crop_rgba_region(img_w, img_h, rgba, pb);
        let (pre_w, pre_h, bgra) = preprocess_rgba_for_ocr_with_polarity(
            pb.width,
            pb.height,
            &cropped,
            max_dim,
            OcrPolarity::DarkOnLight,
        );
        let mut lines = ocr_bgra8_buffer(pre_w, pre_h, &bgra)?;
        lines.retain(|l| !l.text.trim().is_empty());
        if !lines.is_empty() {
            rescale_ocr_lines(&mut lines, pb.width, pb.height, pre_w, pre_h);
            #[allow(clippy::cast_precision_loss)]
            let (dx, dy) = (pb.x as f32, pb.y as f32);
            for line in &mut lines {
                line.x += dx;
                line.y += dy;
            }
            let screen_panel = WindowBounds {
                x: capture_origin
                    .0
                    .saturating_add(i32::try_from(pb.x).unwrap_or(0)),
                y: capture_origin
                    .1
                    .saturating_add(i32::try_from(pb.y).unwrap_or(0)),
                width: pb.width,
                height: pb.height,
            };
            return Ok((lines, Some(screen_panel)));
        }
    }

    let (pre_w, pre_h, bgra) = preprocess_rgba_for_ocr(img_w, img_h, rgba, max_dim);
    let mut lines = ocr_bgra8_buffer(pre_w, pre_h, &bgra)?;
    rescale_ocr_lines(&mut lines, img_w, img_h, pre_w, pre_h);
    lines.retain(|l| !l.text.trim().is_empty());
    Ok((lines, None))
}

/// Non-Windows fallback returning [`RemnantCaptureError::UnsupportedPlatform`].
#[cfg(not(target_os = "windows"))]
pub fn capture_and_ocr_remnant_window(
    _allow_outside_poe: bool,
    _custom_region: Option<ScanRegionFraction>,
    _just_hid_overlay: bool,
) -> Result<RemnantCaptureResult, RemnantCaptureError> {
    let _ = Instant::now();
    Err(RemnantCaptureError::UnsupportedPlatform)
}

/// Runs Windows `WinRT` [`windows::Media::Ocr::OcrEngine`] directly on a BGRA8
/// pixel buffer in 100% safe Rust.
///
/// # Errors
/// Returns [`RemnantCaptureError::LanguagePackMissing`] if no OCR language is
/// installed, or [`RemnantCaptureError::OcrFailed`] if `WinRT` fails.
#[cfg(target_os = "windows")]
pub fn ocr_bgra8_buffer(
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<Vec<OcrTextLine>, RemnantCaptureError> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::core::HSTRING;

    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || bgra.len() < expected {
        return Ok(Vec::new());
    }

    let engine = Language::CreateLanguage(&HSTRING::from("en-US"))
        .ok()
        .filter(|lang| OcrEngine::IsLanguageSupported(lang).unwrap_or(false))
        .and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok())
        .or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok())
        .ok_or(RemnantCaptureError::LanguagePackMissing)?;

    let writer = DataWriter::new().map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?;
    writer
        .WriteBytes(&bgra[..expected])
        .map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?;

    #[allow(clippy::cast_possible_wrap)]
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
    )
    .map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?
        .join()
        .map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?;

    let lines = result
        .Lines()
        .map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?;
    let count = lines
        .Size()
        .map_err(|e| RemnantCaptureError::OcrFailed(e.to_string()))?;

    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let Ok(line) = lines.GetAt(i) else {
            continue;
        };
        let Ok(text) = line.Text() else {
            continue;
        };
        let text_str = text.to_string();
        if text_str.trim().is_empty() {
            continue;
        }

        // Compute aggregate bounding box from words on this line.
        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        if let Ok(words) = line.Words()
            && let Ok(word_count) = words.Size()
        {
            for w in 0..word_count {
                if let Ok(word) = words.GetAt(w)
                    && let Ok(rect) = word.BoundingRect()
                {
                    min_x = min_x.min(rect.X);
                    min_y = min_y.min(rect.Y);
                    max_x = max_x.max(rect.X + rect.Width);
                    max_y = max_y.max(rect.Y + rect.Height);
                }
            }
        }
        let (x, y, bw, bh) = if min_x.is_finite() && max_x >= min_x && max_y >= min_y {
            (min_x, min_y, max_x - min_x, max_y - min_y)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };

        out.push(OcrTextLine {
            text: text_str,
            x,
            y,
            width: bw,
            height: bh,
        });
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_region_fraction_validates_percentages_and_clamps() {
        let valid = ScanRegionFraction::from_percentages(15, 10, 70, 80).unwrap();
        assert_eq!(valid.to_percentages(), (15, 10, 70, 80));

        assert!(ScanRegionFraction::from_percentages(50, 10, 60, 50).is_err());
        assert!(ScanRegionFraction::from_percentages(10, 80, 50, 30).is_err());
        assert!(ScanRegionFraction::from_percentages(10, 10, 5, 50).is_err());

        let clamped = ScanRegionFraction {
            x: -0.5,
            y: 0.95,
            width: 5.0,
            height: 0.01,
        }
        .normalized();
        assert!((clamped.x - 0.0).abs() < 1e-6);
        assert!((clamped.y - 0.90).abs() < 1e-6);
        assert!((clamped.width - 1.0).abs() < 1e-6);
        assert!((clamped.height - 0.10).abs() < 1e-6);
    }

    #[test]
    fn capture_rect_and_negative_monitor_clamping_work() {
        let win = WindowBounds {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let cap = compute_capture_rect(win, ScanRegionFraction::default());
        assert_eq!(cap.0, -1920);
        assert_eq!(cap.1, 54);
        assert_eq!(cap.2, 653);
        assert_eq!(cap.3, 929);

        let rel = clamp_to_monitor_relative(cap, (-1920, 0), (1920, 1080)).unwrap();
        assert_eq!(rel, (0, 54, 653, 929));

        // Window partially off monitor edge clamps cleanly without underflow.
        let clipped =
            clamp_to_monitor_relative((-2000, -50, 300, 200), (-1920, 0), (1920, 1080)).unwrap();
        assert_eq!(clipped, (0, 0, 220, 150));
    }

    #[test]
    fn default_panel_capture_is_left_anchored_and_height_scaled_across_ultrawide() {
        let std_1440 = WindowBounds {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let uw_21_9 = WindowBounds {
            x: 0,
            y: 0,
            width: 3440,
            height: 1440,
        };
        let uw_32_9 = WindowBounds {
            x: -5120,
            y: 0,
            width: 5120,
            height: 1440,
        };

        let r_std = compute_default_panel_capture_rect(std_1440);
        let r_21 = compute_default_panel_capture_rect(uw_21_9);
        let r_32 = compute_default_panel_capture_rect(uw_32_9);

        // Always left-anchored at window.x and identical physical size for equal height.
        assert_eq!(r_std, (0, 72, 806, 1238));
        assert_eq!(r_21, (0, 72, 806, 1238));
        assert_eq!(r_32, (-5120, 72, 806, 1238));

        // Narrow portrait/square window clamps cleanly to window width.
        let narrow = WindowBounds {
            x: 10,
            y: 20,
            width: 400,
            height: 1000,
        };
        let r_narrow = compute_default_panel_capture_rect(narrow);
        assert_eq!(r_narrow.0, 10);
        assert_eq!(r_narrow.2, 400);
    }

    #[test]
    fn detect_parchment_bounds_isolates_left_book_and_excludes_ground_loot() {
        // 100x80 synthetic frame: dark playfield background, warm parchment panel at
        // x=4..48, y=8..72, dark ink lines inside parchment, and bright ground loot at x=70..95.
        let (w, h) = (100u32, 80u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[22, 20, 24, 255]);
        }
        // Paint left parchment panel.
        for y in 8..72 {
            for x in 4..48 {
                let idx = ((y * w + x) * 4) as usize;
                // Add horizontal dark ink rows inside parchment to test gap bridging.
                if y == 24 || y == 40 {
                    rgba[idx..idx + 4].copy_from_slice(&[36, 26, 18, 255]);
                } else {
                    rgba[idx..idx + 4].copy_from_slice(&[214, 194, 156, 255]);
                }
            }
        }
        // Paint bright ground loot pill on the right (warm gold & white text) that must be ignored.
        for y in 30..42 {
            for x in 72..96 {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx..idx + 4].copy_from_slice(&[235, 220, 180, 255]);
            }
        }

        let pb = detect_parchment_bounds(w, h, &rgba).expect("expected parchment panel bounds");
        assert_eq!(pb.x, 4);
        assert_eq!(pb.y, 8);
        assert_eq!(pb.width, 44);
        assert_eq!(pb.height, 64);

        let cropped = crop_rgba_region(w, h, &rgba, pb);
        assert_eq!(cropped.len(), (44 * 64 * 4) as usize);
    }

    #[test]
    fn preprocess_preserves_dark_ink_on_light_parchment_without_inverting() {
        // 8x4 warm parchment crop with dark brown ink at (0,0), teal gem ink at (2,0),
        // and rust unique ink at (4,0), plus subtle parchment grain on background pixels.
        let mut rgba = vec![0u8; 8 * 4 * 4];
        for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if i % 2 == 0 {
                px.copy_from_slice(&[216, 196, 158, 255]);
            } else {
                px.copy_from_slice(&[206, 186, 148, 255]);
            }
        }
        // Dark brown ink at (0,0)
        rgba[0..4].copy_from_slice(&[32, 22, 16, 255]);
        // Teal gem ink at (2,0)
        rgba[8..12].copy_from_slice(&[20, 122, 114, 255]);
        // Rust unique ink at (4,0)
        rgba[16..20].copy_from_slice(&[165, 75, 25, 255]);

        assert_eq!(detect_ocr_polarity(8, 4, &rgba), OcrPolarity::DarkOnLight);
        let (ow, oh, bgra) = preprocess_rgba_for_ocr(8, 4, &rgba, DEFAULT_OCR_MAX_DIMENSION);
        assert_eq!((ow, oh), (16, 8));

        // Dark brown ink stays near black (not inverted to white!).
        assert!(
            bgra[0] < 25,
            "expected dark brown ink < 25 on parchment, got {}",
            bgra[0]
        );
        // Teal gem ink and rust unique ink both stay dark (< 110) against white paper.
        let teal_idx = (4 * 4) as usize;
        assert!(
            bgra[teal_idx] < 110,
            "expected teal ink dark on parchment, got {}",
            bgra[teal_idx]
        );
        let rust_idx = (8 * 4) as usize;
        assert!(
            bgra[rust_idx] < 110,
            "expected rust ink dark on parchment, got {}",
            bgra[rust_idx]
        );
        // Textured parchment background becomes clean white (255).
        let bg_idx = (4 * 16 + 12) * 4;
        assert_eq!(bgra[bg_idx], 255);
        assert_eq!(bgra[bg_idx + 3], 255);
    }

    #[test]
    fn parchment_pixel_rejects_pure_white_and_sparse_ink_stays_dark() {
        // Pure/near-pure neutral white (snow/UI) must NOT be misclassified as warm parchment.
        assert!(!is_parchment_pixel(255, 255, 255));
        assert!(!is_parchment_pixel(255, 252, 250));
        assert!(is_parchment_pixel(214, 194, 156));

        // 40x40 (1600 px) vignetted/textured parchment with only 10 dark ink pixels (0.625% < 1%).
        let (w, h) = (40u32, 40u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let grain: u8 = if (x + y) % 2 == 0 { 6 } else { 0 };
                rgba[idx..idx + 4].copy_from_slice(&[210 - grain, 190 - grain, 152 - grain, 255]);
            }
        }
        for i in 0..10usize {
            let idx = (10 * w as usize + 10 + i) * 4;
            rgba[idx..idx + 4].copy_from_slice(&[28, 20, 14, 255]);
        }

        let (ow, oh, bgra) = preprocess_rgba_for_ocr(w, h, &rgba, DEFAULT_OCR_MAX_DIMENSION);
        assert_eq!((ow, oh), (80, 80));

        // Sparse ink pixel at (10, 10) -> (20, 20) in 2x output stays crisp black (< 10).
        let ink_idx = (20 * 80 + 20) * 4;
        assert!(
            bgra[ink_idx] < 10,
            "expected sparse dark ink < 10, got {}",
            bgra[ink_idx]
        );
        // Textured parchment pixel at (30, 30) -> (60, 60) stays pure white (255).
        let paper_idx = (60 * 80 + 60) * 4;
        assert_eq!(bgra[paper_idx], 255);
    }

    #[test]
    fn clamp_anchor_keeps_left_monitor_right_edge_on_same_display() {
        // Left secondary monitor [-1920, 0) * [0, 1080): x == 0 would spill onto [0, 1920).
        let clamped = clamp_anchor_to_monitor((0, 1080), (-1920, 0), (1920, 1080));
        assert_eq!(clamped, (-1, 1079));
        assert_eq!(
            clamp_anchor_to_monitor((-2000, -10), (-1920, 0), (1920, 1080)),
            (-1920, 0)
        );
    }

    #[test]
    fn preprocess_upscales_2x_and_inverts_light_text_on_dark_bg() {
        // 4x2 RGBA image: dark charcoal background (18, 17, 16) with one bright gold pixel (231, 180, 120).
        let mut rgba = vec![0u8; 4 * 2 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[18, 17, 16, 255]);
        }
        rgba[0..4].copy_from_slice(&[231, 180, 120, 255]);

        let (ow, oh, bgra) = preprocess_rgba_for_ocr(4, 2, &rgba, DEFAULT_OCR_MAX_DIMENSION);
        assert_eq!((ow, oh), (8, 4));
        assert_eq!(bgra.len(), 8 * 4 * 4);

        // Bright pixel at (0, 0) becomes dark ink (< 20); background pixel at (6, 2) becomes clean white (255).
        assert!(bgra[0] < 20, "expected dark inverted ink, got {}", bgra[0]);
        let bg_idx = (2 * 8 + 6) * 4;
        assert_eq!(bgra[bg_idx], 255);
        assert_eq!(bgra[bg_idx + 3], 255);
    }

    #[test]
    fn preprocess_caps_4k_and_ultrawide_to_max_dimension_and_rescales_boxes() {
        // 4K default crop (2918x1685) would exceed 4096 at 2x; capped proportionally.
        let (cw, ch) = compute_preprocess_dimensions(2918, 1685, 4096);
        assert_eq!(cw, 4096);
        assert!(ch <= 4096 && ch > 2300);

        // Ultrawide (5120x1440) scales down cleanly inside 4096.
        let (uw, uh) = compute_preprocess_dimensions(5120, 1440, 4096);
        assert_eq!(uw, 4096);
        assert_eq!(uh, 1152);

        // General bilinear path executes cleanly when capped below 2x.
        let mut rgba = vec![0u8; 10 * 4 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[20, 20, 20, 255]);
        }
        rgba[0..4].copy_from_slice(&[240, 220, 180, 255]);
        let (ow, oh, bgra) = preprocess_rgba_for_ocr(10, 4, &rgba, 15);
        assert_eq!((ow, oh), (15, 6));
        assert_eq!(bgra.len(), 15 * 6 * 4);
        assert!(bgra[0] < 20);

        // Coordinate rescaling maps preprocessed boxes back to source pixels.
        let mut lines = vec![OcrTextLine {
            text: "3x Exalted Orb".to_owned(),
            x: 150.0,
            y: 60.0,
            width: 300.0,
            height: 30.0,
        }];
        rescale_ocr_lines(&mut lines, 100, 40, 150, 60);
        assert!((lines[0].x - 100.0).abs() < 1e-3);
        assert!((lines[0].y - 40.0).abs() < 1e-3);
        assert!((lines[0].width - 200.0).abs() < 1e-3);
        assert!((lines[0].height - 20.0).abs() < 1e-3);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn winrt_ocr_handles_blank_buffer_without_panicking() {
        let bgra = vec![255u8; 64 * 32 * 4];
        match ocr_bgra8_buffer(64, 32, &bgra) {
            Ok(lines) => assert_eq!(lines, [] as [OcrTextLine; 0]),
            Err(RemnantCaptureError::LanguagePackMissing) => {}
            Err(err) => panic!("unexpected WinRT OCR error on blank buffer: {err}"),
        }
    }

    #[test]
    fn remnant_capture_error_user_message_hides_winrt_and_os_details() {
        let cap =
            RemnantCaptureError::CaptureFailed("HRESULT(0x80070005) E_ACCESSDENIED".to_owned());
        let cap_msg = cap.user_message();
        assert!(!cap_msg.contains("0x80070005"));
        assert!(cap_msg.contains("Borderless Windowed"));

        let ocr = RemnantCaptureError::OcrFailed("WinRT HRESULT 0x80004005".to_owned());
        let ocr_msg = ocr.user_message();
        assert!(!ocr_msg.contains("0x80004005"));
        assert!(ocr_msg.contains("Windows OCR"));
    }
}

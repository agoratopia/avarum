//! Pure-Rust interactive inline SVG charts (`ExchangeChart` and `ProfileBarChart`)
//! with design-token colors, continuous gap bridging with muted dotted edge
//! extensions, and keyboard slider access.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use avarum_core::exchange::{ChartSeries, ChartStep};
use dioxus::prelude::*;

use crate::format::{
    format_amount, format_local_hour_with_offset, format_local_timestamp, format_signed_int,
    format_signed_percent, format_utc_day, local_utc_offset_secs, utc_hour_to_local_hm,
    weekday_short,
};
use crate::overlay::PtrEqArc;
use crate::ui::primitives::Tip;

const SVG_W: f64 = 420.0;
const SVG_H: f64 = 214.0;
const PAD_L: f64 = 66.0;
const PAD_R: f64 = 10.0;
const PAD_T: f64 = 14.0;
const PRICE_H: f64 = 122.0;
const VOL_TOP: f64 = 154.0;
const VOL_H: f64 = 34.0;

/// Horizontal muted dotted edge-extension line `(x1, x2, y)` in SVG space.
pub type EdgeLine = (f64, f64, f64);

/// Color tokens assigned to prior challenge-league comparison curves on [`ExchangeChart`].
pub const OVERLAY_CURVE_COLORS: [&str; 3] = ["var(--chart-1)", "var(--chart-3)", "var(--chart-5)"];

/// Computes the zero-based Day-N offset for a chart bucket timestamp `bucket_ts`
/// relative to `league_start_ts`.
///
/// For daily median series (`ChartStep::Day`), `bucket_ts` is a UTC-midnight timestamp,
/// so the offset is computed between UTC calendar days (`div_euclid(86_400)`) to avoid
/// collapsing Day 0 and Day 1 when a league launches mid-UTC-day.
#[must_use]
pub fn day_offset_for_bucket(step: ChartStep, bucket_ts: i64, league_start_ts: i64) -> u32 {
    match step {
        ChartStep::Day => {
            let start_day = league_start_ts.div_euclid(86_400);
            let bucket_day = bucket_ts.div_euclid(86_400);
            u32::try_from(bucket_day.saturating_sub(start_day).max(0)).unwrap_or(0)
        }
        ChartStep::Hour | ChartStep::Unknown => {
            u32::try_from(bucket_ts.saturating_sub(league_start_ts).max(0) / 86_400).unwrap_or(0)
        }
    }
}

/// One Day-N prior-league comparison series aligned to [`ChartSeries::hours`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChartOverlaySeries {
    /// Prior challenge league name displayed in the legend and readout.
    pub label: String,
    /// CSS stroke variable (from [`OVERLAY_CURVE_COLORS`]).
    pub color: &'static str,
    /// Optional aligned price per bucket index (`len() == series.hours.len()`).
    pub values: Vec<Option<f64>>,
}

/// Precomputed SVG polylines and isolated dots for one overlaid prior-league curve.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayCurveGeometry {
    /// Prior challenge league name.
    pub label: String,
    /// CSS stroke variable.
    pub color: &'static str,
    /// Continuous polyline point strings.
    pub segments: Vec<String>,
    /// Single-point markers `(x, y)` when only one valid point exists.
    pub dots: Vec<(f64, f64)>,
}

/// Precomputed SVG polylines, edge extensions, spread polygons, and volume bars for a [`ChartSeries`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChartGeometry {
    /// Dynamic left Y-axis gutter width in SVG space so wide ticks never clip.
    pub pad_l: f64,
    /// Maximum positive volume in `series.volume`, or `0` when no volume exists.
    pub max_vol: i64,
    /// Minimum Y price shown on axis.
    pub y_min: f64,
    /// Maximum Y price shown on axis.
    pub y_max: f64,
    /// Horizontal Y-axis tick values and pixel Y coordinates (top, mid, bottom).
    pub y_ticks: Vec<(f64, f64)>,
    /// X pixel coordinate per point index.
    pub xs: Vec<f64>,
    /// Continuous High (`best`) polyline spanning from the first to last valid point.
    pub best_segments: Vec<String>,
    /// Single-point High (`best`) marker `(x, y)` when only one valid point exists.
    pub best_dots: Vec<(f64, f64)>,
    /// Muted dotted horizontal extensions for leading/trailing missing High (`best`) edges.
    pub best_edge_lines: Vec<EdgeLine>,
    /// Continuous Low (`worst`) polyline spanning from the first to last valid point.
    pub worst_segments: Vec<String>,
    /// Single-point Low (`worst`) marker `(x, y)` when only one valid point exists.
    pub worst_dots: Vec<(f64, f64)>,
    /// Muted dotted horizontal extensions for leading/trailing missing Low (`worst`) edges.
    pub worst_edge_lines: Vec<EdgeLine>,
    /// Contiguous spread-band polygons between `best` and `worst` over their overlapping real span.
    pub band_polygons: Vec<String>,
    /// Fainter spread-band polygons over leading/trailing edge-extended spans.
    pub edge_band_polygons: Vec<String>,
    /// Volume bar rectangles `(x, y, width, height)` in SVG space.
    pub volume_bars: Vec<(f64, f64, f64, f64)>,
    /// Overlaid prior challenge-league curves mapped onto the same Y-axis scale.
    pub overlay_curves: Vec<OverlayCurveGeometry>,
}

/// Computes dynamic left Y-axis padding in SVG units so wide formatted price
/// or volume ticks (e.g. `138,000` or `1,250,000`) never clip at `x = 0`.
#[allow(clippy::cast_precision_loss)]
pub fn compute_exchange_pad_l(y_ticks: &[(f64, f64)], max_vol: i64) -> f64 {
    let max_chars = y_ticks
        .iter()
        .map(|(val, _)| format_amount(*val).chars().count())
        .chain((max_vol > 0).then(|| {
            format!("Vol {}", format_signed_int(max_vol))
                .chars()
                .count()
        }))
        .max()
        .unwrap_or(4);
    (max_chars as f64 * 7.6 + 12.0).clamp(PAD_L, 112.0)
}

/// Returns the midpoint X-axis tick index when there is enough horizontal
/// clearance from both edge labels so the centered label never overlaps either end.
#[allow(clippy::cast_precision_loss)]
pub fn exchange_mid_tick_index(
    xs: &[f64],
    pad_l: f64,
    first_chars: usize,
    mid_chars: usize,
    last_chars: usize,
) -> Option<usize> {
    let count = xs.len();
    if count < 3 {
        return None;
    }
    let mid_idx = count / 2;
    let mid_x = xs[mid_idx];
    let char_w = 7.6_f64;
    let gap = 10.0_f64;
    let left_edge = pad_l + first_chars as f64 * char_w + gap;
    let right_edge = (SVG_W - PAD_R) - last_chars as f64 * char_w - gap;
    let half_mid = (mid_chars as f64 * char_w) * 0.5;
    (mid_x - half_mid >= left_edge && mid_x + half_mid <= right_edge).then_some(mid_idx)
}

/// Computes deterministic SVG geometry for `series`, bridging interior missing
/// or outlier points continuously and extending missing leading/trailing edges
/// with muted dotted horizontal lines.
#[cfg(test)]
pub fn compute_chart_geometry(series: &ChartSeries) -> ChartGeometry {
    compute_chart_geometry_with_overlays(series, &[])
}

/// Computes deterministic SVG geometry for `series` plus optional Day-N prior-league
/// [`ChartOverlaySeries`] scaled onto the same shared Y-axis.
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
pub fn compute_chart_geometry_with_overlays(
    series: &ChartSeries,
    overlays: &[ChartOverlaySeries],
) -> ChartGeometry {
    let n = series.hours.len();

    let best_valid = sanitize_rates(&series.best, n);
    let worst_valid = sanitize_rates(&series.worst, n);
    let overlay_valid: Vec<Vec<Option<f64>>> = overlays
        .iter()
        .map(|o| sanitize_rates(&o.values, n))
        .collect();

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for val in best_valid
        .iter()
        .chain(worst_valid.iter())
        .chain(overlay_valid.iter().flat_map(|v| v.iter()))
        .flatten()
        .copied()
    {
        min_v = min_v.min(val);
        max_v = max_v.max(val);
    }

    if !min_v.is_finite() || !max_v.is_finite() {
        min_v = 0.0;
        max_v = 1.0;
    } else if (max_v - min_v).abs() < 1.0e-9 {
        let pad = (max_v * 0.1).max(0.1);
        min_v = (min_v - pad).max(0.0);
        max_v += pad;
    } else {
        let pad = (max_v - min_v) * 0.08;
        min_v = (min_v - pad).max(0.0);
        max_v += pad;
    }

    let y_of = |v: f64| -> f64 {
        let frac = ((v - min_v) / (max_v - min_v)).clamp(0.0, 1.0);
        PAD_T + PRICE_H * (1.0 - frac)
    };

    let center = f64::midpoint(min_v, max_v);
    let y_ticks = vec![
        (max_v, y_of(max_v)),
        (center, y_of(center)),
        (min_v, y_of(min_v)),
    ];

    let raw_max_vol = series
        .volume
        .iter()
        .take(n)
        .copied()
        .max()
        .unwrap_or(0)
        .max(0);
    let pad_l = compute_exchange_pad_l(&y_ticks, raw_max_vol);
    let plot_w = SVG_W - pad_l - PAD_R;

    let xs: Vec<f64> = if n <= 1 {
        vec![pad_l + plot_w * 0.5; n]
    } else {
        (0..n)
            .map(|i| pad_l + (i as f64 / (n - 1) as f64) * plot_w)
            .collect()
    };

    let best_line = build_continuous_line(&xs, &best_valid, y_of);
    let worst_line = build_continuous_line(&xs, &worst_valid, y_of);
    let eff_best = effective_rates(&xs, &best_valid);
    let eff_worst = effective_rates(&xs, &worst_valid);
    let (band_polygons, edge_band_polygons) = build_band_polygons(
        &xs,
        eff_best.as_deref(),
        eff_worst.as_deref(),
        best_line.span,
        worst_line.span,
        y_of,
    );

    let max_vol_f = raw_max_vol.max(1) as f64;
    let bar_w = if n == 0 {
        2.0
    } else {
        ((plot_w / n as f64) * 0.72).clamp(1.5, 10.0)
    };
    let volume_bars = series
        .volume
        .iter()
        .zip(&xs)
        .map(|(&vol, &cx)| {
            let h = ((vol.max(0) as f64 / max_vol_f) * VOL_H).max(if vol > 0 { 1.5 } else { 0.0 });
            let x = (cx - bar_w * 0.5).max(pad_l);
            let y = VOL_TOP + VOL_H - h;
            (x, y, bar_w, h)
        })
        .collect();

    let overlay_curves = overlays
        .iter()
        .zip(&overlay_valid)
        .map(|(ov, vals)| {
            let line = build_continuous_line(&xs, vals, y_of);
            OverlayCurveGeometry {
                label: ov.label.clone(),
                color: ov.color,
                segments: line.segments,
                dots: line.dots,
            }
        })
        .collect();

    ChartGeometry {
        pad_l,
        max_vol: raw_max_vol,
        y_min: min_v,
        y_max: max_v,
        y_ticks,
        xs,
        best_segments: best_line.segments,
        best_dots: best_line.dots,
        best_edge_lines: best_line.edge_lines,
        worst_segments: worst_line.segments,
        worst_dots: worst_line.dots,
        worst_edge_lines: worst_line.edge_lines,
        band_polygons,
        edge_band_polygons,
        volume_bars,
        overlay_curves,
    }
}

struct ContinuousLine {
    segments: Vec<String>,
    dots: Vec<(f64, f64)>,
    edge_lines: Vec<EdgeLine>,
    span: Option<(usize, usize)>,
}

fn sanitize_rate(val: Option<f64>) -> Option<f64> {
    val.filter(|v| v.is_finite() && *v > 0.0)
}

fn sanitize_rates(values: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    (0..n)
        .map(|i| sanitize_rate(values.get(i).copied().flatten()))
        .collect()
}

/// Builds a single gap-free polyline connecting all valid points, plus
/// horizontal muted edge extensions when the leading or trailing buckets are missing.
fn build_continuous_line(
    xs: &[f64],
    valid: &[Option<f64>],
    y_of: impl Fn(f64) -> f64,
) -> ContinuousLine {
    let n = xs.len();
    let points: Vec<(usize, f64, f64)> = xs
        .iter()
        .zip(valid.iter())
        .enumerate()
        .filter_map(|(i, (&x, &val))| val.map(|v| (i, x, y_of(v))))
        .collect();

    let Some(&(first_idx, first_x, first_y)) = points.first() else {
        return ContinuousLine {
            segments: Vec::new(),
            dots: Vec::new(),
            edge_lines: Vec::new(),
            span: None,
        };
    };
    let &(last_idx, last_x, last_y) = points.last().unwrap_or(&(first_idx, first_x, first_y));

    let mut segments = Vec::new();
    let mut dots = Vec::new();
    if points.len() == 1 {
        dots.push((first_x, first_y));
    } else {
        let pts: Vec<String> = points
            .iter()
            .map(|&(_, x, y)| format!("{x:.1},{y:.1}"))
            .collect();
        segments.push(pts.join(" "));
    }

    let mut edge_lines = Vec::new();
    if first_idx > 0 {
        edge_lines.push((xs[0], first_x, first_y));
    }
    if last_idx + 1 < n {
        edge_lines.push((last_x, xs[n - 1], last_y));
    }

    ContinuousLine {
        segments,
        dots,
        edge_lines,
        span: Some((first_idx, last_idx)),
    }
}

/// Computes continuous effective rates across `0..xs.len()` by linearly
/// interpolating across interior missing points in SVG X space and holding
/// the nearest valid rate flat across leading/trailing edges.
fn effective_rates(xs: &[f64], valid: &[Option<f64>]) -> Option<Vec<f64>> {
    let n = xs.len();
    let valid_indices: Vec<usize> = valid
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|_| i))
        .collect();
    let first = *valid_indices.first()?;
    let last = *valid_indices.last()?;
    let first_val = valid[first]?;
    let last_val = valid[last]?;

    let mut out = vec![0.0; n];
    for item in &mut out[..=first] {
        *item = first_val;
    }
    for item in &mut out[last..] {
        *item = last_val;
    }

    for pair in valid_indices.windows(2) {
        let l = pair[0];
        let r = pair[1];
        let (Some(vl), Some(vr)) = (valid[l], valid[r]) else {
            continue;
        };
        out[l] = vl;
        out[r] = vr;
        let dx = xs[r] - xs[l];
        for i in (l + 1)..r {
            let frac = if dx.abs() > 1.0e-9 {
                (xs[i] - xs[l]) / dx
            } else {
                0.5
            };
            out[i] = vl + (vr - vl) * frac;
        }
    }

    Some(out)
}

/// Splits spread-band polygons into the real overlapping span and any
/// fainter leading/trailing edge-extended spans.
fn build_band_polygons(
    xs: &[f64],
    eff_best: Option<&[f64]>,
    eff_worst: Option<&[f64]>,
    best_span: Option<(usize, usize)>,
    worst_span: Option<(usize, usize)>,
    y_of: impl Fn(f64) -> f64,
) -> (Vec<String>, Vec<String>) {
    let n = xs.len();
    let (Some(eb), Some(ew), Some((bf, bl)), Some((wf, wl))) =
        (eff_best, eff_worst, best_span, worst_span)
    else {
        return (Vec::new(), Vec::new());
    };
    if n < 2 {
        return (Vec::new(), Vec::new());
    }

    let real_start = bf.max(wf);
    let real_end = bl.min(wl);

    if real_start < real_end {
        let mut edge = Vec::new();
        if real_start > 0 {
            edge.extend(build_band_polygons_in_range(
                xs, eb, ew, 0, real_start, &y_of,
            ));
        }
        let real = build_band_polygons_in_range(xs, eb, ew, real_start, real_end, &y_of);
        if real_end + 1 < n {
            edge.extend(build_band_polygons_in_range(
                xs,
                eb,
                ew,
                real_end,
                n - 1,
                &y_of,
            ));
        }
        (real, edge)
    } else {
        let edge = build_band_polygons_in_range(xs, eb, ew, 0, n - 1, &y_of);
        (Vec::new(), edge)
    }
}

/// Builds positive-spread (`eff_best >= eff_worst`) polygons over `[start..=end]`,
/// splitting cleanly at any crossing so bridged/carried bands never self-intersect.
fn build_band_polygons_in_range(
    xs: &[f64],
    eff_best: &[f64],
    eff_worst: &[f64],
    start: usize,
    end: usize,
    y_of: &impl Fn(f64) -> f64,
) -> Vec<String> {
    let mut polys = Vec::new();
    let mut upper: Vec<String> = Vec::new();
    let mut lower: Vec<String> = Vec::new();

    for i in start..end {
        let d0 = eff_best[i] - eff_worst[i];
        let d1 = eff_best[i + 1] - eff_worst[i + 1];
        let x0 = xs[i];
        let x1 = xs[i + 1];
        let yb0 = y_of(eff_best[i]);
        let yb1 = y_of(eff_best[i + 1]);
        let yw0 = y_of(eff_worst[i]);
        let yw1 = y_of(eff_worst[i + 1]);

        if d0 <= 0.0 && d1 <= 0.0 {
            flush_band(&mut upper, &mut lower, &mut polys);
        } else if d0 >= 0.0 && d1 >= 0.0 {
            if upper.is_empty() {
                upper.push(format!("{x0:.1},{yb0:.1}"));
                lower.push(format!("{x0:.1},{yw0:.1}"));
            }
            upper.push(format!("{x1:.1},{yb1:.1}"));
            lower.push(format!("{x1:.1},{yw1:.1}"));
        } else if d0 > 0.0 {
            let frac = d0 / (d0 - d1);
            let xc = x0 + frac * (x1 - x0);
            let yc = yb0 + frac * (yb1 - yb0);
            if upper.is_empty() {
                upper.push(format!("{x0:.1},{yb0:.1}"));
                lower.push(format!("{x0:.1},{yw0:.1}"));
            }
            upper.push(format!("{xc:.1},{yc:.1}"));
            flush_band(&mut upper, &mut lower, &mut polys);
        } else {
            flush_band(&mut upper, &mut lower, &mut polys);
            let frac = d0 / (d0 - d1);
            let xc = x0 + frac * (x1 - x0);
            let yc = yb0 + frac * (yb1 - yb0);
            upper.push(format!("{xc:.1},{yc:.1}"));
            upper.push(format!("{x1:.1},{yb1:.1}"));
            lower.push(format!("{x1:.1},{yw1:.1}"));
        }
    }
    flush_band(&mut upper, &mut lower, &mut polys);
    polys
}

fn flush_band(upper: &mut Vec<String>, lower: &mut Vec<String>, out: &mut Vec<String>) {
    if upper.len() + lower.len() >= 3 {
        lower.reverse();
        upper.append(lower);
        out.push(upper.join(" "));
    }
    upper.clear();
    lower.clear();
}

/// Scrub crosshair and optional High/Low highlight dot coordinates in SVG space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartScrubPoint {
    /// Horizontal SVG coordinate for the vertical crosshair and highlight dots.
    pub x: f64,
    /// Vertical SVG coordinate for the active High (`best`) dot, if rated at this index.
    pub best_y: Option<f64>,
    /// Vertical SVG coordinate for the active Low (`worst`) dot, if rated at this index.
    pub worst_y: Option<f64>,
}

/// Maps a sanitized rate to its SVG Y coordinate within `geom`.
pub fn chart_y_for_rate(geom: &ChartGeometry, value: Option<f64>) -> Option<f64> {
    let val = sanitize_rate(value)?;
    let span = geom.y_max - geom.y_min;
    let frac = if span.is_finite() && span.abs() > 1.0e-9 {
        ((val - geom.y_min) / span).clamp(0.0, 1.0)
    } else {
        0.5
    };
    Some(PAD_T + PRICE_H * (1.0 - frac))
}

/// Computes the SVG coordinates for the active crosshair and High/Low scrub dots at `idx`.
pub fn chart_scrub_point(
    geom: &ChartGeometry,
    series: &ChartSeries,
    idx: usize,
) -> Option<ChartScrubPoint> {
    let &x = geom.xs.get(idx)?;
    let best_y = chart_y_for_rate(geom, series.best.get(idx).copied().flatten());
    let worst_y = chart_y_for_rate(geom, series.worst.get(idx).copied().flatten());
    Some(ChartScrubPoint { x, best_y, worst_y })
}

/// Returns `(hit_x, slot_w)` in SVG user units for slot `idx` of a [`ProfileBarChart`]
/// using asymmetric left and right padding (accommodating a left Y-axis gutter).
#[allow(clippy::cast_precision_loss)]
pub fn profile_slot_geometry_padded(
    idx: usize,
    count: usize,
    width: f64,
    pad_left: f64,
    pad_right: f64,
) -> (f64, f64) {
    if count == 0 {
        return (pad_left, 0.0);
    }
    let slot_w = (width - pad_left - pad_right).max(0.0) / count as f64;
    let clamped = idx.min(count - 1);
    (pad_left + clamped as f64 * slot_w, slot_w)
}

/// Returns the filtered outlier rate at `idx` when that side's usual rate is absent.
fn filtered_outlier_at(rates: &[Option<f64>], outliers: &[Option<f64>], idx: usize) -> Option<f64> {
    if sanitize_rate(rates.get(idx).copied().flatten()).is_some() {
        return None;
    }
    sanitize_rate(outliers.get(idx).copied().flatten())
}

/// Precomputed static geometry, labels, and hit-strips for [`ExchangeChart`],
/// cached per [`ChartSeries`] so pointer hover / slider scrub never recomputes
/// SVG paths or re-diffs the static plot layer.
struct ExchangeChartStaticData {
    series: ChartSeries,
    overlays: Vec<ChartOverlaySeries>,
    league_start_ts: Option<i64>,
    geom: ChartGeometry,
    first_label: String,
    mid_tick: Option<(f64, String)>,
    last_label: String,
    hover_strips: Vec<(usize, f64, f64)>,
    scrub_key: String,
}

impl ExchangeChartStaticData {
    fn build(
        series: ChartSeries,
        overlays: Vec<ChartOverlaySeries>,
        league_start_ts: Option<i64>,
    ) -> Self {
        let count = series.hours.len();
        let geom = compute_chart_geometry_with_overlays(&series, &overlays);
        let is_hourly = series.step == ChartStep::Hour;
        let format_bucket = |ts: i64| {
            if is_hourly {
                format_local_timestamp(ts, true)
            } else {
                format_utc_day(ts)
            }
        };
        let first_label = format_bucket(series.hours[0]);
        let last_label = format_bucket(series.hours[count - 1]);
        let mid_tick = (count >= 3)
            .then(|| {
                let candidate_idx = count / 2;
                let candidate_label = format_bucket(series.hours[candidate_idx]);
                exchange_mid_tick_index(
                    &geom.xs,
                    geom.pad_l,
                    first_label.chars().count(),
                    candidate_label.chars().count(),
                    last_label.chars().count(),
                )
                .map(|mid_idx| (geom.xs[mid_idx], candidate_label))
            })
            .flatten();
        let pad_l = geom.pad_l;
        let plot_right = SVG_W - PAD_R;
        let hover_strips = (0..count)
            .map(|i| {
                let left = if i == 0 {
                    pad_l
                } else {
                    f64::midpoint(geom.xs[i - 1], geom.xs[i])
                };
                let right = if i + 1 == count {
                    plot_right
                } else {
                    f64::midpoint(geom.xs[i], geom.xs[i + 1])
                };
                (i, left, (right - left).max(1.0))
            })
            .collect();
        let scrub_key = format!(
            "ch-{:?}-{}-{}-{}",
            series.step,
            series.hours.first().copied().unwrap_or(0),
            series.hours.last().copied().unwrap_or(0),
            count
        );
        Self {
            series,
            overlays,
            league_start_ts,
            geom,
            first_label,
            mid_tick,
            last_label,
            hover_strips,
            scrub_key,
        }
    }
}

#[component]
fn ExchangeChartStaticLayer(data: PtrEqArc<ExchangeChartStaticData>) -> Element {
    let geom = &data.geom;
    let pad_l = geom.pad_l;
    rsx! {
        g {
            // Horizontal reference gridlines and Y-axis ticks
            for (tick_idx, (val, y)) in geom.y_ticks.iter().copied().enumerate() {
                {
                    let is_nonzero_floor = tick_idx + 1 == geom.y_ticks.len() && val > 1.0e-9;
                    rsx! {
                        line {
                            x1: "{pad_l:.1}",
                            y1: "{y:.1}",
                            x2: "{SVG_W - PAD_R}",
                            y2: "{y:.1}",
                            stroke: if is_nonzero_floor { "var(--chart-axis)" } else { "var(--line)" },
                            stroke_width: "1",
                            stroke_dasharray: if is_nonzero_floor { Some("3 3") } else { None },
                        }
                        text {
                            x: "{pad_l - 6.0:.1}",
                            y: "{y + 4.0:.1}",
                            fill: "var(--text-faint)",
                            font_size: "12",
                            font_family: "var(--face-num)",
                            text_anchor: "end",
                            "{format_amount(val)}"
                        }
                    }
                }
            }

            // Volume top reference tick + 1px baseline
            if geom.max_vol > 0 {
                line {
                    x1: "{pad_l:.1}",
                    y1: "{VOL_TOP:.1}",
                    x2: "{SVG_W - PAD_R}",
                    y2: "{VOL_TOP:.1}",
                    stroke: "var(--line)",
                    stroke_width: "1",
                    stroke_dasharray: "2 3",
                }
                text {
                    x: "{pad_l - 6.0:.1}",
                    y: "{VOL_TOP + 10.0:.1}",
                    fill: "var(--text-faint)",
                    font_size: "12",
                    font_family: "var(--face-num)",
                    text_anchor: "end",
                    "Vol {format_signed_int(geom.max_vol)}"
                }
            }
            line {
                x1: "{pad_l:.1}",
                y1: "{VOL_TOP + VOL_H:.1}",
                x2: "{SVG_W - PAD_R}",
                y2: "{VOL_TOP + VOL_H:.1}",
                stroke: "var(--chart-axis)",
                stroke_width: "1",
            }

            // Volume bars
            for (x, y, w, h) in geom.volume_bars.iter().copied() {
                rect {
                    x: "{x:.1}",
                    y: "{y:.1}",
                    width: "{w:.1}",
                    height: "{h:.1}",
                    fill: "var(--chart-neutral)",
                    fill_opacity: "0.60",
                }
            }

            // Price trace & spread bands (revealed by GPU-composited curtain overlay)
            g {

                // Fainter spread band over edge-extended spans
                for poly in &geom.edge_band_polygons {
                    polygon {
                        points: "{poly}",
                        fill: "var(--chart-neutral)",
                        fill_opacity: "0.055",
                    }
                }

                // Spread band fill
                for poly in &geom.band_polygons {
                    polygon {
                        points: "{poly}",
                        fill: "var(--chart-neutral)",
                        fill_opacity: "0.11",
                    }
                }

                // Muted dotted edge extensions for missing leading/trailing hours
                for (x1, x2, y) in geom.worst_edge_lines.iter().copied() {
                    line {
                        x1: "{x1:.1}",
                        y1: "{y:.1}",
                        x2: "{x2:.1}",
                        y2: "{y:.1}",
                        stroke: "var(--sell)",
                        stroke_opacity: "0.6",
                        stroke_width: "1.5",
                        stroke_dasharray: "2 3",
                        stroke_linecap: "butt",
                    }
                }
                for (x1, x2, y) in geom.best_edge_lines.iter().copied() {
                    line {
                        x1: "{x1:.1}",
                        y1: "{y:.1}",
                        x2: "{x2:.1}",
                        y2: "{y:.1}",
                        stroke: "var(--buy)",
                        stroke_opacity: "0.6",
                        stroke_width: "1.6",
                        stroke_dasharray: "2 3",
                        stroke_linecap: "butt",
                    }
                }

                // Low (sell) dashed copper line & isolated dots
                for seg in &geom.worst_segments {
                    polyline {
                        points: "{seg}",
                        fill: "none",
                        stroke: "var(--sell)",
                        stroke_width: "1.5",
                        stroke_dasharray: "4 3",
                        stroke_linejoin: "round",
                        stroke_linecap: "round",
                    }
                }
                for (x, y) in geom.worst_dots.iter().copied() {
                    circle {
                        cx: "{x:.1}",
                        cy: "{y:.1}",
                        r: "2.4",
                        fill: "var(--sell)",
                    }
                }

                // High (buy) solid pewter line & isolated dots
                for seg in &geom.best_segments {
                    polyline {
                        points: "{seg}",
                        fill: "none",
                        stroke: "var(--buy)",
                        stroke_width: "1.8",
                        stroke_linejoin: "round",
                        stroke_linecap: "round",
                    }
                }
                for (x, y) in geom.best_dots.iter().copied() {
                    circle {
                        cx: "{x:.1}",
                        cy: "{y:.1}",
                        r: "2.6",
                        fill: "var(--buy)",
                    }
                }

                // Overlaid prior challenge-league Day-N comparison curves
                for ov in &geom.overlay_curves {
                    for seg in &ov.segments {
                        polyline {
                            points: "{seg}",
                            fill: "none",
                            stroke: "{ov.color}",
                            stroke_opacity: "0.85",
                            stroke_width: "1.4",
                            stroke_dasharray: "5 3",
                            stroke_linejoin: "round",
                            stroke_linecap: "round",
                        }
                    }
                    for (x, y) in ov.dots.iter().copied() {
                        circle {
                            cx: "{x:.1}",
                            cy: "{y:.1}",
                            r: "2.2",
                            fill: "{ov.color}",
                        }
                    }
                }
            }

            // X-axis start, midpoint, and end labels
            text {
                x: "{pad_l:.1}",
                y: "{SVG_H - 4.0}",
                fill: "var(--text-faint)",
                font_size: "12",
                font_family: "var(--face-num)",
                "{data.first_label}"
            }
            if let Some((mid_x, ref mid_label)) = data.mid_tick {
                text {
                    x: "{mid_x:.1}",
                    y: "{SVG_H - 4.0}",
                    fill: "var(--text-faint)",
                    font_size: "12",
                    font_family: "var(--face-num)",
                    text_anchor: "middle",
                    "{mid_label}"
                }
            }
            text {
                x: "{SVG_W - PAD_R}",
                y: "{SVG_H - 4.0}",
                fill: "var(--text-faint)",
                font_size: "12",
                font_family: "var(--face-num)",
                text_anchor: "end",
                "{data.last_label}"
            }
        }
    }
}

#[component]
fn ExchangeChartReadout(
    data: PtrEqArc<ExchangeChartStaticData>,
    pricing_unit: String,
    active_idx: Signal<usize>,
) -> Element {
    let series = &data.series;
    let count = series.hours.len();
    let idx = active_idx().min(count - 1);
    let active_ts = if series.step == ChartStep::Hour {
        format_local_timestamp(series.hours[idx], true)
    } else {
        format_utc_day(series.hours[idx])
    };
    let active_best = sanitize_rate(series.best.get(idx).copied().flatten());
    let active_worst = sanitize_rate(series.worst.get(idx).copied().flatten());
    let active_outlier_best = filtered_outlier_at(&series.best, &series.outlier_best, idx);
    let active_outlier_worst = filtered_outlier_at(&series.worst, &series.outlier_worst, idx);
    let active_vol = series.volume.get(idx).copied().unwrap_or(0);
    let active_spread_pct = match (active_best, active_worst) {
        (Some(b), Some(w)) if w > 0.0 => Some((b - w) / w),
        _ => None,
    };
    let active_day_label = data.league_start_ts.map(|start| {
        let day = day_offset_for_bucket(series.step, series.hours[idx], start);
        format!("Day {day}")
    });

    rsx! {
        div { class: "space-y-1.5 border-b border-line px-3 py-2 text-xs",
            div { class: "flex items-center justify-between gap-2 min-w-0",
                span { class: "nums shrink-0 text-muted",
                    if let Some(ref day_lbl) = active_day_label {
                        "{active_ts} · {day_lbl}"
                    } else {
                        "{active_ts}"
                    }
                }
                div { class: "flex items-center justify-end gap-2.5 min-w-0",
                    if let Some(spread_ratio) = active_spread_pct {
                        span { class: "nums shrink-0 text-muted whitespace-nowrap",
                            "Spread {format_signed_percent(spread_ratio)}"
                        }
                    }
                    span { class: "nums inline-flex items-baseline gap-1 min-w-0 text-currency-text",
                        span { class: "shrink-0 whitespace-nowrap",
                            "Vol {format_signed_int(active_vol)}"
                        }
                        span {
                            class: "truncate text-muted",
                            title: "{pricing_unit}",
                            "{pricing_unit}"
                        }
                    }
                }
            }
            div { class: "grid grid-cols-2 gap-2 border-t border-line/60 pt-1.5",
                span { class: "nums text-buy inline-flex items-center gap-1.5 min-w-0",
                    svg {
                        width: "14",
                        height: "6",
                        view_box: "0 0 14 6",
                        class: "shrink-0",
                        "aria-hidden": "true",
                        line {
                            x1: "0",
                            y1: "3",
                            x2: "14",
                            y2: "3",
                            stroke: "var(--buy)",
                            stroke_width: "2",
                            stroke_linecap: "round",
                        }
                    }
                    span { class: "shrink-0 text-muted", "High" }
                    if let Some(v) = active_best {
                        strong { class: "font-medium shrink-0 whitespace-nowrap",
                            "{format_amount(v)}"
                        }
                        span {
                            class: "truncate text-muted",
                            title: "{pricing_unit}",
                            "{pricing_unit}"
                        }
                    } else {
                        strong { class: "font-medium shrink-0", "—" }
                    }
                    if let Some(out_v) = active_outlier_best {
                        span { class: "text-xs text-faint shrink-0",
                            Tip {
                                label: "Outlier".to_owned(),
                                detail: format!(
                                    "Filtered outlier: {} {}",
                                    format_amount(out_v),
                                    pricing_unit
                                ),
                            }
                        }
                    }
                }
                span { class: "nums text-sell inline-flex items-center justify-end gap-1.5 min-w-0",
                    svg {
                        width: "14",
                        height: "6",
                        view_box: "0 0 14 6",
                        class: "shrink-0",
                        "aria-hidden": "true",
                        line {
                            x1: "0",
                            y1: "3",
                            x2: "14",
                            y2: "3",
                            stroke: "var(--sell)",
                            stroke_width: "1.8",
                            stroke_dasharray: "3 2",
                            stroke_linecap: "round",
                        }
                    }
                    span { class: "shrink-0 text-muted", "Low" }
                    if let Some(v) = active_worst {
                        strong { class: "font-medium shrink-0 whitespace-nowrap",
                            "{format_amount(v)}"
                        }
                        span {
                            class: "truncate text-muted",
                            title: "{pricing_unit}",
                            "{pricing_unit}"
                        }
                    } else {
                        strong { class: "font-medium shrink-0", "—" }
                    }
                    if let Some(out_v) = active_outlier_worst {
                        span { class: "text-xs text-faint shrink-0",
                            Tip {
                                label: "Outlier".to_owned(),
                                detail: format!(
                                    "Filtered outlier: {} {}",
                                    format_amount(out_v),
                                    pricing_unit
                                ),
                            }
                        }
                    }
                }
            }
            if !data.overlays.is_empty() {
                div { class: "flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-line/60 pt-1.5",
                    for ov in &data.overlays {
                        {
                            let val = sanitize_rate(ov.values.get(idx).copied().flatten());
                            rsx! {
                                span { class: "nums inline-flex items-center gap-1.5 min-w-0",
                                    svg {
                                        width: "12",
                                        height: "6",
                                        view_box: "0 0 12 6",
                                        class: "shrink-0",
                                        "aria-hidden": "true",
                                        line {
                                            x1: "0",
                                            y1: "3",
                                            x2: "12",
                                            y2: "3",
                                            stroke: "{ov.color}",
                                            stroke_width: "1.8",
                                            stroke_dasharray: "4 2",
                                        }
                                    }
                                    span { class: "truncate text-muted", "{ov.label}" }
                                    if let Some(v) = val {
                                        strong { class: "font-medium text-value whitespace-nowrap",
                                            "{format_amount(v)} {pricing_unit}"
                                        }
                                    } else {
                                        strong { class: "font-medium text-faint", "—" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Resolves the rendered geometry and visibility for the active volume-bar highlight,
/// preserving the previous non-zero rect when scrubbing onto a zero-volume bucket so
/// the CSS opacity fade-out completes visibly instead of collapsing height first.
pub fn resolve_active_vol_bar(
    current: Option<(f64, f64, f64, f64)>,
    cached: Option<(f64, f64, f64, f64)>,
) -> Option<((f64, f64, f64, f64), bool)> {
    match current {
        Some(rect) if rect.3 > 0.0 => Some((rect, true)),
        _ => cached.map(|prev| (prev, false)),
    }
}

#[component]
fn ExchangeChartCrosshair(
    data: PtrEqArc<ExchangeChartStaticData>,
    active_idx: Signal<usize>,
    mut last_best_y: Signal<f64>,
    mut last_worst_y: Signal<f64>,
    mut last_vol_bar: Signal<Option<(f64, f64, f64, f64)>>,
) -> Element {
    let count = data.series.hours.len();
    let idx = active_idx().min(count - 1);
    let scrub = chart_scrub_point(&data.geom, &data.series, idx).unwrap_or(ChartScrubPoint {
        x: data.geom.xs[idx],
        best_y: None,
        worst_y: None,
    });
    let active_x = scrub.x;
    if let Some(by) = scrub.best_y
        && (*last_best_y.peek() - by).abs() > 1.0e-6
    {
        last_best_y.set(by);
    }
    if let Some(wy) = scrub.worst_y
        && (*last_worst_y.peek() - wy).abs() > 1.0e-6
    {
        last_worst_y.set(wy);
    }
    let dot_best_y = scrub.best_y.unwrap_or_else(|| *last_best_y.peek());
    let dot_worst_y = scrub.worst_y.unwrap_or_else(|| *last_worst_y.peek());
    let cur_vol = data.geom.volume_bars.get(idx).copied();
    if let Some(rect) = cur_vol
        && rect.3 > 0.0
        && *last_vol_bar.peek() != Some(rect)
    {
        last_vol_bar.set(Some(rect));
    }
    let active_vol_bar = resolve_active_vol_bar(cur_vol, *last_vol_bar.peek());

    rsx! {
        for sk in [data.scrub_key.clone()] {
            g {
                key: "{sk}",
                if let Some(((vx, vy, vw, vh), visible)) = active_vol_bar {
                    rect {
                        class: "chart-vol-active",
                        "data-visible": visible.to_string(),
                        x: "{vx:.1}",
                        y: "{vy:.1}",
                        width: "{vw:.1}",
                        height: "{vh:.1}",
                        fill: "var(--rarity-currency-text)",
                    }
                }
                line {
                    class: "chart-crosshair",
                    x1: "0",
                    y1: "{PAD_T}",
                    x2: "0",
                    y2: "{VOL_TOP + VOL_H}",
                    stroke: "var(--trim-bronze)",
                    stroke_width: "1",
                    stroke_dasharray: "2 2",
                    style: "transform: translateX({active_x:.1}px);",
                }
                circle {
                    class: "chart-scrub-dot",
                    "data-visible": scrub.worst_y.is_some().to_string(),
                    cx: "0",
                    cy: "0",
                    r: "2.8",
                    fill: "var(--sell)",
                    stroke: "var(--bg-sunken)",
                    stroke_width: "1.2",
                    style: "transform: translate({active_x:.1}px, {dot_worst_y:.1}px);",
                }
                circle {
                    class: "chart-scrub-dot",
                    "data-visible": scrub.best_y.is_some().to_string(),
                    cx: "0",
                    cy: "0",
                    r: "3.2",
                    fill: "var(--buy)",
                    stroke: "var(--bg-sunken)",
                    stroke_width: "1.2",
                    style: "transform: translate({active_x:.1}px, {dot_best_y:.1}px);",
                }
            }
        }
    }
}

#[component]
fn ExchangeChartSlider(
    data: PtrEqArc<ExchangeChartStaticData>,
    pricing_unit: String,
    mut active_idx: Signal<usize>,
    on_active_index: Option<EventHandler<usize>>,
) -> Element {
    let mut slider_focused = use_signal(|| false);
    let series = &data.series;
    let count = series.hours.len();
    if count <= 1 {
        return rsx! {};
    }
    let idx = active_idx().min(count - 1);
    let active_ts = if series.step == ChartStep::Hour {
        format_local_timestamp(series.hours[idx], true)
    } else {
        format_utc_day(series.hours[idx])
    };
    let active_best = sanitize_rate(series.best.get(idx).copied().flatten());
    let active_worst = sanitize_rate(series.worst.get(idx).copied().flatten());
    let active_vol = series.volume.get(idx).copied().unwrap_or(0);
    let scrub_valuetext = format_exchange_scrub_valuetext(
        &active_ts,
        active_best,
        active_worst,
        active_vol,
        &pricing_unit,
    );

    rsx! {
        div { class: "flex items-center gap-3",
            input {
                r#type: "range",
                min: "0",
                max: "{count - 1}",
                value: "{idx}",
                aria_label: "Inspect chart point",
                aria_valuetext: "{scrub_valuetext}",
                class: "h-1.5 flex-1 cursor-pointer accent-bronze",
                onfocus: move |_| slider_focused.set(true),
                onblur: move |_| slider_focused.set(false),
                oninput: move |ev| {
                    if let Ok(parsed) = ev.value().parse::<usize>() {
                        let clamped = parsed.min(count - 1);
                        active_idx.set(clamped);
                        if let Some(cb) = &on_active_index {
                            cb.call(clamped);
                        }
                    }
                },
            }
            span { class: "nums text-xs text-faint", "{idx + 1}/{count}" }
        }
        span {
            class: "sr-only",
            role: "status",
            aria_live: "polite",
            aria_atomic: "true",
            if slider_focused() {
                "{scrub_valuetext}"
            }
        }
    }
}

/// Interactive pure-Rust SVG exchange history chart (High buy pewter solid,
/// Low sell copper dashed, currency spread band, volume bars, hover & keyboard slider).
#[component]
pub fn ExchangeChart(
    series: ChartSeries,
    pricing_unit: String,
    #[props(default = None)] on_active_index: Option<EventHandler<usize>>,
    #[props(default)] overlays: Vec<ChartOverlaySeries>,
    #[props(default = None)] league_start_ts: Option<i64>,
) -> Element {
    let count = series.hours.len();
    let series_key = (
        series.step,
        series.hours.first().copied(),
        series.hours.last().copied(),
        count,
    );
    let mut active_idx = use_signal(|| count.saturating_sub(1));
    let mut last_key = use_signal(|| series_key);
    let mut last_best_y = use_signal(|| PAD_T + PRICE_H * 0.5);
    let mut last_worst_y = use_signal(|| PAD_T + PRICE_H * 0.5);
    let mut last_vol_bar = use_signal(|| Option::<(f64, f64, f64, f64)>::None);
    let static_cache =
        use_hook(|| Rc::new(RefCell::new(Option::<Arc<ExchangeChartStaticData>>::None)));

    use_effect(use_reactive(&series_key, move |next_key| {
        if *last_key.peek() != next_key {
            last_key.set(next_key);
            last_best_y.set(PAD_T + PRICE_H * 0.5);
            last_worst_y.set(PAD_T + PRICE_H * 0.5);
            last_vol_bar.set(None);
            let default_idx = next_key.3.saturating_sub(1);
            active_idx.set(default_idx);
            if let Some(cb) = &on_active_index {
                cb.call(default_idx);
            }
        }
    }));

    if count == 0 {
        return rsx! {
            div { class: "rounded-sm border border-line bg-sunken px-4 py-6 text-center text-sm text-muted",
                "No rated history in this window."
            }
        };
    }

    let static_data: PtrEqArc<ExchangeChartStaticData> = {
        let mut cache = static_cache.borrow_mut();
        let reuse = cache.as_ref().is_some_and(|cached| {
            cached.series == series
                && cached.overlays == overlays
                && cached.league_start_ts == league_start_ts
        });
        if !reuse {
            *cache = Some(Arc::new(ExchangeChartStaticData::build(
                series,
                overlays,
                league_start_ts,
            )));
        }
        PtrEqArc::new(Arc::clone(cache.as_ref().expect("populated above")))
    };

    rsx! {
        div { class: "chart-interactive space-y-2.5",
            // Unified scrub readout + SVG plot inside a single `.well`
            div { class: "well overflow-hidden",
                // Active bucket readout strip (fixed tabular grid prevents scrub reflow)
                ExchangeChartReadout {
                    data: static_data.clone(),
                    pricing_unit: pricing_unit.clone(),
                    active_idx,
                }

                // SVG plot + GPU-composited left-to-right trace reveal curtain
                div { class: "p-2",
                    div { class: "relative",
                        svg {
                            view_box: "0 0 {SVG_W} {SVG_H}",
                            class: "block h-auto w-full select-none",
                            style: "touch-action: pan-y;",
                            role: "img",
                            "aria-label": "Exchange price band and volume chart",

                            // Memoized static geometry, gridlines, spread bands, volume bars & axis ticks
                            ExchangeChartStaticLayer { data: static_data.clone() }

                            // Active vertical crosshair + High/Low scrub highlight dots (GPU translate)
                            ExchangeChartCrosshair {
                                data: static_data.clone(),
                                active_idx,
                                last_best_y,
                                last_worst_y,
                                last_vol_bar,
                            }

                            // Exact non-overlapping hover hit-strips per point
                            for (i, x, w) in static_data.hover_strips.iter().copied() {
                                rect {
                                    x: "{x:.1}",
                                    y: "{PAD_T}",
                                    width: "{w:.1}",
                                    height: "{VOL_TOP + VOL_H - PAD_T}",
                                    fill: "transparent",
                                    onmouseenter: move |_| {
                                        active_idx.set(i);
                                        if let Some(cb) = &on_active_index {
                                            cb.call(i);
                                        }
                                    },
                                    onclick: move |_| {
                                        active_idx.set(i);
                                        if let Some(cb) = &on_active_index {
                                            cb.call(i);
                                        }
                                    },
                                }
                            }
                        }
                        for rk in [static_data.scrub_key.clone()] {
                            {
                                let left_pct = (static_data.geom.pad_l / SVG_W) * 100.0;
                                let right_pct = ((PAD_R - 4.0).max(0.0) / SVG_W) * 100.0;
                                let top_pct = ((PAD_T - 4.0).max(0.0) / SVG_H) * 100.0;
                                let bottom_pct =
                                    ((SVG_H - (PAD_T + PRICE_H + 4.0)).max(0.0) / SVG_H) * 100.0;
                                rsx! {
                                    div {
                                        key: "reveal-{rk}",
                                        class: "chart-trace-reveal",
                                        "aria-hidden": "true",
                                        style: "left: {left_pct:.3}%; right: {right_pct:.3}%; top: {top_pct:.3}%; bottom: {bottom_pct:.3}%;",
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Keyboard-accessible scrub slider
            ExchangeChartSlider {
                data: static_data,
                pricing_unit,
                active_idx,
                on_active_index,
            }
        }
    }
}

/// Formats the spoken `aria-valuetext` description for the active point on [`ExchangeChart`].
pub fn format_exchange_scrub_valuetext(
    timestamp: &str,
    high: Option<f64>,
    low: Option<f64>,
    volume: i64,
    pricing_unit: &str,
) -> String {
    let high_txt = high.map_or_else(
        || "no data".to_owned(),
        |v| format!("{} {pricing_unit}", format_amount(v)),
    );
    let low_txt = low.map_or_else(
        || "no data".to_owned(),
        |v| format!("{} {pricing_unit}", format_amount(v)),
    );
    format!(
        "{timestamp}: High {high_txt}, Low {low_txt}, Volume {} {pricing_unit}",
        format_signed_int(volume)
    )
}

/// One displayed bar slot in [`ProfileBarChart`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSlot {
    /// Relative deviation value, if present.
    pub value: Option<f64>,
    /// Full human label shown in the live readout and tooltip.
    pub label: String,
    /// Compact X-axis tick label (empty when omitted).
    pub tick: String,
}

/// Rotated 24-hour local profile with mapped buy/sell indices.
#[derive(Debug, Clone, PartialEq)]
pub struct RotatedProfile {
    /// Bars ordered by local time (`00`..`23`).
    pub slots: Vec<ProfileSlot>,
    /// Index of the buy slot in `slots`.
    pub buy_index: usize,
    /// Index of the sell slot in `slots`.
    pub sell_index: usize,
}

/// Rotates a 24-hour UTC seasonal deviation profile into local-time order (`00`..`23`)
/// for an explicit UTC offset in seconds.
pub fn rotate_hourly_profile_to_local(
    profile: &[Option<f64>],
    buy_utc: usize,
    sell_utc: usize,
    offset_secs: i32,
) -> RotatedProfile {
    if profile.len() != 24 {
        let slots = profile
            .iter()
            .enumerate()
            .map(|(i, &value)| ProfileSlot {
                value,
                label: format!("{i:02}:00"),
                tick: if i.is_multiple_of(6) {
                    format!("{i:02}")
                } else {
                    String::new()
                },
            })
            .collect();
        return RotatedProfile {
            slots,
            buy_index: buy_utc,
            sell_index: sell_utc,
        };
    }

    let mut entries: Vec<(usize, u8, u8, Option<f64>)> = profile
        .iter()
        .enumerate()
        .map(|(utc_h, &val)| {
            let utc_u8 = u8::try_from(utc_h).unwrap_or(0);
            let (lh, lm) = utc_hour_to_local_hm(utc_u8, offset_secs);
            (utc_h, lh, lm, val)
        })
        .collect();
    entries.sort_by_key(|&(_, lh, lm, _)| (lh, lm));

    let mut local_buy = buy_utc.min(23);
    let mut local_sell = sell_utc.min(23);
    let mut slots = Vec::with_capacity(24);
    for (slot_idx, (utc_h, lh, lm, value)) in entries.into_iter().enumerate() {
        if utc_h == buy_utc {
            local_buy = slot_idx;
        }
        if utc_h == sell_utc {
            local_sell = slot_idx;
        }
        let label = format_local_hour_with_offset(u8::try_from(utc_h).unwrap_or(0), offset_secs);
        let tick = if slot_idx.is_multiple_of(6) {
            if lm == 0 {
                format!("{lh:02}")
            } else {
                format!("{lh:02}:{lm:02}")
            }
        } else {
            String::new()
        };
        slots.push(ProfileSlot { value, label, tick });
    }
    RotatedProfile {
        slots,
        buy_index: local_buy,
        sell_index: local_sell,
    }
}

const PROFILE_WIDTH: f64 = 380.0;
const PROFILE_HEIGHT: f64 = 132.0;
const PROFILE_PAD_RIGHT: f64 = 10.0;
const PROFILE_TOP_Y: f64 = 24.0;
const PROFILE_MID_Y: f64 = 64.0;
const PROFILE_BOT_Y: f64 = 104.0;
const PROFILE_HALF_H: f64 = 40.0;

#[derive(Clone, PartialEq)]
struct ProfileInputKey {
    profile: Vec<Option<f64>>,
    buy_index: usize,
    sell_index: usize,
    is_weekly: bool,
}

struct ProfileSlotLayout {
    slot: ProfileSlot,
    hit_x: f64,
    bar_x: f64,
    cx: f64,
    bar_rect: Option<(f64, f64)>,
    is_negative: bool,
    fill: &'static str,
    tip_text: String,
}

struct ProfileChartStaticData {
    key: ProfileInputKey,
    buy_slot: usize,
    sell_slot: usize,
    pad_left: f64,
    slot_w: f64,
    bar_w: f64,
    max_pos_label: String,
    max_neg_label: String,
    slots: Vec<ProfileSlotLayout>,
}

/// Computes the per-bar centerline unfurl stagger delay (`ms`) for slot `index`
/// out of `count` bars, capped so the full sequence finishes within `240ms`.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn profile_bar_unfurl_delay_ms(index: usize, count: usize) -> u32 {
    if count <= 1 {
        return 0;
    }
    let clamped_idx = index.min(count - 1);
    let step = (96.0 / (count - 1) as f64).min(6.0);
    ((clamped_idx as f64) * step).round() as u32
}

#[derive(Clone, Copy)]
struct ProfileLayoutDims {
    count: usize,
    buy_slot: usize,
    sell_slot: usize,
    pad_left: f64,
    slot_w: f64,
    bar_w: f64,
    max_abs: f64,
}

fn build_profile_slot_layout(
    i: usize,
    slot: ProfileSlot,
    dims: ProfileLayoutDims,
) -> ProfileSlotLayout {
    let (hit_x, _) = profile_slot_geometry_padded(
        i,
        dims.count,
        PROFILE_WIDTH,
        dims.pad_left,
        PROFILE_PAD_RIGHT,
    );
    let bar_x = hit_x + (dims.slot_w - dims.bar_w) * 0.5;
    let cx = bar_x + dims.bar_w * 0.5;
    let bar_rect = slot.value.filter(|v| v.is_finite()).map(|v| {
        let h = ((v.abs() / dims.max_abs) * PROFILE_HALF_H).max(2.0);
        let y = if v >= 0.0 {
            PROFILE_MID_Y - h
        } else {
            PROFILE_MID_Y
        };
        (y, h)
    });
    let is_negative = slot.value.is_some_and(|v| v.is_finite() && v < 0.0);
    let fill = if i == dims.buy_slot {
        "var(--buy)"
    } else if i == dims.sell_slot {
        "var(--sell)"
    } else {
        "var(--chart-neutral)"
    };
    let tip_text = format!(
        "{}: {}",
        slot.label,
        slot.value
            .map_or_else(|| "no data".to_owned(), format_signed_percent)
    );
    ProfileSlotLayout {
        slot,
        hit_x,
        bar_x,
        cx,
        bar_rect,
        is_negative,
        fill,
        tip_text,
    }
}

impl ProfileChartStaticData {
    fn build(key: ProfileInputKey) -> Self {
        let n = key.profile.len();
        let rotated = if key.is_weekly {
            let slots = key
                .profile
                .iter()
                .enumerate()
                .map(|(i, &value)| {
                    let day = weekday_short(u8::try_from(i).unwrap_or(0)).to_owned();
                    ProfileSlot {
                        value,
                        label: format!("{day} UTC"),
                        tick: day,
                    }
                })
                .collect();
            RotatedProfile {
                slots,
                buy_index: key.buy_index.min(n - 1),
                sell_index: key.sell_index.min(n - 1),
            }
        } else {
            rotate_hourly_profile_to_local(
                &key.profile,
                key.buy_index,
                key.sell_index,
                local_utc_offset_secs(),
            )
        };
        let buy_slot = rotated.buy_index;
        let sell_slot = rotated.sell_index;
        let max_abs = rotated
            .slots
            .iter()
            .filter_map(|s| s.value)
            .filter(|v| v.is_finite())
            .map(f64::abs)
            .fold(0.01_f64, f64::max);
        let max_pos_label = format_signed_percent(max_abs);
        let max_neg_label = format_signed_percent(-max_abs);
        let max_y_chars = max_pos_label
            .chars()
            .count()
            .max(max_neg_label.chars().count())
            .max(2);
        #[allow(clippy::cast_precision_loss)]
        let pad_left = (max_y_chars as f64 * 7.6 + 10.0).clamp(52.0, 74.0);
        let (_, slot_w) =
            profile_slot_geometry_padded(0, n, PROFILE_WIDTH, pad_left, PROFILE_PAD_RIGHT);
        let bar_w = (slot_w * 0.68).max(4.0);
        let dims = ProfileLayoutDims {
            count: n,
            buy_slot,
            sell_slot,
            pad_left,
            slot_w,
            bar_w,
            max_abs,
        };
        let slots = rotated
            .slots
            .into_iter()
            .enumerate()
            .map(|(i, slot)| build_profile_slot_layout(i, slot, dims))
            .collect();
        Self {
            key,
            buy_slot,
            sell_slot,
            pad_left,
            slot_w,
            bar_w,
            max_pos_label,
            max_neg_label,
            slots,
        }
    }
}

#[component]
fn ProfileChartStaticLayer(data: PtrEqArc<ProfileChartStaticData>) -> Element {
    let pad_left = data.pad_left;
    rsx! {
        g {
            // Subtle dashed +max/-max reference gridlines & Y-axis gutter labels
            line {
                x1: "{pad_left:.1}",
                y1: "{PROFILE_TOP_Y:.1}",
                x2: "{PROFILE_WIDTH - PROFILE_PAD_RIGHT:.1}",
                y2: "{PROFILE_TOP_Y:.1}",
                stroke: "var(--line)",
                stroke_width: "1",
                stroke_dasharray: "2 3",
            }
            text {
                x: "{pad_left - 6.0:.1}",
                y: "{PROFILE_TOP_Y + 4.0:.1}",
                fill: "var(--text-faint)",
                font_size: "12",
                font_family: "var(--face-num)",
                text_anchor: "end",
                "{data.max_pos_label}"
            }

            // Zero baseline & 0% tick
            line {
                x1: "{pad_left:.1}",
                y1: "{PROFILE_MID_Y:.1}",
                x2: "{PROFILE_WIDTH - PROFILE_PAD_RIGHT:.1}",
                y2: "{PROFILE_MID_Y:.1}",
                stroke: "var(--chart-axis)",
                stroke_width: "1",
            }
            text {
                x: "{pad_left - 6.0:.1}",
                y: "{PROFILE_MID_Y + 4.0:.1}",
                fill: "var(--text-faint)",
                font_size: "12",
                font_family: "var(--face-num)",
                text_anchor: "end",
                "0%"
            }

            line {
                x1: "{pad_left:.1}",
                y1: "{PROFILE_BOT_Y:.1}",
                x2: "{PROFILE_WIDTH - PROFILE_PAD_RIGHT:.1}",
                y2: "{PROFILE_BOT_Y:.1}",
                stroke: "var(--line)",
                stroke_width: "1",
                stroke_dasharray: "2 3",
            }
            text {
                x: "{pad_left - 6.0:.1}",
                y: "{PROFILE_BOT_Y + 4.0:.1}",
                fill: "var(--text-faint)",
                font_size: "12",
                font_family: "var(--face-num)",
                text_anchor: "end",
                "{data.max_neg_label}"
            }

            // Static Buy/Sell badges above their respective slots
            for (i, layout) in data.slots.iter().enumerate() {
                if i == data.buy_slot && i == data.sell_slot {
                    text {
                        x: "{layout.cx:.1}",
                        y: "13",
                        fill: "var(--text-value)",
                        font_size: "12",
                        font_weight: "600",
                        font_family: "var(--face-num)",
                        text_anchor: "middle",
                        "B/S"
                    }
                } else if i == data.buy_slot {
                    text {
                        x: "{layout.cx:.1}",
                        y: "13",
                        fill: "var(--buy)",
                        font_size: "12",
                        font_weight: "600",
                        font_family: "var(--face-num)",
                        text_anchor: "middle",
                        "B"
                    }
                } else if i == data.sell_slot {
                    text {
                        x: "{layout.cx:.1}",
                        y: "13",
                        fill: "var(--sell)",
                        font_size: "12",
                        font_weight: "600",
                        font_family: "var(--face-num)",
                        text_anchor: "middle",
                        "S"
                    }
                }
            }
        }
    }
}

#[component]
fn ProfileChartReadout(
    data: PtrEqArc<ProfileChartStaticData>,
    active_slot: Signal<usize>,
) -> Element {
    let n = data.slots.len();
    let idx = active_slot().min(n - 1);
    let slot = &data.slots[idx].slot;
    let active_role = if idx == data.buy_slot && idx == data.sell_slot {
        Some(("Buy / Sell", "text-value"))
    } else if idx == data.buy_slot {
        Some(("Buy", "text-buy"))
    } else if idx == data.sell_slot {
        Some(("Sell", "text-sell"))
    } else {
        None
    };
    let active_dev = slot
        .value
        .filter(|v| v.is_finite())
        .map_or_else(|| "no data".to_owned(), format_signed_percent);

    rsx! {
        div {
            class: "flex items-center justify-between gap-2 text-xs",
            aria_live: "polite",
            div { class: "flex items-center gap-2",
                span { class: "nums text-value", "{slot.label}" }
                if let Some((role_lbl, role_cls)) = active_role {
                    span { class: "label-sc {role_cls}",
                        "{role_lbl}"
                    }
                }
            }
            span { class: "nums text-muted", "{active_dev}" }
        }
    }
}

#[component]
fn ProfileChartDynamicLayer(
    data: PtrEqArc<ProfileChartStaticData>,
    mut active_slot: Signal<usize>,
) -> Element {
    let n = data.slots.len();
    let idx = active_slot().min(n - 1);
    let active_hit_x = data.slots[idx].hit_x;
    let is_weekly = data.key.is_weekly;

    rsx! {
        g {
            // Persistent active slot backdrop gliding smoothly via GPU translateX
            for bk in [format!("profile-backdrop-{is_weekly}-{n}")] {
                rect {
                    key: "{bk}",
                    class: "profile-slot-backdrop",
                    x: "0",
                    y: "16",
                    width: "{data.slot_w:.1}",
                    height: "{PROFILE_BOT_Y - 12.0:.1}",
                    rx: "2",
                    fill: "var(--bg-hover)",
                    fill_opacity: "0.7",
                    style: "transform: translateX({active_hit_x:.1}px);",
                }
            }

            for (i, layout) in data.slots.iter().enumerate() {
                {
                    let is_active = i == idx;
                    let emphasized = is_active || i == data.buy_slot || i == data.sell_slot;
                    let delay_ms = profile_bar_unfurl_delay_ms(i, n);
                    rsx! {
                        g {
                            title { "{layout.tip_text}" }
                            if let Some((y, h)) = layout.bar_rect {
                                rect {
                                    class: "profile-bar profile-bar-unfurl",
                                    "data-emphasized": emphasized.to_string(),
                                    "data-sign": if layout.is_negative { "neg" } else { "pos" },
                                    x: "{layout.bar_x:.1}",
                                    y: "{y:.1}",
                                    width: "{data.bar_w:.1}",
                                    height: "{h:.1}",
                                    rx: "1",
                                    fill: "{layout.fill}",
                                    style: "--bar-delay: {delay_ms}ms;",
                                }
                            }
                            if !layout.slot.tick.is_empty() {
                                text {
                                    class: "profile-tick",
                                    x: "{layout.cx:.1}",
                                    y: "{PROFILE_HEIGHT - 3.0}",
                                    fill: if i == data.buy_slot {
                                        "var(--buy)"
                                    } else if i == data.sell_slot {
                                        "var(--sell)"
                                    } else if is_active {
                                        "var(--text-value)"
                                    } else {
                                        "var(--text-faint)"
                                    },
                                    font_size: "12",
                                    font_family: "var(--face-num)",
                                    text_anchor: "middle",
                                    "{layout.slot.tick}"
                                }
                            }
                            rect {
                                x: "{layout.hit_x:.1}",
                                y: "0",
                                width: "{data.slot_w:.1}",
                                height: "{PROFILE_HEIGHT}",
                                fill: "transparent",
                                onmouseenter: move |_| active_slot.set(i),
                                onpointerdown: move |_| active_slot.set(i),
                                onclick: move |_| active_slot.set(i),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ProfileChartSlider(
    data: PtrEqArc<ProfileChartStaticData>,
    mut active_slot: Signal<usize>,
) -> Element {
    let n = data.slots.len();
    if n <= 1 {
        return rsx! {};
    }
    let idx = active_slot().min(n - 1);
    let slot = &data.slots[idx].slot;
    let active_dev = slot
        .value
        .filter(|v| v.is_finite())
        .map_or_else(|| "no data".to_owned(), format_signed_percent);
    let slider_valuetext = format!("{}, {active_dev}", slot.label);

    rsx! {
        div { class: "flex items-center gap-3",
            input {
                r#type: "range",
                min: "0",
                max: "{n - 1}",
                value: "{idx}",
                aria_label: if data.key.is_weekly {
                    "Inspect weekday profile slot"
                } else {
                    "Inspect local hour profile slot"
                },
                aria_valuetext: "{slider_valuetext}",
                class: "h-1.5 flex-1 cursor-pointer accent-bronze",
                oninput: move |ev| {
                    if let Ok(parsed) = ev.value().parse::<usize>() {
                        active_slot.set(parsed.min(n - 1));
                    }
                },
            }
            span { class: "nums text-xs text-faint", "{idx + 1}/{n}" }
        }
    }
}

/// Compact pure-Rust diverging bar chart for Swings seasonal deviation profiles
/// (24 local hours for Daily, 7 UTC weekdays for Weekly) with keyboard arrow
/// navigation and a live readout strip.
#[component]
pub fn ProfileBarChart(
    profile: Vec<Option<f64>>,
    buy_index: usize,
    sell_index: usize,
    is_weekly: bool,
) -> Element {
    let n = profile.len();
    let static_cache =
        use_hook(|| Rc::new(RefCell::new(Option::<Arc<ProfileChartStaticData>>::None)));
    let static_data: Option<PtrEqArc<ProfileChartStaticData>> = if n == 0 {
        None
    } else {
        let input_key = ProfileInputKey {
            profile,
            buy_index,
            sell_index,
            is_weekly,
        };
        let mut cache = static_cache.borrow_mut();
        let reuse = cache.as_ref().is_some_and(|cached| cached.key == input_key);
        if !reuse {
            *cache = Some(Arc::new(ProfileChartStaticData::build(input_key)));
        }
        Some(PtrEqArc::new(Arc::clone(
            cache.as_ref().expect("populated above"),
        )))
    };

    let (buy_slot, sell_slot) = static_data
        .as_ref()
        .map_or((0, 0), |d| (d.buy_slot, d.sell_slot));
    let cur_key = (buy_slot, sell_slot, is_weekly, n);
    let mut active_slot = use_signal(|| buy_slot);
    let mut last_buy_slot = use_signal(|| cur_key);
    use_effect(use_reactive(&cur_key, move |next_key| {
        if *last_buy_slot.peek() != next_key {
            last_buy_slot.set(next_key);
            active_slot.set(next_key.0);
        }
    }));

    let Some(static_data) = static_data else {
        return rsx! {};
    };

    rsx! {
        div { class: "chart-interactive space-y-2",
            div {
                class: "well p-2.5 space-y-2 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-bronze-hi",
                tabindex: "0",
                role: "group",
                aria_label: if is_weekly {
                    "Weekly seasonal price profile. Use Left and Right arrows to inspect days."
                } else {
                    "24-hour local seasonal price profile. Use Left and Right arrows to inspect hours."
                },
                onkeydown: move |ev| {
                    if ev.modifiers().alt() || ev.modifiers().ctrl() || ev.modifiers().meta() {
                        return;
                    }
                    match ev.key() {
                        Key::ArrowLeft => {
                            ev.prevent_default();
                            let cur = *active_slot.peek();
                            active_slot.set(cur.saturating_sub(1));
                        }
                        Key::ArrowRight => {
                            ev.prevent_default();
                            let cur = *active_slot.peek();
                            active_slot.set((cur + 1).min(n - 1));
                        }
                        Key::Home => {
                            ev.prevent_default();
                            active_slot.set(0);
                        }
                        Key::End => {
                            ev.prevent_default();
                            active_slot.set(n - 1);
                        }
                        _ => {}
                    }
                },

                ProfileChartReadout {
                    data: static_data.clone(),
                    active_slot,
                }

                svg {
                    view_box: "0 0 {PROFILE_WIDTH} {PROFILE_HEIGHT}",
                    class: "block h-auto w-full select-none",
                    style: "touch-action: pan-y;",
                    role: "img",
                    "aria-label": "Seasonal price profile",

                    ProfileChartStaticLayer { data: static_data.clone() }
                    ProfileChartDynamicLayer {
                        data: static_data.clone(),
                        active_slot,
                    }
                }
            }

            ProfileChartSlider {
                data: static_data,
                active_slot,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::pricing::OrientedStock;

    use super::*;

    fn empty_stock() -> OrientedStock {
        OrientedStock {
            item_low: 0,
            item_high: 0,
            pricing_low: 0,
            pricing_high: 0,
        }
    }

    fn parse_points(pts: &str) -> Vec<(f64, f64)> {
        pts.split_whitespace()
            .map(|pair| {
                let (x, y) = pair.split_once(',').expect("x,y SVG point");
                (
                    x.parse::<f64>().expect("valid x"),
                    y.parse::<f64>().expect("valid y"),
                )
            })
            .collect()
    }

    fn expected_y(geom: &ChartGeometry, v: f64) -> f64 {
        let frac = ((v - geom.y_min) / (geom.y_max - geom.y_min)).clamp(0.0, 1.0);
        PAD_T + PRICE_H * (1.0 - frac)
    }

    #[test]
    fn chart_geometry_bridges_interior_gaps_continuously() {
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300, 400, 500],
            best: vec![Some(10.0), None, None, Some(16.0), Some(14.0)],
            worst: vec![Some(8.0), Some(9.0), None, Some(11.0), Some(11.5)],
            outlier_best: vec![None, Some(90.0), None, None, None],
            outlier_worst: vec![None; 5],
            volume: vec![100, 200, 0, 150, 300],
            item_volume: vec![10, 20, 0, 15, 30],
            stock: vec![empty_stock(); 5],
            daily_from: None,
        };

        let geom = compute_chart_geometry(&series);
        assert_eq!(geom.xs.len(), 5);
        assert_eq!(geom.best_segments.len(), 1);
        assert_eq!(geom.best_dots, Vec::<(f64, f64)>::new());
        assert_eq!(geom.best_edge_lines, Vec::<EdgeLine>::new());
        assert_eq!(geom.worst_segments.len(), 1);
        assert_eq!(geom.worst_dots, Vec::<(f64, f64)>::new());
        assert_eq!(geom.worst_edge_lines, Vec::<EdgeLine>::new());
        assert_eq!(geom.band_polygons.len(), 1);
        assert_eq!(geom.edge_band_polygons, Vec::<String>::new());
        assert_eq!(geom.volume_bars.len(), 5);
        assert!(geom.y_min < 8.0);
        assert!(geom.y_max > 16.0);

        // Best polyline connects only valid anchors (0, 3, 4), bridging across indices 1 and 2.
        let best_pts = parse_points(&geom.best_segments[0]);
        assert_eq!(best_pts.len(), 3);
        assert!((best_pts[0].0 - geom.xs[0]).abs() < 0.1);
        assert!((best_pts[1].0 - geom.xs[3]).abs() < 0.1);
        assert!((best_pts[2].0 - geom.xs[4]).abs() < 0.1);

        // Band polygon has 5 upper vertices + 5 lower vertices with linearly interpolated interior Ys:
        // best[1] = 10 + (16 - 10) * 1/3 = 12.0; best[2] = 14.0; worst[2] = (9 + 11) / 2 = 10.0.
        let band_pts = parse_points(&geom.band_polygons[0]);
        assert_eq!(band_pts.len(), 10);
        assert!((band_pts[1].0 - geom.xs[1]).abs() < 0.1);
        assert!((band_pts[1].1 - expected_y(&geom, 12.0)).abs() < 0.15);
        assert!((band_pts[2].0 - geom.xs[2]).abs() < 0.1);
        assert!((band_pts[2].1 - expected_y(&geom, 14.0)).abs() < 0.15);
        // Lower edge runs right-to-left (indices 4, 3, 2, 1, 0), so index 2 sits at band_pts[7].
        assert!((band_pts[7].0 - geom.xs[2]).abs() < 0.1);
        assert!((band_pts[7].1 - expected_y(&geom, 10.0)).abs() < 0.15);
    }

    #[test]
    fn chart_geometry_extends_leading_and_trailing_missing_edges() {
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300, 400, 500, 600],
            best: vec![None, Some(12.0), Some(14.0), Some(13.0), Some(15.0), None],
            worst: vec![Some(8.0), Some(9.0), Some(10.0), Some(9.5), None, None],
            outlier_best: vec![Some(99.0), None, None, None, None, Some(120.0)],
            outlier_worst: vec![None, None, None, None, Some(0.1), Some(0.2)],
            volume: vec![100; 6],
            item_volume: vec![10; 6],
            stock: vec![empty_stock(); 6],
            daily_from: None,
        };

        let geom = compute_chart_geometry(&series);
        // Leading edge holds first anchor (12.0); trailing edge holds last anchor (15.0).
        assert_eq!(geom.best_segments.len(), 1);
        assert_eq!(geom.best_edge_lines.len(), 2);
        assert!((geom.best_edge_lines[0].0 - geom.xs[0]).abs() < 1e-6);
        assert!((geom.best_edge_lines[0].1 - geom.xs[1]).abs() < 1e-6);
        assert!((geom.best_edge_lines[0].2 - expected_y(&geom, 12.0)).abs() < 1e-6);
        assert!((geom.best_edge_lines[1].0 - geom.xs[4]).abs() < 1e-6);
        assert!((geom.best_edge_lines[1].1 - geom.xs[5]).abs() < 1e-6);
        assert!((geom.best_edge_lines[1].2 - expected_y(&geom, 15.0)).abs() < 1e-6);

        // Trailing worst edge holds last valid worst anchor (9.5) from index 3 to index 5.
        assert_eq!(geom.worst_segments.len(), 1);
        assert_eq!(geom.worst_edge_lines.len(), 1);
        assert!((geom.worst_edge_lines[0].0 - geom.xs[3]).abs() < 1e-6);
        assert!((geom.worst_edge_lines[0].1 - geom.xs[5]).abs() < 1e-6);
        assert!((geom.worst_edge_lines[0].2 - expected_y(&geom, 9.5)).abs() < 1e-6);

        // Real overlap is [1..=3]; edge bands cover [0..=1] and [3..=5] sharing exact seams.
        assert_eq!(geom.band_polygons.len(), 1);
        assert_eq!(geom.edge_band_polygons.len(), 2);
        let real_pts = parse_points(&geom.band_polygons[0]);
        assert!((real_pts[0].0 - geom.xs[1]).abs() < 0.1);
        assert!((real_pts[2].0 - geom.xs[3]).abs() < 0.1);
        let lead_edge = parse_points(&geom.edge_band_polygons[0]);
        assert!((lead_edge[0].0 - geom.xs[0]).abs() < 0.1);
        assert!((lead_edge[1].0 - geom.xs[1]).abs() < 0.1);
        let trail_edge = parse_points(&geom.edge_band_polygons[1]);
        assert!((trail_edge[0].0 - geom.xs[3]).abs() < 0.1);
        assert!((trail_edge[2].0 - geom.xs[5]).abs() < 0.1);
    }

    #[test]
    fn chart_geometry_handles_single_valid_point_in_multi_point_series() {
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300],
            best: vec![None, Some(12.0), None],
            worst: vec![None, Some(10.0), None],
            outlier_best: vec![Some(100.0), None, Some(100.0)],
            outlier_worst: vec![None; 3],
            volume: vec![50, 100, 50],
            item_volume: vec![5, 10, 5],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };

        let geom = compute_chart_geometry(&series);
        assert_eq!(geom.best_segments, Vec::<String>::new());
        assert_eq!(geom.best_dots.len(), 1);
        assert!((geom.best_dots[0].0 - geom.xs[1]).abs() < 1e-6);
        assert!((geom.best_dots[0].1 - expected_y(&geom, 12.0)).abs() < 1e-6);
        assert_eq!(geom.best_edge_lines.len(), 2);
        assert_eq!(geom.worst_segments, Vec::<String>::new());
        assert_eq!(geom.worst_dots.len(), 1);
        assert_eq!(geom.worst_edge_lines.len(), 2);
        // Overlapping real span has zero width, so entire [0..=2] renders as edge band.
        assert_eq!(geom.band_polygons, Vec::<String>::new());
        assert_eq!(geom.edge_band_polygons.len(), 1);
    }

    #[test]
    fn chart_geometry_handles_disjoint_real_spans_and_single_sided_series() {
        // Disjoint real spans: best valid on [0..=1], worst valid on [3..=4] (real_start > real_end).
        let disjoint = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300, 400, 500],
            best: vec![Some(14.0), Some(15.0), None, None, None],
            worst: vec![None, None, None, Some(10.0), Some(11.0)],
            outlier_best: vec![None; 5],
            outlier_worst: vec![None; 5],
            volume: vec![100; 5],
            item_volume: vec![10; 5],
            stock: vec![empty_stock(); 5],
            daily_from: None,
        };

        let geom = compute_chart_geometry(&disjoint);
        assert_eq!(geom.best_segments.len(), 1);
        assert_eq!(geom.best_edge_lines.len(), 1);
        assert_eq!(geom.worst_segments.len(), 1);
        assert_eq!(geom.worst_edge_lines.len(), 1);
        assert_eq!(geom.band_polygons, Vec::<String>::new());
        assert_eq!(geom.edge_band_polygons.len(), 1);
        let edge_pts = parse_points(&geom.edge_band_polygons[0]);
        assert!((edge_pts[0].0 - geom.xs[0]).abs() < 0.1);
        assert!((edge_pts[4].0 - geom.xs[4]).abs() < 0.1);

        // Single-sided series: best has valid rates, worst is entirely missing -> no spread band.
        let one_sided = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300],
            best: vec![Some(10.0), Some(12.0), Some(11.0)],
            worst: vec![None, None, None],
            outlier_best: vec![None; 3],
            outlier_worst: vec![None; 3],
            volume: vec![100; 3],
            item_volume: vec![10; 3],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };

        let geom_one = compute_chart_geometry(&one_sided);
        assert_eq!(geom_one.best_segments.len(), 1);
        assert_eq!(geom_one.worst_segments, Vec::<String>::new());
        assert_eq!(geom_one.band_polygons, Vec::<String>::new());
        assert_eq!(geom_one.edge_band_polygons, Vec::<String>::new());
    }

    #[test]
    fn chart_geometry_splits_band_cleanly_at_exact_sloped_crossing() {
        // Sloped best bridges [10.0, None -> 12.0, 14.0]; worst crosses above at index 1 ([8.0, 14.0, 10.0]).
        // Interval [0, 1]: d0 = +2, d1 = -2 => frac = 0.5, crossing at midpoint x, rate = 11.0.
        // Interval [1, 2]: d0 = -2, d1 = +4 => frac = 1/3, crossing at x1 + (x2 - x1) / 3, rate = 12 + 2/3.
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300],
            best: vec![Some(10.0), None, Some(14.0)],
            worst: vec![Some(8.0), Some(14.0), Some(10.0)],
            outlier_best: vec![None, Some(90.0), None],
            outlier_worst: vec![None; 3],
            volume: vec![100; 3],
            item_volume: vec![10; 3],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };

        let geom = compute_chart_geometry(&series);
        assert_eq!(geom.best_segments.len(), 1);
        assert_eq!(geom.worst_segments.len(), 1);
        assert_eq!(geom.band_polygons.len(), 2);
        assert_eq!(geom.edge_band_polygons, Vec::<String>::new());

        let left_tri = parse_points(&geom.band_polygons[0]);
        assert_eq!(left_tri.len(), 3);
        let expected_x_left = f64::midpoint(geom.xs[0], geom.xs[1]);
        assert!((left_tri[1].0 - expected_x_left).abs() < 0.15);
        assert!((left_tri[1].1 - expected_y(&geom, 11.0)).abs() < 0.15);

        let right_tri = parse_points(&geom.band_polygons[1]);
        assert_eq!(right_tri.len(), 3);
        let expected_x_right = geom.xs[1] + (geom.xs[2] - geom.xs[1]) / 3.0;
        let expected_rate_right = 12.0 + 2.0 / 3.0;
        assert!((right_tri[0].0 - expected_x_right).abs() < 0.15);
        assert!((right_tri[0].1 - expected_y(&geom, expected_rate_right)).abs() < 0.15);
    }

    #[test]
    fn filtered_outlier_at_suppresses_valid_rates_and_sanitizes_invalid_outliers() {
        let rates = vec![Some(10.0), None, None, None, None];
        let outliers = vec![
            Some(90.0),
            Some(90.0),
            Some(f64::NAN),
            Some(0.0),
            Some(-5.0),
        ];

        // Suppressed when the usual rate is present at the same index.
        assert_eq!(filtered_outlier_at(&rates, &outliers, 0), None);
        // Returned when usual rate is absent and outlier is finite and positive.
        assert_eq!(filtered_outlier_at(&rates, &outliers, 1), Some(90.0));
        // Non-finite, zero, negative, and out-of-bounds outliers are ignored.
        assert_eq!(filtered_outlier_at(&rates, &outliers, 2), None);
        assert_eq!(filtered_outlier_at(&rates, &outliers, 3), None);
        assert_eq!(filtered_outlier_at(&rates, &outliers, 4), None);
        assert_eq!(filtered_outlier_at(&rates, &outliers, 99), None);
    }

    #[test]
    fn chart_geometry_handles_single_point_and_constant_rates() {
        let series = ChartSeries {
            step: ChartStep::Day,
            hours: vec![1_700_000_000],
            best: vec![Some(150.0)],
            worst: vec![Some(150.0)],
            outlier_best: vec![None],
            outlier_worst: vec![None],
            volume: vec![50],
            item_volume: vec![1],
            stock: vec![empty_stock()],
            daily_from: None,
        };

        let geom = compute_chart_geometry(&series);
        assert_eq!(geom.xs.len(), 1);
        assert_eq!(geom.best_segments, Vec::<String>::new());
        assert_eq!(geom.best_dots.len(), 1);
        assert_eq!(geom.best_edge_lines, Vec::<EdgeLine>::new());
        assert_eq!(geom.worst_dots.len(), 1);
        assert_eq!(geom.worst_edge_lines, Vec::<EdgeLine>::new());
        assert_eq!(geom.band_polygons, Vec::<String>::new());
        assert_eq!(geom.edge_band_polygons, Vec::<String>::new());
        assert!(geom.y_max > geom.y_min);
    }

    #[test]
    fn chart_geometry_handles_all_missing_rates_gracefully() {
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300],
            best: vec![None, Some(f64::NAN), Some(-1.0)],
            worst: vec![None, None, Some(0.0)],
            outlier_best: vec![Some(500.0), None, None],
            outlier_worst: vec![None; 3],
            volume: vec![0, 0, 0],
            item_volume: vec![0, 0, 0],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };

        let geom = compute_chart_geometry(&series);
        assert_eq!(geom.xs.len(), 3);
        assert_eq!(geom.best_segments, Vec::<String>::new());
        assert_eq!(geom.best_dots, Vec::<(f64, f64)>::new());
        assert_eq!(geom.best_edge_lines, Vec::<EdgeLine>::new());
        assert_eq!(geom.worst_segments, Vec::<String>::new());
        assert_eq!(geom.worst_dots, Vec::<(f64, f64)>::new());
        assert_eq!(geom.worst_edge_lines, Vec::<EdgeLine>::new());
        assert_eq!(geom.band_polygons, Vec::<String>::new());
        assert_eq!(geom.edge_band_polygons, Vec::<String>::new());
        assert_eq!(
            filtered_outlier_at(&series.best, &series.outlier_best, 0),
            Some(500.0)
        );
    }

    #[test]
    fn rotate_hourly_profile_reorders_slots_to_local_midnight_and_maps_buy_sell() {
        let mut profile = vec![None; 24];
        profile[2] = Some(-0.08);
        profile[7] = Some(0.12);

        // UTC-5: 02:00 UTC -> 21:00 local (slot 21), 07:00 UTC -> 02:00 local (slot 2).
        let rot = rotate_hourly_profile_to_local(&profile, 2, 7, -5 * 3_600);
        assert_eq!(rot.slots.len(), 24);
        assert_eq!(rot.buy_index, 21);
        assert_eq!(rot.sell_index, 2);
        assert_eq!(rot.slots[21].value, Some(-0.08));
        assert_eq!(rot.slots[21].label, "21:00");
        assert_eq!(rot.slots[2].value, Some(0.12));
        assert_eq!(rot.slots[2].label, "02:00");
        assert_eq!(rot.slots[0].tick, "00");

        // Half-hour offset (UTC+5:30) keeps exact :30 minutes on axis ticks.
        let rot_half = rotate_hourly_profile_to_local(&profile, 2, 7, 5 * 3_600 + 1_800);
        assert_eq!(rot_half.slots[0].label, "00:30");
        assert_eq!(rot_half.slots[0].tick, "00:30");
    }

    #[test]
    fn chart_scrub_point_and_profile_slot_geometry_are_deterministic() {
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300],
            best: vec![Some(10.0), None, Some(14.0)],
            worst: vec![Some(8.0), Some(11.0), None],
            outlier_best: vec![None; 3],
            outlier_worst: vec![None; 3],
            volume: vec![100; 3],
            item_volume: vec![10; 3],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };
        let geom = compute_chart_geometry(&series);

        let p0 = chart_scrub_point(&geom, &series, 0).expect("index 0 exists");
        assert!((p0.x - geom.xs[0]).abs() < 1e-6);
        assert!((p0.best_y.unwrap() - expected_y(&geom, 10.0)).abs() < 1e-6);
        assert!((p0.worst_y.unwrap() - expected_y(&geom, 8.0)).abs() < 1e-6);

        let p1 = chart_scrub_point(&geom, &series, 1).expect("index 1 exists");
        assert!((p1.x - geom.xs[1]).abs() < 1e-6);
        assert_eq!(p1.best_y, None);
        assert!((p1.worst_y.unwrap() - expected_y(&geom, 11.0)).abs() < 1e-6);

        assert_eq!(chart_scrub_point(&geom, &series, 99), None);

        let (x0, w0) = profile_slot_geometry_padded(0, 7, 380.0, 12.0, 12.0);
        let (x6, w6) = profile_slot_geometry_padded(6, 7, 380.0, 12.0, 12.0);
        let (x_clamped, _) = profile_slot_geometry_padded(99, 7, 380.0, 12.0, 12.0);
        assert!((w0 - (380.0 - 24.0) / 7.0).abs() < 1e-6);
        assert!((w0 - w6).abs() < 1e-6);
        assert!((x0 - 12.0).abs() < 1e-6);
        assert!((x6 - (12.0 + 6.0 * w0)).abs() < 1e-6);
        assert!((x_clamped - x6).abs() < 1e-6);
        assert_eq!(
            profile_slot_geometry_padded(0, 0, 380.0, 12.0, 12.0),
            (12.0, 0.0)
        );

        // Asymmetric left Y-axis gutter keeps first slot aligned to pad_left and spans to width - pad_right.
        let (px0, pw) = profile_slot_geometry_padded(0, 24, 380.0, 52.0, 10.0);
        let (px23, _) = profile_slot_geometry_padded(23, 24, 380.0, 52.0, 10.0);
        assert!((px0 - 52.0).abs() < 1e-6);
        assert!((pw - (380.0 - 62.0) / 24.0).abs() < 1e-6);
        assert!((px23 + pw - (380.0 - 10.0)).abs() < 1e-6);
    }

    #[test]
    fn exchange_chart_geometry_widens_left_gutter_for_large_price_and_volume_ticks() {
        let small = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300],
            best: vec![Some(10.0), Some(12.0), Some(11.0)],
            worst: vec![Some(8.0), Some(9.0), Some(9.5)],
            outlier_best: vec![None; 3],
            outlier_worst: vec![None; 3],
            volume: vec![100, 250, 150],
            item_volume: vec![10, 25, 15],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };
        let geom_small = compute_chart_geometry(&small);
        assert!((geom_small.pad_l - PAD_L).abs() < 1e-6);
        assert_eq!(geom_small.max_vol, 250);

        let large = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![100, 200, 300],
            best: vec![Some(138_000.0), Some(142_000.0), Some(139_500.0)],
            worst: vec![Some(134_000.0), Some(136_000.0), Some(135_000.0)],
            outlier_best: vec![None; 3],
            outlier_worst: vec![None; 3],
            volume: vec![500_000, 1_250_000, 900_000],
            item_volume: vec![5, 12, 9],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };
        let geom_large = compute_chart_geometry(&large);
        assert!(
            geom_large.pad_l > PAD_L + 16.0,
            "wide ticks should expand left gutter, got {}",
            geom_large.pad_l
        );
        assert_eq!(geom_large.max_vol, 1_250_000);
        assert!((geom_large.xs[0] - geom_large.pad_l).abs() < 1e-6);

        // Midpoint X-axis tick is omitted when off-center `count == 4` with wide gutter
        // would collide with the right-aligned end label, and included when clear.
        let tight_xs: Vec<f64> = (0..4)
            .map(|i| 96.0 + (f64::from(i) / 3.0) * (SVG_W - 96.0 - PAD_R))
            .collect();
        assert_eq!(exchange_mid_tick_index(&tight_xs, 96.0, 12, 12, 12), None);

        let clear_xs: Vec<f64> = (0..5)
            .map(|i| PAD_L + (f64::from(i) / 4.0) * (SVG_W - PAD_L - PAD_R))
            .collect();
        assert_eq!(
            exchange_mid_tick_index(&clear_xs, PAD_L, 12, 12, 12),
            Some(2)
        );
    }

    #[test]
    fn exchange_scrub_valuetext_formats_populated_and_missing_points() {
        assert_eq!(
            format_exchange_scrub_valuetext(
                "2026-04-12 14:00",
                Some(12.5),
                Some(11.0),
                1200,
                "Chaos Orb",
            ),
            "2026-04-12 14:00: High 12.5 Chaos Orb, Low 11.0 Chaos Orb, Volume 1,200 Chaos Orb"
        );
        assert_eq!(
            format_exchange_scrub_valuetext("2026-04-12", None, None, 0, "Exalted Orb"),
            "2026-04-12: High no data, Low no data, Volume 0 Exalted Orb"
        );
    }

    #[test]
    fn chart_static_data_precomputes_hover_strips_and_profile_slots() {
        let series = ChartSeries {
            step: ChartStep::Hour,
            hours: vec![1_700_000_000, 1_700_003_600, 1_700_007_200],
            best: vec![Some(10.0), Some(12.0), Some(11.0)],
            worst: vec![Some(9.0), Some(10.5), Some(10.0)],
            outlier_best: vec![None; 3],
            outlier_worst: vec![None; 3],
            volume: vec![100, 200, 150],
            item_volume: vec![10, 20, 15],
            stock: vec![empty_stock(); 3],
            daily_from: None,
        };
        let static_ex = ExchangeChartStaticData::build(series.clone(), Vec::new(), None);
        assert_eq!(static_ex.hover_strips.len(), 3);
        assert!(static_ex.hover_strips.iter().all(|&(_, _, w)| w >= 1.0));
        assert!(static_ex.scrub_key.starts_with("ch-Hour-"));

        // Overlay curves expand the shared Y-axis scale cleanly.
        let overlay = ChartOverlaySeries {
            label: "Keepers".to_owned(),
            color: OVERLAY_CURVE_COLORS[0],
            values: vec![Some(5.0), Some(20.0), Some(18.0)],
        };
        let geom = compute_chart_geometry_with_overlays(&series, &[overlay]);
        assert!(geom.y_min <= 5.0);
        assert!(geom.y_max >= 20.0);
        assert_eq!(geom.overlay_curves.len(), 1);
        assert_eq!(geom.overlay_curves[0].segments.len(), 1);

        let static_prof = ProfileChartStaticData::build(ProfileInputKey {
            profile: vec![
                Some(-0.05),
                Some(0.02),
                None,
                Some(0.08),
                Some(-0.01),
                Some(0.0),
                Some(0.03),
            ],
            buy_index: 0,
            sell_index: 3,
            is_weekly: true,
        });
        assert_eq!(static_prof.slots.len(), 7);
        assert_eq!(static_prof.buy_slot, 0);
        assert_eq!(static_prof.sell_slot, 3);
        assert!(static_prof.slots[0].is_negative);
        assert!(!static_prof.slots[1].is_negative);
        assert!(!static_prof.slots[2].is_negative);
        assert!(!static_prof.slots[5].is_negative);
        assert!(static_prof.slots[2].bar_rect.is_none());
        assert!(static_prof.slots[3].bar_rect.is_some());
    }

    #[test]
    fn resolve_active_vol_bar_preserves_last_nonzero_rect_while_fading_out() {
        let non_zero = (100.0, 150.0, 6.0, 30.0);
        let zero = (110.0, 180.0, 6.0, 0.0);

        assert_eq!(resolve_active_vol_bar(None, None), None);
        assert_eq!(resolve_active_vol_bar(Some(zero), None), None);
        assert_eq!(
            resolve_active_vol_bar(Some(non_zero), None),
            Some((non_zero, true))
        );
        assert_eq!(
            resolve_active_vol_bar(Some(zero), Some(non_zero)),
            Some((non_zero, false))
        );
        assert_eq!(
            resolve_active_vol_bar(None, Some(non_zero)),
            Some((non_zero, false))
        );
    }

    #[test]
    fn profile_bar_unfurl_delay_caps_within_motion_budget() {
        assert_eq!(profile_bar_unfurl_delay_ms(0, 0), 0);
        assert_eq!(profile_bar_unfurl_delay_ms(0, 1), 0);
        assert_eq!(profile_bar_unfurl_delay_ms(0, 7), 0);
        assert_eq!(profile_bar_unfurl_delay_ms(6, 7), 36);
        assert_eq!(profile_bar_unfurl_delay_ms(0, 24), 0);
        assert_eq!(profile_bar_unfurl_delay_ms(23, 24), 96);
        assert_eq!(profile_bar_unfurl_delay_ms(99, 24), 96);
    }
}

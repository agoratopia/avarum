//! Non-CX `Item Drain` radar and PoE 1 `Forbidden` Flame/Flesh pair sub-boards
//! and detail panes rendered inside [`crate::views::shocks::ShocksView`].

use std::fmt::Write;
use std::sync::Arc;

use avarum_core::pricing::to_f64;
use avarum_core::radar::{
    ForbiddenHalf, ForbiddenPairRow, ItemDrainRow, RadarBoard, RadarSparkPoint,
};
use dioxus::prelude::*;

use crate::format::{format_amount, format_ratio, format_signed_int, format_signed_percent};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardRowAction, BoardSpacerRow, DetailPane, FigureSize, PresencePhase, PriceFigure,
    SignedPercent, SortDir, SortableColHead, VirtualBoard, WindowStat, cmp_f64, cmp_opt_f64,
    cmp_str_ci, next_sort_state,
};

/// Sort column for the `Item Drain` tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DrainSortCol {
    /// Item display name.
    Item,
    /// Listing drawdown percentage.
    Listings,
    /// Current price in native unit.
    Price,
    /// Price change vs 7d baseline.
    PriceChange,
    /// Composite drain score (default).
    #[default]
    Score,
}

impl DrainSortCol {
    /// Default sort direction when activating this column.
    pub const fn default_dir(self) -> SortDir {
        match self {
            Self::Item | Self::Listings => SortDir::Asc,
            Self::Price | Self::PriceChange | Self::Score => SortDir::Desc,
        }
    }
}

/// Sort column for the PoE 1 `Forbidden` pairs tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ForbiddenSortCol {
    /// Ascendancy notable name.
    Notable,
    /// Forbidden Flame price.
    Flame,
    /// Forbidden Flesh price.
    Flesh,
    /// Combined pair cost.
    PairTotal,
    /// Price skew ratio (`max / min`, default).
    #[default]
    Skew,
}

impl ForbiddenSortCol {
    /// Default sort direction when activating this column.
    pub const fn default_dir(self) -> SortDir {
        match self {
            Self::Notable => SortDir::Asc,
            Self::Flame | Self::Flesh | Self::PairTotal | Self::Skew => SortDir::Desc,
        }
    }
}

/// Filters and sorts `Item Drain` row indices by search needle, sort column, and direction.
pub fn filter_and_sort_drain_indices(
    rows: &[ItemDrainRow],
    needle: &str,
    sort_col: DrainSortCol,
    sort_dir: SortDir,
) -> Vec<usize> {
    let mut out: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            needle.is_empty()
                || r.name.to_ascii_lowercase().contains(needle)
                || r.category_label.to_ascii_lowercase().contains(needle)
                || r.variant
                    .as_deref()
                    .is_some_and(|v| v.to_ascii_lowercase().contains(needle))
        })
        .map(|(idx, _)| idx)
        .collect();
    if !(sort_col == DrainSortCol::Score && sort_dir == SortDir::Desc) {
        out.sort_by(|&ai, &bi| {
            let a = &rows[ai];
            let b = &rows[bi];
            let ord = match sort_col {
                DrainSortCol::Item => cmp_str_ci(&a.name, &b.name, sort_dir),
                DrainSortCol::Listings => cmp_f64(a.listing_change, b.listing_change, sort_dir),
                DrainSortCol::Price => match (a.divine_value, b.divine_value) {
                    (Some(_), _) | (_, Some(_)) => {
                        cmp_opt_f64(a.divine_value, b.divine_value, sort_dir)
                    }
                    (None, None) => cmp_f64(a.current_value, b.current_value, sort_dir),
                },
                DrainSortCol::PriceChange => cmp_f64(a.price_change, b.price_change, sort_dir),
                DrainSortCol::Score => cmp_f64(a.score, b.score, sort_dir),
            };
            ord.then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.id.cmp(&b.id))
        });
    }
    out
}

/// Filters and sorts `Item Drain` rows by search needle, sort column, and direction.
#[cfg(test)]
pub fn filter_and_sort_drain(
    rows: &[ItemDrainRow],
    needle: &str,
    sort_col: DrainSortCol,
    sort_dir: SortDir,
) -> Vec<ItemDrainRow> {
    filter_and_sort_drain_indices(rows, needle, sort_col, sort_dir)
        .into_iter()
        .map(|idx| rows[idx].clone())
        .collect()
}

/// Filters and sorts PoE 1 `Forbidden` pair row indices by search needle, thin toggle, sort column, and direction.
pub fn filter_and_sort_forbidden_indices(
    rows: &[ForbiddenPairRow],
    needle: &str,
    include_thin: bool,
    sort_col: ForbiddenSortCol,
    sort_dir: SortDir,
) -> Vec<usize> {
    let mut out: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            (include_thin || !r.thin)
                && (needle.is_empty() || r.notable.to_ascii_lowercase().contains(needle))
        })
        .map(|(idx, _)| idx)
        .collect();
    if !(sort_col == ForbiddenSortCol::Skew && sort_dir == SortDir::Desc) {
        out.sort_by(|&ai, &bi| {
            let a = &rows[ai];
            let b = &rows[bi];
            a.thin
                .cmp(&b.thin)
                .then_with(|| match sort_col {
                    ForbiddenSortCol::Notable => cmp_str_ci(&a.notable, &b.notable, sort_dir),
                    ForbiddenSortCol::Flame => cmp_f64(a.flame.value, b.flame.value, sort_dir),
                    ForbiddenSortCol::Flesh => cmp_f64(a.flesh.value, b.flesh.value, sort_dir),
                    ForbiddenSortCol::PairTotal => cmp_f64(a.pair_total, b.pair_total, sort_dir),
                    ForbiddenSortCol::Skew => cmp_f64(a.price_ratio, b.price_ratio, sort_dir),
                })
                .then_with(|| b.price_ratio.total_cmp(&a.price_ratio))
                .then_with(|| cmp_opt_f64(a.lead_lag_24h, b.lead_lag_24h, SortDir::Desc))
                .then_with(|| a.notable.cmp(&b.notable))
        });
    }
    out
}

/// Filters and sorts PoE 1 `Forbidden` pair rows by search needle, thin toggle, sort column, and direction.
#[cfg(test)]
pub fn filter_and_sort_forbidden(
    rows: &[ForbiddenPairRow],
    needle: &str,
    include_thin: bool,
    sort_col: ForbiddenSortCol,
    sort_dir: SortDir,
) -> Vec<ForbiddenPairRow> {
    filter_and_sort_forbidden_indices(rows, needle, include_thin, sort_col, sort_dir)
        .into_iter()
        .map(|idx| rows[idx].clone())
        .collect()
}

/// Virtualized table for non-CX listing-drain radar rows.
#[component]
pub fn ItemDrainTable(
    board: Arc<RadarBoard>,
    indices: Arc<[usize]>,
    board_enter_cls: String,
    vboard: VirtualBoard,
    sort_col: Signal<DrainSortCol>,
    sort_dir: Signal<SortDir>,
    selected_key: Signal<Option<String>>,
) -> Element {
    let vwin = vboard.window(indices.len());
    let cur_col = sort_col();
    let cur_dir = sort_dir();

    rsx! {
        div {
            class: "board-card {board_enter_cls} min-h-0 flex-1",
            "data-vboard": vboard.id(),
            "data-vboard-row-h": "48",
            onmounted: move |_| vboard.measure(),
            table {
                class: "board",
                aria_rowcount: (indices.len() + 1).to_string(),
                thead {
                    tr {
                        SortableColHead {
                            label: "Item".to_owned(),
                            active: cur_col == DrainSortCol::Item,
                            sort_dir: cur_dir,
                            align_right: false,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DrainSortCol::Item,
                                    DrainSortCol::Item.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Listings".to_owned(),
                            active: cur_col == DrainSortCol::Listings,
                            sort_dir: cur_dir,
                            tip: Some("Recent 6h median listing count vs 7-day baseline.".to_owned()),
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DrainSortCol::Listings,
                                    DrainSortCol::Listings.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Price".to_owned(),
                            active: cur_col == DrainSortCol::Price,
                            sort_dir: cur_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DrainSortCol::Price,
                                    DrainSortCol::Price.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "vs 7d".to_owned(),
                            active: cur_col == DrainSortCol::PriceChange,
                            sort_dir: cur_dir,
                            detail_col: cur_col != DrainSortCol::PriceChange,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DrainSortCol::PriceChange,
                                    DrainSortCol::PriceChange.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Score".to_owned(),
                            active: cur_col == DrainSortCol::Score,
                            sort_dir: cur_dir,
                            tip: Some("Composite listing-drain intensity weighted by baseline liquidity and price stability.".to_owned()),
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    DrainSortCol::Score,
                                    DrainSortCol::Score.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                    }
                }
                tbody {
                    if vwin.top_spacer_px > 0 {
                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                    }
                    for (offset, &src_idx) in indices[vwin.start..vwin.end].iter().enumerate() {
                        {
                            let row = &board.drain[src_idx];
                            let row_idx = vwin.start + offset;
                            let total_len = indices.len();
                            let key_click = row.id.clone();
                            let key_kbd = row.id.clone();
                            let is_open = selected_key().as_deref() == Some(row.id.as_str());
                            let sub = match &row.variant {
                                Some(v) if !v.is_empty() => format!("{} · {v}", row.category_label),
                                _ => row.category_label.clone(),
                            };

                            rsx! {
                                tr {
                                    id: "shocks-row-{row_idx}",
                                    key: "drain-{row.id}",
                                    tabindex: "0",
                                    aria_rowindex: (row_idx + 2).to_string(),
                                    aria_current: is_open.then_some("true"),
                                    "data-lit": is_open.to_string(),
                                    onclick: move |_| {
                                        selected_key.set(if is_open { None } else { Some(key_click.clone()) });
                                    },
                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                        &ev,
                                        row_idx,
                                        total_len,
                                        "shocks-row",
                                    ) {
                                        Some(BoardRowAction::Activate) => {
                                            selected_key.set(if is_open { None } else { Some(key_kbd.clone()) });
                                        }
                                        Some(BoardRowAction::Close) => selected_key.set(None),
                                        None => {}
                                    },
                                    td { class: "max-w-[320px]",
                                        div { class: "min-w-0",
                                            div { class: "row-primary truncate", title: "{row.name}", "{row.name}" }
                                            div { class: "truncate text-xs text-muted", "{sub}" }
                                        }
                                    }
                                    td { class: "nums text-right text-sm",
                                        div { class: "inline-flex items-center justify-end gap-1.5",
                                            span { class: "text-value", "{format_signed_int(row.current_listings)}" }
                                            span { class: "text-xs text-sell inline-flex items-center gap-0.5",
                                                Glyph { kind: GlyphKind::ArrowDown, size: 10 }
                                                "{format_signed_percent(row.listing_change)}"
                                            }
                                        }
                                    }
                                    td { class: "text-right",
                                        PriceFigure { value: row.current_value, unit: row.unit.clone() }
                                    }
                                    td { class: if cur_col == DrainSortCol::PriceChange { "text-right" } else { "board-detail text-right" },
                                        SignedPercent { ratio: row.price_change }
                                    }
                                    td { class: "nums text-right text-sm font-medium text-value",
                                        "{format_amount(row.score)}"
                                    }
                                }
                            }
                        }
                    }
                    if vwin.bottom_spacer_px > 0 {
                        BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                    }
                }
            }
        }
    }
}

/// Docked detail pane for an `Item Drain` row with compact 7-day price & listings SVG chart.
#[component]
pub fn ItemDrainDetailPane(
    row: ItemDrainRow,
    #[props(default = None)] phase: Option<PresencePhase>,
    onclose: EventHandler<()>,
) -> Element {
    let stats = vec![
        WindowStat {
            label: "Listings".to_owned(),
            value: format!(
                "{} / {}",
                format_signed_int(row.current_listings),
                format_amount(row.baseline_listings)
            ),
        },
        WindowStat {
            label: "Drain".to_owned(),
            value: format_signed_percent(row.listing_change),
        },
        WindowStat {
            label: "vs 7d".to_owned(),
            value: format_signed_percent(row.price_change),
        },
    ];
    let title = match &row.variant {
        Some(v) if !v.is_empty() => format!("{} ({v})", row.name),
        _ => row.name.clone(),
    };

    rsx! {
        DetailPane {
            title,
            stats,
            swap_key: Some(row.id.clone()),
            phase,
            onclose,
            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "{row.category_label}" }
                    span { class: "nums text-xs text-muted", "{row.history_hours}h baseline" }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Current Price" }
                    PriceFigure {
                        value: row.current_value,
                        unit: row.unit.clone(),
                        size: FigureSize::Glance,
                    }
                }
                dl { class: "grid grid-cols-2 gap-4",
                    div {
                        dt { class: "label-sc", "7d Median" }
                        dd { PriceFigure { value: row.baseline_value, unit: row.unit.clone(), size: FigureSize::Base } }
                    }
                    if let Some(div_v) = row.divine_value {
                        div {
                            dt { class: "label-sc", "Divine Equiv." }
                            dd { PriceFigure { value: div_v, unit: "div".to_owned(), size: FigureSize::Base } }
                        }
                    }
                    if let Some(ref bt) = row.base_type {
                        div {
                            dt { class: "label-sc", "Base" }
                            dd { class: "text-sm text-value truncate", "{bt}" }
                        }
                    }
                    div {
                        dt { class: "label-sc", "Drain Score" }
                        dd { class: "nums text-sm text-value", "{format_amount(row.score)}" }
                    }
                }
            }
            if row.sparkline.len() >= 2 {
                section { class: "space-y-2",
                    div { class: "flex items-center justify-between gap-2",
                        h3 { class: "label-sc", "7d Price & Listings" }
                        div { class: "flex items-center gap-3 text-xs",
                            span { class: "text-buy", "Price" }
                            span { class: "text-sell", "Listings" }
                        }
                    }
                    div { class: "rule-taper" }
                    RadarTrajectorySvg { points: row.sparkline.clone() }
                }
            }
        }
    }
}

#[component]
fn RadarTrajectorySvg(points: Vec<RadarSparkPoint>) -> Element {
    let w = 280.0_f64;
    let h = 92.0_f64;
    let pad = 6.0_f64;
    let n = points.len();
    if n < 2 {
        return rsx! {};
    }

    let min_v = points.iter().map(|p| p.value).fold(f64::INFINITY, f64::min);
    let max_v = points
        .iter()
        .map(|p| p.value)
        .fold(f64::NEG_INFINITY, f64::max);
    let span_v = (max_v - min_v).max(min_v * 0.05).max(1.0e-6);

    let max_l = to_f64(
        points
            .iter()
            .filter_map(|p| p.listings)
            .max()
            .unwrap_or(1)
            .max(1),
    );

    let denom_x = f64::from(u32::try_from(n - 1).unwrap_or(u32::MAX));
    let x_for = |i: usize| -> f64 {
        let idx = f64::from(u32::try_from(i).unwrap_or(u32::MAX));
        pad + (idx / denom_x) * (w - 2.0 * pad)
    };

    let mut price_pts = String::new();
    let mut listing_pts = String::new();
    for (i, pt) in points.iter().enumerate() {
        let x = x_for(i);
        let py = h - pad - ((pt.value - min_v) / span_v).clamp(0.0, 1.0) * (h - 2.0 * pad);
        if !price_pts.is_empty() {
            price_pts.push(' ');
        }
        let _ = write!(price_pts, "{x:.1},{py:.1}");

        if let Some(l) = pt.listings {
            let ly = h - pad - (to_f64(l.max(0)) / max_l).clamp(0.0, 1.0) * (h - 2.0 * pad);
            if !listing_pts.is_empty() {
                listing_pts.push(' ');
            }
            let _ = write!(listing_pts, "{x:.1},{ly:.1}");
        }
    }

    rsx! {
        div { class: "rounded-[5px] border border-line bg-sunken px-2 py-2",
            svg {
                view_box: "0 0 280 92",
                class: "h-[92px] w-full",
                role: "img",
                "aria-label": "7-day price and listing trajectory",
                if !listing_pts.is_empty() {
                    polyline {
                        fill: "none",
                        stroke: "var(--sell)",
                        stroke_width: "1.5",
                        stroke_dasharray: "3 2",
                        points: "{listing_pts}",
                    }
                }
                polyline {
                    fill: "none",
                    stroke: "var(--buy)",
                    stroke_width: "1.75",
                    points: "{price_pts}",
                }
            }
        }
    }
}

/// Virtualized table for PoE 1 Forbidden Flame / Flesh ascendancy pairs.
#[component]
pub fn ForbiddenPairsTable(
    board: Arc<RadarBoard>,
    indices: Arc<[usize]>,
    board_enter_cls: String,
    vboard: VirtualBoard,
    sort_col: Signal<ForbiddenSortCol>,
    sort_dir: Signal<SortDir>,
    selected_key: Signal<Option<String>>,
) -> Element {
    let vwin = vboard.window(indices.len());
    let cur_col = sort_col();
    let cur_dir = sort_dir();

    rsx! {
        div {
            class: "board-card {board_enter_cls} min-h-0 flex-1",
            "data-vboard": vboard.id(),
            "data-vboard-row-h": "48",
            onmounted: move |_| vboard.measure(),
            table {
                class: "board",
                aria_rowcount: (indices.len() + 1).to_string(),
                thead {
                    tr {
                        SortableColHead {
                            label: "Notable".to_owned(),
                            active: cur_col == ForbiddenSortCol::Notable,
                            sort_dir: cur_dir,
                            align_right: false,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    ForbiddenSortCol::Notable,
                                    ForbiddenSortCol::Notable.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Flame".to_owned(),
                            active: cur_col == ForbiddenSortCol::Flame,
                            sort_dir: cur_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    ForbiddenSortCol::Flame,
                                    ForbiddenSortCol::Flame.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Flesh".to_owned(),
                            active: cur_col == ForbiddenSortCol::Flesh,
                            sort_dir: cur_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    ForbiddenSortCol::Flesh,
                                    ForbiddenSortCol::Flesh.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Pair".to_owned(),
                            active: cur_col == ForbiddenSortCol::PairTotal,
                            sort_dir: cur_dir,
                            detail_col: cur_col != ForbiddenSortCol::PairTotal,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    ForbiddenSortCol::PairTotal,
                                    ForbiddenSortCol::PairTotal.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Skew".to_owned(),
                            active: cur_col == ForbiddenSortCol::Skew,
                            sort_dir: cur_dir,
                            tip: Some("Price ratio between the expensive and cheap half of the matched Forbidden pair.".to_owned()),
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    ForbiddenSortCol::Skew,
                                    ForbiddenSortCol::Skew.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                    }
                }
                tbody {
                    if vwin.top_spacer_px > 0 {
                        BoardSpacerRow { height_px: vwin.top_spacer_px }
                    }
                    for (offset, &src_idx) in indices[vwin.start..vwin.end].iter().enumerate() {
                        {
                            let row = &board.forbidden[src_idx];
                            let row_idx = vwin.start + offset;
                            let total_len = indices.len();
                            let key_click = row.notable.clone();
                            let key_kbd = row.notable.clone();
                            let is_open = selected_key().as_deref() == Some(row.notable.as_str());
                            let cheap_lbl = row.cheap_half.label();

                            rsx! {
                                tr {
                                    id: "shocks-row-{row_idx}",
                                    key: "forb-{row.notable}",
                                    tabindex: "0",
                                    aria_rowindex: (row_idx + 2).to_string(),
                                    aria_current: is_open.then_some("true"),
                                    "data-lit": is_open.to_string(),
                                    "data-muted": row.thin.to_string(),
                                    onclick: move |_| {
                                        selected_key.set(if is_open { None } else { Some(key_click.clone()) });
                                    },
                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                        &ev,
                                        row_idx,
                                        total_len,
                                        "shocks-row",
                                    ) {
                                        Some(BoardRowAction::Activate) => {
                                            selected_key.set(if is_open { None } else { Some(key_kbd.clone()) });
                                        }
                                        Some(BoardRowAction::Close) => selected_key.set(None),
                                        None => {}
                                    },
                                    td { class: "max-w-[300px]",
                                        div { class: "flex items-center gap-2 min-w-0",
                                            span { class: "row-primary truncate", title: "{row.notable}", "{row.notable}" }
                                            if row.thin {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    title: "Fewer than 5 listings on Flame or Flesh.",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Thin"
                                                }
                                            }
                                        }
                                    }
                                    td { class: "text-right",
                                        div { class: "inline-flex flex-col items-end",
                                            PriceFigure { value: row.flame.value, unit: "c".to_owned(), muted: row.thin }
                                            if let Some(l) = row.flame.listings {
                                                span { class: "nums text-[11px] text-muted", "{format_signed_int(l)}L" }
                                            }
                                        }
                                    }
                                    td { class: "text-right",
                                        div { class: "inline-flex flex-col items-end",
                                            PriceFigure { value: row.flesh.value, unit: "c".to_owned(), muted: row.thin }
                                            if let Some(l) = row.flesh.listings {
                                                span { class: "nums text-[11px] text-muted", "{format_signed_int(l)}L" }
                                            }
                                        }
                                    }
                                    td { class: if cur_col == ForbiddenSortCol::PairTotal { "text-right" } else { "board-detail text-right" },
                                        PriceFigure { value: row.pair_total, unit: "c".to_owned(), muted: row.thin }
                                    }
                                    td { class: "nums text-right text-sm",
                                        div { class: "inline-flex items-center justify-end gap-1.5",
                                            span { class: "text-xs text-buy", "{cheap_lbl}" }
                                            span { class: "font-medium text-value", "{format_ratio(row.price_ratio)}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if vwin.bottom_spacer_px > 0 {
                        BoardSpacerRow { height_px: vwin.bottom_spacer_px }
                    }
                }
            }
        }
    }
}

/// Docked detail pane for a PoE 1 Forbidden Flame / Flesh pair.
#[component]
pub fn ForbiddenDetailPane(
    row: ForbiddenPairRow,
    #[props(default = None)] phase: Option<PresencePhase>,
    onclose: EventHandler<()>,
) -> Element {
    let mut stats = vec![
        WindowStat {
            label: "Skew".to_owned(),
            value: format_ratio(row.price_ratio),
        },
        WindowStat {
            label: "Cheap Half".to_owned(),
            value: row.cheap_half.label().to_owned(),
        },
    ];
    if let Some(lr) = row.listing_ratio {
        stats.push(WindowStat {
            label: "Listing Skew".to_owned(),
            value: format_ratio(lr),
        });
    }

    let flame_cheap = row.cheap_half == ForbiddenHalf::Flame;

    rsx! {
        DetailPane {
            title: row.notable.clone(),
            stats,
            swap_key: Some(row.notable.clone()),
            phase,
            onclose,
            section { class: "space-y-3",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Pair Breakdown" }
                    if row.thin {
                        span { class: "tag tag-warn",
                            Glyph { kind: GlyphKind::Warn, size: 11 }
                            "Thin"
                        }
                    }
                }
                div { class: "rule-taper" }
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    span { class: "label-sc", "Pair Total" }
                    div { class: "flex items-baseline gap-2",
                        PriceFigure {
                            value: row.pair_total,
                            unit: "c".to_owned(),
                            size: FigureSize::Glance,
                            muted: row.thin,
                        }
                        if let Some(div_v) = row.pair_div {
                            span { class: "nums text-xs text-muted", "({format_amount(div_v)} div)" }
                        }
                    }
                }
                ol { class: "space-y-2",
                    li {
                        class: if flame_cheap {
                            "step-buy flex items-center justify-between gap-2 px-3 py-2.5"
                        } else {
                            "step-sell flex items-center justify-between gap-2 px-3 py-2.5"
                        },
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span {
                                    class: if flame_cheap { "label-sc text-buy" } else { "label-sc text-sell" },
                                    if flame_cheap { "Cheap" } else { "Expensive" }
                                }
                                span { class: "text-sm text-value", "Forbidden Flame" }
                            }
                            div { class: "flex items-center gap-2 text-xs text-muted",
                                if let Some(l) = row.flame.listings {
                                    span { class: "nums", "{format_signed_int(l)} listed" }
                                }
                                if let Some(ch) = row.flame.change_24h {
                                    SignedPercent { ratio: ch }
                                }
                            }
                        }
                        PriceFigure { value: row.flame.value, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                    li {
                        class: if flame_cheap {
                            "step-sell flex items-center justify-between gap-2 px-3 py-2.5"
                        } else {
                            "step-buy flex items-center justify-between gap-2 px-3 py-2.5"
                        },
                        div { class: "min-w-0",
                            div { class: "flex items-center gap-2",
                                span {
                                    class: if flame_cheap { "label-sc text-sell" } else { "label-sc text-buy" },
                                    if flame_cheap { "Expensive" } else { "Cheap" }
                                }
                                span { class: "text-sm text-value", "Forbidden Flesh" }
                            }
                            div { class: "flex items-center gap-2 text-xs text-muted",
                                if let Some(l) = row.flesh.listings {
                                    span { class: "nums", "{format_signed_int(l)} listed" }
                                }
                                if let Some(ch) = row.flesh.change_24h {
                                    SignedPercent { ratio: ch }
                                }
                            }
                        }
                        PriceFigure { value: row.flesh.value, unit: "c".to_owned(), size: FigureSize::Base }
                    }
                }
                if let Some(lag) = row.lead_lag_24h {
                    div { class: "flex items-center justify-between border-t border-line pt-2 text-xs",
                        span { class: "text-muted", "24h Lead-Lag" }
                        SignedPercent { ratio: lag }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use avarum_core::radar::ForbiddenHalfQuote;

    use super::*;

    fn sample_drain(id: &str, name: &str, cat: &str, change: f64, score: f64) -> ItemDrainRow {
        ItemDrainRow {
            id: id.to_owned(),
            overview_type: "UniqueArmour".to_owned(),
            category_label: cat.to_owned(),
            name: name.to_owned(),
            base_type: None,
            variant: None,
            unit: "c".to_owned(),
            current_value: 120.0,
            baseline_value: 100.0,
            price_change: 0.20,
            current_listings: 20,
            baseline_listings: 40.0,
            listing_change: change,
            divine_value: Some(0.6),
            score,
            history_hours: 30,
            sparkline: Vec::new(),
        }
    }

    fn sample_pair(notable: &str, flame: f64, flesh: f64, thin: bool) -> ForbiddenPairRow {
        ForbiddenPairRow {
            notable: notable.to_owned(),
            flame: ForbiddenHalfQuote {
                line_id: "fl".to_owned(),
                value: flame,
                listings: Some(if thin { 2 } else { 20 }),
                change_24h: None,
            },
            flesh: ForbiddenHalfQuote {
                line_id: "fs".to_owned(),
                value: flesh,
                listings: Some(20),
                change_24h: None,
            },
            pair_total: flame + flesh,
            pair_div: Some((flame + flesh) / 200.0),
            price_ratio: flame.max(flesh) / flame.min(flesh),
            cheap_half: if flame <= flesh {
                ForbiddenHalf::Flame
            } else {
                ForbiddenHalf::Flesh
            },
            listing_ratio: Some(1.0),
            lead_lag_24h: None,
            thin,
        }
    }

    #[test]
    fn filter_and_sort_helpers_handle_drain_and_forbidden_pairs() {
        let drains = vec![
            sample_drain("a", "Lightning Coil", "Unique Armour", -0.50, 2.5),
            sample_drain("b", "Aegis Aurora", "Unique Armour", -0.60, 1.8),
        ];
        let by_listings = filter_and_sort_drain(&drains, "", DrainSortCol::Listings, SortDir::Asc);
        assert_eq!(by_listings[0].name, "Aegis Aurora");
        let searched = filter_and_sort_drain(&drains, "coil", DrainSortCol::Score, SortDir::Desc);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].name, "Lightning Coil");

        let pairs = vec![
            sample_pair("Overwhelm", 100.0, 1000.0, false),
            sample_pair("Thin Notable", 10.0, 500.0, true),
        ];
        let solid_only =
            filter_and_sort_forbidden(&pairs, "", false, ForbiddenSortCol::Skew, SortDir::Desc);
        assert_eq!(solid_only.len(), 1);
        assert_eq!(solid_only[0].notable, "Overwhelm");

        let with_thin =
            filter_and_sort_forbidden(&pairs, "", true, ForbiddenSortCol::PairTotal, SortDir::Desc);
        assert_eq!(with_thin.len(), 2);
        assert_eq!(with_thin[0].notable, "Overwhelm");

        // Mixed PoE 2 units sort by normalized divine_value (50 div > 150 ex).
        let mut ex_row = sample_drain("ex", "Cheap Exalt Item", "Unique Weapon", -0.5, 2.0);
        ex_row.unit = "ex".to_owned();
        ex_row.current_value = 150.0;
        ex_row.divine_value = Some(0.25);
        let mut div_row = sample_drain("div", "Expensive Divine Item", "Unique Armour", -0.5, 1.5);
        div_row.unit = "div".to_owned();
        div_row.current_value = 50.0;
        div_row.divine_value = Some(50.0);
        let by_price =
            filter_and_sort_drain(&[ex_row, div_row], "", DrainSortCol::Price, SortDir::Desc);
        assert_eq!(by_price[0].id, "div");
        assert_eq!(by_price[1].id, "ex");
    }
}

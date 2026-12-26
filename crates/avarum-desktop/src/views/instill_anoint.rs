//! PoE 2 Distilled / Liquid Emotion Waystone instilling efficiency & Amulet
//! Anoint cost optimizer tables and detail panes, mounted inside the
//! PoE 2 `Reforge` view (`Poe2Tab::InstillAnoint`).

use std::sync::Arc;

use avarum_core::Game;
use avarum_core::instill_anoint::{AnointCostRow, WaystoneEmotionRow};
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{format_amount, format_clean_amount, format_probability};
use crate::routes::{MarketNavTarget, ToolId};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::format_dual_price_parts;
use crate::ui::primitives::{
    AlternateLeagueButton, BoardRowAction, BoardSpacerRow, DetailPane, EmptyState, ItemIcon,
    SortDir, SortableColHead, VirtualBoard, WindowStat, cmp_f64, cmp_opt_f64, cmp_str_ci,
    handle_board_row_keydown, next_sort_state,
};

/// Active sub-view inside the PoE 2 `Instill & Anoint` tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InstillAnointSubMode {
    /// 10-tier Liquid Emotion Waystone instilling efficiency table.
    #[default]
    Waystones,
    /// Searchable PoE 2 Amulet Anoint notable cost optimizer.
    Anoints,
}

impl InstillAnointSubMode {
    /// Serializes the sub-mode for view memory.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Waystones => 0,
            Self::Anoints => 1,
        }
    }

    /// Restores a persisted sub-mode code.
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Anoints,
            _ => Self::Waystones,
        }
    }
}

/// Sort column for the Waystone Instilling efficiency table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WaystoneSortCol {
    /// Emotion tier (`1..=10`).
    #[default]
    Tier,
    /// Direct Exchange buy cost.
    DirectCost,
    /// Optimal acquisition cost (direct or 3-to-1 reforge).
    BestCost,
    /// Primary Waystone stat per Exalted Orb.
    StatPerEx,
    /// Delirium percentage per Exalted Orb.
    DeliriumPerEx,
}

impl WaystoneSortCol {
    /// Natural initial sort direction when selecting this column.
    pub const fn default_dir(self) -> SortDir {
        match self {
            Self::Tier | Self::DirectCost | Self::BestCost => SortDir::Asc,
            Self::StatPerEx | Self::DeliriumPerEx => SortDir::Desc,
        }
    }
}

/// Sort column for the Amulet Anoint cost optimizer table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AnointSortCol {
    /// Notable passive display name.
    Passive,
    /// Direct Exchange buy cost for all 3 emotions.
    DirectCost,
    /// Optimal acquisition cost (direct + 3-to-1 reforge).
    #[default]
    BestCost,
    /// Exalted Orbs saved via 3-to-1 reforging.
    Savings,
}

impl AnointSortCol {
    /// Natural initial sort direction when selecting this column.
    pub const fn default_dir(self) -> SortDir {
        match self {
            Self::Passive | Self::DirectCost | Self::BestCost => SortDir::Asc,
            Self::Savings => SortDir::Desc,
        }
    }
}

/// Filters and sorts Waystone Emotion rows by search needle, thin toggle, and sort column.
#[must_use]
pub fn filter_and_sort_waystone_emotions(
    rows: &[WaystoneEmotionRow],
    include_thin: bool,
    needle: &str,
    col: WaystoneSortCol,
    dir: SortDir,
) -> Vec<WaystoneEmotionRow> {
    let q = needle.trim().to_ascii_lowercase();
    let mut out: Vec<WaystoneEmotionRow> = rows
        .iter()
        .filter(|r| include_thin || !r.thin)
        .filter(|r| {
            q.is_empty()
                || r.name.to_ascii_lowercase().contains(&q)
                || r.short_name.to_ascii_lowercase().contains(&q)
                || r.mod_label.to_ascii_lowercase().contains(&q)
                || r.stat_label.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect();

    out.sort_by(|a, b| {
        let ord = match col {
            WaystoneSortCol::Tier => dir.apply(a.tier.cmp(&b.tier)),
            WaystoneSortCol::DirectCost => cmp_opt_f64(a.direct_buy_ex, b.direct_buy_ex, dir),
            WaystoneSortCol::BestCost => cmp_f64(a.best_buy_ex, b.best_buy_ex, dir),
            WaystoneSortCol::StatPerEx => cmp_opt_f64(a.stat_per_ex, b.stat_per_ex, dir),
            WaystoneSortCol::DeliriumPerEx => cmp_f64(a.delirium_per_ex, b.delirium_per_ex, dir),
        };
        ord.then_with(|| a.tier.cmp(&b.tier))
    });
    out
}

/// Filters and sorts Amulet Anoint rows by search needle, toggles, and sort column.
#[must_use]
pub fn filter_and_sort_anoints(
    rows: &[AnointCostRow],
    include_thin: bool,
    only_reforge_saves: bool,
    only_anointment_only: bool,
    needle: &str,
    col: AnointSortCol,
    dir: SortDir,
) -> Vec<AnointCostRow> {
    let q = needle.trim().to_ascii_lowercase();
    let mut out: Vec<AnointCostRow> = rows
        .iter()
        .filter(|r| include_thin || !r.thin)
        .filter(|r| !only_reforge_saves || r.savings_ex > 0.0)
        .filter(|r| !only_anointment_only || r.is_anointment_only)
        .filter(|r| {
            q.is_empty()
                || r.passive_name.to_ascii_lowercase().contains(&q)
                || r.legs.iter().any(|l| {
                    l.name.to_ascii_lowercase().contains(&q)
                        || l.short_name.to_ascii_lowercase().contains(&q)
                })
        })
        .cloned()
        .collect();

    out.sort_by(|a, b| {
        let ord = match col {
            AnointSortCol::Passive => cmp_str_ci(&a.passive_name, &b.passive_name, dir),
            AnointSortCol::DirectCost => cmp_opt_f64(a.direct_cost_ex, b.direct_cost_ex, dir),
            AnointSortCol::BestCost => cmp_f64(a.best_cost_ex, b.best_cost_ex, dir),
            AnointSortCol::Savings => cmp_f64(a.savings_ex, b.savings_ex, dir),
        };
        ord.then_with(|| a.passive_name.cmp(&b.passive_name))
            .then_with(|| a.recipe_key.cmp(&b.recipe_key))
    });
    out
}

fn format_scaled_mod(row: &WaystoneEmotionRow, layers: u8) -> String {
    let mult = f64::from(layers);
    match row.stat_per_layer {
        Some(per) => {
            let total = per * mult;
            if row.stat_unit == "%" {
                format!("+{}% {}", format_clean_amount(total), row.stat_label)
            } else if (total - 1.0).abs() < 1.0e-6 {
                row.mod_label.clone()
            } else {
                format!("+{} Unique Extra Rare Mods", format_clean_amount(total))
            }
        }
        None => format!(
            "{}% Delirious",
            u16::from(row.delirium_pct) * u16::from(layers)
        ),
    }
}

fn format_stat_per_ex(val: f64, unit: &str) -> String {
    if unit == "%" {
        format!("{}%", format_amount(val))
    } else {
        format!("{} {unit}", format_amount(val))
    }
}

/// Waystone Instilling efficiency board table (`1x` or `3x` Waystone layers).
#[component]
#[allow(clippy::too_many_lines)]
pub fn WaystoneInstillTable(
    rows: Arc<[WaystoneEmotionRow]>,
    layers: u8,
    divine_rate: Option<f64>,
    is_stale: bool,
    #[props(default = false)] refetching: bool,
    has_filters: bool,
    selected_id: Option<String>,
    client: Option<ApiClient>,
    mut sort_col: Signal<WaystoneSortCol>,
    mut sort_dir: Signal<SortDir>,
    on_select: EventHandler<Option<String>>,
    on_clear: EventHandler<()>,
    game: Game,
    league: Option<String>,
    on_refresh: EventHandler<()>,
) -> Element {
    if rows.is_empty() {
        return if has_filters {
            rsx! {
                EmptyState {
                    title: "No emotions match".to_owned(),
                    note: None,
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_clear.call(()),
                        "Clear filters"
                    }
                }
            }
        } else {
            rsx! {
                EmptyState {
                    title: "No Liquid Emotion quotes for this league yet".to_owned(),
                    note: None,
                    AlternateLeagueButton { game, current_league: league }
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_refresh.call(()),
                        "Refresh"
                    }
                }
            }
        };
    }

    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let mult = f64::from(layers);

    rsx! {
        div {
            class: if refetching {
                "board-card short-vp-board refetch-dim-wrap refetch-dim min-h-[200px] min-[1120px]:min-h-0 flex-1 overflow-y-auto"
            } else {
                "board-card short-vp-board refetch-dim-wrap min-h-[200px] min-[1120px]:min-h-0 flex-1 overflow-y-auto"
            },
            aria_busy: refetching.to_string(),
            table {
                class: "board",
                aria_rowcount: (rows.len() + 1).to_string(),
                thead {
                    tr {
                        SortableColHead {
                            label: "Emotion".to_owned(),
                            align_right: false,
                            active: cur_sort_col == WaystoneSortCol::Tier,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    WaystoneSortCol::Tier,
                                    WaystoneSortCol::Tier.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                            },
                        }
                        th { scope: "col", "Waystone Mod ({layers}×)" }
                        th { scope: "col", class: "text-right", "Delirium" }
                        SortableColHead {
                            label: "Direct".to_owned(),
                            active: cur_sort_col == WaystoneSortCol::DirectCost,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    WaystoneSortCol::DirectCost,
                                    WaystoneSortCol::DirectCost.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                            },
                        }
                        SortableColHead {
                            label: "Best Cost".to_owned(),
                            active: cur_sort_col == WaystoneSortCol::BestCost,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    WaystoneSortCol::BestCost,
                                    WaystoneSortCol::BestCost.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                            },
                        }
                        SortableColHead {
                            label: "Stat / ex".to_owned(),
                            active: cur_sort_col == WaystoneSortCol::StatPerEx,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    WaystoneSortCol::StatPerEx,
                                    WaystoneSortCol::StatPerEx.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                            },
                        }
                        SortableColHead {
                            label: "Delirium / ex".to_owned(),
                            active: cur_sort_col == WaystoneSortCol::DeliriumPerEx,
                            sort_dir: cur_sort_dir,
                            detail_col: cur_sort_col != WaystoneSortCol::DeliriumPerEx,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    WaystoneSortCol::DeliriumPerEx,
                                    WaystoneSortCol::DeliriumPerEx.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                            },
                        }
                    }
                }
                tbody {
                    for (idx, row) in rows.iter().cloned().enumerate() {
                        {
                            let total_len = rows.len();
                            let id_click = row.metadata_id.clone();
                            let id_key = row.metadata_id.clone();
                            let is_open = selected_id.as_deref() == Some(row.metadata_id.as_str());
                            let icon_src = row
                                .icon
                                .as_deref()
                                .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                            let scaled_mod = format_scaled_mod(&row, layers);
                            let total_delirium = u16::from(row.delirium_pct) * u16::from(layers);
                            let direct_parts = row
                                .direct_buy_ex
                                .map(|v| format_dual_price_parts(v * mult, "ex", divine_rate));
                            let (best_num, best_unit, best_sec) =
                                format_dual_price_parts(row.best_buy_ex * mult, "ex", divine_rate);
                            let via_reforge = row.reforge_steps > 0;
                            rsx! {
                                tr {
                                    id: "instill-row-{idx}",
                                    key: "{row.metadata_id}",
                                    tabindex: "0",
                                    aria_rowindex: (idx + 2).to_string(),
                                    aria_current: is_open.then_some("true"),
                                    "data-lit": is_open.to_string(),
                                    "data-muted": row.thin.to_string(),
                                    "data-stale": is_stale.to_string(),
                                    onclick: move |_| {
                                        on_select.call(if is_open { None } else { Some(id_click.clone()) });
                                    },
                                    onkeydown: move |ev| match handle_board_row_keydown(
                                        &ev,
                                        idx,
                                        total_len,
                                        "instill-row",
                                    ) {
                                        Some(BoardRowAction::Activate) => {
                                            on_select.call(if is_open { None } else { Some(id_key.clone()) });
                                        }
                                        Some(BoardRowAction::Close) => on_select.call(None),
                                        None => {}
                                    },
                                    td {
                                        div { class: "flex items-center gap-2 min-w-0",
                                            span { class: "nums text-xs text-faint w-6 shrink-0", "T{row.tier}" }
                                            if let Some(src) = icon_src {
                                                ItemIcon { src, size: 22, lazy: true }
                                            }
                                            span { class: "row-primary truncate", "{row.name}" }
                                            if row.thin {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    title: "Low 24h market depth on optimal acquisition emotion.",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Thin"
                                                }
                                            }
                                        }
                                    }
                                    td { class: "nums text-sm text-body whitespace-nowrap", "{scaled_mod}" }
                                    td { class: "nums text-right text-sm text-muted whitespace-nowrap", "{total_delirium}%" }
                                    td { class: "nums text-right whitespace-nowrap",
                                        if let Some((num, unit, sec)) = direct_parts {
                                            div { class: "flex flex-col items-end",
                                                span { class: "text-sm text-body", "{num} {unit}" }
                                                if let Some(s) = sec {
                                                    span { class: "text-xs text-faint", "{s}" }
                                                }
                                            }
                                        } else {
                                            span { class: "text-xs text-faint", "—" }
                                        }
                                    }
                                    td { class: "nums text-right whitespace-nowrap",
                                        div { class: "flex flex-col items-end gap-0.5",
                                            div { class: "flex items-center justify-end gap-1.5",
                                                if via_reforge && row.savings_ex > 0.0 {
                                                    span { class: "tag tag-profit shrink-0",
                                                        "-{format_probability(row.savings_pct)}"
                                                    }
                                                } else if via_reforge {
                                                    span { class: "tag shrink-0", "3→1" }
                                                }
                                                span { class: "text-sm font-medium text-value", "{best_num} {best_unit}" }
                                            }
                                            if let Some(s) = best_sec {
                                                span { class: "text-xs text-faint", "{s}" }
                                            }
                                        }
                                    }
                                    td { class: "nums text-right whitespace-nowrap",
                                        if let Some(spe) = row.stat_per_ex {
                                            span { class: "text-sm font-medium text-profit",
                                                "{format_stat_per_ex(spe, &row.stat_unit)}"
                                            }
                                        } else {
                                            span { class: "text-xs text-faint", "—" }
                                        }
                                    }
                                    td {
                                        class: if cur_sort_col == WaystoneSortCol::DeliriumPerEx {
                                            "nums text-right text-sm text-body whitespace-nowrap"
                                        } else {
                                            "board-detail nums text-right text-sm text-body whitespace-nowrap"
                                        },
                                        "{format_amount(row.delirium_per_ex)}%"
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

/// Virtualized searchable PoE 2 Amulet Anoint cost optimizer table.
#[component]
#[allow(clippy::too_many_lines)]
pub fn AnointCostTable(
    rows: Arc<[AnointCostRow]>,
    total_recipes: usize,
    divine_rate: Option<f64>,
    is_stale: bool,
    #[props(default = false)] refetching: bool,
    has_filters: bool,
    vboard: VirtualBoard,
    selected_id: Option<String>,
    client: Option<ApiClient>,
    mut sort_col: Signal<AnointSortCol>,
    mut sort_dir: Signal<SortDir>,
    on_select: EventHandler<Option<String>>,
    on_clear: EventHandler<()>,
    game: Game,
    league: Option<String>,
    on_refresh: EventHandler<()>,
) -> Element {
    if rows.is_empty() {
        return if has_filters && total_recipes > 0 {
            rsx! {
                EmptyState {
                    title: "No anoints match".to_owned(),
                    note: None,
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_clear.call(()),
                        "Clear filters"
                    }
                }
            }
        } else {
            let title = if total_recipes == 0 {
                "No PoE 2 anoint recipes synced yet"
            } else {
                "No Liquid Emotion quotes for this league yet"
            };
            rsx! {
                EmptyState {
                    title: title.to_owned(),
                    note: None,
                    AlternateLeagueButton { game, current_league: league }
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_refresh.call(()),
                        "Refresh"
                    }
                }
            }
        };
    }

    let cur_sort_col = sort_col();
    let cur_sort_dir = sort_dir();
    let vwin = vboard.window(rows.len());

    rsx! {
        div {
            class: if refetching {
                "board-card short-vp-board refetch-dim-wrap refetch-dim min-h-[200px] min-[1120px]:min-h-0 flex-1"
            } else {
                "board-card short-vp-board refetch-dim-wrap min-h-[200px] min-[1120px]:min-h-0 flex-1"
            },
            aria_busy: refetching.to_string(),
            "data-vboard": vboard.id(),
            "data-vboard-row-h": "48",
            onmounted: move |_| vboard.measure(),
            table {
                class: "board",
                aria_rowcount: (rows.len() + 1).to_string(),
                thead {
                    tr {
                        SortableColHead {
                            label: "Notable Passive".to_owned(),
                            align_right: false,
                            active: cur_sort_col == AnointSortCol::Passive,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    AnointSortCol::Passive,
                                    AnointSortCol::Passive.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        th { scope: "col", "Emotions" }
                        SortableColHead {
                            label: "Direct".to_owned(),
                            active: cur_sort_col == AnointSortCol::DirectCost,
                            sort_dir: cur_sort_dir,
                            detail_col: cur_sort_col != AnointSortCol::DirectCost,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    AnointSortCol::DirectCost,
                                    AnointSortCol::DirectCost.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Best Cost".to_owned(),
                            active: cur_sort_col == AnointSortCol::BestCost,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    AnointSortCol::BestCost,
                                    AnointSortCol::BestCost.default_dir(),
                                );
                                sort_col.set(c);
                                sort_dir.set(d);
                                vboard.reset();
                            },
                        }
                        SortableColHead {
                            label: "Reforge Saves".to_owned(),
                            active: cur_sort_col == AnointSortCol::Savings,
                            sort_dir: cur_sort_dir,
                            onclick: move |()| {
                                let (c, d) = next_sort_state(
                                    *sort_col.peek(),
                                    *sort_dir.peek(),
                                    AnointSortCol::Savings,
                                    AnointSortCol::Savings.default_dir(),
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
                    for (offset, row) in rows[vwin.start..vwin.end].iter().cloned().enumerate() {
                        {
                            let idx = vwin.start + offset;
                            let total_len = rows.len();
                            let id_click = row.recipe_key.clone();
                            let id_key = row.recipe_key.clone();
                            let is_open = selected_id.as_deref() == Some(row.recipe_key.as_str());
                            let direct_parts = row
                                .direct_cost_ex
                                .map(|v| format_dual_price_parts(v, "ex", divine_rate));
                            let (best_num, best_unit, best_sec) =
                                format_dual_price_parts(row.best_cost_ex, "ex", divine_rate);
                            let sav_parts = (row.savings_ex > 0.0)
                                .then(|| format_dual_price_parts(row.savings_ex, "ex", divine_rate));
                            rsx! {
                                tr {
                                    id: "anoint-row-{idx}",
                                    key: "{row.recipe_key}",
                                    tabindex: "0",
                                    aria_rowindex: (idx + 2).to_string(),
                                    aria_current: is_open.then_some("true"),
                                    "data-lit": is_open.to_string(),
                                    "data-muted": row.thin.to_string(),
                                    "data-stale": is_stale.to_string(),
                                    onclick: move |_| {
                                        on_select.call(if is_open { None } else { Some(id_click.clone()) });
                                    },
                                    onkeydown: move |ev| match vboard.handle_row_keydown(
                                        &ev,
                                        idx,
                                        total_len,
                                        "anoint-row",
                                    ) {
                                        Some(BoardRowAction::Activate) => {
                                            on_select.call(if is_open { None } else { Some(id_key.clone()) });
                                        }
                                        Some(BoardRowAction::Close) => on_select.call(None),
                                        None => {}
                                    },
                                    td {
                                        div { class: "flex items-center gap-2 min-w-0",
                                            span { class: "row-primary truncate", "{row.passive_name}" }
                                            if row.is_anointment_only {
                                                span { class: "tag shrink-0", "Anoint Only" }
                                            }
                                            if row.thin {
                                                span {
                                                    class: "tag tag-warn shrink-0",
                                                    title: "Low 24h market depth on one or more emotion legs.",
                                                    Glyph { kind: GlyphKind::Warn, size: 11 }
                                                    "Thin"
                                                }
                                            }
                                        }
                                    }
                                    td {
                                        div { class: "flex flex-nowrap items-center gap-2 overflow-hidden whitespace-nowrap",
                                            for (leg_idx, leg) in row.legs.iter().enumerate() {
                                                {
                                                    let icon_src = leg
                                                        .icon
                                                        .as_deref()
                                                        .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                                                    rsx! {
                                                        span {
                                                            key: "{leg_idx}",
                                                            class: "inline-flex items-center gap-1 text-xs text-body",
                                                            if let Some(src) = icon_src {
                                                                ItemIcon { src, size: 16, lazy: true }
                                                            }
                                                            "{leg.short_name}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    td {
                                        class: if cur_sort_col == AnointSortCol::DirectCost {
                                            "nums text-right whitespace-nowrap"
                                        } else {
                                            "board-detail nums text-right whitespace-nowrap"
                                        },
                                        if let Some((num, unit, sec)) = direct_parts {
                                            div { class: "flex flex-col items-end",
                                                span { class: "text-sm text-body", "{num} {unit}" }
                                                if let Some(s) = sec {
                                                    span { class: "text-xs text-faint", "{s}" }
                                                }
                                            }
                                        } else {
                                            span { class: "text-xs text-faint", "—" }
                                        }
                                    }
                                    td { class: "nums text-right whitespace-nowrap",
                                        div { class: "flex flex-col items-end",
                                            span { class: "text-sm font-medium text-value", "{best_num} {best_unit}" }
                                            if let Some(s) = best_sec {
                                                span { class: "text-xs text-faint", "{s}" }
                                            }
                                        }
                                    }
                                    td { class: "nums text-right whitespace-nowrap",
                                        if let Some((num, unit, _)) = sav_parts {
                                            div { class: "inline-flex items-center justify-end gap-1.5",
                                                span { class: "text-sm font-medium text-profit", "-{num} {unit}" }
                                                span { class: "tag tag-profit shrink-0", "-{format_probability(row.savings_pct)}" }
                                            }
                                        } else {
                                            span { class: "text-xs text-faint", "—" }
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

/// Docked detail pane for a selected [`WaystoneEmotionRow`].
#[component]
pub fn WaystoneEmotionDetailPane(
    row: WaystoneEmotionRow,
    layers: u8,
    divine_rate: Option<f64>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let mult = f64::from(layers);
    let total_delirium = u16::from(row.delirium_pct) * u16::from(layers);
    let (best_num, best_unit, _) =
        format_dual_price_parts(row.best_buy_ex * mult, "ex", divine_rate);
    let direct_text = row.direct_buy_ex.map_or_else(
        || "—".to_owned(),
        |v| {
            let (n, u, _) = format_dual_price_parts(v * mult, "ex", divine_rate);
            format!("{n} {u}")
        },
    );
    let stats = vec![
        WindowStat {
            label: "Tier".to_owned(),
            value: format!("T{}", row.tier),
        },
        WindowStat {
            label: format!("Delirium ({layers}×)"),
            value: format!("{total_delirium}%"),
        },
        WindowStat {
            label: "Direct".to_owned(),
            value: direct_text,
        },
    ];
    let total_source_qty = row.source_qty.saturating_mul(u32::from(layers));
    let best_mid = row.best_market_id;
    let direct_mid = row.direct_market_id;

    rsx! {
        DetailPane {
            title: row.name.clone(),
            stats,
            onclose,
            div { class: "space-y-4",
                if row.thin {
                    span {
                        class: "tag tag-warn inline-flex",
                        title: "Low 24h market depth on optimal acquisition emotion.",
                        Glyph { kind: GlyphKind::Warn, size: 11 }
                        "Thin liquidity"
                    }
                }
                div { class: "flex items-baseline justify-between gap-2",
                    span { class: "label-sc", "Waystone Mod ({layers}×)" }
                    span { class: "nums text-sm text-value", "{format_scaled_mod(&row, layers)}" }
                }
                div { class: "flex items-baseline justify-between gap-2",
                    span { class: "label-sc", "Best Cost ({layers}×)" }
                    span { class: "nums text-sm font-medium text-value", "{best_num} {best_unit}" }
                }
                div { class: "well space-y-2 p-3",
                    span { class: "label-sc block", "Acquisition Path" }
                    if row.reforge_steps > 0 {
                        div { class: "nums text-xs text-value",
                            "Buy {total_source_qty}× {row.source_name} → Reforge 3:1 ({row.reforge_steps} step"
                            if row.reforge_steps > 1 { "s" }
                            ") → {layers}× {row.name}"
                        }
                        if row.savings_ex > 0.0 {
                            {
                                let (sn, su, _) = format_dual_price_parts(
                                    row.savings_ex * mult,
                                    "ex",
                                    divine_rate,
                                );
                                rsx! {
                                    div { class: "nums text-xs font-medium text-profit",
                                        "Saves {sn} {su} ({format_probability(row.savings_pct)}) vs. direct"
                                    }
                                }
                            }
                        }
                    } else {
                        div { class: "nums text-xs text-body",
                            "Buy {layers}× {row.name} directly on Currency Exchange"
                        }
                    }
                }
                div { class: "flex flex-wrap gap-2",
                    if let Some(mid) = best_mid {
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            onclick: move |_| {
                                on_navigate.call(MarketNavTarget {
                                    tool: ToolId::Exchange,
                                    market_id: Some(mid),
                                });
                            },
                            if row.reforge_steps > 0 {
                                "Buy {row.source_name}"
                            } else {
                                "Open in Exchange"
                            }
                        }
                    }
                    if row.reforge_steps > 0 && let Some(dmid) = direct_mid && Some(dmid) != best_mid {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                on_navigate.call(MarketNavTarget {
                                    tool: ToolId::Exchange,
                                    market_id: Some(dmid),
                                });
                            },
                            "Direct Market"
                        }
                    }
                }
            }
        }
    }
}

/// Docked detail pane for a selected [`AnointCostRow`].
#[component]
pub fn AnointDetailPane(
    row: AnointCostRow,
    divine_rate: Option<f64>,
    client: Option<ApiClient>,
    on_navigate: EventHandler<MarketNavTarget>,
    onclose: EventHandler<()>,
) -> Element {
    let (best_num, best_unit, _) = format_dual_price_parts(row.best_cost_ex, "ex", divine_rate);
    let direct_str = row.direct_cost_ex.map_or_else(
        || "—".to_owned(),
        |v| {
            let (n, u, _) = format_dual_price_parts(v, "ex", divine_rate);
            format!("{n} {u}")
        },
    );
    let sav_str = if row.savings_ex > 0.0 {
        let (n, u, _) = format_dual_price_parts(row.savings_ex, "ex", divine_rate);
        format!("-{n} {u} ({})", format_probability(row.savings_pct))
    } else {
        "—".to_owned()
    };
    let stats = vec![
        WindowStat {
            label: "Best Cost".to_owned(),
            value: format!("{best_num} {best_unit}"),
        },
        WindowStat {
            label: "Direct".to_owned(),
            value: direct_str,
        },
        WindowStat {
            label: "Savings".to_owned(),
            value: sav_str,
        },
    ];

    rsx! {
        DetailPane {
            title: row.passive_name.clone(),
            stats,
            onclose,
            div { class: "space-y-3",
                span { class: "label-sc block", "3-Emotion Recipe" }
                for (idx, leg) in row.legs.iter().cloned().enumerate() {
                    {
                        let icon_src = leg
                            .icon
                            .as_deref()
                            .and_then(|f| client.as_ref().map(|c| c.icon_url(f)));
                        let (bn, bu, _) = format_dual_price_parts(leg.best_buy_ex, "ex", divine_rate);
                        let mid = leg.market_id;
                        rsx! {
                            div {
                                key: "{idx}",
                                class: "well space-y-1.5 p-3",
                                div { class: "flex items-center justify-between gap-2",
                                    div { class: "flex min-w-0 items-center gap-2",
                                        if let Some(src) = icon_src {
                                            ItemIcon { src, size: 20, lazy: true }
                                        }
                                        span { class: "truncate text-sm font-medium text-value", "{leg.name}" }
                                        if leg.thin {
                                            span { class: "tag tag-warn shrink-0",
                                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                                "Thin"
                                            }
                                        }
                                    }
                                    span { class: "nums text-sm font-medium text-value shrink-0", "{bn} {bu}" }
                                }
                                div { class: "flex items-center justify-between gap-2 text-xs text-muted",
                                    if leg.reforge_steps > 0 {
                                        span { class: "nums text-profit",
                                            "Buy {leg.source_qty}× {leg.source_name} → 3:1 ({leg.reforge_steps}×)"
                                        }
                                    } else {
                                        span { "Direct Exchange buy" }
                                    }
                                    if let Some(id) = mid {
                                        button {
                                            r#type: "button",
                                            class: "inline-action-btn shrink-0",
                                            onclick: move |_| {
                                                on_navigate.call(MarketNavTarget {
                                                    tool: ToolId::Exchange,
                                                    market_id: Some(id),
                                                });
                                            },
                                            "Exchange"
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
}

#[cfg(test)]
mod tests {
    use avarum_core::instill_anoint::AnointEmotionLeg;

    use super::*;

    fn mk_waystone(
        tier: u8,
        name: &str,
        best_buy: f64,
        stat_per_ex: Option<f64>,
        thin: bool,
    ) -> WaystoneEmotionRow {
        WaystoneEmotionRow {
            tier,
            metadata_id: format!("Metadata/Items/Currency/DistilledEmotion{tier}"),
            name: name.to_owned(),
            short_name: name.strip_prefix("Liquid ").unwrap_or(name).to_owned(),
            icon: None,
            delirium_pct: 10,
            mod_label: "+8% Item Rarity".to_owned(),
            stat_label: "Item Rarity".to_owned(),
            stat_per_layer: stat_per_ex.map(|_| 8.0),
            stat_unit: "%".to_owned(),
            direct_buy_ex: Some(best_buy),
            best_buy_ex: best_buy,
            reforge_steps: 0,
            source_tier: tier,
            source_name: name.to_owned(),
            source_qty: 1,
            savings_ex: 0.0,
            savings_pct: 0.0,
            stat_per_ex,
            delirium_per_ex: 10.0 / best_buy,
            direct_market_id: Some(i64::from(tier)),
            best_market_id: Some(i64::from(tier)),
            thin,
        }
    }

    #[test]
    fn waystone_filter_and_sort_keeps_missing_stat_per_ex_last_and_filters_thin() {
        let rows = vec![
            mk_waystone(3, "Liquid Greed", 4.0, Some(2.0), false),
            mk_waystone(10, "Liquid Isolation", 50.0, None, false),
            mk_waystone(4, "Liquid Paranoia", 2.0, Some(7.5), true),
        ];

        let liq = filter_and_sort_waystone_emotions(
            &rows,
            false,
            "",
            WaystoneSortCol::StatPerEx,
            SortDir::Desc,
        );
        assert_eq!(liq.len(), 2);
        assert_eq!(liq[0].tier, 3);
        assert_eq!(liq[1].tier, 10);

        let asc = filter_and_sort_waystone_emotions(
            &rows,
            false,
            "",
            WaystoneSortCol::StatPerEx,
            SortDir::Asc,
        );
        assert_eq!(asc[0].tier, 3);
        assert_eq!(asc[1].tier, 10);
    }

    #[test]
    fn anoint_filter_and_sort_matches_passive_or_emotion_and_applies_reforge_toggle() {
        let mk_leg = |short: &str| AnointEmotionLeg {
            tier: 1,
            metadata_id: "m".to_owned(),
            name: format!("Liquid {short}"),
            short_name: short.to_owned(),
            icon: None,
            direct_buy_ex: Some(10.0),
            best_buy_ex: 10.0,
            reforge_steps: 0,
            source_name: format!("Liquid {short}"),
            source_qty: 1,
            market_id: Some(1),
            thin: false,
        };
        let rows = vec![
            AnointCostRow {
                recipe_key: "r1".to_owned(),
                passive_id: "p1".to_owned(),
                passive_name: "Wild Storm".to_owned(),
                is_anointment_only: false,
                legs: [mk_leg("Greed"), mk_leg("Greed"), mk_leg("Envy")],
                direct_cost_ex: Some(30.0),
                best_cost_ex: 24.0,
                savings_ex: 6.0,
                savings_pct: 0.2,
                uses_reforge: true,
                thin: false,
            },
            AnointCostRow {
                recipe_key: "r2".to_owned(),
                passive_id: "p2".to_owned(),
                passive_name: "Gilded Path".to_owned(),
                is_anointment_only: true,
                legs: [mk_leg("Ire"), mk_leg("Guilt"), mk_leg("Fear")],
                direct_cost_ex: Some(15.0),
                best_cost_ex: 15.0,
                savings_ex: 0.0,
                savings_pct: 0.0,
                uses_reforge: false,
                thin: false,
            },
        ];

        let by_emotion = filter_and_sort_anoints(
            &rows,
            true,
            false,
            false,
            "fear",
            AnointSortCol::BestCost,
            SortDir::Asc,
        );
        assert_eq!(by_emotion.len(), 1);
        assert_eq!(by_emotion[0].passive_name, "Gilded Path");

        let saves_only = filter_and_sort_anoints(
            &rows,
            true,
            true,
            false,
            "",
            AnointSortCol::Savings,
            SortDir::Desc,
        );
        assert_eq!(saves_only.len(), 1);
        assert_eq!(saves_only[0].passive_name, "Wild Storm");
    }
}

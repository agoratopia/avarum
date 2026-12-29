//! PoE 2 Distilled / Liquid Emotion Amulet Anoint cost optimizer table and
//! detail pane, mounted inside the PoE 2 `Reforge` view (`Poe2Tab::AmuletAnoints`).

use std::sync::Arc;

use avarum_core::Game;
use avarum_core::instill_anoint::AnointCostRow;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::format_probability;
use crate::routes::{MarketNavTarget, ToolId};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::format_dual_price_parts;
use crate::ui::primitives::{
    AlternateLeagueButton, BoardRowAction, BoardSpacerRow, DetailPane, EmptyState, ItemIcon,
    SortDir, SortableColHead, VirtualBoard, WindowStat, cmp_f64, cmp_opt_f64, cmp_str_ci,
    next_sort_state,
};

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

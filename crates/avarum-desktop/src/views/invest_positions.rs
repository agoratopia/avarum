//! Held Positions tab UI, summary strip, docked detail/close/edit pane, and
//! 1-click pinning controls mounted inside `Invest`.

use std::collections::HashMap;
use std::time::Duration;

use avarum_core::Realm;
use avarum_core::faustus_ratio::RatioPair;
use avarum_core::orders::{NewOrderInput, OrderOrigin, OrderSide};
use avarum_core::positions::{
    HeldPosition, PositionMarkToMarket, PositionOrigin, PositionStatus, PositionUpdate,
    PositionsSummary, compute_close_outcome,
};
use avarum_core::pricing::DivineWorth;
use chrono::{DateTime, Utc};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::flips::FlipDraft;
use crate::format::{
    format_amount, format_clean_amount, format_int, format_signed, format_signed_percent,
    parse_decimal_input,
};
use crate::notifications::ui::format_relative_age;
use crate::orders::{OrdersHandle, exact_sell_ratio_for_rate};
use crate::positions::evaluator::format_sell_window;
use crate::positions::{PositionDraft, PositionsHandle, unit_div_each_str};
use crate::routes::{MarketNavTarget, ToolId};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardRowAction, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FieldErrorBanner,
    FigureSize, ItemLabel, MarketCrossLinks, PresencePhase, PriceFigure, SignedFigure,
    SignedPercent, SortDir, SortableColHead, SwitchToggle, Tip, VirtualBoard, WindowStat, cmp_f64,
    cmp_opt_f64, cmp_str_ci, focus_dom_field, next_sort_state, use_presence_value,
};
use crate::views::ledger_pane::LogFlipAction;

const DELETE_UNDO_TTL_MS: u64 = 8_000;

/// Filter mode on `Invest -> Positions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PositionsFilter {
    /// Currently held open positions marked to live immediate exit quotes.
    #[default]
    Open,
    /// Closed positions with recorded realized outcomes.
    Closed,
}

impl PositionsFilter {
    /// All filter modes in toolbar display order.
    pub const ALL: [Self; 2] = [Self::Open, Self::Closed];

    /// Concise display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Closed => "Closed",
        }
    }
}

/// Sort column for the `Positions` board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PositionsSortCol {
    /// Item display name.
    Item,
    /// Held quantity.
    Qty,
    /// Per-unit entry price.
    Entry,
    /// Live immediate exit price (Open) or realized exit price (Closed).
    Price,
    /// Unrealized or realized return percentage.
    ReturnPct,
    /// Unrealized or realized P&L in Divine Orbs (default).
    #[default]
    Pnl,
    /// Opened or closed timestamp.
    Age,
}

impl PositionsSortCol {
    /// Default sort direction when first activating this column.
    #[must_use]
    pub const fn default_dir(self) -> SortDir {
        match self {
            Self::Item => SortDir::Asc,
            _ => SortDir::Desc,
        }
    }
}

const fn origin_glyph(origin: PositionOrigin) -> GlyphKind {
    match origin {
        PositionOrigin::Faustus => GlyphKind::Spread,
        PositionOrigin::Swing => GlyphKind::Swing,
        PositionOrigin::Dump => GlyphKind::Shock,
        PositionOrigin::Dip => GlyphKind::ArrowDown,
        PositionOrigin::FxLag => GlyphKind::Convert,
        PositionOrigin::Trend => GlyphKind::ArrowUp,
        PositionOrigin::Manual => GlyphKind::Pin,
    }
}

const fn origin_tone(origin: PositionOrigin) -> &'static str {
    match origin {
        PositionOrigin::Faustus | PositionOrigin::Swing => "text-buy",
        PositionOrigin::Dump => "text-sell",
        PositionOrigin::Dip | PositionOrigin::FxLag => "text-new",
        PositionOrigin::Trend => "text-profit",
        PositionOrigin::Manual => "text-muted",
    }
}

fn closed_return_pct(
    pos: &HeldPosition,
    exit_price: f64,
    realized_div: Option<f64>,
) -> Option<f64> {
    if !pos.is_cross_currency() && pos.entry_price > 0.0 {
        let r = (exit_price - pos.entry_price) / pos.entry_price;
        return r.is_finite().then_some(r);
    }
    let cost_div = pos.entry_cost_div(None)?;
    if cost_div <= 0.0 {
        return None;
    }
    realized_div.and_then(|d| {
        let r = d / cost_div;
        r.is_finite().then_some(r)
    })
}

fn position_sort_price(
    pos: &HeldPosition,
    mtms: &HashMap<u64, PositionMarkToMarket>,
) -> Option<f64> {
    match &pos.status {
        PositionStatus::Open => mtms.get(&pos.id).and_then(|m| m.live_price),
        PositionStatus::Closed { exit_price, .. } => Some(*exit_price),
    }
}

fn position_sort_return(
    pos: &HeldPosition,
    mtms: &HashMap<u64, PositionMarkToMarket>,
) -> Option<f64> {
    match &pos.status {
        PositionStatus::Open => mtms.get(&pos.id).and_then(|m| m.pnl_pct),
        PositionStatus::Closed {
            exit_price,
            realized_pnl_div,
            ..
        } => closed_return_pct(pos, *exit_price, *realized_pnl_div),
    }
}

fn position_sort_pnl_div(
    pos: &HeldPosition,
    mtms: &HashMap<u64, PositionMarkToMarket>,
) -> Option<f64> {
    match &pos.status {
        PositionStatus::Open => mtms.get(&pos.id).and_then(|m| m.pnl_div),
        PositionStatus::Closed {
            realized_pnl_div, ..
        } => *realized_pnl_div,
    }
}

fn position_sort_pnl_quote(
    pos: &HeldPosition,
    mtms: &HashMap<u64, PositionMarkToMarket>,
) -> Option<f64> {
    match &pos.status {
        PositionStatus::Open => mtms.get(&pos.id).and_then(|m| m.pnl_quote),
        PositionStatus::Closed {
            realized_pnl_quote, ..
        } => *realized_pnl_quote,
    }
}

const fn position_sort_age(pos: &HeldPosition) -> i64 {
    match &pos.status {
        PositionStatus::Open => pos.opened_at,
        PositionStatus::Closed { closed_at, .. } => *closed_at,
    }
}

/// Filters and sorts held positions for status (`Open` vs `Closed`), search text,
/// sort column, and direction, pinning exit-ready open positions to the top.
#[must_use]
pub fn filter_and_sort_positions<'a>(
    rows: &[&'a HeldPosition],
    mtms: &HashMap<u64, PositionMarkToMarket>,
    filter: PositionsFilter,
    search: &str,
    sort: PositionsSortCol,
    dir: SortDir,
) -> Vec<&'a HeldPosition> {
    let needle = search.trim().to_ascii_lowercase();
    let mut out: Vec<&'a HeldPosition> = rows
        .iter()
        .copied()
        .filter(|p| match filter {
            PositionsFilter::Open => p.is_open(),
            PositionsFilter::Closed => !p.is_open(),
        })
        .filter(|p| {
            needle.is_empty()
                || p.item.to_ascii_lowercase().contains(&needle)
                || p.origin.label().to_ascii_lowercase().contains(&needle)
                || p.entry_unit.to_ascii_lowercase().contains(&needle)
                || p.exit_unit.to_ascii_lowercase().contains(&needle)
        })
        .collect();

    out.sort_by(|a, b| {
        let a_ready = a.is_open()
            && mtms
                .get(&a.id)
                .is_some_and(PositionMarkToMarket::is_exit_ready);
        let b_ready = b.is_open()
            && mtms
                .get(&b.id)
                .is_some_and(PositionMarkToMarket::is_exit_ready);

        b_ready
            .cmp(&a_ready)
            .then_with(|| match sort {
                PositionsSortCol::Item => cmp_str_ci(&a.item, &b.item, dir),
                PositionsSortCol::Qty => cmp_f64(a.quantity, b.quantity, dir),
                PositionsSortCol::Entry => cmp_f64(a.entry_price, b.entry_price, dir),
                PositionsSortCol::Price => cmp_opt_f64(
                    position_sort_price(a, mtms),
                    position_sort_price(b, mtms),
                    dir,
                ),
                PositionsSortCol::ReturnPct => cmp_opt_f64(
                    position_sort_return(a, mtms),
                    position_sort_return(b, mtms),
                    dir,
                ),
                PositionsSortCol::Pnl => {
                    let da = position_sort_pnl_div(a, mtms);
                    let db = position_sort_pnl_div(b, mtms);
                    db.is_some()
                        .cmp(&da.is_some())
                        .then_with(|| cmp_opt_f64(da, db, dir))
                        .then_with(|| {
                            cmp_opt_f64(
                                position_sort_pnl_quote(a, mtms),
                                position_sort_pnl_quote(b, mtms),
                                dir,
                            )
                        })
                }
                PositionsSortCol::Age => match dir {
                    SortDir::Asc => position_sort_age(a).cmp(&position_sort_age(b)),
                    SortDir::Desc => position_sort_age(b).cmp(&position_sort_age(a)),
                },
            })
            .then_with(|| b.opened_at.cmp(&a.opened_at))
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

fn parse_positive_decimal(raw: &str, field_name: &str) -> Result<f64, String> {
    let val =
        parse_decimal_input(raw).map_err(|_| format!("{field_name} must be a positive number."))?;
    if !val.is_finite() || val <= 0.0 {
        return Err(format!("{field_name} must be greater than zero."));
    }
    Ok(val)
}

fn parse_optional_positive_decimal(raw: &str, field_name: &str) -> Result<Option<f64>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    parse_positive_decimal(raw, field_name).map(Some)
}

fn format_unix_age(ts: i64, now: DateTime<Utc>) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map_or_else(|| "—".to_owned(), |dt| format_relative_age(dt, now))
}

fn format_input_number(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let abs = v.abs();
    if v == 0.0 || (abs >= 1.0 && (v - v.round()).abs() < 1e-6 && abs < 1e12) {
        return format!("{:.0}", v.round());
    }
    let decimals = if abs >= 1.0 {
        4
    } else if abs >= 0.01 {
        6
    } else {
        8
    };
    let s = format!("{v:.decimals$}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "0" || trimmed == "-0" {
        format!("{v}")
    } else {
        trimmed.to_owned()
    }
}

/// Compact 1-click pinning bar rendered inside `FaustusDetailPane` and `BuyNowDetailPane`.
#[component]
pub fn PinPositionAction(draft: PositionDraft, on_open_position: EventHandler<u64>) -> Element {
    let positions = use_context::<PositionsHandle>();
    let mut last_pinned_id = use_signal(|| Option::<u64>::None);
    let mut last_draft_key = use_signal(String::new);
    let mut err_msg = use_signal(|| Option::<String>::None);

    let draft_key = format!(
        "{:?}:{}:{}:{}",
        draft.origin, draft.buy_market_id, draft.sell_market_id, draft.item
    );
    use_effect(use_reactive(&draft_key, move |k| {
        if *last_draft_key.peek() != k {
            last_draft_key.set(k);
            last_pinned_id.set(None);
            err_msg.set(None);
        }
    }));

    let existing_open_id = {
        let guard = positions.store.read();
        guard
            .positions
            .iter()
            .rev()
            .find(|p| {
                p.is_open()
                    && p.game == draft.game
                    && p.realm == Realm::Pc
                    && p.league == draft.league
                    && p.buy_market_id == draft.buy_market_id
                    && p.sell_market_id == draft.sell_market_id
            })
            .map(|p| p.id)
    };
    let active_open_id = last_pinned_id().or(existing_open_id);

    let draft_for_pin = draft.clone();
    let positions_for_pin = positions.clone();
    let mut do_pin = move || {
        let d = draft_for_pin.clone();
        let item_label = d.item.clone();
        let pos = d.into_position(
            draft_for_pin.entry_price,
            draft_for_pin.quantity,
            draft_for_pin.target_exit_price,
            true,
            Utc::now().timestamp(),
        );
        match positions_for_pin.add_position(pos) {
            Ok(id) => {
                err_msg.set(None);
                last_pinned_id.set(Some(id));
                positions_for_pin.emit_pinned_toast(&item_label);
            }
            Err(msg) => {
                err_msg.set(Some(msg.to_owned()));
            }
        }
    };

    rsx! {
        div { class: "space-y-2 border-t border-line pt-3",
            div { class: "flex flex-wrap items-center gap-2",
                if let Some(open_id) = active_open_id {
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        onclick: move |_| on_open_position.call(open_id),
                        Glyph { kind: GlyphKind::Pin, size: 12 }
                        span { "Open position" }
                        Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                    }
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        title: "Pin an additional tranche of this play",
                        onclick: move |_| do_pin(),
                        span { "+ Pin another" }
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm",
                        title: "Track entry, quantity, and target exit in Positions",
                        onclick: move |_| do_pin(),
                        Glyph { kind: GlyphKind::Pin, size: 12 }
                        span { "Pin position" }
                    }
                }
            }
            FieldErrorBanner {
                id: None,
                error: err_msg(),
            }
        }
    }
}

/// Flat anodized portfolio summary strip matching `SlotPlanStrip`.
#[component]
pub fn PositionsSummaryStrip(
    filter: PositionsFilter,
    summary: PositionsSummary,
    on_clear_closed: EventHandler<()>,
) -> Element {
    let border_cls = if filter == PositionsFilter::Open && summary.ready_count > 0 {
        "border-profit-edge"
    } else {
        "border-line"
    };

    rsx! {
        div { class: "flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-[5px] border {border_cls} bg-sunken px-4 py-2.5",
            match filter {
                PositionsFilter::Open => rsx! {
                    div { class: "flex flex-wrap items-center gap-6",
                        div { class: "flex flex-col",
                            span { class: "label-sc", "Open" }
                            span { class: "nums text-sm font-medium text-value",
                                "{summary.open_count}"
                            }
                        }
                        div { class: "flex flex-col",
                            span { class: "label-sc", "Exit Ready" }
                            if summary.ready_count > 0 {
                                span { class: "nums inline-flex items-center gap-1 text-sm font-medium text-profit",
                                    Glyph { kind: GlyphKind::Check, size: 12 }
                                    "{summary.ready_count}"
                                }
                            } else {
                                span { class: "nums text-sm text-faint", "0" }
                            }
                        }
                        div { class: "flex flex-col",
                            span { class: "label-sc", "Cost" }
                            if summary.open_cost_div > 0.0 {
                                PriceFigure {
                                    value: summary.open_cost_div,
                                    unit: "div".to_owned(),
                                    size: FigureSize::Cell,
                                }
                            } else {
                                span { class: "nums text-sm text-faint", "—" }
                            }
                        }
                        div { class: "flex flex-col",
                            span { class: "label-sc", "Unrealized" }
                            if let Some(unreal) = summary.open_unrealized_pnl_div {
                                SignedFigure {
                                    value: unreal,
                                    unit: "div".to_owned(),
                                    size: FigureSize::Cell,
                                }
                            } else {
                                span { class: "nums text-sm text-faint", "—" }
                            }
                        }
                    }
                },
                PositionsFilter::Closed => rsx! {
                    div { class: "flex flex-wrap items-center gap-6",
                        div { class: "flex flex-col",
                            span { class: "label-sc", "Closed" }
                            span { class: "nums text-sm font-medium text-value",
                                "{summary.closed_count}"
                            }
                        }
                        div { class: "flex flex-col",
                            span { class: "label-sc", "Wins" }
                            span { class: "nums text-sm text-body",
                                "{summary.closed_wins}/{summary.closed_count}"
                            }
                        }
                        div { class: "flex flex-col",
                            span { class: "label-sc", "Realized" }
                            if let Some(realized) = summary.realized_pnl_div {
                                SignedFigure {
                                    value: realized,
                                    unit: "div".to_owned(),
                                    size: FigureSize::Cell,
                                }
                            } else {
                                span { class: "nums text-sm text-faint", "—" }
                            }
                        }
                    }
                    if summary.closed_count > 0 {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_clear_closed.call(()),
                            "Clear closed"
                        }
                    }
                },
            }
        }
    }
}

/// Startup file-load recovery notice for `positions.json` (protects existing files on disk).
#[component]
pub fn PositionsLoadErrorBanner(
    error: String,
    on_retry: EventHandler<()>,
    on_start_fresh: EventHandler<()>,
) -> Element {
    rsx! {
        div {
            role: "alert",
            class: "flex shrink-0 flex-wrap items-center justify-between gap-3 rounded-[5px] border border-danger-edge bg-sunken px-3.5 py-2.5 text-xs",
            div { class: "flex items-center gap-2 text-danger-text",
                Glyph { kind: GlyphKind::Warn, size: 13 }
                span { "{error}" }
            }
            div { class: "flex items-center gap-2",
                button {
                    r#type: "button",
                    class: "btn-steel btn-sm",
                    onclick: move |_| on_retry.call(()),
                    "Retry"
                }
                button {
                    r#type: "button",
                    class: "btn-ghost btn-sm",
                    onclick: move |_| on_start_fresh.call(()),
                    "Reset positions"
                }
            }
        }
    }
}

/// Undo payload for single-position removal or batch `Clear closed` wipes.
#[derive(Debug, Clone, PartialEq)]
pub enum DeletedPositionUndo {
    /// Single position deleted from `PositionDetailPane`.
    Single(Box<HeldPosition>),
    /// All closed positions for `(game, league)` removed via `Clear closed`.
    ClearedClosed {
        /// Scoped game for visibility check.
        game: avarum_core::Game,
        /// Scoped league for visibility check.
        league: String,
        /// Removed closed positions in original order.
        positions: Vec<HeldPosition>,
    },
}

impl DeletedPositionUndo {
    /// Returns `true` if this undo payload belongs to `(game, league)`.
    #[must_use]
    pub fn matches_scope(&self, game: avarum_core::Game, league: Option<&str>) -> bool {
        match self {
            Self::Single(p) => p.game == game && league == Some(p.league.as_str()),
            Self::ClearedClosed {
                game: g,
                league: lg,
                ..
            } => *g == game && league == Some(lg.as_str()),
        }
    }

    /// Plain-sentence status text shown inside [`DeletedPositionUndoBar`].
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Single(p) => format!("Removed {}", p.item),
            Self::ClearedClosed { positions, .. } => {
                let n = positions.len();
                let noun = if n == 1 { "position" } else { "positions" };
                format!("Cleared {n} closed {noun}")
            }
        }
    }
}

/// Brief inline Undo strip after removing a position or clearing closed positions.
#[component]
pub fn DeletedPositionUndoBar(
    label: Option<String>,
    on_undo: EventHandler<()>,
    on_dismiss: EventHandler<()>,
) -> Element {
    let present = use_presence_value(label, DEFAULT_EXIT_MS);
    let Some((text, phase)) = present else {
        return rsx! {};
    };
    let exiting = phase.is_exiting();
    rsx! {
        div {
            class: "banner-slot shrink-0",
            style: "--banner-gap: 1rem;",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "banner-slot-inner",
                div {
                    role: if exiting { None } else { Some("status") },
                    class: "banner-reveal flex items-center justify-between gap-3 rounded-[5px] border border-line bg-sunken px-3.5 py-2 text-xs",
                    span { class: "text-body", "{text}" }
                    div { class: "flex items-center gap-2",
                        button {
                            r#type: "button",
                            disabled: exiting,
                            class: "btn-steel btn-sm",
                            onclick: move |_| {
                                if !exiting {
                                    on_undo.call(());
                                }
                            },
                            "Undo"
                        }
                        button {
                            r#type: "button",
                            disabled: exiting,
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                if !exiting {
                                    on_dismiss.call(());
                                }
                            },
                            "Dismiss"
                        }
                    }
                }
            }
        }
    }
}

/// Virtualized `Positions` table for either `Open` or `Closed` rows.
#[allow(clippy::too_many_lines)]
#[component]
pub fn PositionsBoardTable(
    rows: Vec<HeldPosition>,
    mtms: HashMap<u64, PositionMarkToMarket>,
    filter: PositionsFilter,
    sort: PositionsSortCol,
    dir: SortDir,
    selected_pos_id: Option<u64>,
    client: Option<ApiClient>,
    vboard: VirtualBoard,
    #[props(default = HashMap::new())] arrival_classes: HashMap<u64, &'static str>,
    on_sort: EventHandler<(PositionsSortCol, SortDir)>,
    on_select: EventHandler<Option<u64>>,
    on_browse_invest: EventHandler<()>,
) -> Element {
    if rows.is_empty() {
        return rsx! {
            EmptyState {
                title: match filter {
                    PositionsFilter::Open => "No open positions".to_owned(),
                    PositionsFilter::Closed => "No closed positions".to_owned(),
                },
                note: Some(match filter {
                    PositionsFilter::Open => {
                        "Pin a Faustus or Buy Now play to track it here.".to_owned()
                    }
                    PositionsFilter::Closed => "Closed positions appear here.".to_owned(),
                }),
                if filter == PositionsFilter::Open {
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm",
                        onclick: move |_| on_browse_invest.call(()),
                        "Browse Buy Now"
                    }
                }
            }
        };
    }

    let total_len = rows.len();
    let vwin = vboard.window(total_len);
    let now_utc = Utc::now();

    let sort_click = move |col: PositionsSortCol| {
        let (next_col, next_dir) = next_sort_state(sort, dir, col, col.default_dir());
        on_sort.call((next_col, next_dir));
        vboard.reset();
    };

    let price_label = match filter {
        PositionsFilter::Open => "Live",
        PositionsFilter::Closed => "Exit",
    };
    let pnl_label = match filter {
        PositionsFilter::Open => "Unrealized",
        PositionsFilter::Closed => "Realized",
    };
    let age_label = match filter {
        PositionsFilter::Open => "Target",
        PositionsFilter::Closed => "Closed",
    };
    let qty_cls = if sort == PositionsSortCol::Qty {
        "nums text-right text-sm text-body"
    } else {
        "board-detail nums text-right text-sm text-body"
    };
    let entry_cls = if sort == PositionsSortCol::Entry {
        "text-right"
    } else {
        "board-detail text-right"
    };
    let visible_rows: Vec<_> = rows[vwin.start..vwin.end]
        .iter()
        .enumerate()
        .map(|(offset, pos)| {
            let row_idx = vwin.start + offset;
            let pos_id = pos.id;
            let is_open = selected_pos_id == Some(pos_id);
            let mtm = mtms.get(&pos_id).cloned();
            let pair_cue = if pos.is_cross_currency() {
                format!("{} → {}", pos.entry_unit, pos.exit_unit)
            } else {
                pos.exit_unit.clone()
            };
            let target_cue = match (pos.target_exit_price, pos.sell_window) {
                (Some(t), Some(w)) => format!(
                    "{} {} · {}",
                    format_amount(t),
                    pos.exit_unit,
                    format_sell_window(w)
                ),
                (Some(t), None) => format!("{} {}", format_amount(t), pos.exit_unit),
                (None, Some(w)) => format_sell_window(w),
                (None, None) => "—".to_owned(),
            };
            let arrive_cls = arrival_classes.get(&pos_id).copied().unwrap_or("");
            (
                row_idx,
                pos.clone(),
                is_open,
                mtm,
                pair_cue,
                target_cue,
                arrive_cls,
            )
        })
        .collect();

    rsx! {
        table {
            class: "board",
            aria_rowcount: (total_len + 1).to_string(),
            thead {
                tr {
                    SortableColHead {
                        label: "Item".to_owned(),
                        active: sort == PositionsSortCol::Item,
                        sort_dir: dir,
                        align_right: false,
                        onclick: move |()| sort_click(PositionsSortCol::Item),
                    }
                    SortableColHead {
                        label: "Qty".to_owned(),
                        active: sort == PositionsSortCol::Qty,
                        sort_dir: dir,
                        detail_col: sort != PositionsSortCol::Qty,
                        onclick: move |()| sort_click(PositionsSortCol::Qty),
                    }
                    SortableColHead {
                        label: "Entry".to_owned(),
                        active: sort == PositionsSortCol::Entry,
                        sort_dir: dir,
                        detail_col: sort != PositionsSortCol::Entry,
                        onclick: move |()| sort_click(PositionsSortCol::Entry),
                    }
                    SortableColHead {
                        label: price_label.to_owned(),
                        active: sort == PositionsSortCol::Price,
                        sort_dir: dir,
                        onclick: move |()| sort_click(PositionsSortCol::Price),
                    }
                    if filter == PositionsFilter::Open {
                        th { scope: "col", class: "board-detail text-right", "{age_label}" }
                    } else {
                        SortableColHead {
                            label: age_label.to_owned(),
                            active: sort == PositionsSortCol::Age,
                            sort_dir: dir,
                            detail_col: sort != PositionsSortCol::Age,
                            onclick: move |()| sort_click(PositionsSortCol::Age),
                        }
                    }
                    SortableColHead {
                        label: "Return".to_owned(),
                        active: sort == PositionsSortCol::ReturnPct,
                        sort_dir: dir,
                        onclick: move |()| sort_click(PositionsSortCol::ReturnPct),
                    }
                    SortableColHead {
                        label: pnl_label.to_owned(),
                        active: sort == PositionsSortCol::Pnl,
                        sort_dir: dir,
                        onclick: move |()| sort_click(PositionsSortCol::Pnl),
                    }
                }
            }
            tbody {
                if vwin.top_spacer_px > 0 {
                    BoardSpacerRow { height_px: vwin.top_spacer_px }
                }
                for (row_idx, pos, is_open, mtm, pair_cue, target_cue, arrive_cls) in visible_rows {
                    tr {
                        id: "invest-positions-row-{row_idx}",
                        key: "pos-{pos.id}",
                        class: "{arrive_cls}",
                        tabindex: "0",
                        aria_rowindex: (row_idx + 2).to_string(),
                        aria_current: is_open.then_some("true"),
                        "data-lit": is_open.to_string(),
                        onclick: {
                            let pos_id = pos.id;
                            move |_| {
                                if selected_pos_id == Some(pos_id) {
                                    on_select.call(None);
                                } else {
                                    on_select.call(Some(pos_id));
                                }
                            }
                        },
                        onkeydown: {
                            let pos_id = pos.id;
                            move |ev| match vboard.handle_row_keydown(
                                &ev,
                                row_idx,
                                total_len,
                                "invest-positions-row",
                            ) {
                                Some(BoardRowAction::Activate) => {
                                    if selected_pos_id == Some(pos_id) {
                                        on_select.call(None);
                                    } else {
                                        on_select.call(Some(pos_id));
                                    }
                                }
                                Some(BoardRowAction::Close) => on_select.call(None),
                                None => {}
                            }
                        },
                        td { class: "max-w-[340px]",
                            div { class: "flex items-center gap-2 min-w-0",
                                ItemLabel {
                                    name: pos.item.clone(),
                                    icon: pos.icon.clone(),
                                    client: client.clone(),
                                }
                                span { class: "inline-flex shrink-0 items-center gap-1 text-xs font-medium {origin_tone(pos.origin)}",
                                    Glyph { kind: origin_glyph(pos.origin), size: 11 }
                                    "{pos.origin.label()}"
                                }
                                if pos.is_cross_currency() {
                                    span { class: "shrink-0 text-xs text-muted", "{pair_cue}" }
                                }
                                if let Some(m) = mtm.as_ref().filter(|_| pos.is_open()) {
                                    if m.target_hit {
                                        span { class: "tag tag-profit shrink-0",
                                            Glyph { kind: GlyphKind::Check, size: 11 }
                                            "Target"
                                        }
                                    }
                                    if m.sell_window_open {
                                        span { class: "tag tag-profit shrink-0",
                                            Glyph { kind: GlyphKind::Clock, size: 11 }
                                            "Window"
                                        }
                                    }
                                }
                            }
                        }
                        td { class: "{qty_cls}",
                            "{format_clean_amount(pos.quantity)}"
                        }
                        td { class: "{entry_cls}",
                            PriceFigure {
                                value: pos.entry_price,
                                unit: pos.entry_unit.clone(),
                            }
                        }
                        td { class: "text-right",
                            match &pos.status {
                                PositionStatus::Open => {
                                    if let Some(ref m) = mtm
                                        && let Some(live) = m.live_price
                                    {
                                        rsx! {
                                            div { class: "inline-flex items-center justify-end gap-1",
                                                PriceFigure {
                                                    value: live,
                                                    unit: pos.exit_unit.clone(),
                                                }
                                                if m.used_traded_fallback {
                                                    Tip {
                                                        label: "~".to_owned(),
                                                        detail: "24h traded fallback (no immediate sell quote).".to_owned(),
                                                        focusable: false,
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        rsx! { span { class: "nums text-sm text-faint", "—" } }
                                    }
                                }
                                PositionStatus::Closed { exit_price, .. } => rsx! {
                                    PriceFigure {
                                        value: *exit_price,
                                        unit: pos.exit_unit.clone(),
                                    }
                                },
                            }
                        }
                        if filter == PositionsFilter::Open {
                            td { class: "board-detail nums text-right text-xs text-muted",
                                "{target_cue}"
                            }
                        } else {
                            td {
                                class: if sort == PositionsSortCol::Age {
                                    "nums text-right text-xs text-muted"
                                } else {
                                    "board-detail nums text-right text-xs text-muted"
                                },
                                if let PositionStatus::Closed { closed_at, .. } = pos.status {
                                    "{format_unix_age(closed_at, now_utc)}"
                                } else {
                                    "—"
                                }
                            }
                        }
                        td { class: "text-right",
                            match &pos.status {
                                PositionStatus::Open => {
                                    if let Some(pct) = mtm.as_ref().and_then(|m| m.pnl_pct) {
                                        rsx! { SignedPercent { ratio: pct } }
                                    } else {
                                        rsx! { span { class: "nums text-sm text-faint", "—" } }
                                    }
                                }
                                PositionStatus::Closed {
                                    exit_price,
                                    realized_pnl_div,
                                    ..
                                } => {
                                    if let Some(pct) =
                                        closed_return_pct(&pos, *exit_price, *realized_pnl_div)
                                    {
                                        rsx! { SignedPercent { ratio: pct } }
                                    } else {
                                        rsx! { span { class: "nums text-sm text-faint", "—" } }
                                    }
                                }
                            }
                        }
                        td { class: "text-right",
                            match &pos.status {
                                PositionStatus::Open => {
                                    if let Some(ref m) = mtm {
                                        if let Some(div) = m.pnl_div {
                                            rsx! {
                                                SignedFigure {
                                                    value: div,
                                                    unit: "div".to_owned(),
                                                }
                                            }
                                        } else if let Some(q) = m.pnl_quote {
                                            rsx! {
                                                SignedFigure {
                                                    value: q,
                                                    unit: pos.exit_unit.clone(),
                                                }
                                            }
                                        } else {
                                            rsx! { span { class: "nums text-sm text-faint", "—" } }
                                        }
                                    } else {
                                        rsx! { span { class: "nums text-sm text-faint", "—" } }
                                    }
                                }
                                PositionStatus::Closed {
                                    realized_pnl_div,
                                    realized_pnl_quote,
                                    ..
                                } => {
                                    if let Some(div) = realized_pnl_div {
                                        rsx! {
                                            SignedFigure {
                                                value: *div,
                                                unit: "div".to_owned(),
                                            }
                                        }
                                    } else if let Some(q) = realized_pnl_quote {
                                        rsx! {
                                            SignedFigure {
                                                value: *q,
                                                unit: pos.exit_unit.clone(),
                                            }
                                        }
                                    } else {
                                        rsx! { span { class: "nums text-sm text-faint", "—" } }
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

/// Result of planning a Faustus Sell order listing from a held position's quantity and exit price.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PositionSellPlan {
    /// Exit price input is empty or invalid.
    InvalidPrice,
    /// Held quantity is strictly less than 1 whole item (cannot list on Faustus).
    BelowOneUnit,
    /// Valid price and `>= 1` whole item, but below minimum executable integer ratio step.
    TooSmall { min_items: u64 },
    /// Executable Faustus Sell ratio plus any remaining unlisted quantity (`0.0` when fully listed).
    Ready { pair: RatioPair, remaining_qty: f64 },
}

fn position_sell_listing_plan(
    quantity: f64,
    exit_price: Option<f64>,
    floor: Option<f64>,
) -> PositionSellPlan {
    let Some(rate) = exit_price else {
        return PositionSellPlan::InvalidPrice;
    };
    if !quantity.is_finite() || quantity < 1.0 {
        return PositionSellPlan::BelowOneUnit;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole_qty = quantity.floor() as u64;
    let Some(sol) = exact_sell_ratio_for_rate(rate, whole_qty, floor) else {
        return PositionSellPlan::InvalidPrice;
    };
    let Some(pair) = sol.scaled else {
        return PositionSellPlan::TooSmall {
            min_items: sol.unbounded_smallest.have,
        };
    };
    #[allow(clippy::cast_precision_loss)]
    let raw_rem = quantity - (pair.have as f64);
    let remaining_qty = if raw_rem > 1.0e-6 { raw_rem } else { 0.0 };
    PositionSellPlan::Ready {
        pair,
        remaining_qty,
    }
}

/// Docked detail pane for inspecting, editing, closing, reopening, or removing a [`HeldPosition`].
#[allow(clippy::too_many_lines)]
#[component]
pub fn PositionDetailPane(
    position: HeldPosition,
    mtm: Option<PositionMarkToMarket>,
    divine_worth: Option<DivineWorth>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    #[props(default)] on_listed_order: Option<EventHandler<u64>>,
    on_removed: EventHandler<HeldPosition>,
    on_close_pane: EventHandler<()>,
) -> Element {
    let positions = use_context::<PositionsHandle>();
    let orders_handle = try_use_context::<OrdersHandle>();
    let pos_id = position.id;

    let mut last_sync_key = use_signal(|| (pos_id, position.is_open()));
    let mut entry_raw = use_signal(|| format_input_number(position.entry_price));
    let mut qty_raw = use_signal(|| format_input_number(position.quantity));
    let mut target_raw = use_signal(|| {
        position
            .target_exit_price
            .map_or_default(format_input_number)
    });
    let mut edit_err = use_signal(|| Option::<(Option<&'static str>, String)>::None);
    let mut edit_open = use_signal(|| false);

    let live_exit_price = mtm.as_ref().and_then(|m| m.live_price);
    let default_exit: Option<f64> = live_exit_price
        .or(position.target_exit_price)
        .or_else(|| (!position.is_cross_currency()).then_some(position.entry_price));
    let mut exit_raw = use_signal(|| default_exit.map_or_default(format_input_number));
    let mut exit_dirty = use_signal(|| false);
    let mut close_err = use_signal(|| Option::<String>::None);

    // Reset all draft inputs when switching positions or transitioning between Open and Closed.
    let reset_snapshot = (
        pos_id,
        position.is_open(),
        position.entry_price,
        position.quantity,
        position.target_exit_price,
        default_exit,
    );
    use_effect(use_reactive(
        &reset_snapshot,
        move |(id, is_open_state, entry, qty, target, def_exit)| {
            if *last_sync_key.peek() != (id, is_open_state) {
                last_sync_key.set((id, is_open_state));
                entry_raw.set(format_input_number(entry));
                qty_raw.set(format_input_number(qty));
                target_raw.set(target.map_or_default(format_input_number));
                exit_raw.set(def_exit.map_or_default(format_input_number));
                exit_dirty.set(false);
                edit_open.set(false);
                edit_err.set(None);
                close_err.set(None);
            }
        },
    ));

    // Auto-fill the Close exit input as soon as a live quote arrives, unless the user edited it.
    use_effect(use_reactive(&live_exit_price, move |live_opt| {
        if !*exit_dirty.peek()
            && let Some(live) = live_opt
        {
            exit_raw.set(format_input_number(live));
        }
    }));

    let alert_on = position.alert_enabled;
    let is_edit_dirty = entry_raw().trim() != format_input_number(position.entry_price)
        || qty_raw().trim() != format_input_number(position.quantity)
        || target_raw().trim()
            != position
                .target_exit_price
                .map_or_default(format_input_number);

    let mut stats = Vec::new();
    match &position.status {
        PositionStatus::Open => {
            if let Some(m) = &mtm {
                if let Some(div) = m.pnl_div {
                    stats.push(WindowStat {
                        label: "Unrealized".to_owned(),
                        value: format!("{} div", format_signed(div)),
                    });
                } else if let Some(q) = m.pnl_quote {
                    stats.push(WindowStat {
                        label: "Unrealized".to_owned(),
                        value: format!("{} {}", format_signed(q), position.exit_unit),
                    });
                }
                if let Some(pct) = m.pnl_pct {
                    stats.push(WindowStat {
                        label: "Return".to_owned(),
                        value: format_signed_percent(pct),
                    });
                }
                if let Some(live) = m.live_price {
                    stats.push(WindowStat {
                        label: if m.used_traded_fallback {
                            "Traded (24h)".to_owned()
                        } else {
                            "Sell now".to_owned()
                        },
                        value: format!("{} {}", format_amount(live), position.exit_unit),
                    });
                }
                if let Some(cost) = m.cost_div {
                    stats.push(WindowStat {
                        label: "Cost".to_owned(),
                        value: format!("{} div", format_amount(cost)),
                    });
                }
            } else {
                stats.push(WindowStat {
                    label: "Entry".to_owned(),
                    value: format!(
                        "{} {}",
                        format_amount(position.entry_price),
                        position.entry_unit
                    ),
                });
                stats.push(WindowStat {
                    label: "Qty".to_owned(),
                    value: format_clean_amount(position.quantity),
                });
            }
        }
        PositionStatus::Closed {
            exit_price,
            realized_pnl_quote,
            realized_pnl_div,
            ..
        } => {
            if let Some(div) = realized_pnl_div {
                stats.push(WindowStat {
                    label: "Realized".to_owned(),
                    value: format!("{} div", format_signed(*div)),
                });
            } else if let Some(q) = realized_pnl_quote {
                stats.push(WindowStat {
                    label: "Realized".to_owned(),
                    value: format!("{} {}", format_signed(*q), position.exit_unit),
                });
            }
            if let Some(pct) = closed_return_pct(&position, *exit_price, *realized_pnl_div) {
                stats.push(WindowStat {
                    label: "Return".to_owned(),
                    value: format_signed_percent(pct),
                });
            }
            stats.push(WindowStat {
                label: "Entry".to_owned(),
                value: format!(
                    "{} {}",
                    format_amount(position.entry_price),
                    position.entry_unit
                ),
            });
            stats.push(WindowStat {
                label: "Exit".to_owned(),
                value: format!("{} {}", format_amount(*exit_price), position.exit_unit),
            });
        }
    }

    let rates = positions.unit_div_rates.read();
    let preview_close = parse_positive_decimal(&exit_raw(), "Exit price")
        .ok()
        .map(|p| {
            let exit_each = unit_div_each_str(&position.exit_unit, divine_worth, &rates);
            let entry_each = unit_div_each_str(&position.entry_unit, divine_worth, &rates);
            compute_close_outcome(&position, p, exit_each, entry_each)
        });
    drop(rates);

    let now_utc = Utc::now();
    let is_open_pos = position.is_open();
    let entry_unit = position.entry_unit.clone();
    let exit_unit = position.exit_unit.clone();
    let sell_window = position.sell_window;
    let game = position.game;
    let sell_market_id = position.sell_market_id;
    let buy_market_id = position.buy_market_id;

    let pos_for_save = positions.clone();
    let save_edits = move || {
        let mut err_sig = edit_err;
        let entry_val = match parse_positive_decimal(&entry_raw.peek(), "Entry price") {
            Ok(v) => v,
            Err(e) => {
                err_sig.set(Some((Some("pos-edit-entry"), e)));
                focus_dom_field("pos-edit-entry");
                return;
            }
        };
        let qty_val = match parse_positive_decimal(&qty_raw.peek(), "Quantity") {
            Ok(v) => v,
            Err(e) => {
                err_sig.set(Some((Some("pos-edit-qty"), e)));
                focus_dom_field("pos-edit-qty");
                return;
            }
        };
        let target_val = match parse_optional_positive_decimal(&target_raw.peek(), "Target price") {
            Ok(v) => v,
            Err(e) => {
                err_sig.set(Some((Some("pos-edit-target"), e)));
                focus_dom_field("pos-edit-target");
                return;
            }
        };
        match pos_for_save.update_position(
            pos_id,
            PositionUpdate {
                entry_price: entry_val,
                quantity: qty_val,
                target_exit_price: target_val,
                sell_window,
                alert_enabled: alert_on,
            },
        ) {
            Ok(()) => {
                let mut e_raw = entry_raw;
                let mut q_raw = qty_raw;
                let mut t_raw = target_raw;
                e_raw.set(format_input_number(entry_val));
                q_raw.set(format_input_number(qty_val));
                t_raw.set(target_val.map_or_default(format_input_number));
                err_sig.set(None);
            }
            Err(msg) => err_sig.set(Some((None, msg.to_owned()))),
        }
    };

    let pos_for_close = positions.clone();
    let item_for_close = position.item.clone();
    let do_close = move || {
        let mut close_err_sig = close_err;
        let exit_val = match parse_positive_decimal(&exit_raw.peek(), "Exit price") {
            Ok(v) => v,
            Err(e) => {
                close_err_sig.set(Some(e));
                focus_dom_field("pos-exit-price");
                return;
            }
        };
        match pos_for_close.close_position(pos_id, exit_val, divine_worth) {
            Ok(()) => {
                close_err_sig.set(None);
                pos_for_close.emit_closed_toast(&item_for_close);
            }
            Err(msg) => {
                close_err_sig.set(Some(msg.to_owned()));
                focus_dom_field("pos-exit-price");
            }
        }
    };

    let cur_edit_err = edit_err();
    let edit_err_field = cur_edit_err.as_ref().and_then(|(f, _)| *f);
    let edit_err_text = cur_edit_err.as_ref().map(|(_, m)| m.clone());
    let entry_invalid = edit_err_field == Some("pos-edit-entry");
    let qty_invalid = edit_err_field == Some("pos-edit-qty");
    let target_invalid = edit_err_field == Some("pos-edit-target");

    let pos_for_reopen = positions.clone();
    let pos_for_remove = positions.clone();
    let pos_for_alert = positions.clone();
    let pos_for_list = positions.clone();
    let position_for_list = position.clone();

    let next_free_slot: Option<u8> = orders_handle.as_ref().and_then(|oh| {
        oh.store
            .read()
            .next_free_slot(position.game, position.realm, &position.league)
    });
    let sell_floor = (!position.is_cross_currency()).then_some(position.entry_price);
    let sell_plan = position_sell_listing_plan(
        position.quantity,
        parse_positive_decimal(&exit_raw(), "Exit price").ok(),
        sell_floor,
    );
    let list_sell_ready = match sell_plan {
        PositionSellPlan::Ready {
            pair,
            remaining_qty,
        } => Some((pair, remaining_qty)),
        _ => None,
    };

    rsx! {
        DetailPane {
            title: position.item.clone(),
            swap_key: Some(format!("pos-{pos_id}")),
            phase,
            stats,
            onclose: on_close_pane,

            // Position metadata & live status well
            div { class: "space-y-2 rounded-[5px] border border-line bg-sunken p-3",
                div { class: "flex items-center justify-between text-xs",
                    span { class: "label-sc", "Origin" }
                    span { class: "inline-flex items-center gap-1 font-medium {origin_tone(position.origin)}",
                        Glyph { kind: origin_glyph(position.origin), size: 12 }
                        "{position.origin.label()}"
                    }
                }
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Entry cost" }
                    span { class: "nums text-body",
                        "{format_clean_amount(position.quantity)} × {format_amount(position.entry_price)} {entry_unit}"
                    }
                }
                if let Some(w) = sell_window {
                    div { class: "flex items-center justify-between text-xs",
                        span { class: "text-muted", "Sell window" }
                        if mtm.as_ref().is_some_and(|m| m.sell_window_open) {
                            span { class: "inline-flex items-center gap-1 font-medium text-profit",
                                Glyph { kind: GlyphKind::Clock, size: 11 }
                                "{format_sell_window(w)} · Open"
                            }
                        } else {
                            span { class: "nums text-body", "{format_sell_window(w)}" }
                        }
                    }
                }
                if let Some(m) = &mtm
                    && is_open_pos
                    && m.target_hit
                {
                    div { class: "flex items-center justify-between text-xs",
                        span { class: "text-muted", "Target" }
                        span { class: "inline-flex items-center gap-1 font-medium text-profit",
                            Glyph { kind: GlyphKind::Check, size: 11 }
                            "Reached"
                        }
                    }
                }
                div { class: "flex items-center justify-between border-t border-line pt-2 text-xs",
                    span { class: "text-muted", "Opened" }
                    span { class: "nums text-muted", "{format_unix_age(position.opened_at, now_utc)}" }
                }
            }

            if is_open_pos {
                // Close position action well
                form {
                    class: "space-y-2.5 rounded-[5px] border border-line bg-sunken p-3",
                    novalidate: true,
                    onsubmit: move |ev| {
                        ev.prevent_default();
                        do_close();
                    },
                    div { class: "flex items-center justify-between",
                        span { class: "label-sc", "Close position" }
                        if let Some((pq, pd)) = preview_close {
                            if let Some(div) = pd {
                                SignedFigure { value: div, unit: "div".to_owned(), size: FigureSize::Cell }
                            } else if let Some(q) = pq {
                                SignedFigure { value: q, unit: exit_unit.clone(), size: FigureSize::Cell }
                            }
                        }
                    }
                    div { class: "flex items-center gap-2",
                        div { class: "relative flex-1",
                            input {
                                id: "pos-exit-price",
                                r#type: "text",
                                inputmode: "decimal",
                                class: if close_err().is_some() {
                                    "field field-error nums w-full pr-9 text-right"
                                } else {
                                    "field nums w-full pr-9 text-right"
                                },
                                aria_label: "Realized exit price per unit",
                                aria_invalid: close_err().is_some().to_string(),
                                aria_describedby: close_err().is_some().then_some("pos-close-err"),
                                value: "{exit_raw()}",
                                oninput: move |ev| {
                                    exit_raw.set(ev.value());
                                    exit_dirty.set(true);
                                    close_err.set(None);
                                },
                            }
                            span {
                                class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-xs text-muted",
                                aria_hidden: "true",
                                "{exit_unit}"
                            }
                        }
                        button {
                            r#type: "submit",
                            class: "btn-steel btn-sm shrink-0",
                            "Mark sold"
                        }
                    }
                    if let Some(oh) = orders_handle.clone()
                        && position.sell_market_id > 0
                    {
                        div { class: "flex flex-wrap items-center justify-between gap-2 border-t border-line pt-2",
                            match sell_plan {
                                PositionSellPlan::Ready { pair, remaining_qty } => rsx! {
                                    span { class: "nums text-xs text-muted",
                                        "Faustus {format_int(pair.want)} {exit_unit} : {format_int(pair.have)}"
                                        if remaining_qty > 0.0 {
                                            span { class: "ml-1.5 text-warn",
                                                "· {format_clean_amount(remaining_qty)} left"
                                            }
                                        }
                                    }
                                },
                                PositionSellPlan::TooSmall { min_items } => rsx! {
                                    span { class: "inline-flex items-center gap-1 nums text-xs text-warn",
                                        Glyph { kind: GlyphKind::Warn, size: 11 }
                                        "Too small · min {format_int(min_items)} items"
                                    }
                                },
                                PositionSellPlan::BelowOneUnit => rsx! {
                                    span { class: "text-xs text-faint",
                                        "Need at least 1 whole item"
                                    }
                                },
                                PositionSellPlan::InvalidPrice => rsx! {
                                    span { class: "text-xs text-faint", "Enter exit price" }
                                },
                            }
                            if let Some(free) = next_free_slot {
                                button {
                                    r#type: "button",
                                    class: "btn-bronze btn-sm",
                                    disabled: list_sell_ready.is_none(),
                                    title: "List this holding as a Faustus Sell order in Slot #{free}",
                                    onclick: move |_| {
                                        let Some((pair, remaining_qty)) = list_sell_ready else {
                                            return;
                                        };
                                        let origin = match position_for_list.origin {
                                            PositionOrigin::Faustus => OrderOrigin::Faustus,
                                            PositionOrigin::Swing => OrderOrigin::Swings,
                                            _ => OrderOrigin::Manual,
                                        };
                                        let input = NewOrderInput {
                                            slot: free,
                                            game: position_for_list.game,
                                            realm: position_for_list.realm,
                                            league: position_for_list.league.clone(),
                                            origin,
                                            side: OrderSide::Sell,
                                            item: position_for_list.item.clone(),
                                            item_path: None,
                                            icon: position_for_list.icon.clone(),
                                            market_id: position_for_list.sell_market_id,
                                            unit: position_for_list.exit_unit.clone(),
                                            want_qty: pair.want,
                                            have_qty: pair.have,
                                            paired_sell_market_id: None,
                                            paired_sell_unit: None,
                                            paired_sell_rate: None,
                                            alert_enabled: true,
                                        };
                                        let still_open = pos_for_list
                                            .store
                                            .read()
                                            .positions
                                            .iter()
                                            .any(|p| p.id == pos_id && p.is_open());
                                        if !still_open {
                                            close_err.set(Some("That position is no longer open.".to_owned()));
                                            return;
                                        }
                                        match oh.add_order(input) {
                                            Ok(ord_id) => {
                                                if remaining_qty > 0.0 {
                                                    if let Err(msg) = pos_for_list.update_position(
                                                        pos_id,
                                                        PositionUpdate {
                                                            entry_price: position_for_list.entry_price,
                                                            quantity: remaining_qty,
                                                            target_exit_price: position_for_list.target_exit_price,
                                                            sell_window: position_for_list.sell_window,
                                                            alert_enabled: position_for_list.alert_enabled,
                                                        },
                                                    ) {
                                                        oh.discard_order(ord_id);
                                                        close_err.set(Some(msg.to_owned()));
                                                        return;
                                                    }
                                                } else if pos_for_list.remove_position(pos_id).is_none() {
                                                    oh.discard_order(ord_id);
                                                    close_err.set(Some("That position no longer exists.".to_owned()));
                                                    return;
                                                }
                                                oh.emit_info_toast(format!(
                                                    "Listed {} in Slot #{free} ({} : {})",
                                                    position_for_list.item, pair.want, pair.have,
                                                ));
                                                if let Some(cb) = on_listed_order {
                                                    cb.call(ord_id);
                                                }
                                            }
                                            Err(msg) => close_err.set(Some(msg)),
                                        }
                                    },
                                    Glyph { kind: GlyphKind::Spread, size: 12 }
                                    span { class: "nums", "Sell on Slot #{free}" }
                                }
                            } else {
                                span { class: "nums text-xs text-faint", "Slots full (10/10)" }
                            }
                        }
                    }
                    FieldErrorBanner {
                        id: Some("pos-close-err".to_owned()),
                        error: close_err(),
                    }
                }

                // Edit position parameters (collapsed behind Edit toggle) & alert toggle
                div { class: "space-y-2.5 border-t border-line pt-3",
                    div { class: "flex items-center justify-between gap-2",
                        SwitchToggle {
                            label: "Exit alerts".to_owned(),
                            checked: alert_on,
                            title: Some("Send Orders notification when target price or sell window is reached".to_owned()),
                            onchange: move |_| {
                                let _ = pos_for_alert.toggle_alert(pos_id);
                            },
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            aria_expanded: edit_open().to_string(),
                            onclick: move |_| {
                                let next = !*edit_open.peek();
                                edit_open.set(next);
                            },
                            if edit_open() { "Close edit" } else { "Edit" }
                        }
                    }
                    if edit_open() {
                        form {
                            class: "space-y-2.5 rounded-[5px] border border-line bg-sunken p-3",
                            novalidate: true,
                            onsubmit: move |ev| {
                                ev.prevent_default();
                                if is_edit_dirty {
                                    save_edits();
                                }
                            },
                            div { class: "grid grid-cols-2 gap-2",
                                div { class: "space-y-1",
                                    label { r#for: "pos-edit-entry", class: "label-sc", "Entry ({entry_unit})" }
                                    input {
                                        id: "pos-edit-entry",
                                        r#type: "text",
                                        inputmode: "decimal",
                                        class: if entry_invalid {
                                            "field field-error nums w-full text-right"
                                        } else {
                                            "field nums w-full text-right"
                                        },
                                        aria_invalid: entry_invalid.to_string(),
                                        aria_describedby: entry_invalid.then_some("pos-edit-err"),
                                        value: "{entry_raw()}",
                                        oninput: move |ev| {
                                            entry_raw.set(ev.value());
                                            edit_err.set(None);
                                        },
                                    }
                                }
                                div { class: "space-y-1",
                                    label { r#for: "pos-edit-qty", class: "label-sc", "Qty" }
                                    input {
                                        id: "pos-edit-qty",
                                        r#type: "text",
                                        inputmode: "decimal",
                                        class: if qty_invalid {
                                            "field field-error nums w-full text-right"
                                        } else {
                                            "field nums w-full text-right"
                                        },
                                        aria_invalid: qty_invalid.to_string(),
                                        aria_describedby: qty_invalid.then_some("pos-edit-err"),
                                        value: "{qty_raw()}",
                                        oninput: move |ev| {
                                            qty_raw.set(ev.value());
                                            edit_err.set(None);
                                        },
                                    }
                                }
                            }
                            div { class: "space-y-1",
                                label { r#for: "pos-edit-target", class: "label-sc", "Target ({exit_unit})" }
                                input {
                                    id: "pos-edit-target",
                                    r#type: "text",
                                    inputmode: "decimal",
                                    class: if target_invalid {
                                        "field field-error nums w-full text-right"
                                    } else {
                                        "field nums w-full text-right"
                                    },
                                    aria_invalid: target_invalid.to_string(),
                                    aria_describedby: target_invalid.then_some("pos-edit-err"),
                                    placeholder: "None",
                                    value: "{target_raw()}",
                                    oninput: move |ev| {
                                        target_raw.set(ev.value());
                                        edit_err.set(None);
                                    },
                                }
                            }
                            div { class: "flex justify-end",
                                button {
                                    r#type: "submit",
                                    class: "btn-steel btn-sm",
                                    disabled: !is_edit_dirty,
                                    title: (!is_edit_dirty).then_some("No unsaved changes"),
                                    "Save"
                                }
                            }
                        }
                    }
                    FieldErrorBanner {
                        id: Some("pos-edit-err".to_owned()),
                        error: edit_err_text,
                    }
                }
            } else {
                div { class: "flex flex-wrap gap-2 border-t border-line pt-3",
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        onclick: move |_| {
                            let _ = pos_for_reopen.reopen_position(pos_id);
                        },
                        "Reopen position"
                    }
                }
            }

            MarketCrossLinks {
                market_id: sell_market_id,
                game,
                current_tool: ToolId::Invest,
                on_navigate,
            }
            if buy_market_id != sell_market_id {
                div { class: "flex flex-wrap gap-2",
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: move |_| on_navigate.call(MarketNavTarget {
                            tool: ToolId::Exchange,
                            market_id: Some(buy_market_id),
                        }),
                        span { "Buy market chart" }
                        Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                    }
                }
            }

            div { class: "flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3",
                LogFlipAction {
                    game: position.game,
                    league: position.league.clone(),
                    draft: FlipDraft::from_position(&position, None),
                }
                button {
                    r#type: "button",
                    class: "btn-ghost btn-sm text-muted hover:text-danger-text",
                    onclick: move |_| {
                        if let Some(removed) = pos_for_remove.remove_position(pos_id) {
                            on_removed.call(removed);
                        }
                    },
                    "Remove"
                }
            }
        }
    }
}

/// Starts a timer clearing `undo_slot` after [`DELETE_UNDO_TTL_MS`].
pub fn schedule_undo_clear(
    mut undo_slot: Signal<Option<DeletedPositionUndo>>,
    mut timer_slot: Signal<Option<Task>>,
    removed: DeletedPositionUndo,
) {
    if let Some(prev) = timer_slot.write().take() {
        prev.cancel();
    }
    undo_slot.set(Some(removed));
    let task = spawn(async move {
        tokio::time::sleep(Duration::from_millis(DELETE_UNDO_TTL_MS)).await;
        undo_slot.set(None);
    });
    timer_slot.set(Some(task));
}

#[cfg(test)]
mod tests {
    use avarum_core::Game;

    use super::*;

    fn mk_pos(id: u64, item: &str, open: bool, opened_at: i64) -> HeldPosition {
        HeldPosition {
            id,
            revision: 1,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: PositionOrigin::Dump,
            item: item.to_owned(),
            icon: None,
            buy_market_id: 1,
            sell_market_id: 1,
            entry_unit: "c".to_owned(),
            exit_unit: "c".to_owned(),
            entry_price: 50.0,
            entry_div_each: Some(0.01),
            quantity: 10.0,
            target_exit_price: Some(60.0),
            sell_window: None,
            opened_at,
            alert_enabled: true,
            last_target_alert_key: None,
            last_window_alert_key: None,
            target_was_met: false,
            window_was_open: false,
            status: if open {
                PositionStatus::Open
            } else {
                PositionStatus::Closed {
                    closed_at: opened_at + 3600,
                    exit_price: 62.0,
                    realized_pnl_quote: Some(120.0),
                    realized_pnl_div: Some(1.2),
                }
            },
        }
    }

    #[test]
    fn filter_and_sort_pins_exit_ready_positions_above_higher_pnl() {
        let a = mk_pos(1, "Alpha", true, 100);
        let b = mk_pos(2, "Beta", true, 200);
        let c = mk_pos(3, "Gamma", false, 300);
        let all = vec![&a, &b, &c];

        let mut mtms = HashMap::new();
        mtms.insert(
            1,
            PositionMarkToMarket {
                live_price: Some(60.0),
                used_traded_fallback: false,
                cost_div: Some(5.0),
                value_div: Some(6.0),
                pnl_quote: Some(100.0),
                pnl_div: Some(1.0),
                pnl_pct: Some(0.20),
                target_hit: true,
                sell_window_open: false,
                updated_at: Some(200),
            },
        );
        mtms.insert(
            2,
            PositionMarkToMarket {
                live_price: Some(58.0),
                used_traded_fallback: false,
                cost_div: Some(5.0),
                value_div: Some(8.0),
                pnl_quote: Some(300.0),
                pnl_div: Some(3.0),
                pnl_pct: Some(0.60),
                target_hit: false,
                sell_window_open: false,
                updated_at: Some(200),
            },
        );

        let open_sorted = filter_and_sort_positions(
            &all,
            &mtms,
            PositionsFilter::Open,
            "",
            PositionsSortCol::Pnl,
            SortDir::Desc,
        );
        assert_eq!(
            open_sorted.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![1, 2]
        );

        let closed_sorted = filter_and_sort_positions(
            &all,
            &mtms,
            PositionsFilter::Closed,
            "",
            PositionsSortCol::Pnl,
            SortDir::Desc,
        );
        assert_eq!(
            closed_sorted.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![3]
        );
    }

    #[test]
    fn format_input_number_preserves_small_bulk_prices_and_whole_numbers() {
        assert_eq!(format_input_number(50.0), "50");
        assert_eq!(format_input_number(0.0), "0");
        assert_eq!(format_input_number(0.00025), "0.00025");
        assert_eq!(format_input_number(0.00004), "0.00004");
        assert_eq!(format_input_number(0.000_000_5), "0.0000005");
        assert_ne!(format_input_number(1e-10), "");
        assert_ne!(format_input_number(1e-10), "0");
    }

    #[test]
    fn closed_return_pct_handles_same_and_cross_currency() {
        let same = mk_pos(1, "Alpha", false, 100);
        let pct = closed_return_pct(&same, 62.0, Some(1.2)).unwrap();
        assert!((pct - 0.24).abs() < 1e-9);

        let mut cross = mk_pos(2, "Beta", false, 100);
        cross.entry_unit = "c".to_owned();
        cross.exit_unit = "div".to_owned();
        cross.entry_price = 100.0;
        cross.entry_div_each = Some(0.005); // 0.5 div each, qty 10 -> 5 div cost
        let cross_pct = closed_return_pct(&cross, 0.60, Some(1.0)).unwrap();
        assert!((cross_pct - 0.20).abs() < 1e-9);
    }

    #[test]
    fn deleted_position_undo_scopes_and_pluralizes_labels() {
        let pos = mk_pos(1, "Veiled Chaos Orb", false, 100);
        let single = DeletedPositionUndo::Single(Box::new(pos.clone()));
        assert!(single.matches_scope(Game::Poe1, Some("Mirage")));
        assert!(!single.matches_scope(Game::Poe2, Some("Mirage")));
        assert!(!single.matches_scope(Game::Poe1, Some("Standard")));
        assert!(!single.matches_scope(Game::Poe1, None));
        assert_eq!(single.label(), "Removed Veiled Chaos Orb");

        let one_closed = DeletedPositionUndo::ClearedClosed {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            positions: vec![pos.clone()],
        };
        assert!(one_closed.matches_scope(Game::Poe1, Some("Mirage")));
        assert!(!one_closed.matches_scope(Game::Poe1, Some("Standard")));
        assert_eq!(one_closed.label(), "Cleared 1 closed position");

        let two_closed = DeletedPositionUndo::ClearedClosed {
            game: Game::Poe1,
            league: "Mirage".to_owned(),
            positions: vec![pos, mk_pos(2, "Divine Orb", false, 200)],
        };
        assert_eq!(two_closed.label(), "Cleared 2 closed positions");
    }

    #[test]
    fn position_sell_listing_plan_floors_fractions_preserves_remainder_and_flags_too_small() {
        // Invalid price -> InvalidPrice.
        assert_eq!(
            position_sell_listing_plan(10.0, None, None),
            PositionSellPlan::InvalidPrice
        );

        // Sub-unit holding (< 1.0) -> BelowOneUnit (never rounds up to 1!).
        assert_eq!(
            position_sell_listing_plan(0.8, Some(50.0), None),
            PositionSellPlan::BelowOneUnit
        );

        // Fractional holding (2.8 items @ 50 c) floors to 2 items -> 100 : 2 with 0.8 left.
        match position_sell_listing_plan(2.8, Some(50.0), Some(40.0)) {
            PositionSellPlan::Ready {
                pair,
                remaining_qty,
            } => {
                assert_eq!(pair, RatioPair { want: 100, have: 2 });
                assert!((remaining_qty - 0.8).abs() < 1e-9);
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // Partial clean-multiple fallback on coarse Divine rate (0.05 div = 1 : 20, holding 53 items):
        // lists 2 : 40 and preserves 13 remaining items!
        match position_sell_listing_plan(53.0, Some(0.05), None) {
            PositionSellPlan::Ready {
                pair,
                remaining_qty,
            } => {
                assert_eq!(pair, RatioPair { want: 2, have: 40 });
                assert!((remaining_qty - 13.0).abs() < 1e-9);
            }
            other => panic!("expected Ready with 13 left, got {other:?}"),
        }

        // Valid exit price but stack below minimum step (15 < 20 for 0.05 div) -> TooSmall.
        assert_eq!(
            position_sell_listing_plan(15.0, Some(0.05), None),
            PositionSellPlan::TooSmall { min_items: 20 }
        );
    }
}

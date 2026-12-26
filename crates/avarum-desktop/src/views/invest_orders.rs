//! Active Faustus Order Monitor tab (`Invest -> Orders`), summary strip,
//! docked slot detail/re-post/flip/edit pane, and reusable 1-click
//! `PinOrderAction` control mounted across market boards.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use avarum_core::Realm;
use avarum_core::orders::{
    ActiveOrder, MAX_FAUSTUS_SLOTS, NewOrderInput, OrderBandState, OrderEvaluation,
    OrderHistoryEntry, OrderHistoryOutcome, OrderSide, OrderUpdate, OrdersSummary,
    rate_and_quantity_from_ratio,
};
use avarum_core::pricing::DivineWorth;
use chrono::{DateTime, Utc};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::flips::FlipDraft;
use crate::format::{format_amount, format_clean_amount, format_int, format_signed_percent};
use crate::notifications::NotificationBus;
use crate::notifications::system::{clipboard_error_alert, ephemeral_info};
use crate::notifications::ui::format_relative_age;
use crate::orders::{
    OrderDraft, OrdersHandle, exact_sell_ratio_for_rate, position_draft_from_order,
};
use crate::positions::PositionsHandle;
use crate::routes::{MarketNavTarget, ToolId};
use crate::ui::faustus_ratio::parse_have_amount;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::price_check_parts::copy_to_clipboard;
use crate::ui::primitives::{
    BoardRowAction, BoardSpacerRow, DEFAULT_EXIT_MS, DetailPane, EmptyState, FieldErrorBanner,
    ItemLabel, MarketCrossLinks, PresencePhase, SortDir, SortableColHead, SwitchToggle, Tip,
    VirtualBoard, WindowStat, cmp_f64, cmp_str_ci, focus_dom_field, next_sort_state,
    use_presence_value,
};
use crate::views::ledger_pane::LogFlipAction;

const DELETE_UNDO_TTL_MS: u64 = 8_000;

/// Filter mode on `Invest -> Orders`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OrdersFilter {
    /// All active Faustus slots (`1..=10`).
    #[default]
    All,
    /// Orders needing action (`Shocked`, `Undercut`, or `LikelyFilled`).
    NeedsAction,
    /// Orders still competitively inside the live maker band.
    InBand,
    /// Persisted history of flipped, filled, moved, and cleared orders.
    History,
}

impl OrdersFilter {
    /// All filter modes in toolbar display order.
    pub const ALL: [Self; 4] = [Self::All, Self::NeedsAction, Self::InBand, Self::History];

    /// Concise display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::NeedsAction => "Needs action",
            Self::InBand => "In-band",
            Self::History => "History",
        }
    }
}

/// Sort column for `Invest -> Orders`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OrdersSortCol {
    /// Assigned Faustus slot number (`1..=10`, default).
    #[default]
    Slot,
    /// Item display name.
    Item,
    /// Resting order side (`Buy` / `Sell`).
    Side,
    /// Effective posted unit price.
    Posted,
    /// Live band status (`Shocked`, `Undercut`, `LikelyFilled`, `NoQuote`, `InBand`).
    Status,
    /// Posted timestamp.
    Age,
}

impl OrdersSortCol {
    /// Default sort direction when activating this column.
    #[must_use]
    pub const fn default_dir(self) -> SortDir {
        match self {
            Self::Slot | Self::Item | Self::Side | Self::Status => SortDir::Asc,
            Self::Posted | Self::Age => SortDir::Desc,
        }
    }
}

const fn status_glyph(state: OrderBandState) -> GlyphKind {
    match state {
        OrderBandState::InBand => GlyphKind::Check,
        OrderBandState::Undercut => GlyphKind::Warn,
        OrderBandState::LikelyFilled => GlyphKind::ArrowUp,
        OrderBandState::Shocked => GlyphKind::Shock,
        OrderBandState::NoQuote => GlyphKind::Clock,
    }
}

const fn status_tone(state: OrderBandState) -> &'static str {
    match state {
        OrderBandState::InBand => "text-profit",
        OrderBandState::Undercut => "text-warn",
        OrderBandState::LikelyFilled => "text-buy",
        OrderBandState::Shocked => "text-danger-text",
        OrderBandState::NoQuote => "text-stale",
    }
}

const fn side_tone(side: OrderSide) -> &'static str {
    match side {
        OrderSide::Buy => "text-buy",
        OrderSide::Sell => "text-sell",
    }
}

const fn outcome_tone(outcome: OrderHistoryOutcome) -> &'static str {
    match outcome {
        OrderHistoryOutcome::Flipped => "text-sell",
        OrderHistoryOutcome::Filled => "text-profit",
        OrderHistoryOutcome::MovedToPositions => "text-buy",
        OrderHistoryOutcome::Cleared => "text-muted",
    }
}

const fn outcome_glyph(outcome: OrderHistoryOutcome) -> GlyphKind {
    match outcome {
        OrderHistoryOutcome::Flipped => GlyphKind::Spread,
        OrderHistoryOutcome::Filled => GlyphKind::Check,
        OrderHistoryOutcome::MovedToPositions => GlyphKind::Pin,
        OrderHistoryOutcome::Cleared => GlyphKind::Clock,
    }
}

fn format_sell_target(
    side: OrderSide,
    unit: &str,
    paired_unit: Option<&str>,
    paired_rate: Option<f64>,
) -> Option<String> {
    if side != OrderSide::Buy {
        return None;
    }
    let exit_unit = paired_unit.unwrap_or(unit);
    if let Some(rate) = paired_rate.filter(|r| r.is_finite() && *r > 0.0) {
        return Some(format!("{} {exit_unit}", format_amount(rate)));
    }
    if let Some(u) = paired_unit
        && !u.eq_ignore_ascii_case(unit)
    {
        return Some(u.to_owned());
    }
    None
}

/// Filters archived order history entries by free-text search (newest first).
#[must_use]
pub fn filter_order_history<'a>(
    entries: &[&'a OrderHistoryEntry],
    search: &str,
) -> Vec<&'a OrderHistoryEntry> {
    let needle = search.trim().to_ascii_lowercase();
    entries
        .iter()
        .copied()
        .filter(|h| {
            needle.is_empty()
                || h.item.to_ascii_lowercase().contains(&needle)
                || h.side.label().to_ascii_lowercase().contains(&needle)
                || h.unit.to_ascii_lowercase().contains(&needle)
                || h.paired_sell_unit
                    .as_deref()
                    .is_some_and(|u| u.to_ascii_lowercase().contains(&needle))
                || h.outcome.label().to_ascii_lowercase().contains(&needle)
                || format!("#{}", h.slot).contains(&needle)
        })
        .collect()
}

/// Filters and sorts active Faustus orders for the `Orders` board.
#[must_use]
pub fn filter_and_sort_orders<'a>(
    rows: &[&'a ActiveOrder],
    evals: &HashMap<u64, OrderEvaluation>,
    filter: OrdersFilter,
    search: &str,
    sort: OrdersSortCol,
    dir: SortDir,
) -> Vec<&'a ActiveOrder> {
    let needle = search.trim().to_ascii_lowercase();
    let mut out: Vec<&'a ActiveOrder> = rows
        .iter()
        .copied()
        .filter(|o| {
            let state = evals
                .get(&o.id)
                .map_or(OrderBandState::NoQuote, |e| e.state);
            match filter {
                OrdersFilter::All | OrdersFilter::History => true,
                OrdersFilter::NeedsAction => state.needs_action(),
                OrdersFilter::InBand => state == OrderBandState::InBand,
            }
        })
        .filter(|o| {
            needle.is_empty()
                || o.item.to_ascii_lowercase().contains(&needle)
                || o.side.label().to_ascii_lowercase().contains(&needle)
                || o.unit.to_ascii_lowercase().contains(&needle)
                || format!("#{}", o.slot).contains(&needle)
        })
        .collect();

    out.sort_by(|a, b| {
        let sa = evals
            .get(&a.id)
            .map_or(OrderBandState::NoQuote, |e| e.state);
        let sb = evals
            .get(&b.id)
            .map_or(OrderBandState::NoQuote, |e| e.state);

        let ord = match sort {
            OrdersSortCol::Slot => match dir {
                SortDir::Asc => a.slot.cmp(&b.slot),
                SortDir::Desc => b.slot.cmp(&a.slot),
            },
            OrdersSortCol::Item => cmp_str_ci(&a.item, &b.item, dir),
            OrdersSortCol::Side => cmp_str_ci(a.side.label(), b.side.label(), dir),
            OrdersSortCol::Posted => cmp_f64(a.posted_rate, b.posted_rate, dir),
            OrdersSortCol::Status => match dir {
                SortDir::Asc => sa.urgency_rank().cmp(&sb.urgency_rank()),
                SortDir::Desc => sb.urgency_rank().cmp(&sa.urgency_rank()),
            },
            OrdersSortCol::Age => match dir {
                SortDir::Asc => a.posted_at.cmp(&b.posted_at),
                SortDir::Desc => b.posted_at.cmp(&a.posted_at),
            },
        };
        ord.then_with(|| a.slot.cmp(&b.slot))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

fn format_unix_age(ts: i64, now: DateTime<Utc>) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map_or_else(|| "—".to_owned(), |dt| format_relative_age(dt, now))
}

fn format_live_band(eval: Option<&OrderEvaluation>, unit: &str) -> String {
    let Some(ev) = eval else {
        return "—".to_owned();
    };
    match (ev.live_worst, ev.live_best) {
        (Some(w), Some(b)) => format!("{} – {} {unit}", format_amount(w), format_amount(b)),
        (Some(w), None) => format!("≥ {} {unit}", format_amount(w)),
        (None, Some(b)) => format!("≤ {} {unit}", format_amount(b)),
        (None, None) => ev.live_traded.map_or_else(
            || "—".to_owned(),
            |t| format!("~{} {unit}", format_amount(t)),
        ),
    }
}

fn status_metric_suffix(eval: Option<&OrderEvaluation>) -> Option<String> {
    let ev = eval?;
    match ev.state {
        OrderBandState::Shocked => ev
            .shock
            .map(|s| format!("{} {}", s.label(), format_signed_percent(s.price_change()))),
        OrderBandState::Undercut => ev.drift_pct.map(format_signed_percent),
        OrderBandState::InBand | OrderBandState::LikelyFilled | OrderBandState::NoQuote => None,
    }
}

/// Reusable 1-click inline `Pin to Slot (1-10)` control mounted inside detail panes
/// (`Invest -> Faustus`, `Spreads`, `Exchange`, `Swings`, and `Best Crafts`).
#[component]
pub fn PinOrderAction(
    draft: OrderDraft,
    #[props(default)] on_open_order: Option<EventHandler<u64>>,
    #[props(default)] on_open_orders_tab: Option<EventHandler<()>>,
) -> Element {
    let orders = use_context::<OrdersHandle>();
    let mut expanded = use_signal(|| false);
    let mut side = use_signal(|| draft.default_side);
    let mut selected_slot = use_signal(|| 1u8);
    let mut want_raw = use_signal(String::new);
    let mut have_raw = use_signal(String::new);
    let mut err_msg = use_signal(|| Option::<(Option<&'static str>, String)>::None);
    let mut last_pinned = use_signal(|| Option::<(u64, u8)>::None);
    let mut last_identity_key = use_signal(String::new);

    let identity_key = format!(
        "{}:{}:{:?}:{}:{}:{}:{}",
        draft.game,
        draft.league,
        draft.origin,
        draft.buy_market_id,
        draft.sell_market_id,
        draft.item,
        draft.sell_item.as_deref().unwrap_or("")
    );
    let orders_for_sync = orders.clone();
    use_effect(use_reactive(
        &(
            identity_key,
            draft.default_side,
            draft.game,
            draft.league.clone(),
            draft.buy_pair,
            draft.sell_pair,
        ),
        move |(id_key, default_side, g, lg, buy_pair, sell_pair)| {
            if *last_identity_key.peek() != id_key {
                last_identity_key.set(id_key);
                expanded.set(false);
                err_msg.set(None);
                last_pinned.set(None);
                side.set(default_side);
                let (w, h) = match default_side {
                    OrderSide::Buy => buy_pair,
                    OrderSide::Sell => sell_pair,
                };
                want_raw.set(w.to_string());
                have_raw.set(h.to_string());
                let next_free = orders_for_sync
                    .store
                    .peek()
                    .next_free_slot(g, Realm::Pc, &lg)
                    .unwrap_or(1);
                selected_slot.set(next_free);
            } else if !*expanded.peek() {
                // Keep closed form defaults fresh on live SSE ratio ticks without disrupting edits.
                let (w, h) = match *side.peek() {
                    OrderSide::Buy => buy_pair,
                    OrderSide::Sell => sell_pair,
                };
                want_raw.set(w.to_string());
                have_raw.set(h.to_string());
            }
        },
    ));

    let (occupied_slots, existing_order, next_free_slot): (
        HashSet<u8>,
        Option<(u64, u8)>,
        Option<u8>,
    ) = {
        let guard = orders.store.read();
        let league_orders = guard.orders_for(draft.game, Realm::Pc, &draft.league);
        let occ: HashSet<u8> = league_orders.iter().map(|o| o.slot).collect();
        let existing = league_orders
            .iter()
            .find(|o| o.market_id == draft.buy_market_id || o.market_id == draft.sell_market_id)
            .map(|o| (o.id, o.slot));
        let next = (1..=MAX_FAUSTUS_SLOTS).find(|s| !occ.contains(s));
        (occ, existing, next)
    };
    let active_pinned = last_pinned().or(existing_order);
    let cur_side = side();
    let (_, cur_unit, _, _) = draft.leg_for(cur_side);
    let cur_item_label = draft.leg_item(cur_side);
    let want_label = match cur_side {
        OrderSide::Buy => cur_item_label,
        OrderSide::Sell => cur_unit,
    };
    let have_label = match cur_side {
        OrderSide::Buy => cur_unit,
        OrderSide::Sell => cur_item_label,
    };

    let preview_rate = match (
        parse_have_amount(&want_raw()),
        parse_have_amount(&have_raw()),
    ) {
        (Ok(Some(w)), Ok(Some(h))) => rate_and_quantity_from_ratio(cur_side, w, h).map(|(r, _)| r),
        _ => None,
    };

    let draft_for_open = draft.clone();
    let draft_for_side_buy = draft.clone();
    let draft_for_side_sell = draft.clone();
    let draft_for_submit = draft.clone();
    let orders_for_submit = orders.clone();
    let orders_for_open = orders.clone();
    let orders_for_full = orders.clone();

    let mut submit_pin = move || {
        let Ok(Some(want)) = parse_have_amount(&want_raw.peek()) else {
            err_msg.set(Some((
                Some("pin-order-want"),
                "I Want must be a positive whole number.".to_owned(),
            )));
            focus_dom_field("pin-order-want");
            return;
        };
        let Ok(Some(have)) = parse_have_amount(&have_raw.peek()) else {
            err_msg.set(Some((
                Some("pin-order-have"),
                "I Have must be a positive whole number.".to_owned(),
            )));
            focus_dom_field("pin-order-have");
            return;
        };
        let slot = *selected_slot.peek();
        let chosen_side = *side.peek();
        let input = draft_for_submit.to_new_order(slot, chosen_side, want, have, true);
        let item_name = draft_for_submit.leg_item(chosen_side).to_owned();
        match orders_for_submit.add_order(input) {
            Ok(id) => {
                err_msg.set(None);
                last_pinned.set(Some((id, slot)));
                expanded.set(false);
                orders_for_submit.emit_pinned_toast(&item_name, slot, chosen_side);
            }
            Err(msg) => {
                let field_id = if msg.to_ascii_lowercase().contains("slot") {
                    Some("pin-order-slot")
                } else {
                    None
                };
                err_msg.set(Some((field_id, msg)));
                if let Some(id) = field_id {
                    focus_dom_field(id);
                }
            }
        }
    };
    let pin_err = err_msg();
    let pin_err_field = pin_err.as_ref().and_then(|(f, _)| *f);
    let pin_err_text = pin_err.as_ref().map(|(_, m)| m.clone());
    let pin_slot_invalid = pin_err_field == Some("pin-order-slot");
    let pin_want_invalid = pin_err_field == Some("pin-order-want");
    let pin_have_invalid = pin_err_field == Some("pin-order-have");

    let orders_for_quick = orders.clone();
    let draft_for_quick = draft.clone();

    rsx! {
        div { class: "space-y-2 border-t border-line pt-3",
            div { class: "flex flex-wrap items-center gap-2",
                if let Some((oid, oslot)) = active_pinned {
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        onclick: move |_| {
                            if let Some(open_cb) = on_open_order {
                                open_cb.call(oid);
                            } else {
                                orders_for_open.open_orders(Some(oid));
                            }
                        },
                        Glyph { kind: GlyphKind::Spread, size: 12 }
                        span { class: "nums", "Slot #{oslot}" }
                        Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                    }
                    if next_free_slot.is_some() {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: {
                                let d = draft_for_open.clone();
                                move |_| {
                                    let opening = !*expanded.peek();
                                    if opening {
                                        if let Some(free) = next_free_slot {
                                            selected_slot.set(free);
                                        }
                                        let (_, _, w, h) = d.leg_for(*side.peek());
                                        want_raw.set(w.to_string());
                                        have_raw.set(h.to_string());
                                        err_msg.set(None);
                                    }
                                    expanded.set(opening);
                                }
                            },
                            if expanded() { "Close" } else { "Custom" }
                        }
                    }
                } else {
                    if let Some(free) = next_free_slot {
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            title: "Track this order in Slot #{free}",
                            onclick: {
                                let oh = orders_for_quick.clone();
                                let d = draft_for_quick.clone();
                                move |_| {
                                    let chosen_side = d.default_side;
                                    match oh.pin_one_click(&d, chosen_side) {
                                        Ok((id, slot)) => {
                                            err_msg.set(None);
                                            last_pinned.set(Some((id, slot)));
                                            expanded.set(false);
                                        }
                                        Err(msg) => err_msg.set(Some((None, msg))),
                                    }
                                }
                            },
                            Glyph { kind: GlyphKind::Spread, size: 12 }
                            span { class: "nums", "Track · Slot #{free}" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                let opening = !*expanded.peek();
                                if opening {
                                    selected_slot.set(free);
                                    let (_, _, w, h) = draft_for_open.leg_for(*side.peek());
                                    want_raw.set(w.to_string());
                                    have_raw.set(h.to_string());
                                    err_msg.set(None);
                                }
                                expanded.set(opening);
                            },
                            if expanded() { "Close" } else { "Custom" }
                        }
                    } else {
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            disabled: true,
                            Glyph { kind: GlyphKind::Spread, size: 12 }
                            span { class: "nums", "Slots Full (10/10)" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: {
                                let oh_full = orders_for_full.clone();
                                move |_| {
                                    if let Some(open_tab) = on_open_orders_tab {
                                        open_tab.call(());
                                    } else {
                                        oh_full.open_orders(None);
                                    }
                                }
                            },
                            "Open Orders"
                        }
                    }
                }
            }

            if expanded() {
                div { class: "space-y-2.5 rounded-[5px] border border-line bg-sunken p-3",
                    if next_free_slot.is_none() {
                        div { class: "flex flex-wrap items-center justify-between gap-2 text-xs text-warn",
                            span { class: "inline-flex items-center gap-1.5",
                                Glyph { kind: GlyphKind::Warn, size: 12 }
                                "All {MAX_FAUSTUS_SLOTS} Faustus slots are occupied."
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    if let Some(open_tab) = on_open_orders_tab {
                                        open_tab.call(());
                                    } else {
                                        orders_for_full.open_orders(None);
                                    }
                                },
                                "Open Orders"
                            }
                        }
                    } else {
                        form {
                            class: "space-y-2.5",
                            novalidate: true,
                            onsubmit: move |ev| {
                                ev.prevent_default();
                                submit_pin();
                            },
                        div { class: "flex flex-wrap items-center justify-between gap-2",
                            div { class: "seg", role: "group", aria_label: "Order side",
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (cur_side == OrderSide::Buy).to_string(),
                                    onclick: move |_| {
                                        side.set(OrderSide::Buy);
                                        let (_, _, w, h) = draft_for_side_buy.leg_for(OrderSide::Buy);
                                        want_raw.set(w.to_string());
                                        have_raw.set(h.to_string());
                                        err_msg.set(None);
                                    },
                                    "Buy"
                                }
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (cur_side == OrderSide::Sell).to_string(),
                                    onclick: move |_| {
                                        side.set(OrderSide::Sell);
                                        let (_, _, w, h) = draft_for_side_sell.leg_for(OrderSide::Sell);
                                        want_raw.set(w.to_string());
                                        have_raw.set(h.to_string());
                                        err_msg.set(None);
                                    },
                                    "Sell"
                                }
                            }

                            div { class: "flex items-center gap-1.5",
                                label { r#for: "pin-order-slot", class: "label-sc", "Slot" }
                                div { class: "relative",
                                    select {
                                        id: "pin-order-slot",
                                        class: if pin_slot_invalid {
                                            "field field-select field-sm field-error nums"
                                        } else {
                                            "field field-select field-sm nums"
                                        },
                                        aria_label: "Faustus slot number",
                                        aria_invalid: pin_slot_invalid.to_string(),
                                        aria_describedby: pin_slot_invalid.then_some("pin-order-err"),
                                        value: "{selected_slot()}",
                                        onchange: move |ev| {
                                            if let Ok(s) = ev.value().parse::<u8>() {
                                                selected_slot.set(s);
                                                err_msg.set(None);
                                            }
                                        },
                                        for s in 1..=MAX_FAUSTUS_SLOTS {
                                            {
                                                let taken = occupied_slots.contains(&s);
                                                rsx! {
                                                    option {
                                                        value: "{s}",
                                                        selected: s == selected_slot(),
                                                        disabled: taken,
                                                        if taken { "#{s} (occupied)" } else { "#{s}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    span { class: "pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 text-faint",
                                        Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                                    }
                                }
                            }
                        }

                        div { class: "grid grid-cols-2 gap-2",
                            div { class: "space-y-1",
                                label {
                                    r#for: "pin-order-want",
                                    class: "label-sc block truncate",
                                    title: "{want_label}",
                                    "I Want ({want_label})"
                                }
                                input {
                                    id: "pin-order-want",
                                    r#type: "text",
                                    inputmode: "numeric",
                                    class: if pin_want_invalid {
                                        "field field-error nums h-8 w-full text-right text-xs"
                                    } else {
                                        "field nums h-8 w-full text-right text-xs"
                                    },
                                    aria_label: "I Want quantity",
                                    aria_invalid: pin_want_invalid.to_string(),
                                    aria_describedby: pin_want_invalid.then_some("pin-order-err"),
                                    value: "{want_raw()}",
                                    oninput: move |ev| {
                                        want_raw.set(ev.value());
                                        err_msg.set(None);
                                    },
                                    onkeydown: move |ev| {
                                        if ev.key() == Key::Escape {
                                            ev.prevent_default();
                                            ev.stop_propagation();
                                            expanded.set(false);
                                        }
                                    },
                                }
                            }
                            div { class: "space-y-1",
                                label {
                                    r#for: "pin-order-have",
                                    class: "label-sc block truncate",
                                    title: "{have_label}",
                                    "I Have ({have_label})"
                                }
                                input {
                                    id: "pin-order-have",
                                    r#type: "text",
                                    inputmode: "numeric",
                                    class: if pin_have_invalid {
                                        "field field-error nums h-8 w-full text-right text-xs"
                                    } else {
                                        "field nums h-8 w-full text-right text-xs"
                                    },
                                    aria_label: "I Have quantity",
                                    aria_invalid: pin_have_invalid.to_string(),
                                    aria_describedby: pin_have_invalid.then_some("pin-order-err"),
                                    value: "{have_raw()}",
                                    oninput: move |ev| {
                                        have_raw.set(ev.value());
                                        err_msg.set(None);
                                    },
                                    onkeydown: move |ev| {
                                        if ev.key() == Key::Escape {
                                            ev.prevent_default();
                                            ev.stop_propagation();
                                            expanded.set(false);
                                        }
                                    },
                                }
                            }
                        }

                        div { class: "flex flex-wrap items-center justify-between gap-2 pt-0.5",
                            if let Some(rate) = preview_rate {
                                span { class: "nums text-xs text-muted",
                                    "{format_amount(rate)} {cur_unit} / item"
                                }
                            } else {
                                span { class: "text-xs text-faint", "—" }
                            }
                            button {
                                r#type: "submit",
                                class: "btn-bronze btn-sm",
                                Glyph { kind: GlyphKind::Pin, size: 12 }
                                span { "Pin Slot #{selected_slot()}" }
                            }
                        }

                        FieldErrorBanner {
                            id: Some("pin-order-err".to_owned()),
                            error: pin_err_text,
                        }
                        }
                    }
                }
            }
        }
    }
}

/// Flat anodized summary strip for `Invest -> Orders` matching `SlotPlanStrip` and `PositionsSummaryStrip`.
#[component]
pub fn OrdersSummaryStrip(
    summary: OrdersSummary,
    #[props(default = 0)] history_count: usize,
    #[props(default = OrdersFilter::All)] filter: OrdersFilter,
    #[props(default)] on_clear_history: Option<EventHandler<()>>,
) -> Element {
    let border_cls = if summary.shocked > 0 {
        "border-danger-edge"
    } else if summary.needs_action() > 0 {
        "border-warn-edge"
    } else {
        "border-line"
    };

    rsx! {
        div { class: "flex shrink-0 flex-wrap items-center justify-between gap-4 rounded-[5px] border {border_cls} bg-sunken px-4 py-2.5",
            div { class: "flex flex-wrap items-center gap-6",
                div { class: "flex flex-col",
                    span { class: "label-sc", "Slots" }
                    span { class: "nums text-sm font-medium text-value",
                        "{summary.active_slots} / {MAX_FAUSTUS_SLOTS}"
                    }
                }
                div { class: "flex flex-col",
                    span { class: "label-sc", "In-band" }
                    span { class: "nums inline-flex items-center gap-1 text-sm text-profit",
                        Glyph { kind: GlyphKind::Check, size: 12 }
                        "{summary.in_band}"
                    }
                }
                div { class: "flex flex-col",
                    span { class: "label-sc", "Undercut" }
                    span {
                        class: if summary.undercut > 0 {
                            "nums inline-flex items-center gap-1 text-sm text-warn"
                        } else {
                            "nums text-sm text-muted"
                        },
                        if summary.undercut > 0 {
                            Glyph { kind: GlyphKind::Warn, size: 12 }
                        }
                        "{summary.undercut}"
                    }
                }
                div { class: "flex flex-col",
                    span { class: "label-sc", "Likely filled" }
                    span {
                        class: if summary.likely_filled > 0 {
                            "nums inline-flex items-center gap-1 text-sm text-buy"
                        } else {
                            "nums text-sm text-muted"
                        },
                        if summary.likely_filled > 0 {
                            Glyph { kind: GlyphKind::ArrowUp, size: 12 }
                        }
                        "{summary.likely_filled}"
                    }
                }
                div { class: "flex flex-col",
                    span { class: "label-sc", "Shocked" }
                    span {
                        class: if summary.shocked > 0 {
                            "nums inline-flex items-center gap-1 text-sm text-danger-text"
                        } else {
                            "nums text-sm text-muted"
                        },
                        if summary.shocked > 0 {
                            Glyph { kind: GlyphKind::Shock, size: 12 }
                        }
                        "{summary.shocked}"
                    }
                }
                if history_count > 0 {
                    div { class: "flex flex-col",
                        span { class: "label-sc", "History" }
                        span { class: "nums text-sm text-muted", "{history_count}" }
                    }
                }
            }
            div { class: "flex items-center gap-3",
                if filter == OrdersFilter::History
                    && history_count > 0
                    && let Some(on_clear) = on_clear_history
                {
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm text-muted hover:text-danger-text",
                        onclick: move |_| on_clear.call(()),
                        "Clear history"
                    }
                }
                span { class: "nums text-xs text-muted",
                    "{summary.free_slots} free"
                }
            }
        }
    }
}

/// Removed order payload held for the 8-second undo strip, tracking whether it was marked filled.
#[derive(Debug, Clone, PartialEq)]
pub struct RemovedOrderUndo {
    /// Order that was removed from the active slots store.
    pub order: ActiveOrder,
    /// `true` when removed via `"Mark filled"`, `false` when freed/cancelled.
    pub filled: bool,
}

/// Recovery banner shown when `orders.json` failed to read or parse on startup.
#[component]
pub fn OrdersLoadErrorBanner(
    error: String,
    on_retry: EventHandler<()>,
    on_start_fresh: EventHandler<()>,
) -> Element {
    rsx! {
        div {
            role: "alert",
            class: "flex shrink-0 flex-wrap items-center justify-between gap-3 rounded-[5px] border border-danger-edge bg-sunken px-4 py-2.5",
            div { class: "flex items-center gap-2 text-xs text-danger-text",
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
                    "Reset orders"
                }
            }
        }
    }
}

/// Temporary 8-second undo strip after removing, filling, or cancelling an active Faustus order.
#[component]
pub fn DeletedOrderUndoBar(
    removed: Option<RemovedOrderUndo>,
    on_undo: EventHandler<RemovedOrderUndo>,
    on_dismiss: EventHandler<()>,
) -> Element {
    let present = use_presence_value(removed, DEFAULT_EXIT_MS);
    let Some((item, phase)) = present else {
        return rsx! {};
    };
    let exiting = phase.is_exiting();
    let verb = if item.filled { "Filled" } else { "Freed" };
    let slot = item.order.slot;
    let side_lbl = item.order.side.label();
    let item_name = item.order.item.clone();
    let undo_payload = item;
    rsx! {
        div {
            class: "banner-slot shrink-0",
            style: "--banner-gap: 1rem;",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "banner-slot-inner",
                div {
                    role: if exiting { None } else { Some("status") },
                    class: "banner-reveal flex flex-wrap items-center justify-between gap-3 rounded-[5px] border border-bronze/50 bg-sunken px-4 py-2",
                    span { class: "text-xs text-body",
                        "{verb} Slot #{slot} · {side_lbl} {item_name}"
                    }
                    div { class: "flex items-center gap-2",
                        button {
                            r#type: "button",
                            disabled: exiting,
                            class: "btn-bronze btn-sm",
                            onclick: move |_| {
                                if !exiting {
                                    on_undo.call(undo_payload.clone());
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

/// Active Faustus Orders table (`Slots 1-10`) rendered inside `Invest -> Orders`.
#[component]
pub fn OrdersBoardTable(
    rows: Vec<ActiveOrder>,
    evals: HashMap<u64, OrderEvaluation>,
    summary: OrdersSummary,
    filter: OrdersFilter,
    sort: OrdersSortCol,
    dir: SortDir,
    selected_order_id: Option<u64>,
    client: Option<ApiClient>,
    vboard: VirtualBoard,
    on_sort: EventHandler<(OrdersSortCol, SortDir)>,
    on_select: EventHandler<Option<u64>>,
    on_browse_faustus: EventHandler<()>,
) -> Element {
    if rows.is_empty() {
        let (title, note, show_browse) = if summary.active_slots == 0 {
            (
                "No active Faustus orders",
                Some(
                    "Pin resting orders from Faustus, Spreads, Exchange, Swings, or Best Crafts to track Slots 1–10.",
                ),
                true,
            )
        } else {
            match filter {
                OrdersFilter::All | OrdersFilter::History => {
                    ("No active Faustus orders", None, true)
                }
                OrdersFilter::NeedsAction if summary.no_quote == 0 => {
                    ("All pinned slots are in-band", None, false)
                }
                OrdersFilter::NeedsAction => ("No orders need action", None, false),
                OrdersFilter::InBand => ("No in-band orders", None, false),
            }
        };
        return rsx! {
            EmptyState {
                title: title.to_owned(),
                note: note.map(str::to_owned),
                if show_browse {
                    button {
                        r#type: "button",
                        class: "btn-bronze",
                        onclick: move |_| on_browse_faustus.call(()),
                        "Browse Faustus"
                    }
                }
            }
        };
    }

    let now = Utc::now();
    let total_len = rows.len();

    rsx! {
        table {
            class: "board w-full",
            aria_rowcount: (total_len + 1).to_string(),
            thead {
                tr {
                    SortableColHead {
                        label: "Slot".to_owned(),
                        align_right: false,
                        active: sort == OrdersSortCol::Slot,
                        sort_dir: dir,
                        onclick: move |()| on_sort.call(next_sort_state(
                            sort,
                            dir,
                            OrdersSortCol::Slot,
                            OrdersSortCol::Slot.default_dir(),
                        )),
                    }
                    SortableColHead {
                        label: "Item".to_owned(),
                        align_right: false,
                        active: sort == OrdersSortCol::Item,
                        sort_dir: dir,
                        onclick: move |()| on_sort.call(next_sort_state(
                            sort,
                            dir,
                            OrdersSortCol::Item,
                            OrdersSortCol::Item.default_dir(),
                        )),
                    }
                    SortableColHead {
                        label: "Side".to_owned(),
                        align_right: false,
                        active: sort == OrdersSortCol::Side,
                        sort_dir: dir,
                        onclick: move |()| on_sort.call(next_sort_state(
                            sort,
                            dir,
                            OrdersSortCol::Side,
                            OrdersSortCol::Side.default_dir(),
                        )),
                    }
                    SortableColHead {
                        label: "Posted".to_owned(),
                        active: sort == OrdersSortCol::Posted,
                        sort_dir: dir,
                        onclick: move |()| on_sort.call(next_sort_state(
                            sort,
                            dir,
                            OrdersSortCol::Posted,
                            OrdersSortCol::Posted.default_dir(),
                        )),
                    }
                    th { class: "text-right", "Sell target" }
                    th { class: "board-detail text-right", "Live band" }
                    SortableColHead {
                        label: "Status".to_owned(),
                        active: sort == OrdersSortCol::Status,
                        sort_dir: dir,
                        onclick: move |()| on_sort.call(next_sort_state(
                            sort,
                            dir,
                            OrdersSortCol::Status,
                            OrdersSortCol::Status.default_dir(),
                        )),
                    }
                    SortableColHead {
                        label: "Age".to_owned(),
                        active: sort == OrdersSortCol::Age,
                        sort_dir: dir,
                        detail_col: sort != OrdersSortCol::Age,
                        onclick: move |()| on_sort.call(next_sort_state(
                            sort,
                            dir,
                            OrdersSortCol::Age,
                            OrdersSortCol::Age.default_dir(),
                        )),
                    }
                }
            }
            tbody {
                {
                    let vwin = vboard.window(total_len);
                    rsx! {
                        if vwin.top_spacer_px > 0 {
                            BoardSpacerRow { height_px: vwin.top_spacer_px }
                        }
                        for (offset, order) in rows[vwin.start..vwin.end].iter().enumerate() {
                            {
                                let row_idx = vwin.start + offset;
                                let oid = order.id;
                                let is_open = selected_order_id == Some(oid);
                                let eval = evals.get(&oid);
                                let state = eval.map_or(OrderBandState::NoQuote, |e| e.state);
                                let live_band = format_live_band(eval, &order.unit);
                                let sell_target = format_sell_target(
                                    order.side,
                                    &order.unit,
                                    order.paired_sell_unit.as_deref(),
                                    order.paired_sell_rate,
                                );
                                let suffix = status_metric_suffix(eval);
                                let age_str = format_unix_age(order.posted_at, now);
                                let age_cls = if sort == OrdersSortCol::Age {
                                    "nums text-right text-xs text-muted"
                                } else {
                                    "board-detail nums text-right text-xs text-muted"
                                };
                                rsx! {
                                    tr {
                                        id: "invest-order-row-{row_idx}",
                                        key: "{oid}",
                                        tabindex: "0",
                                        aria_rowindex: (row_idx + 2).to_string(),
                                        aria_current: is_open.then_some("true"),
                                        "data-lit": is_open.to_string(),
                                        onclick: move |_| {
                                            if selected_order_id == Some(oid) {
                                                on_select.call(None);
                                            } else {
                                                on_select.call(Some(oid));
                                            }
                                        },
                                        onkeydown: move |ev| match vboard.handle_row_keydown(
                                            &ev,
                                            row_idx,
                                            total_len,
                                            "invest-order-row",
                                        ) {
                                            Some(BoardRowAction::Activate) => {
                                                if selected_order_id == Some(oid) {
                                                    on_select.call(None);
                                                } else {
                                                    on_select.call(Some(oid));
                                                }
                                            }
                                            Some(BoardRowAction::Close) => on_select.call(None),
                                            None => {}
                                        },
                                td { class: "w-14",
                                    span { class: "nums inline-flex h-5 min-w-6 items-center justify-center rounded-[3px] border border-bronze/50 bg-bronze/15 px-1.5 text-xs font-medium text-value",
                                        "#{order.slot}"
                                    }
                                }
                                td { class: "max-w-[260px]",
                                    ItemLabel {
                                        name: order.item.clone(),
                                        icon: order.icon.clone(),
                                        client: client.clone(),
                                    }
                                }
                                td {
                                    span { class: "text-xs font-medium {side_tone(order.side)}",
                                        "{order.side.label()}"
                                    }
                                }
                                td { class: "nums text-right text-sm text-value",
                                    "{format_amount(order.posted_rate)} {order.unit}"
                                    span { class: "ml-1.5 text-xs text-muted",
                                        "({format_int(order.want_qty)}:{format_int(order.have_qty)})"
                                    }
                                }
                                td { class: "nums text-right text-xs",
                                    if let Some(target) = sell_target {
                                        span { class: "text-sell", "→ {target}" }
                                    } else {
                                        span { class: "text-faint", "—" }
                                    }
                                }
                                td { class: "board-detail nums text-right text-xs text-muted",
                                    "{live_band}"
                                }
                                td { class: "text-right",
                                    span { class: "nums inline-flex items-center justify-end gap-1 text-xs font-medium {status_tone(state)}",
                                        Glyph { kind: status_glyph(state), size: 12 }
                                        span { "{state.label()}" }
                                        if let Some(sfx) = suffix {
                                            span { class: "ml-0.5", "{sfx}" }
                                        }
                                    }
                                }
                                td { class: "{age_cls}",
                                    "{age_str}"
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
}

/// Compact exact-stack Sell ratio calculator well shared by active Buy orders
/// (`OrderDetailPane`) and archived orders (`OrderHistoryDetailPane`).
#[component]
#[allow(clippy::too_many_lines)]
fn SellPlanWell(
    input_id: String,
    title: &'static str,
    qty_label: &'static str,
    sell_unit: String,
    planned_rate: Option<f64>,
    live_rate: Option<f64>,
    live_band_low: Option<f64>,
    fallback_rate: Option<f64>,
    mut qty_raw: Signal<String>,
    mut use_live: Signal<bool>,
    action_label: String,
    #[props(default = None)] action_disabled_reason: Option<String>,
    #[props(default = None)] on_action: Option<EventHandler<(u64, u64, u64, f64)>>,
) -> Element {
    let notif_bus = use_context::<NotificationBus>();
    let mut copied = use_signal(|| false);
    let mut copy_timer = use_signal(|| Option::<Task>::None);

    use_drop(move || {
        if let Ok(mut guard) = copy_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
    });

    let has_both = planned_rate
        .zip(live_rate)
        .is_some_and(|(p, l)| p > 0.0 && ((l - p) / p).abs() > 0.005);
    let active_rate = if has_both {
        if use_live() { live_rate } else { planned_rate }
    } else {
        planned_rate.or(live_rate).or(fallback_rate)
    };

    let (parsed_qty, qty_err) = match parse_have_amount(&qty_raw()) {
        Ok(Some(n)) => (Some(n), None),
        Ok(None) => (
            None,
            Some(format!(
                "{qty_label} quantity must be a positive whole number."
            )),
        ),
        Err(e) => (None, Some(e)),
    };
    let solved = active_rate
        .zip(parsed_qty)
        .and_then(|(rate, qty)| exact_sell_ratio_for_rate(rate, qty, live_band_low));
    let scaled_pair = solved.and_then(|s| s.scaled);
    let leftover = parsed_qty
        .zip(scaled_pair)
        .and_then(|(qty, p)| qty.checked_sub(p.have))
        .filter(|&r| r > 0);
    let unavail_detail = solved.zip(parsed_qty).and_then(|(sol, qty)| {
        (!sol.executable).then(|| {
            format!(
                "No in-band sell ratio fits within {} items (need at least {}).",
                format_int(qty),
                format_int(sol.unbounded_smallest.have)
            )
        })
    });

    let err_id_input = format!("{input_id}-err");
    let err_id_banner = err_id_input.clone();
    let has_err = qty_err.is_some();
    let field_cls = if has_err {
        "field field-sm field-error flex items-center gap-1.5 w-32"
    } else {
        "field field-sm flex items-center gap-1.5 w-32"
    };
    let action_payload = scaled_pair
        .zip(parsed_qty)
        .zip(active_rate)
        .map(|((p, qty), rate)| (p.want, p.have, qty, rate));
    let can_submit =
        on_action.is_some() && action_disabled_reason.is_none() && action_payload.is_some();

    rsx! {
        div { class: "well p-3 space-y-2.5",
            div { class: "flex flex-wrap items-center justify-between gap-2",
                span { class: "label-sc text-sell", "{title}" }
                if has_both
                    && let (Some(pr), Some(lr)) = (planned_rate, live_rate)
                {
                    div { class: "seg", role: "group", aria_label: "Sell price source",
                        button {
                            r#type: "button",
                            class: "seg-btn nums text-xs",
                            aria_pressed: (!use_live()).to_string(),
                            title: "Use saved sell target ({format_amount(pr)} {sell_unit})",
                            onclick: move |_| use_live.set(false),
                            "Plan {format_amount(pr)}"
                        }
                        button {
                            r#type: "button",
                            class: "seg-btn nums text-xs",
                            aria_pressed: use_live().to_string(),
                            title: "Use current live sell price ({format_amount(lr)} {sell_unit})",
                            onclick: move |_| use_live.set(true),
                            "Live {format_amount(lr)}"
                        }
                    }
                } else if let Some(rate) = active_rate {
                    span { class: "nums text-xs text-sell",
                        "→ {format_amount(rate)} {sell_unit}"
                    }
                } else {
                    span { class: "text-xs text-faint", "Rate unavailable" }
                }
            }

            div { class: "flex flex-wrap items-center justify-between gap-2",
                div { class: "flex items-center gap-2 min-w-0",
                    label {
                        r#for: "{input_id}",
                        class: "label-sc shrink-0",
                        "{qty_label}"
                    }
                    div { class: "{field_cls}",
                        input {
                            id: "{input_id}",
                            r#type: "text",
                            inputmode: "numeric",
                            class: "nums min-w-0 flex-1 bg-transparent text-right text-xs text-value placeholder:text-faint focus:outline-none",
                            aria_label: "Actual item quantity to sell",
                            aria_invalid: has_err.to_string(),
                            aria_describedby: if has_err { Some(err_id_input) } else { None },
                            value: "{qty_raw()}",
                            oninput: move |ev| qty_raw.set(ev.value()),
                            onkeydown: move |ev| {
                                if ev.key() == Key::Enter
                                    && can_submit
                                    && let (Some(cb), Some(payload)) = (on_action, action_payload)
                                {
                                    ev.prevent_default();
                                    cb.call(payload);
                                }
                            },
                        }
                        span { class: "shrink-0 text-xs text-muted select-none", "items" }
                    }
                }

                if let Some(pair) = scaled_pair {
                    {
                        let ratio_txt = pair.format_ratio();
                        let ratio_copy = ratio_txt.clone();
                        let is_copied = copied();
                        rsx! {
                            button {
                                r#type: "button",
                                class: "inline-action-btn copy-confirm-btn h-[30px] gap-2 px-2.5",
                                "data-copied": is_copied.to_string(),
                                title: "Copy Sell ratio Want {sell_unit} : Have items ({ratio_txt})",
                                aria_label: "Copy Sell ratio {ratio_txt}",
                                onclick: move |_| {
                                    if copy_to_clipboard(&ratio_copy) {
                                        if let Some(prev) = copy_timer.write().take() {
                                            prev.cancel();
                                        }
                                        copied.set(true);
                                        let task = spawn(async move {
                                            tokio::time::sleep(Duration::from_millis(1200)).await;
                                            copied.set(false);
                                            copy_timer.set(None);
                                        });
                                        copy_timer.set(Some(task));
                                        notif_bus
                                            .sender()
                                            .emit(ephemeral_info(format!("Copied {ratio_copy}")));
                                    } else {
                                        notif_bus.sender().emit(clipboard_error_alert());
                                    }
                                },
                                span { class: "nums text-sm text-value", "{ratio_txt}" }
                                crate::ui::primitives::CopyStateGlyph {
                                    copied: is_copied,
                                    size: 12,
                                    copy_class: "text-muted".to_owned(),
                                    check_class: "text-profit".to_owned(),
                                }
                            }
                        }
                    }
                } else if let Some(detail) = unavail_detail {
                    div { class: "flex items-center gap-1 h-[30px] px-2 rounded border border-line bg-canvas text-xs text-faint",
                        Glyph { kind: GlyphKind::Warn, size: 11, class: "text-warn shrink-0".to_owned() }
                        Tip {
                            label: "Too small".to_owned(),
                            detail,
                        }
                    }
                }
            }

            if let Some(pair) = scaled_pair {
                div { class: "flex flex-wrap items-center justify-between gap-2 text-xs nums",
                    span { class: "text-muted",
                        "Want {format_int(pair.want)} {sell_unit} : Have {format_int(pair.have)} ({format_clean_amount(pair.effective_rate())} {sell_unit})"
                    }
                    if let Some(left) = leftover {
                        {
                            let total = pair.have.saturating_add(left);
                            rsx! {
                                span { class: "text-warn shrink-0",
                                    Tip {
                                        label: format!("{} left", format_int(left)),
                                        detail: format!(
                                            "{} of {} items placed; {} remain below minimum ratio step.",
                                            format_int(pair.have),
                                            format_int(total),
                                            format_int(left),
                                        ),
                                    }
                                }
                            }
                        }
                    }
                }
            }

            FieldErrorBanner {
                id: Some(err_id_banner),
                error: qty_err,
            }

            if let Some(cb) = on_action {
                div { class: "flex items-center justify-end pt-0.5",
                    button {
                        r#type: "button",
                        class: "btn-bronze btn-sm",
                        disabled: !can_submit,
                        title: action_disabled_reason.clone().unwrap_or_else(|| {
                            if action_payload.is_some() {
                                "Apply this exact Sell ratio".to_owned()
                            } else {
                                "Enter a valid item quantity to compute a Sell ratio".to_owned()
                            }
                        }),
                        onclick: move |_| {
                            if let Some(payload) = action_payload {
                                cb.call(payload);
                            }
                        },
                        Glyph { kind: GlyphKind::Spread, size: 12 }
                        span { "{action_label}" }
                    }
                }
            }
        }
    }
}

/// Docked detail pane for an active Faustus order (`Invest -> Orders`):
/// live band comparison, inline filled-quantity Sell Plan & flip, move to positions, and inline edit.
#[component]
#[allow(clippy::too_many_lines)]
pub fn OrderDetailPane(
    order: ActiveOrder,
    eval: Option<OrderEvaluation>,
    divine_worth: Option<DivineWorth>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_moved_to_position: EventHandler<u64>,
    on_removed: EventHandler<RemovedOrderUndo>,
    on_close_pane: EventHandler<()>,
) -> Element {
    let orders_handle = use_context::<OrdersHandle>();
    let positions_handle = use_context::<PositionsHandle>();
    let notif_bus = use_context::<NotificationBus>();

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let initial_filled = order.quantity.round().max(1.0) as u64;
    let mut edit_slot = use_signal(|| order.slot);
    let mut edit_side = use_signal(|| order.side);
    let mut edit_want = use_signal(|| order.want_qty.to_string());
    let mut edit_have = use_signal(|| order.have_qty.to_string());
    let mut edit_alerts = use_signal(|| order.alert_enabled);
    let mut edit_err = use_signal(|| Option::<(Option<&'static str>, String)>::None);
    let mut edit_open = use_signal(|| false);
    let mut filled_raw = use_signal(|| initial_filled.to_string());
    let mut use_live_sell = use_signal(|| false);
    let mut last_form_sync_key = use_signal(String::new);
    let mut last_alert_sync_key = use_signal(String::new);
    let mut last_order_id_for_edit = use_signal(|| order.id);
    if *last_order_id_for_edit.peek() != order.id {
        last_order_id_for_edit.set(order.id);
        edit_open.set(false);
    }

    let form_sync_key = format!(
        "{}:{}:{:?}:{}:{}",
        order.id, order.slot, order.side, order.want_qty, order.have_qty
    );
    let alert_sync_key = format!("{}:{}", order.id, order.alert_enabled);
    use_effect(use_reactive(
        &(
            form_sync_key,
            order.slot,
            order.side,
            order.want_qty,
            order.have_qty,
            initial_filled,
        ),
        move |(k, slot, side, want_qty, have_qty, def_filled)| {
            if *last_form_sync_key.peek() != k {
                last_form_sync_key.set(k);
                edit_slot.set(slot);
                edit_side.set(side);
                edit_want.set(want_qty.to_string());
                edit_have.set(have_qty.to_string());
                filled_raw.set(def_filled.to_string());
                use_live_sell.set(false);
                edit_err.set(None);
            }
        },
    ));
    use_effect(use_reactive(
        &(alert_sync_key, order.alert_enabled),
        move |(k, alert_enabled)| {
            if *last_alert_sync_key.peek() != k {
                last_alert_sync_key.set(k);
                edit_alerts.set(alert_enabled);
            }
        },
    ));

    let other_occupied: HashSet<u8> = {
        let guard = orders_handle.store.read();
        guard
            .orders_for(order.game, order.realm, &order.league)
            .into_iter()
            .filter(|o| o.id != order.id)
            .map(|o| o.slot)
            .collect()
    };

    let state = eval.map_or(OrderBandState::NoQuote, |e| e.state);
    let mut stats = vec![
        WindowStat {
            label: "Posted".to_owned(),
            value: format!("{} {}", format_amount(order.posted_rate), order.unit),
        },
        WindowStat {
            label: "Items".to_owned(),
            value: format_amount(order.quantity),
        },
        WindowStat {
            label: "Status".to_owned(),
            value: state.label().to_owned(),
        },
    ];
    if let Some(sfx) = status_metric_suffix(eval.as_ref()) {
        stats.push(WindowStat {
            label: if state == OrderBandState::Shocked {
                "Shock".to_owned()
            } else {
                "Drift".to_owned()
            },
            value: sfx,
        });
    }

    let ratio_text = format!("{} : {}", order.want_qty, order.have_qty);
    let ratio_copy = ratio_text.clone();
    let order_id = order.id;
    let game = order.game;
    let market_id = order.market_id;
    let is_buy = order.side == OrderSide::Buy;
    let suggested_rate = eval.and_then(|e| e.suggested_rate);

    let is_dirty = edit_slot() != order.slot
        || edit_side() != order.side
        || edit_want().trim() != order.want_qty.to_string()
        || edit_have().trim() != order.have_qty.to_string();

    let orders_for_save = orders_handle.clone();
    let orders_for_alert = orders_handle.clone();
    let alert_order_slot = order.slot;
    let alert_order_side = order.side;
    let alert_order_want = order.want_qty;
    let alert_order_have = order.have_qty;
    let mut save_edits = move || {
        let Ok(Some(want)) = parse_have_amount(&edit_want.peek()) else {
            edit_err.set(Some((
                Some("edit-order-want"),
                "I Want must be a positive whole number.".to_owned(),
            )));
            focus_dom_field("edit-order-want");
            return;
        };
        let Ok(Some(have)) = parse_have_amount(&edit_have.peek()) else {
            edit_err.set(Some((
                Some("edit-order-have"),
                "I Have must be a positive whole number.".to_owned(),
            )));
            focus_dom_field("edit-order-have");
            return;
        };
        match orders_for_save.update_order(
            order_id,
            OrderUpdate {
                slot: *edit_slot.peek(),
                side: *edit_side.peek(),
                want_qty: want,
                have_qty: have,
                alert_enabled: *edit_alerts.peek(),
            },
        ) {
            Ok(()) => {
                edit_err.set(None);
                orders_for_save.emit_info_toast(format!("Updated Slot #{}", *edit_slot.peek()));
            }
            Err(msg) => {
                let field_id = if msg.to_ascii_lowercase().contains("slot") {
                    Some("edit-order-slot")
                } else {
                    None
                };
                edit_err.set(Some((field_id, msg)));
                if let Some(id) = field_id {
                    focus_dom_field(id);
                }
            }
        }
    };
    let cur_edit_err = edit_err();
    let edit_err_field = cur_edit_err.as_ref().and_then(|(f, _)| *f);
    let edit_err_text = cur_edit_err.as_ref().map(|(_, m)| m.clone());
    let edit_slot_invalid = edit_err_field == Some("edit-order-slot");
    let edit_want_invalid = edit_err_field == Some("edit-order-want");
    let edit_have_invalid = edit_err_field == Some("edit-order-have");

    let orders_for_repost = orders_handle.clone();
    let repost_slot = order.slot;
    let repost_unit = order.unit.clone();
    let orders_for_flip = orders_handle.clone();
    let orders_for_move = orders_handle.clone();
    let orders_for_remove = orders_handle.clone();
    let order_for_flip = order.clone();
    let order_for_move = order.clone();

    let flip_sell_market = order.paired_sell_market_id.unwrap_or(order.market_id);
    let flip_sell_unit = order
        .paired_sell_unit
        .clone()
        .unwrap_or_else(|| order.unit.clone());
    let positive_finite = |v: Option<f64>| v.filter(|r| r.is_finite() && *r > 0.0);
    let live_sell_quote = orders_handle
        .market_quotes
        .read()
        .get(&flip_sell_market)
        .copied();
    let live_sell_rate = live_sell_quote
        .and_then(|q| positive_finite(q.best).or_else(|| positive_finite(q.traded)))
        .or_else(|| {
            (flip_sell_market == order.market_id
                && flip_sell_unit.eq_ignore_ascii_case(&order.unit))
            .then(|| {
                eval.and_then(|e| {
                    positive_finite(e.live_best).or_else(|| positive_finite(e.live_traded))
                })
            })
            .flatten()
        });
    let live_sell_band_low = live_sell_quote
        .and_then(|q| positive_finite(q.worst))
        .or_else(|| {
            (flip_sell_market == order.market_id
                && flip_sell_unit.eq_ignore_ascii_case(&order.unit))
            .then(|| eval.and_then(|e| positive_finite(e.live_worst)))
            .flatten()
        })
        .or_else(|| {
            (flip_sell_market == order.market_id
                && flip_sell_unit.eq_ignore_ascii_case(&order.unit))
            .then_some(order.posted_rate)
            .filter(|r| r.is_finite() && *r > 0.0)
        });
    let fallback_sell_rate: Option<f64> = if flip_sell_market == order.market_id
        && flip_sell_unit.eq_ignore_ascii_case(&order.unit)
    {
        Some(order.posted_rate)
    } else {
        let rates = orders_handle.unit_div_rates.read();
        let buy_div = crate::positions::unit_div_each_str(&order.unit, divine_worth, &rates);
        let sell_div = crate::positions::unit_div_each_str(&flip_sell_unit, divine_worth, &rates);
        buy_div.zip(sell_div).and_then(|(bd, sd)| {
            let converted = order.posted_rate * bd / sd;
            (converted.is_finite() && converted > 0.0).then_some(converted)
        })
    };
    let sell_target_display = format_sell_target(
        order.side,
        &order.unit,
        order.paired_sell_unit.as_deref(),
        order.paired_sell_rate,
    );

    let title = format!("#{} · {}", order.slot, order.item);

    rsx! {
        DetailPane {
            title,
            swap_key: Some(format!("order-{order_id}")),
            phase,
            stats,
            onclose: on_close_pane,

            // Live band comparison well
            div { class: "space-y-2 rounded-[5px] border border-line bg-sunken p-3",
                div { class: "flex items-center justify-between text-xs",
                    span { class: "label-sc", "Resting ratio" }
                    div { class: "flex items-center gap-2",
                        span { class: "nums font-medium text-value", "{ratio_text}" }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm h-6 px-1.5",
                            title: "Copy Faustus ratio",
                            onclick: move |_| {
                                if copy_to_clipboard(&ratio_copy) {
                                    notif_bus
                                        .sender()
                                        .emit(ephemeral_info(format!("Copied {ratio_copy}")));
                                } else {
                                    notif_bus.sender().emit(clipboard_error_alert());
                                }
                            },
                            Glyph { kind: GlyphKind::Copy, size: 11 }
                        }
                    }
                }
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Side" }
                    span { class: "font-medium {side_tone(order.side)}", "{order.side.label()} ({order.origin.label()})" }
                }
                if let Some(target_txt) = sell_target_display {
                    div { class: "flex items-center justify-between text-xs",
                        span { class: "text-muted", "Sell target" }
                        span { class: "nums font-medium text-sell", "→ {target_txt}" }
                    }
                }
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Live band" }
                    span { class: "nums text-body", "{format_live_band(eval.as_ref(), &order.unit)}" }
                }
                if let Some(traded) = eval.and_then(|e| e.live_traded) {
                    div { class: "flex items-center justify-between text-xs",
                        span { class: "text-muted", "Live traded" }
                        span { class: "nums text-body", "{format_amount(traded)} {order.unit}" }
                    }
                }
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Status" }
                    span { class: "nums inline-flex items-center gap-1 font-medium {status_tone(state)}",
                        Glyph { kind: status_glyph(state), size: 12 }
                        span { "{state.label()}" }
                        if let Some(sfx) = status_metric_suffix(eval.as_ref()) {
                            span { "{sfx}" }
                        }
                    }
                }
                if let Some(live_edge) = suggested_rate {
                    div { class: "flex flex-wrap items-center justify-between gap-2 border-t border-line pt-2",
                        span { class: "nums text-xs text-muted",
                            "Live edge: {format_amount(live_edge)} {order.unit}"
                        }
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            onclick: move |_| match orders_for_repost.repost_at_rate(order_id, live_edge) {
                                Ok(()) => {
                                    edit_err.set(None);
                                    orders_for_repost.emit_info_toast(format!(
                                        "Re-posted Slot #{repost_slot} at {} {repost_unit}",
                                        format_amount(live_edge),
                                    ));
                                }
                                Err(msg) => edit_err.set(Some((None, msg))),
                            },
                            Glyph { kind: GlyphKind::Refresh, size: 12 }
                            span { "Re-post at live" }
                        }
                    }
                }
            }

            if is_buy {
                SellPlanWell {
                    input_id: format!("order-{order_id}-filled"),
                    title: "Sell Plan",
                    qty_label: "Filled",
                    sell_unit: flip_sell_unit.clone(),
                    planned_rate: order.paired_sell_rate,
                    live_rate: live_sell_rate,
                    live_band_low: live_sell_band_low,
                    fallback_rate: fallback_sell_rate,
                    qty_raw: filled_raw,
                    use_live: use_live_sell,
                    action_label: format!("Flip Slot #{} to Sell", order.slot),
                    on_action: Some(EventHandler::new(move |(sell_want, sell_have, _filled_qty, rate)| {
                        match orders_for_flip.flip_buy_to_sell(
                            order_id,
                            sell_want,
                            sell_have,
                            flip_sell_market,
                            &flip_sell_unit,
                        ) {
                            Ok(()) => {
                                edit_err.set(None);
                                orders_for_flip.emit_info_toast(format!(
                                    "Slot #{} flipped to Sell {sell_want} : {sell_have} ({} {flip_sell_unit})",
                                    order_for_flip.slot,
                                    format_amount(rate),
                                ));
                            }
                            Err(msg) => edit_err.set(Some((None, msg))),
                        }
                    })),
                }
            }

            // Fill & lifecycle transitions
            div { class: "flex flex-wrap items-center gap-2 border-t border-line pt-3",
                if is_buy {
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        title: "Move filled inventory to Held Positions and free this Faustus slot",
                        onclick: move |_| {
                            let qty = match parse_have_amount(&filled_raw.peek()) {
                                Ok(Some(n)) => {
                                    #[allow(clippy::cast_precision_loss)]
                                    let q = n as f64;
                                    q
                                }
                                Ok(None) => {
                                    edit_err.set(Some((
                                        None,
                                        "Filled quantity must be a positive whole number."
                                            .to_owned(),
                                    )));
                                    focus_dom_field(&format!("order-{order_id}-filled"));
                                    return;
                                }
                                Err(msg) => {
                                    edit_err.set(Some((None, msg)));
                                    focus_dom_field(&format!("order-{order_id}-filled"));
                                    return;
                                }
                            };
                            let rates = orders_for_move.unit_div_rates.peek().clone();
                            let draft = position_draft_from_order(&order_for_move, divine_worth, &rates);
                            let pos = draft.clone().into_position(
                                draft.entry_price,
                                qty,
                                draft.target_exit_price,
                                true,
                                Utc::now().timestamp(),
                            );
                            match positions_handle.add_position(pos) {
                                Ok(pos_id) => {
                                    let _ = orders_for_move.remove_order_with_outcome(
                                        order_id,
                                        OrderHistoryOutcome::MovedToPositions,
                                    );
                                    orders_for_move.emit_info_toast(format!(
                                        "Moved {} to Positions (freed Slot #{})",
                                        order_for_move.item, order_for_move.slot
                                    ));
                                    on_moved_to_position.call(pos_id);
                                }
                                Err(msg) => edit_err.set(Some((None, msg.to_owned()))),
                            }
                        },
                        Glyph { kind: GlyphKind::Pin, size: 12 }
                        span { "Move to Positions" }
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        onclick: {
                            let orders_fill = orders_handle.clone();
                            move |_| {
                                if let Some(removed) = orders_fill
                                    .remove_order_with_outcome(order_id, OrderHistoryOutcome::Filled)
                                {
                                    on_removed.call(RemovedOrderUndo {
                                        order: removed,
                                        filled: true,
                                    });
                                }
                            }
                        },
                        Glyph { kind: GlyphKind::Check, size: 12 }
                        span { "Mark filled" }
                    }
                }
                LogFlipAction {
                    game: order.game,
                    league: order.league.clone(),
                    draft: FlipDraft::from_order(&order, None),
                }
            }

            // Inline order editor (collapsed behind Edit toggle)
            div { class: "space-y-2.5 border-t border-line pt-3",
                div { class: "flex flex-wrap items-center justify-between gap-2",
                    SwitchToggle {
                        label: "Alerts".to_owned(),
                        checked: edit_alerts(),
                        title: Some("Notify on undercut, shock, or likely fill".to_owned()),
                        onchange: move |v| {
                            edit_alerts.set(v);
                            if let Err(msg) = orders_for_alert.update_order(
                                order_id,
                                OrderUpdate {
                                    slot: alert_order_slot,
                                    side: alert_order_side,
                                    want_qty: alert_order_want,
                                    have_qty: alert_order_have,
                                    alert_enabled: v,
                                },
                            ) {
                                edit_alerts.set(!v);
                                edit_err.set(Some((None, msg)));
                            } else {
                                edit_err.set(None);
                            }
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
                        if edit_open() { "Close edit" } else { "Edit ratio / slot" }
                    }
                }

                if edit_open() {
                    form {
                        class: "space-y-2.5 rounded-[5px] border border-line bg-sunken p-3",
                        novalidate: true,
                        onsubmit: move |ev| {
                            ev.prevent_default();
                            if is_dirty {
                                save_edits();
                            }
                        },
                        div { class: "flex flex-wrap items-center justify-between gap-2",
                            div { class: "seg", role: "group", aria_label: "Edit order side",
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (edit_side() == OrderSide::Buy).to_string(),
                                    onclick: move |_| edit_side.set(OrderSide::Buy),
                                    "Buy"
                                }
                                button {
                                    r#type: "button",
                                    class: "seg-btn",
                                    aria_pressed: (edit_side() == OrderSide::Sell).to_string(),
                                    onclick: move |_| edit_side.set(OrderSide::Sell),
                                    "Sell"
                                }
                            }
                            div { class: "flex items-center gap-1.5",
                                label { r#for: "edit-order-slot", class: "label-sc", "Slot" }
                                div { class: "relative",
                                    select {
                                        id: "edit-order-slot",
                                        class: if edit_slot_invalid {
                                            "field field-select field-sm field-error nums"
                                        } else {
                                            "field field-select field-sm nums"
                                        },
                                        aria_label: "Assigned Faustus slot",
                                        aria_invalid: edit_slot_invalid.to_string(),
                                        aria_describedby: edit_slot_invalid.then_some("edit-order-err"),
                                        value: "{edit_slot()}",
                                        onchange: move |ev| {
                                            if let Ok(s) = ev.value().parse::<u8>() {
                                                edit_slot.set(s);
                                                edit_err.set(None);
                                            }
                                        },
                                        for s in 1..=MAX_FAUSTUS_SLOTS {
                                            {
                                                let taken = other_occupied.contains(&s);
                                                rsx! {
                                                    option {
                                                        value: "{s}",
                                                        selected: s == edit_slot(),
                                                        disabled: taken,
                                                        if taken { "#{s} (occupied)" } else { "#{s}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    span { class: "pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 text-faint",
                                        Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                                    }
                                }
                            }
                        }

                        div { class: "grid grid-cols-2 gap-2",
                            div { class: "space-y-1",
                                label { r#for: "edit-order-want", class: "label-sc block", "I Want" }
                                input {
                                    id: "edit-order-want",
                                    r#type: "text",
                                    inputmode: "numeric",
                                    class: if edit_want_invalid {
                                        "field field-error nums h-8 w-full text-right text-xs"
                                    } else {
                                        "field nums h-8 w-full text-right text-xs"
                                    },
                                    aria_invalid: edit_want_invalid.to_string(),
                                    aria_describedby: edit_want_invalid.then_some("edit-order-err"),
                                    value: "{edit_want()}",
                                    oninput: move |ev| {
                                        edit_want.set(ev.value());
                                        edit_err.set(None);
                                    },
                                }
                            }
                            div { class: "space-y-1",
                                label { r#for: "edit-order-have", class: "label-sc block", "I Have" }
                                input {
                                    id: "edit-order-have",
                                    r#type: "text",
                                    inputmode: "numeric",
                                    class: if edit_have_invalid {
                                        "field field-error nums h-8 w-full text-right text-xs"
                                    } else {
                                        "field nums h-8 w-full text-right text-xs"
                                    },
                                    aria_invalid: edit_have_invalid.to_string(),
                                    aria_describedby: edit_have_invalid.then_some("edit-order-err"),
                                    value: "{edit_have()}",
                                    oninput: move |ev| {
                                        edit_have.set(ev.value());
                                        edit_err.set(None);
                                    },
                                }
                            }
                        }

                        div { class: "flex items-center justify-between gap-2",
                            if let (Ok(Some(w)), Ok(Some(h))) = (
                                parse_have_amount(&edit_want()),
                                parse_have_amount(&edit_have()),
                            ) && let Some((preview_rate, _)) = rate_and_quantity_from_ratio(edit_side(), w, h)
                            {
                                span { class: "nums text-xs text-muted",
                                    "{format_amount(preview_rate)} {order.unit} / item"
                                }
                            } else {
                                span {}
                            }
                            button {
                                r#type: "submit",
                                class: "btn-steel btn-sm",
                                disabled: !is_dirty,
                                title: (!is_dirty).then_some("No unsaved changes"),
                                "Save"
                            }
                        }
                    }
                }

                FieldErrorBanner {
                    id: Some("edit-order-err".to_owned()),
                    error: edit_err_text,
                }
            }

            MarketCrossLinks {
                market_id,
                game,
                current_tool: ToolId::Invest,
                on_navigate,
            }

            div { class: "border-t border-line pt-3",
                button {
                    r#type: "button",
                    class: "btn-ghost btn-sm text-muted hover:text-danger-text",
                    onclick: move |_| {
                        if let Some(removed) = orders_for_remove
                            .remove_order_with_outcome(order_id, OrderHistoryOutcome::Cleared)
                        {
                            on_removed.call(RemovedOrderUndo {
                                order: removed,
                                filled: false,
                            });
                        }
                    },
                    "Free slot"
                }
            }
        }
    }
}

/// Persisted Faustus order history table rendered when `OrdersFilter::History` is active.
#[component]
pub fn OrderHistoryBoardTable(
    entries: Vec<OrderHistoryEntry>,
    selected_history_id: Option<u64>,
    client: Option<ApiClient>,
    vboard: VirtualBoard,
    on_select: EventHandler<Option<u64>>,
    on_browse_faustus: EventHandler<()>,
) -> Element {
    if entries.is_empty() {
        return rsx! {
            EmptyState {
                title: "No order history yet".to_owned(),
                note: Some("Flipped, filled, moved, and cleared Faustus orders appear here automatically.".to_owned()),
                button {
                    r#type: "button",
                    class: "btn-bronze",
                    onclick: move |_| on_browse_faustus.call(()),
                    "Browse Faustus"
                }
            }
        };
    }

    let now = Utc::now();
    let total_len = entries.len();

    rsx! {
        table {
            class: "board w-full",
            aria_rowcount: (total_len + 1).to_string(),
            thead {
                tr {
                    th { class: "text-left", "Slot" }
                    th { class: "text-left", "Item" }
                    th { class: "text-left", "Side" }
                    th { class: "text-right", "Posted" }
                    th { class: "text-right", "Sell target" }
                    th { class: "text-right", "Outcome" }
                    th { class: "board-detail text-right", "Closed" }
                }
            }
            tbody {
                {
                    let vwin = vboard.window(total_len);
                    rsx! {
                        if vwin.top_spacer_px > 0 {
                            BoardSpacerRow { height_px: vwin.top_spacer_px }
                        }
                        for (offset, entry) in entries[vwin.start..vwin.end].iter().enumerate() {
                            {
                                let row_idx = vwin.start + offset;
                                let hid = entry.id;
                                let is_open = selected_history_id == Some(hid);
                                let sell_target = format_sell_target(
                                    entry.side,
                                    &entry.unit,
                                    entry.paired_sell_unit.as_deref(),
                                    entry.paired_sell_rate,
                                );
                                let closed_str = format_unix_age(entry.closed_at, now);

                                rsx! {
                                    tr {
                                        id: "invest-order-history-row-{row_idx}",
                                        key: "hist-{hid}",
                                        tabindex: "0",
                                        aria_rowindex: (row_idx + 2).to_string(),
                                        aria_current: is_open.then_some("true"),
                                        "data-lit": is_open.to_string(),
                                        onclick: move |_| {
                                            if selected_history_id == Some(hid) {
                                                on_select.call(None);
                                            } else {
                                                on_select.call(Some(hid));
                                            }
                                        },
                                        onkeydown: move |ev| match vboard.handle_row_keydown(
                                            &ev,
                                            row_idx,
                                            total_len,
                                            "invest-order-history-row",
                                        ) {
                                            Some(BoardRowAction::Activate) => {
                                                if selected_history_id == Some(hid) {
                                                    on_select.call(None);
                                                } else {
                                                    on_select.call(Some(hid));
                                                }
                                            }
                                            Some(BoardRowAction::Close) => on_select.call(None),
                                            None => {}
                                        },
                                td { class: "w-14",
                                    span { class: "nums inline-flex h-5 min-w-6 items-center justify-center rounded-[3px] border border-line bg-sunken px-1.5 text-xs text-muted",
                                        "#{entry.slot}"
                                    }
                                }
                                td { class: "max-w-[260px]",
                                    ItemLabel {
                                        name: entry.item.clone(),
                                        icon: entry.icon.clone(),
                                        client: client.clone(),
                                    }
                                }
                                td {
                                    span { class: "text-xs font-medium {side_tone(entry.side)}",
                                        "{entry.side.label()}"
                                    }
                                }
                                td { class: "nums text-right text-sm text-value",
                                    "{format_amount(entry.posted_rate)} {entry.unit}"
                                    span { class: "ml-1.5 text-xs text-muted",
                                        "({format_int(entry.want_qty)}:{format_int(entry.have_qty)})"
                                    }
                                }
                                td { class: "nums text-right text-xs",
                                    if let Some(target) = sell_target {
                                        span { class: "text-sell", "→ {target}" }
                                    } else {
                                        span { class: "text-faint", "—" }
                                    }
                                }
                                td { class: "text-right",
                                    span { class: "nums inline-flex items-center justify-end gap-1 text-xs font-medium {outcome_tone(entry.outcome)}",
                                        Glyph { kind: outcome_glyph(entry.outcome), size: 12 }
                                        span { "{entry.outcome.label()}" }
                                    }
                                }
                                td { class: "board-detail nums text-right text-xs text-muted",
                                    "{closed_str}"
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
}

/// Docked detail pane for an archived Faustus order history entry (`Invest -> Orders -> History`),
/// showing its saved buy ratio and sell target alongside a live exact-stack Sell ratio calculator
/// and 1-click re-pin into an open Faustus slot.
#[component]
pub fn OrderHistoryDetailPane(
    entry: OrderHistoryEntry,
    divine_worth: Option<DivineWorth>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_navigate: EventHandler<MarketNavTarget>,
    on_pinned_order: EventHandler<u64>,
    on_removed: EventHandler<()>,
    on_close_pane: EventHandler<()>,
) -> Element {
    let orders_handle = use_context::<OrdersHandle>();
    let notif_bus = use_context::<NotificationBus>();

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let initial_qty = entry.quantity.round().max(1.0) as u64;
    let mut qty_raw = use_signal(|| initial_qty.to_string());
    let mut use_live = use_signal(|| false);
    let mut err_msg = use_signal(|| Option::<String>::None);
    let mut last_id = use_signal(|| entry.id);
    if *last_id.peek() != entry.id {
        last_id.set(entry.id);
        qty_raw.set(initial_qty.to_string());
        use_live.set(false);
        err_msg.set(None);
    }

    let now = Utc::now();
    let sell_market_id = entry.paired_sell_market_id.unwrap_or(entry.market_id);
    let sell_unit = entry
        .paired_sell_unit
        .clone()
        .unwrap_or_else(|| entry.unit.clone());
    let positive_finite = |v: Option<f64>| v.filter(|r| r.is_finite() && *r > 0.0);
    let live_quote = orders_handle
        .market_quotes
        .read()
        .get(&sell_market_id)
        .copied();
    let live_rate =
        live_quote.and_then(|q| positive_finite(q.best).or_else(|| positive_finite(q.traded)));
    let live_band_low = live_quote
        .and_then(|q| positive_finite(q.worst))
        .or_else(|| {
            (entry.side == OrderSide::Buy
                && sell_market_id == entry.market_id
                && sell_unit.eq_ignore_ascii_case(&entry.unit))
            .then_some(entry.posted_rate)
            .filter(|r| r.is_finite() && *r > 0.0)
        });
    let fallback_rate: Option<f64> =
        if sell_market_id == entry.market_id && sell_unit.eq_ignore_ascii_case(&entry.unit) {
            Some(entry.posted_rate)
        } else {
            let rates = orders_handle.unit_div_rates.read();
            let buy_div = crate::positions::unit_div_each_str(&entry.unit, divine_worth, &rates);
            let sell_div = crate::positions::unit_div_each_str(&sell_unit, divine_worth, &rates);
            buy_div.zip(sell_div).and_then(|(bd, sd)| {
                let converted = entry.posted_rate * bd / sd;
                (converted.is_finite() && converted > 0.0).then_some(converted)
            })
        };
    let next_free_slot =
        orders_handle
            .store
            .read()
            .next_free_slot(entry.game, entry.realm, &entry.league);
    let sell_target_display = format_sell_target(
        entry.side,
        &entry.unit,
        entry.paired_sell_unit.as_deref(),
        entry.paired_sell_rate,
    );

    let stats = vec![
        WindowStat {
            label: "Posted".to_owned(),
            value: format!("{} {}", format_amount(entry.posted_rate), entry.unit),
        },
        WindowStat {
            label: "Items".to_owned(),
            value: format_amount(entry.quantity),
        },
        WindowStat {
            label: "Outcome".to_owned(),
            value: entry.outcome.label().to_owned(),
        },
    ];
    let ratio_text = format!("{} : {}", entry.want_qty, entry.have_qty);
    let ratio_copy = ratio_text.clone();
    let entry_id = entry.id;
    let game = entry.game;
    let market_id = entry.market_id;
    let orders_for_pin = orders_handle.clone();
    let orders_for_del = orders_handle.clone();
    let entry_for_pin = entry.clone();
    let sell_unit_for_pin = sell_unit.clone();

    let (pin_label, pin_disabled_reason) = match next_free_slot {
        Some(free) => (format!("Pin Sell to Slot #{free}"), None),
        None => (
            "Slots full (10/10)".to_owned(),
            Some("All 10 Faustus slots are occupied. Free a slot first.".to_owned()),
        ),
    };

    rsx! {
        DetailPane {
            title: format!("#{} · {}", entry.slot, entry.item),
            swap_key: Some(format!("order-hist-{entry_id}")),
            phase,
            stats,
            onclose: on_close_pane,

            div { class: "space-y-2 rounded-[5px] border border-line bg-sunken p-3",
                div { class: "flex items-center justify-between text-xs",
                    span { class: "label-sc", "Recorded ratio" }
                    div { class: "flex items-center gap-2",
                        span { class: "nums font-medium text-value", "{ratio_text}" }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm h-6 px-1.5",
                            title: "Copy recorded Faustus ratio",
                            onclick: move |_| {
                                if copy_to_clipboard(&ratio_copy) {
                                    notif_bus
                                        .sender()
                                        .emit(ephemeral_info(format!("Copied {ratio_copy}")));
                                } else {
                                    notif_bus.sender().emit(clipboard_error_alert());
                                }
                            },
                            Glyph { kind: GlyphKind::Copy, size: 11 }
                        }
                    }
                }
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Side" }
                    span { class: "font-medium {side_tone(entry.side)}", "{entry.side.label()} ({entry.origin.label()})" }
                }
                if let Some(target_txt) = sell_target_display {
                    div { class: "flex items-center justify-between text-xs",
                        span { class: "text-muted", "Sell target" }
                        span { class: "nums font-medium text-sell", "→ {target_txt}" }
                    }
                }
                div { class: "flex items-center justify-between text-xs",
                    span { class: "text-muted", "Outcome" }
                    span { class: "nums inline-flex items-center gap-1 font-medium {outcome_tone(entry.outcome)}",
                        Glyph { kind: outcome_glyph(entry.outcome), size: 12 }
                        span { "{entry.outcome.label()} · {format_unix_age(entry.closed_at, now)}" }
                    }
                }
            }

            SellPlanWell {
                input_id: format!("order-hist-{entry_id}-have"),
                title: "Sell Ratio",
                qty_label: "Have",
                sell_unit: sell_unit.clone(),
                planned_rate: entry.paired_sell_rate,
                live_rate,
                live_band_low,
                fallback_rate,
                qty_raw,
                use_live,
                action_label: pin_label,
                action_disabled_reason: pin_disabled_reason,
                on_action: Some(EventHandler::new(move |(sell_want, sell_have, _qty, _rate)| {
                    let Some(free) = next_free_slot else {
                        err_msg.set(Some("All 10 Faustus slots are occupied.".to_owned()));
                        return;
                    };
                    let input = NewOrderInput {
                        slot: free,
                        game: entry_for_pin.game,
                        realm: entry_for_pin.realm,
                        league: entry_for_pin.league.clone(),
                        origin: entry_for_pin.origin,
                        side: OrderSide::Sell,
                        item: entry_for_pin.item.clone(),
                        item_path: entry_for_pin.item_path.clone(),
                        icon: entry_for_pin.icon.clone(),
                        market_id: sell_market_id,
                        unit: sell_unit_for_pin.clone(),
                        want_qty: sell_want,
                        have_qty: sell_have,
                        paired_sell_market_id: None,
                        paired_sell_unit: None,
                        paired_sell_rate: None,
                        alert_enabled: true,
                    };
                    match orders_for_pin.add_order(input) {
                        Ok(new_id) => {
                            err_msg.set(None);
                            orders_for_pin.emit_pinned_toast(&entry_for_pin.item, free, OrderSide::Sell);
                            on_pinned_order.call(new_id);
                        }
                        Err(msg) => err_msg.set(Some(msg)),
                    }
                })),
            }

            FieldErrorBanner {
                id: None,
                error: err_msg(),
            }

            MarketCrossLinks {
                market_id,
                game,
                current_tool: ToolId::Invest,
                on_navigate,
            }

            div { class: "border-t border-line pt-3",
                button {
                    r#type: "button",
                    class: "btn-ghost btn-sm text-muted hover:text-danger-text",
                    onclick: move |_| {
                        if orders_for_del.remove_history_entry(entry_id) {
                            on_removed.call(());
                        }
                    },
                    "Remove from history"
                }
            }
        }
    }
}

/// Starts a timer clearing `undo_slot` after [`DELETE_UNDO_TTL_MS`].
pub fn schedule_order_undo_clear(
    mut undo_slot: Signal<Option<RemovedOrderUndo>>,
    mut timer_slot: Signal<Option<Task>>,
    removed: RemovedOrderUndo,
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
    use avarum_core::orders::OrderOrigin;

    use super::*;

    fn mk_order(id: u64, slot: u8, item: &str) -> ActiveOrder {
        ActiveOrder {
            id,
            revision: 1,
            slot,
            game: Game::Poe1,
            realm: Realm::Pc,
            league: "Mirage".to_owned(),
            origin: OrderOrigin::Faustus,
            side: OrderSide::Buy,
            item: item.to_owned(),
            item_path: None,
            icon: None,
            market_id: i64::from(slot),
            unit: "c".to_owned(),
            want_qty: 10,
            have_qty: 100,
            posted_rate: 10.0,
            quantity: 10.0,
            paired_sell_market_id: None,
            paired_sell_unit: None,
            paired_sell_rate: None,
            posted_at: 1_700_000_000,
            alert_enabled: true,
            last_status_alert_key: None,
            last_alerted_status: None,
        }
    }

    #[test]
    fn filter_and_sort_orders_by_status_and_filter() {
        let a = mk_order(1, 1, "Alpha");
        let b = mk_order(2, 2, "Beta");
        let c = mk_order(3, 3, "Gamma");
        let all = vec![&a, &b, &c];

        let mut evals = HashMap::new();
        evals.insert(
            1,
            OrderEvaluation {
                state: OrderBandState::InBand,
                band_state: OrderBandState::InBand,
                ..OrderEvaluation::default()
            },
        );
        evals.insert(
            2,
            OrderEvaluation {
                state: OrderBandState::Undercut,
                band_state: OrderBandState::Undercut,
                drift_pct: Some(-0.05),
                ..OrderEvaluation::default()
            },
        );
        evals.insert(
            3,
            OrderEvaluation {
                state: OrderBandState::Shocked,
                band_state: OrderBandState::Undercut,
                ..OrderEvaluation::default()
            },
        );

        let needs = filter_and_sort_orders(
            &all,
            &evals,
            OrdersFilter::NeedsAction,
            "",
            OrdersSortCol::Status,
            SortDir::Asc,
        );
        assert_eq!(needs.iter().map(|o| o.id).collect::<Vec<_>>(), vec![3, 2]);

        let in_band = filter_and_sort_orders(
            &all,
            &evals,
            OrdersFilter::InBand,
            "",
            OrdersSortCol::Slot,
            SortDir::Asc,
        );
        assert_eq!(in_band.iter().map(|o| o.id).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn format_sell_target_and_history_search_match_items_units_and_outcomes() {
        assert_eq!(
            format_sell_target(OrderSide::Buy, "ex", Some("ex"), Some(245.0)),
            Some("245 ex".to_owned())
        );
        assert_eq!(
            format_sell_target(OrderSide::Buy, "ex", Some("div"), Some(0.5)),
            Some("0.50 div".to_owned())
        );
        assert_eq!(
            format_sell_target(OrderSide::Buy, "ex", Some("div"), None),
            Some("div".to_owned())
        );
        assert_eq!(
            format_sell_target(OrderSide::Sell, "ex", Some("ex"), Some(245.0)),
            None
        );

        let entry = OrderHistoryEntry {
            id: 99,
            source_order_id: 1,
            slot: 2,
            game: Game::Poe2,
            realm: Realm::Pc,
            league: "Dawn".to_owned(),
            origin: OrderOrigin::Faustus,
            side: OrderSide::Buy,
            item: "Vaal Cultivation Orb".to_owned(),
            item_path: None,
            icon: None,
            market_id: 7,
            unit: "ex".to_owned(),
            want_qty: 1,
            have_qty: 202,
            posted_rate: 202.0,
            quantity: 1.0,
            paired_sell_market_id: Some(7),
            paired_sell_unit: Some("ex".to_owned()),
            paired_sell_rate: Some(245.0),
            posted_at: 1_000,
            closed_at: 2_000,
            outcome: OrderHistoryOutcome::Flipped,
        };
        let list = vec![&entry];
        assert_eq!(filter_order_history(&list, "vaal").len(), 1);
        assert_eq!(filter_order_history(&list, "flipped").len(), 1);
        assert_eq!(filter_order_history(&list, "#2").len(), 1);
        assert_eq!(
            filter_order_history(&list, "scarab"),
            Vec::<&OrderHistoryEntry>::new()
        );
    }
}

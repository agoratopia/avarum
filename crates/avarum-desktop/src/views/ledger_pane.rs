//! Docked `DetailPane` editors and reusable 1-click `LogFlipAction` button
//! for the Realized Flip & P&L Ledger.

use avarum_core::flips::{
    FlipEntry, FlipStatus, FlipStrategy, FlipUpdate, NewFlipInput, normalize_to_div,
};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::prelude::*;

use crate::flips::{FlipDraft, FlipsHandle};
use crate::format::{format_amount, format_int, parse_decimal_input};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    DetailPane, FieldErrorBanner, FigureSize, PresencePhase, PriceFigure, SignedFigure,
    SignedPercent, WindowStat,
};

/// Formats a finite numeric value for editable text inputs without thousands commas
/// so `parse_decimal_input` always round-trips cleanly (including values `>= 1000`
/// and fractional decimals).
#[must_use]
pub fn format_input_number(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let rounded = (v * 10_000.0).round() / 10_000.0;
    let abs = rounded.abs();
    let s = if (abs - abs.round()).abs() < 1.0e-9 {
        format!("{rounded:.0}")
    } else {
        let raw = format!("{rounded:.4}");
        raw.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    if s == "-0" { "0".to_owned() } else { s }
}

/// Builds the currency unit choices for the segmented selector, appending `current_unit`
/// when an entry uses a non-standard currency (such as `"alch"` or `"Mirror of Kalandra"`).
fn unit_options_for(game: Game, current_unit: &str) -> Vec<String> {
    let base_unit = match game {
        Game::Poe1 => "c",
        Game::Poe2 => "ex",
    };
    let mut opts = vec!["div".to_owned(), base_unit.to_owned()];
    let trimmed = current_unit.trim();
    if !trimmed.is_empty() && !opts.iter().any(|u| u.eq_ignore_ascii_case(trimmed)) {
        opts.push(trimmed.to_owned());
    }
    opts
}

/// Formats a compact hold/session duration (`"12m"`, `"2h 15m"`, `"3d 4h"`).
#[must_use]
pub fn format_hold_duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return if rem_mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {rem_mins}m")
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {rem_hours}h")
    }
}

/// Reusable 1-click **"Log Flip"** button mounted in `Best Crafts`, `Price Check`,
/// `Invest -> Orders`, and `Invest -> Positions` detail panes.
#[component]
pub fn LogFlipAction(
    game: Game,
    league: String,
    draft: FlipDraft,
    #[props(default = "Log Flip".to_owned())] label: String,
    #[props(default = "btn-ghost btn-sm".to_owned())] class: String,
) -> Element {
    let flips_handle = use_context::<FlipsHandle>();
    let mut logged = use_signal(|| false);
    let mut err_msg = use_signal(|| Option::<String>::None);
    let draft_key = (
        game,
        league.clone(),
        draft.item.clone(),
        draft.strategy,
        draft.unit.clone(),
        draft.quantity.to_bits(),
        draft.cost_basis.to_bits(),
        draft.realized_exit.map(f64::to_bits),
    );
    let mut last_key = use_signal(|| draft_key.clone());
    if *last_key.peek() != draft_key {
        last_key.set(draft_key);
        logged.set(false);
        err_msg.set(None);
    }

    rsx! {
        div { class: "inline-flex items-center gap-2",
            button {
                r#type: "button",
                class: "{class}",
                disabled: logged(),
                onclick: move |_| {
                    if *logged.peek() {
                        return;
                    }
                    let live_div = draft
                        .divine_rate
                        .or_else(|| flips_handle.live_div_rate(game, &league));
                    let mut d = draft.clone();
                    d.divine_rate = live_div;
                    match flips_handle.add_flip(d.into_input(game, Realm::Pc, league.clone())) {
                        Ok(_) => {
                            logged.set(true);
                            err_msg.set(None);
                        }
                        Err(e) => {
                            err_msg.set(Some(e));
                        }
                    }
                },
                Glyph {
                    kind: if logged() { GlyphKind::Check } else { GlyphKind::Ledger },
                    size: 13,
                }
                span {
                    if logged() {
                        "Logged"
                    } else {
                        "{label}"
                    }
                }
            }
            if let Some(err) = err_msg() {
                span { class: "text-xs text-danger-text", role: "alert", "{err}" }
            }
        }
    }
}

/// Docked `DetailPane` form for manually logging a new open or closed flip
/// (optionally prefilled from a trade whisper or another board).
#[component]
pub fn NewFlipPane(
    game: Game,
    league: String,
    live_div_rate: Option<f64>,
    #[props(default = None)] initial_draft: Option<FlipDraft>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_created: EventHandler<u64>,
    on_close: EventHandler<()>,
) -> Element {
    let flips_handle = use_context::<FlipsHandle>();
    let default_unit = "div";
    let init = initial_draft.clone();
    let mut item_input = use_signal(|| init.as_ref().map_or_else(String::new, |d| d.item.clone()));
    let mut strategy = use_signal(|| init.as_ref().map_or(FlipStrategy::Manual, |d| d.strategy));
    let mut qty_input = use_signal(|| {
        init.as_ref()
            .map_or_else(|| "1".to_owned(), |d| format_input_number(d.quantity))
    });
    let mut cost_input = use_signal(|| {
        init.as_ref()
            .filter(|d| d.cost_basis > 0.0)
            .map_or_else(String::new, |d| format_input_number(d.cost_basis))
    });
    let mut exit_input = use_signal(|| {
        init.as_ref()
            .and_then(|d| d.realized_exit)
            .map_or_else(String::new, format_input_number)
    });
    let mut unit = use_signal(|| {
        init.as_ref()
            .map_or_else(|| default_unit.to_owned(), |d| d.unit.clone())
    });
    let mut gold_input = use_signal(|| {
        init.as_ref()
            .and_then(|d| d.gold_spent)
            .map_or_else(String::new, |g| g.to_string())
    });
    let mut notes_input =
        use_signal(|| init.as_ref().map_or_else(String::new, |d| d.notes.clone()));
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut last_draft = use_signal(|| initial_draft.clone());

    if *last_draft.peek() != initial_draft {
        last_draft.set(initial_draft.clone());
        item_input.set(
            initial_draft
                .as_ref()
                .map_or_else(String::new, |d| d.item.clone()),
        );
        strategy.set(
            initial_draft
                .as_ref()
                .map_or(FlipStrategy::Manual, |d| d.strategy),
        );
        qty_input.set(
            initial_draft
                .as_ref()
                .map_or_else(|| "1".to_owned(), |d| format_input_number(d.quantity)),
        );
        cost_input.set(
            initial_draft
                .as_ref()
                .filter(|d| d.cost_basis > 0.0)
                .map_or_else(String::new, |d| format_input_number(d.cost_basis)),
        );
        exit_input.set(
            initial_draft
                .as_ref()
                .and_then(|d| d.realized_exit)
                .map_or_else(String::new, format_input_number),
        );
        unit.set(
            initial_draft
                .as_ref()
                .map_or_else(|| default_unit.to_owned(), |d| d.unit.clone()),
        );
        gold_input.set(
            initial_draft
                .as_ref()
                .and_then(|d| d.gold_spent)
                .map_or_else(String::new, |g| g.to_string()),
        );
        notes_input.set(
            initial_draft
                .as_ref()
                .map_or_else(String::new, |d| d.notes.clone()),
        );
        error_msg.set(None);
    }

    let unit_choices = unit_options_for(game, &unit());

    let parsed_cost = parse_decimal_input(&cost_input())
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0);
    let parsed_exit = (!exit_input().trim().is_empty())
        .then(|| {
            parse_decimal_input(&exit_input())
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
        })
        .flatten();
    let preview_net = parsed_cost.zip(parsed_exit).map(|(c, e)| e - c);
    let preview_roi = parsed_cost
        .zip(preview_net)
        .and_then(|(c, n)| (c > 0.0).then_some(n / c));

    let mut submit = {
        let flips = flips_handle.clone();
        let lg = league.clone();
        move || {
            let item = item_input().trim().to_owned();
            if item.is_empty() {
                error_msg.set(Some("Enter an item name.".to_owned()));
                return;
            }
            let Some(qty) = parse_decimal_input(&qty_input())
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0)
            else {
                error_msg.set(Some("Quantity must be greater than zero.".to_owned()));
                return;
            };
            let Some(cost) = parse_decimal_input(&cost_input())
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
            else {
                error_msg.set(Some("Cost basis must be zero or positive.".to_owned()));
                return;
            };
            let exit_raw = exit_input();
            let realized_exit = if exit_raw.trim().is_empty() {
                None
            } else {
                let Some(ex) = parse_decimal_input(&exit_raw)
                    .ok()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                else {
                    error_msg.set(Some("Realized exit must be zero or positive.".to_owned()));
                    return;
                };
                Some(ex)
            };
            let gold_raw = gold_input();
            let gold_spent = if gold_raw.trim().is_empty() {
                None
            } else {
                let cleaned = gold_raw.trim().replace([',', '_'], "");
                let Ok(g) = cleaned.parse::<u64>() else {
                    error_msg.set(Some("Gold spent must be a whole number.".to_owned()));
                    return;
                };
                Some(g)
            };

            let input = NewFlipInput {
                game,
                realm: Realm::Pc,
                league: lg.clone(),
                strategy: strategy(),
                item,
                quantity: qty,
                cost_basis: cost,
                unit: unit(),
                divine_rate: live_div_rate,
                gold_spent,
                realized_exit,
                notes: notes_input(),
            };
            match flips.add_flip(input) {
                Ok(id) => {
                    error_msg.set(None);
                    on_created.call(id);
                }
                Err(e) => error_msg.set(Some(e)),
            }
        }
    };

    rsx! {
        DetailPane {
            title: "Log Flip".to_owned(),
            swap_key: Some("new-flip".to_owned()),
            phase,
            stats: Vec::new(),
            onclose: on_close,

            FieldErrorBanner { error: error_msg() }

            div { class: "space-y-3",
                div { class: "space-y-1",
                    label { r#for: "new-flip-item", class: "label-sc block", "Item" }
                    input {
                        id: "new-flip-item",
                        r#type: "text",
                        class: "field w-full",
                        placeholder: "Hinekora's Lock, Awakened Multistrike…",
                        value: "{item_input}",
                        oninput: move |ev| item_input.set(ev.value()),
                    }
                }

                div { class: "grid grid-cols-2 gap-2.5",
                    div { class: "space-y-1",
                        label { r#for: "new-flip-strategy", class: "label-sc block", "Strategy" }
                        select {
                            id: "new-flip-strategy",
                            class: "field w-full",
                            value: "{strategy().as_str()}",
                            onchange: move |ev| {
                                let v = ev.value();
                                if let Some(s) = FlipStrategy::ALL.into_iter().find(|s| s.as_str() == v) {
                                    strategy.set(s);
                                }
                            },
                            for s in FlipStrategy::ALL {
                                option { value: "{s.as_str()}", "{s.label()}" }
                            }
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "new-flip-unit", class: "label-sc block", "Unit" }
                        div { class: "seg w-full", role: "group", aria_label: "Currency unit",
                            for u in unit_choices.clone() {
                                {
                                    let active = unit().eq_ignore_ascii_case(&u);
                                    let u_click = u.clone();
                                    rsx! {
                                        button {
                                            key: "{u}",
                                            r#type: "button",
                                            class: "seg-btn flex-1",
                                            aria_pressed: active.to_string(),
                                            onclick: move |_| unit.set(u_click.clone()),
                                            "{u}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                div { class: "grid grid-cols-3 gap-2.5",
                    div { class: "space-y-1",
                        label { r#for: "new-flip-qty", class: "label-sc block", "Qty" }
                        input {
                            id: "new-flip-qty",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            value: "{qty_input}",
                            oninput: move |ev| qty_input.set(ev.value()),
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "new-flip-cost", class: "label-sc block", "Total Cost" }
                        input {
                            id: "new-flip-cost",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            placeholder: "0",
                            value: "{cost_input}",
                            oninput: move |ev| cost_input.set(ev.value()),
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "new-flip-exit", class: "label-sc block", "Exit (opt)" }
                        input {
                            id: "new-flip-exit",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            placeholder: "Open",
                            value: "{exit_input}",
                            oninput: move |ev| exit_input.set(ev.value()),
                        }
                    }
                }

                div { class: "grid grid-cols-2 gap-2.5",
                    div { class: "space-y-1",
                        label { r#for: "new-flip-gold", class: "label-sc block", "Gold (opt)" }
                        input {
                            id: "new-flip-gold",
                            r#type: "text",
                            inputmode: "numeric",
                            class: "field nums w-full",
                            placeholder: "0",
                            value: "{gold_input}",
                            oninput: move |ev| gold_input.set(ev.value()),
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "new-flip-notes", class: "label-sc block", "Notes" }
                        input {
                            id: "new-flip-notes",
                            r#type: "text",
                            class: "field w-full",
                            placeholder: "Optional note",
                            value: "{notes_input}",
                            oninput: move |ev| notes_input.set(ev.value()),
                        }
                    }
                }

                if let Some(net) = preview_net {
                    div { class: "step-neutral flex items-center justify-between px-3 py-2",
                        span { class: "label-sc", "Realized Preview" }
                        div { class: "flex items-center gap-2.5",
                            SignedFigure { value: net, unit: unit() }
                            if let Some(roi) = preview_roi {
                                SignedPercent { ratio: roi }
                            }
                        }
                    }
                }

                div { class: "flex items-center gap-2 pt-1",
                    button {
                        r#type: "button",
                        class: "btn-bronze flex-1",
                        onclick: move |_| submit(),
                        Glyph { kind: GlyphKind::Check, size: 13 }
                        span { "Save Flip" }
                    }
                    button {
                        r#type: "button",
                        class: "btn-ghost",
                        onclick: move |_| on_close.call(()),
                        "Cancel"
                    }
                }
            }
        }
    }
}

/// Docked `DetailPane` for inspecting, closing, editing, reopening, or removing a [`FlipEntry`].
#[component]
pub fn FlipDetailPane(
    entry: FlipEntry,
    live_div_rate: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_removed: EventHandler<FlipEntry>,
    on_close: EventHandler<()>,
) -> Element {
    let flips_handle = use_context::<FlipsHandle>();
    let entry_id = entry.id;
    let now_secs = Utc::now().timestamp();

    let mut close_exit_input = use_signal(String::new);
    let mut close_gold_input = use_signal(String::new);
    let mut edit_item = use_signal(|| entry.item.clone());
    let mut edit_strategy = use_signal(|| entry.strategy);
    let mut edit_qty = use_signal(|| format_input_number(entry.quantity));
    let mut edit_cost = use_signal(|| format_input_number(entry.cost_basis));
    let mut edit_unit = use_signal(|| entry.unit.clone());
    let mut edit_gold = use_signal(|| entry.gold_spent.map_or_else(String::new, |g| g.to_string()));
    let mut edit_notes = use_signal(|| entry.notes.clone());
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut saved_flash = use_signal(|| false);
    let mut last_entry_id = use_signal(|| entry_id);

    if *last_entry_id.peek() != entry_id {
        last_entry_id.set(entry_id);
        close_exit_input.set(String::new());
        close_gold_input.set(String::new());
        edit_item.set(entry.item.clone());
        edit_strategy.set(entry.strategy);
        edit_qty.set(format_input_number(entry.quantity));
        edit_cost.set(format_input_number(entry.cost_basis));
        edit_unit.set(entry.unit.clone());
        edit_gold.set(entry.gold_spent.map_or_else(String::new, |g| g.to_string()));
        edit_notes.set(entry.notes.clone());
        error_msg.set(None);
        saved_flash.set(false);
    }

    let close_div_rate = live_div_rate.or(entry.divine_rate);
    let edit_div_rate = entry.divine_rate.or(live_div_rate);
    let hold_str = format_hold_duration(entry.hold_duration_secs(now_secs));
    let stats = vec![
        WindowStat {
            label: "Strategy".to_owned(),
            value: entry.strategy.label().to_owned(),
        },
        WindowStat {
            label: if entry.is_open() { "Open" } else { "Hold" }.to_owned(),
            value: hold_str,
        },
    ];

    let close_preview_net = parse_decimal_input(&close_exit_input())
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|ex| ex - entry.cost_basis);
    let close_preview_roi =
        close_preview_net.and_then(|n| (entry.cost_basis > 0.0).then_some(n / entry.cost_basis));

    let edit_unit_choices = unit_options_for(entry.game, &entry.unit);

    let dirty = edit_item().trim() != entry.item
        || edit_strategy() != entry.strategy
        || edit_qty().trim() != format_input_number(entry.quantity)
        || edit_cost().trim() != format_input_number(entry.cost_basis)
        || edit_unit().trim() != entry.unit
        || edit_gold().trim() != entry.gold_spent.map_or_else(String::new, |g| g.to_string())
        || edit_notes().trim() != entry.notes;

    rsx! {
        DetailPane {
            title: entry.item.clone(),
            swap_key: Some(format!("flip-{entry_id}")),
            phase,
            stats,
            onclose: on_close,

            FieldErrorBanner { error: error_msg() }

            // Glance figure: Net P&L when closed, Open Cost when open
            section { class: "space-y-3",
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    if let Some(net) = entry.net_pnl_unit() {
                        span { class: "label-sc", "Realized P&L" }
                        SignedFigure {
                            value: net,
                            unit: entry.unit.clone(),
                            size: FigureSize::Glance,
                        }
                    } else {
                        span { class: "label-sc", "Deployed Cost" }
                        PriceFigure {
                            value: entry.cost_basis,
                            unit: entry.unit.clone(),
                            size: FigureSize::Glance,
                        }
                    }
                }

                div { class: "grid grid-cols-2 gap-2.5",
                    div { class: "step-buy px-3 py-2.5 space-y-1",
                        span { class: "label-sc block text-buy", "Cost Basis" }
                        PriceFigure {
                            value: entry.cost_basis,
                            unit: entry.unit.clone(),
                            size: FigureSize::Base,
                        }
                    }
                    div { class: "step-sell px-3 py-2.5 space-y-1",
                        span { class: "label-sc block text-sell", "Realized Exit" }
                        if let Some(exit) = entry.realized_exit() {
                            PriceFigure {
                                value: exit,
                                unit: entry.unit.clone(),
                                size: FigureSize::Base,
                            }
                        } else {
                            span { class: "nums text-sm text-faint", "Open" }
                        }
                    }
                }

                if let FlipStatus::Closed { .. } = entry.status {
                    div { class: "grid grid-cols-2 gap-2.5",
                        div { class: "step-neutral px-3 py-2 flex items-center justify-between",
                            span { class: "label-sc", "ROI" }
                            if let Some(roi) = entry.roi_ratio() {
                                SignedPercent { ratio: roi }
                            } else {
                                span { class: "nums text-xs text-faint", "—" }
                            }
                        }
                        div { class: "step-neutral px-3 py-2 flex items-center justify-between",
                            span { class: "label-sc", "Div Net" }
                            if let Some(div_net) = entry.net_pnl_div().or_else(|| {
                                entry.net_pnl_unit().and_then(|n| {
                                    normalize_to_div(entry.game, n, &entry.unit, edit_div_rate)
                                })
                            }) {
                                SignedFigure { value: div_net, unit: "div".to_owned() }
                            } else {
                                span { class: "nums text-xs text-faint", "—" }
                            }
                        }
                    }
                }
            }

            // Close Flip section (when Open) or Reopen action (when Closed)
            if entry.is_open() {
                section { class: "well p-3 space-y-2.5",
                    h3 { class: "label-sc", "Close Flip" }
                    div { class: "grid grid-cols-2 gap-2",
                        div { class: "space-y-1",
                            label { r#for: "close-flip-exit", class: "label-sc block",
                                "Total Exit ({entry.unit})"
                            }
                            input {
                                id: "close-flip-exit",
                                r#type: "text",
                                inputmode: "decimal",
                                class: "field nums w-full",
                                placeholder: "{format_amount(entry.cost_basis)}",
                                value: "{close_exit_input}",
                                oninput: move |ev| close_exit_input.set(ev.value()),
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "close-flip-gold", class: "label-sc block", "Extra Gold" }
                            input {
                                id: "close-flip-gold",
                                r#type: "text",
                                inputmode: "numeric",
                                class: "field nums w-full",
                                placeholder: "0",
                                value: "{close_gold_input}",
                                oninput: move |ev| close_gold_input.set(ev.value()),
                            }
                        }
                    }
                    if let Some(net) = close_preview_net {
                        div { class: "flex items-center justify-between text-xs pt-0.5",
                            span { class: "text-muted", "Preview" }
                            div { class: "flex items-center gap-2",
                                SignedFigure { value: net, unit: entry.unit.clone() }
                                if let Some(roi) = close_preview_roi {
                                    SignedPercent { ratio: roi }
                                }
                            }
                        }
                    }
                    button {
                        r#type: "button",
                        class: "btn-bronze w-full",
                        onclick: {
                            let flips = flips_handle.clone();
                            move |_| {
                                let Some(exit) = parse_decimal_input(&close_exit_input())
                                    .ok()
                                    .filter(|v| v.is_finite() && *v >= 0.0)
                                else {
                                    error_msg.set(Some("Enter a valid realized exit price.".to_owned()));
                                    return;
                                };
                                let extra_gold = if close_gold_input().trim().is_empty() {
                                    None
                                } else {
                                    let cleaned = close_gold_input().trim().replace([',', '_'], "");
                                    let Ok(g) = cleaned.parse::<u64>() else {
                                        error_msg.set(Some("Extra gold must be a whole number.".to_owned()));
                                        return;
                                    };
                                    Some(g)
                                };
                                match flips.close_flip(entry_id, exit, close_div_rate, extra_gold) {
                                    Ok(()) => {
                                        close_exit_input.set(String::new());
                                        close_gold_input.set(String::new());
                                        error_msg.set(None);
                                    }
                                    Err(e) => error_msg.set(Some(e)),
                                }
                            }
                        },
                        Glyph { kind: GlyphKind::Check, size: 13 }
                        span { "Close & Record P&L" }
                    }
                }
            } else {
                div { class: "flex items-center gap-2",
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        onclick: {
                            let flips = flips_handle.clone();
                            move |_| {
                                flips.reopen_flip(entry_id);
                            }
                        },
                        "Reopen"
                    }
                    if let Some(gold) = entry.gold_spent {
                        span { class: "nums text-xs text-muted ml-auto",
                            "{format_int(gold)} g spent"
                        }
                    }
                }
            }

            // Inline Edit Form
            section { class: "space-y-2.5 border-t border-line pt-3",
                h3 { class: "label-sc", "Edit Entry" }
                div { class: "space-y-1",
                    label { r#for: "edit-flip-item", class: "label-sc block", "Item" }
                    input {
                        id: "edit-flip-item",
                        r#type: "text",
                        class: "field w-full",
                        value: "{edit_item}",
                        oninput: move |ev| {
                            edit_item.set(ev.value());
                            saved_flash.set(false);
                        },
                    }
                }
                div { class: "grid grid-cols-2 gap-2",
                    div { class: "space-y-1",
                        label { r#for: "edit-flip-strategy", class: "label-sc block", "Strategy" }
                        select {
                            id: "edit-flip-strategy",
                            class: "field w-full",
                            value: "{edit_strategy().as_str()}",
                            onchange: move |ev| {
                                let v = ev.value();
                                if let Some(s) = FlipStrategy::ALL.into_iter().find(|s| s.as_str() == v) {
                                    edit_strategy.set(s);
                                    saved_flash.set(false);
                                }
                            },
                            for s in FlipStrategy::ALL {
                                option { value: "{s.as_str()}", "{s.label()}" }
                            }
                        }
                    }
                    div { class: "space-y-1",
                        label { class: "label-sc block", "Unit" }
                        div { class: "seg w-full", role: "group", aria_label: "Edit currency unit",
                            for u in edit_unit_choices.clone() {
                                {
                                    let active = edit_unit().eq_ignore_ascii_case(&u);
                                    let u_click = u.clone();
                                    rsx! {
                                        button {
                                            key: "{u}",
                                            r#type: "button",
                                            class: "seg-btn flex-1",
                                            aria_pressed: active.to_string(),
                                            onclick: move |_| {
                                                edit_unit.set(u_click.clone());
                                                saved_flash.set(false);
                                            },
                                            "{u}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "grid grid-cols-3 gap-2",
                    div { class: "space-y-1",
                        label { r#for: "edit-flip-qty", class: "label-sc block", "Qty" }
                        input {
                            id: "edit-flip-qty",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            value: "{edit_qty}",
                            oninput: move |ev| {
                                edit_qty.set(ev.value());
                                saved_flash.set(false);
                            },
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "edit-flip-cost", class: "label-sc block", "Cost" }
                        input {
                            id: "edit-flip-cost",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            value: "{edit_cost}",
                            oninput: move |ev| {
                                edit_cost.set(ev.value());
                                saved_flash.set(false);
                            },
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "edit-flip-gold", class: "label-sc block", "Gold" }
                        input {
                            id: "edit-flip-gold",
                            r#type: "text",
                            inputmode: "numeric",
                            class: "field nums w-full",
                            value: "{edit_gold}",
                            oninput: move |ev| {
                                edit_gold.set(ev.value());
                                saved_flash.set(false);
                            },
                        }
                    }
                }
                div { class: "space-y-1",
                    label { r#for: "edit-flip-notes", class: "label-sc block", "Notes" }
                    input {
                        id: "edit-flip-notes",
                        r#type: "text",
                        class: "field w-full",
                        value: "{edit_notes}",
                        oninput: move |ev| {
                            edit_notes.set(ev.value());
                            saved_flash.set(false);
                        },
                    }
                }

                div { class: "flex items-center justify-between gap-2 pt-1",
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        disabled: !dirty,
                        title: (!dirty).then_some("No unsaved changes"),
                        onclick: {
                            let flips = flips_handle.clone();
                            move |_| {
                                let Some(qty) = parse_decimal_input(&edit_qty())
                                    .ok()
                                    .filter(|v| v.is_finite() && *v > 0.0)
                                else {
                                    error_msg.set(Some("Quantity must be greater than zero.".to_owned()));
                                    return;
                                };
                                let Some(cost) = parse_decimal_input(&edit_cost())
                                    .ok()
                                    .filter(|v| v.is_finite() && *v >= 0.0)
                                else {
                                    error_msg.set(Some("Cost basis must be zero or positive.".to_owned()));
                                    return;
                                };
                                let gold = if edit_gold().trim().is_empty() {
                                    None
                                } else {
                                    let cleaned = edit_gold().trim().replace([',', '_'], "");
                                    let Ok(g) = cleaned.parse::<u64>() else {
                                        error_msg.set(Some("Gold spent must be a whole number.".to_owned()));
                                        return;
                                    };
                                    Some(g)
                                };
                                match flips.update_flip(
                                    entry_id,
                                    &FlipUpdate {
                                        strategy: edit_strategy(),
                                        item: edit_item(),
                                        quantity: qty,
                                        cost_basis: cost,
                                        unit: edit_unit(),
                                        divine_rate: edit_div_rate,
                                        gold_spent: gold,
                                        notes: edit_notes(),
                                    },
                                ) {
                                    Ok(()) => {
                                        error_msg.set(None);
                                        saved_flash.set(true);
                                    }
                                    Err(e) => error_msg.set(Some(e)),
                                }
                            }
                        },
                        if saved_flash() { "Saved" } else { "Save Changes" }
                    }
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm text-danger-text",
                        onclick: {
                            let flips = flips_handle.clone();
                            move |_| {
                                if let Some(removed) = flips.remove_flip(entry_id) {
                                    on_removed.call(removed);
                                }
                            }
                        },
                        "Delete"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_input_number_round_trips_large_and_fractional_values() {
        for &val in &[0.0, 1.0, 12.34, 123.45, 1_500.0, 12_345.678_9] {
            let formatted = format_input_number(val);
            assert!(
                !formatted.contains(','),
                "formatted input `{formatted}` must not contain thousands commas"
            );
            let parsed = parse_decimal_input(&formatted).expect("should parse cleanly");
            assert!(
                (parsed - val).abs() < 1.0e-4,
                "expected {val}, got {parsed} from `{formatted}`"
            );
        }
    }

    #[test]
    fn format_hold_duration_formats_seconds_minutes_hours_and_days() {
        assert_eq!(format_hold_duration(45), "45s");
        assert_eq!(format_hold_duration(600), "10m");
        assert_eq!(format_hold_duration(3_600), "1h");
        assert_eq!(format_hold_duration(5_400), "1h 30m");
        assert_eq!(format_hold_duration(86_400), "1d");
        assert_eq!(format_hold_duration(93_600), "1d 2h");
    }
}

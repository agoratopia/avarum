//! Docked [`DetailPane`] components for `ToolId::Sessions`:
//! session detail inspector (timers, loadout editor, loot tally, clipboard/Price Check
//! capture, runs log), inline Start Session composer, and Preset loadout editor.

use std::cell::RefCell;
use std::rc::Rc;

use avarum_core::price_check::PriceIndexEntry;
use avarum_core::sessions::{
    FarmingPreset, FarmingSession, LoadoutItem, LootSource, PickerKind, PriceSource,
    SessionLootItem, SessionStatus, is_entry_thin, resolve_loadout_unit_price,
    resolve_loot_unit_price, search_price_index_entries,
};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{format_amount, format_clean_amount, format_signed, parse_decimal_input};
use crate::price_history::PriceHistoryStore;
use crate::sessions::{CachedPriceIndex, SessionsHandle, read_clipboard_text};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::live_diff::LiveEventTracker;
use crate::ui::primitives::{
    DetailPane, FieldErrorBanner, FigureSize, ItemLabel, PresencePhase, PriceFigure, SignedPercent,
    WindowStat, focus_dom_field,
};

const PICKER_LIMIT: usize = 8;

/// Formats a finite numeric value for editable `<input>` controls without thousands
/// separators or coarse display rounding so `parse_decimal_input` always round-trips cleanly.
#[must_use]
pub fn format_input_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    if (value - value.round()).abs() < 1.0e-9 {
        let rounded = value.round();
        if rounded == 0.0 {
            return "0".to_owned();
        }
        return format!("{rounded:.0}");
    }
    let formatted = format!("{value:.6}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Builds a unique Dioxus key for a [`PriceIndexEntry`] distinguishing multi-variant items.
fn suggestion_dom_key(entry: &PriceIndexEntry) -> String {
    format!(
        "{}|{}|{}",
        entry.lookup_key,
        entry.base_type.as_deref().unwrap_or(""),
        entry.variant.as_deref().unwrap_or("")
    )
}

/// Formats a display label including any poe.ninja variant tag (for example `"Mageblood (4 Flasks)"`).
fn entry_display_with_variant(entry: &PriceIndexEntry) -> String {
    match entry.variant.as_deref().filter(|v| !v.trim().is_empty()) {
        Some(v) => format!("{} ({v})", entry.display_name),
        None => entry.display_name.clone(),
    }
}

/// Formats a duration in seconds compactly (`"42m 15s"`, `"1h 12m"`, `"0s"`).
#[must_use]
pub fn format_duration_compact(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m {rem:02}s")
    } else {
        format!("{rem}s")
    }
}

/// Formats active map vs. hideout time split (`"42m 15s map · 11m 00s ho"`).
#[must_use]
pub fn format_time_split(map_secs: u64, hideout_secs: u64, afk_secs: u64) -> String {
    let mut parts = vec![
        format!("{} map", format_duration_compact(map_secs)),
        format!("{} ho", format_duration_compact(hideout_secs)),
    ];
    if afk_secs > 0 {
        parts.push(format!("{} afk", format_duration_compact(afk_secs)));
    }
    parts.join(" · ")
}

/// Parses an optional non-negative decimal input (empty string -> `Ok(0.0)`).
fn parse_non_negative_or_zero(raw: &str, err_msg: &'static str) -> Result<f64, &'static str> {
    if raw.trim().is_empty() {
        return Ok(0.0);
    }
    parse_decimal_input(raw)
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or(err_msg)
}

/// Active sub-section inside [`SessionDetailPane`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DetailSection {
    #[default]
    Loot,
    Loadout,
    Runs,
}

impl DetailSection {
    const ALL: [Self; 3] = [Self::Loot, Self::Loadout, Self::Runs];

    const fn label(self) -> &'static str {
        match self {
            Self::Loot => "Loot",
            Self::Loadout => "Loadout",
            Self::Runs => "Runs",
        }
    }
}

/// Local-draft inline numeric input that clears parent errors on keystroke and commits on blur/Enter.
#[component]
fn InlineDecimalInput(
    committed: String,
    aria_label: String,
    class: String,
    on_input_clear: EventHandler<()>,
    on_commit: EventHandler<String>,
) -> Element {
    let mut draft = use_signal(|| committed.clone());
    let mut last_committed = use_signal(|| committed.clone());
    if *last_committed.peek() != committed {
        last_committed.set(committed.clone());
        draft.set(committed);
    }

    rsx! {
        input {
            r#type: "text",
            inputmode: "decimal",
            aria_label,
            class,
            value: "{draft()}",
            oninput: move |ev| {
                draft.set(ev.value());
                on_input_clear.call(());
            },
            onblur: move |_| {
                let raw = draft.peek().clone();
                if raw != *last_committed.peek() {
                    on_commit.call(raw);
                }
            },
            onkeydown: move |ev| {
                if ev.key() == Key::Enter {
                    ev.prevent_default();
                    let raw = draft.peek().clone();
                    on_commit.call(raw);
                } else if ev.key() == Key::Escape {
                    ev.prevent_default();
                    ev.stop_propagation();
                    draft.set(last_committed.peek().clone());
                    on_input_clear.call(());
                }
            },
        }
    }
}

/// Editable loadout row helper shared between preset editor, start-session form, and session detail.
#[component]
fn LoadoutBuilder(
    items: Signal<Vec<LoadoutItem>>,
    extra_cost_input: Signal<String>,
    base_unit: String,
    price_index: Option<CachedPriceIndex>,
    client: Option<ApiClient>,
    on_commit: Option<EventHandler<(Vec<LoadoutItem>, f64)>>,
    #[props(default = false)] extra_cost_invalid: bool,
    #[props(default = None)] extra_cost_err_id: Option<&'static str>,
    #[props(default = None)] on_extra_cost_input: Option<EventHandler<()>>,
) -> Element {
    let mut picker_query = use_signal(String::new);
    let mut picker_active_idx = use_signal(|| 0usize);
    let mut manual_name = use_signal(String::new);
    let mut manual_qty = use_signal(|| "1".to_owned());
    let mut manual_price = use_signal(String::new);
    let mut form_err = use_signal(|| Option::<(Option<&'static str>, String)>::None);

    let cur_items = items();
    let per_map_items: f64 = cur_items.iter().map(LoadoutItem::cost_per_map_base).sum();
    let extra_val = parse_non_negative_or_zero(&extra_cost_input(), "").unwrap_or(0.0);
    let total_per_map = per_map_items + extra_val;

    let picker_q = picker_query();
    let picker_has_query = !picker_q.trim().is_empty();
    let suggestions = price_index.as_ref().map(|idx| {
        if picker_has_query {
            search_price_index_entries(idx.response(), &picker_q, PickerKind::Loadout, PICKER_LIMIT)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    });

    let try_commit = use_callback(
        move |(next_items, extra_text): (Vec<LoadoutItem>, String)| {
            if let Some(cb) = &on_commit {
                if extra_cost_err_id.is_some() {
                    let extra = parse_non_negative_or_zero(&extra_text, "").unwrap_or(0.0);
                    cb.call((next_items, extra));
                    return;
                }
                match parse_non_negative_or_zero(
                    &extra_text,
                    "Extra cost per map must be a number of 0 or greater.",
                ) {
                    Ok(extra) => {
                        form_err.set(None);
                        cb.call((next_items, extra));
                    }
                    Err(msg) => {
                        form_err.set(Some((Some("loadout-extra-cost"), msg.to_owned())));
                        focus_dom_field("loadout-extra-cost");
                    }
                }
            }
        },
    );

    let mut pick_consumable = move |entry: &PriceIndexEntry| {
        let price = resolve_loadout_unit_price(entry).unwrap_or(0.0);
        let mut next = items.peek().clone();
        if let Some(existing) = next.iter_mut().find(|i| {
            i.lookup_key.as_deref() == Some(entry.lookup_key.as_str())
                && i.base_type == entry.base_type
                && i.variant == entry.variant
        }) {
            existing.quantity_per_map += 1.0;
        } else if next.len() < avarum_core::sessions::MAX_LOADOUT_ITEMS {
            next.push(LoadoutItem {
                name: entry.display_name.clone(),
                lookup_key: Some(entry.lookup_key.clone()),
                base_type: entry.base_type.clone(),
                variant: entry.variant.clone(),
                icon: entry.icon_file.clone(),
                quantity_per_map: 1.0,
                unit_price_base: price,
                price_source: PriceSource::LiveIndex,
            });
        }
        items.set(next.clone());
        picker_query.set(String::new());
        picker_active_idx.set(0);
        try_commit.call((next, extra_cost_input.peek().clone()));
    };

    let mut add_manual_item = move || {
        let name = manual_name.peek().trim().to_owned();
        if name.is_empty() {
            form_err.set(Some((
                Some("loadout-manual-name"),
                "Enter a custom item name.".to_owned(),
            )));
            focus_dom_field("loadout-manual-name");
            return;
        }
        let Some(qty) = parse_decimal_input(&manual_qty.peek())
            .ok()
            .filter(|v| *v > 0.0)
        else {
            form_err.set(Some((
                Some("loadout-manual-qty"),
                "Quantity per map must be a number greater than zero.".to_owned(),
            )));
            focus_dom_field("loadout-manual-qty");
            return;
        };
        let price = match parse_non_negative_or_zero(
            &manual_price.peek(),
            "Unit price must be a number of 0 or greater.",
        ) {
            Ok(p) => p,
            Err(msg) => {
                form_err.set(Some((Some("loadout-manual-price"), msg.to_owned())));
                focus_dom_field("loadout-manual-price");
                return;
            }
        };
        let item = LoadoutItem {
            name,
            lookup_key: None,
            base_type: None,
            variant: None,
            icon: None,
            quantity_per_map: qty,
            unit_price_base: price,
            price_source: PriceSource::Manual,
        };
        if let Err(msg) = item.validate() {
            form_err.set(Some((Some("loadout-manual-name"), msg.to_owned())));
            focus_dom_field("loadout-manual-name");
            return;
        }
        let mut next = items.peek().clone();
        if next.len() >= avarum_core::sessions::MAX_LOADOUT_ITEMS {
            form_err.set(Some((
                None,
                "A loadout can have at most 32 items.".to_owned(),
            )));
            return;
        }
        next.push(item);
        items.set(next.clone());
        manual_name.set(String::new());
        manual_qty.set("1".to_owned());
        manual_price.set(String::new());
        form_err.set(None);
        try_commit.call((next, extra_cost_input.peek().clone()));
    };

    let cur_err = form_err();
    let err_field = cur_err.as_ref().and_then(|(f, _)| *f);
    let err_text = cur_err.as_ref().map(|(_, m)| m.clone());
    let manual_name_bad = err_field == Some("loadout-manual-name");
    let manual_qty_bad = err_field == Some("loadout-manual-qty");
    let manual_price_bad = err_field == Some("loadout-manual-price");
    let extra_cost_bad = err_field == Some("loadout-extra-cost") || extra_cost_invalid;
    let extra_cost_desc = if err_field == Some("loadout-extra-cost") {
        Some("loadout-builder-err")
    } else if extra_cost_invalid {
        extra_cost_err_id
    } else {
        None
    };

    let cur_matches: Vec<PriceIndexEntry> = suggestions.unwrap_or_default();
    let active_opt = if cur_matches.is_empty() {
        0
    } else {
        picker_active_idx().min(cur_matches.len() - 1)
    };
    let active_opt_id =
        (!cur_matches.is_empty()).then(|| format!("loadout-picker-opt-{active_opt}"));
    let matches_for_key = cur_matches.clone();
    let unit_for_add = base_unit.clone();
    let unit_for_rows = base_unit.clone();

    rsx! {
        div { class: "space-y-3",
            // Searchable PriceIndex quick-add for consumables (Scarabs, Maps, Waystones, Tablets, Emotions)
            div { class: "space-y-1.5",
                label { r#for: "loadout-picker-search", class: "label-sc block",
                    "Add consumable"
                }
                div { class: "relative",
                    input {
                        id: "loadout-picker-search",
                        r#type: "text",
                        role: "combobox",
                        aria_autocomplete: "list",
                        aria_expanded: (!cur_matches.is_empty()).to_string(),
                        aria_controls: (!cur_matches.is_empty()).then_some("loadout-picker-listbox"),
                        aria_activedescendant: active_opt_id.as_deref(),
                        class: "field w-full",
                        placeholder: if price_index.is_some() {
                            "Search scarabs, maps, waystones, tablets..."
                        } else {
                            "Connect server for live pricing or add manually below"
                        },
                        value: "{picker_q}",
                        oninput: move |ev| {
                            picker_query.set(ev.value());
                            picker_active_idx.set(0);
                            form_err.set(None);
                        },
                        onkeydown: move |ev| match ev.key() {
                            Key::ArrowDown if !matches_for_key.is_empty() => {
                                ev.prevent_default();
                                let next = (*picker_active_idx.peek() + 1) % matches_for_key.len();
                                picker_active_idx.set(next);
                            }
                            Key::ArrowUp if !matches_for_key.is_empty() => {
                                ev.prevent_default();
                                let len = matches_for_key.len();
                                let cur = (*picker_active_idx.peek()).min(len - 1);
                                let next = if cur == 0 { len - 1 } else { cur - 1 };
                                picker_active_idx.set(next);
                            }
                            Key::Enter => {
                                ev.prevent_default();
                                if !matches_for_key.is_empty() {
                                    let idx = (*picker_active_idx.peek()).min(matches_for_key.len() - 1);
                                    pick_consumable(&matches_for_key[idx]);
                                }
                            }
                            Key::Escape if !picker_query.peek().is_empty() => {
                                ev.prevent_default();
                                ev.stop_propagation();
                                picker_query.set(String::new());
                                picker_active_idx.set(0);
                            }
                            _ => {}
                        },
                    }
                    if price_index.is_some() && picker_has_query {
                        if !cur_matches.is_empty() {
                            div {
                                id: "loadout-picker-listbox",
                                class: "mt-1 max-h-48 overflow-y-auto rounded-[5px] border border-line-strong bg-overlay shadow-[var(--shadow-popover)]",
                                role: "listbox",
                                aria_label: "Loadout item suggestions",
                                for (opt_idx, entry) in cur_matches.iter().enumerate() {
                                    {
                                        let price = resolve_loadout_unit_price(entry).unwrap_or(0.0);
                                        let dom_key = suggestion_dom_key(entry);
                                        let display_lbl = entry_display_with_variant(entry);
                                        let entry_clone = entry.clone();
                                        let unit_lbl = unit_for_add.clone();
                                        let is_active = opt_idx == active_opt;
                                        rsx! {
                                            button {
                                                id: "loadout-picker-opt-{opt_idx}",
                                                key: "{dom_key}",
                                                r#type: "button",
                                                role: "option",
                                                aria_selected: is_active.to_string(),
                                                "data-highlighted": is_active.to_string(),
                                                class: "router-picker-opt",
                                                onmouseenter: move |_| picker_active_idx.set(opt_idx),
                                                onclick: move |_| pick_consumable(&entry_clone),
                                                ItemLabel {
                                                    name: display_lbl,
                                                    icon: entry.icon_file.clone(),
                                                    client: client.clone(),
                                                    class: "min-w-0 truncate text-xs text-value".to_owned(),
                                                }
                                                span { class: "nums shrink-0 text-xs text-muted",
                                                    "{format_amount(price)} {unit_lbl}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            div {
                                class: "mt-1 flex items-center justify-between gap-2 rounded-[5px] border border-line bg-overlay px-2.5 py-2 text-xs text-muted",
                                role: "status",
                                span { "No matching consumables" }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    onclick: move |_| {
                                        picker_query.set(String::new());
                                        picker_active_idx.set(0);
                                    },
                                    "Clear"
                                }
                            }
                        }
                    }
                }
            }

            // Manual custom loadout line (map base, custom tablet, etc.)
            div { class: "grid grid-cols-[minmax(0,1fr)_58px_72px_auto] items-end gap-1.5",
                div {
                    label { r#for: "loadout-manual-name", class: "label-sc mb-1 block", "Custom item" }
                    input {
                        id: "loadout-manual-name",
                        r#type: "text",
                        class: if manual_name_bad { "field field-error w-full" } else { "field w-full" },
                        aria_invalid: manual_name_bad.to_string(),
                        aria_describedby: manual_name_bad.then_some("loadout-builder-err"),
                        placeholder: "Item name",
                        value: "{manual_name()}",
                        oninput: move |ev| {
                            manual_name.set(ev.value());
                            form_err.set(None);
                        },
                        onkeydown: move |ev| {
                            if ev.key() == Key::Enter {
                                ev.prevent_default();
                                add_manual_item();
                            }
                        },
                    }
                }
                div {
                    label { r#for: "loadout-manual-qty", class: "label-sc mb-1 block", "Qty" }
                    input {
                        id: "loadout-manual-qty",
                        r#type: "text",
                        inputmode: "decimal",
                        class: if manual_qty_bad {
                            "field field-error nums w-full text-right"
                        } else {
                            "field nums w-full text-right"
                        },
                        aria_invalid: manual_qty_bad.to_string(),
                        aria_describedby: manual_qty_bad.then_some("loadout-builder-err"),
                        value: "{manual_qty()}",
                        oninput: move |ev| {
                            manual_qty.set(ev.value());
                            form_err.set(None);
                        },
                        onkeydown: move |ev| {
                            if ev.key() == Key::Enter {
                                ev.prevent_default();
                                add_manual_item();
                            }
                        },
                    }
                }
                div {
                    label { r#for: "loadout-manual-price", class: "label-sc mb-1 block", "Each ({base_unit})" }
                    input {
                        id: "loadout-manual-price",
                        r#type: "text",
                        inputmode: "decimal",
                        class: if manual_price_bad {
                            "field field-error nums w-full text-right"
                        } else {
                            "field nums w-full text-right"
                        },
                        aria_invalid: manual_price_bad.to_string(),
                        aria_describedby: manual_price_bad.then_some("loadout-builder-err"),
                        placeholder: "0",
                        value: "{manual_price()}",
                        oninput: move |ev| {
                            manual_price.set(ev.value());
                            form_err.set(None);
                        },
                        onkeydown: move |ev| {
                            if ev.key() == Key::Enter {
                                ev.prevent_default();
                                add_manual_item();
                            }
                        },
                    }
                }
                button {
                    r#type: "button",
                    class: "btn-steel h-9 px-2.5 text-xs",
                    onclick: move |_| add_manual_item(),
                    "Add"
                }
            }

            FieldErrorBanner { id: Some("loadout-builder-err".to_owned()), error: err_text }

            // Active loadout items list
            if !cur_items.is_empty() {
                div { class: "rounded-[5px] border border-line bg-sunken divide-y divide-hairline-row",
                    for (idx, item) in cur_items.iter().enumerate() {
                        {
                            let row_cost = item.cost_per_map_base();
                            let qty_str = format_input_number(item.quantity_per_map);
                            let price_str = format_input_number(item.unit_price_base);
                            let display_name = match item.variant.as_deref().filter(|v| !v.trim().is_empty()) {
                                Some(v) => format!("{} ({v})", item.name),
                                None => item.name.clone(),
                            };
                            let unit_lbl = unit_for_rows.clone();
                            let extra_now = extra_cost_input();
                            rsx! {
                                div {
                                    key: "{idx}-{item.name}-{item.variant.as_deref().unwrap_or(\"\")}",
                                    class: "flex items-center gap-2 px-2.5 py-2",
                                    div { class: "min-w-0 flex-1",
                                        ItemLabel {
                                            name: display_name,
                                            icon: item.icon.clone(),
                                            client: client.clone(),
                                            class: "truncate text-xs text-value".to_owned(),
                                        }
                                    }
                                    InlineDecimalInput {
                                        committed: qty_str,
                                        aria_label: format!("Quantity per map for {}", item.name),
                                        class: "field nums h-7 w-14 px-1.5 text-right text-xs".to_owned(),
                                        on_input_clear: move |()| form_err.set(None),
                                        on_commit: {
                                            let extra_c = extra_now.clone();
                                            move |raw: String| {
                                                if let Some(q) = parse_decimal_input(&raw).ok().filter(|v| *v > 0.0) {
                                                    let mut next = items.peek().clone();
                                                    if let Some(slot) = next.get_mut(idx) {
                                                        slot.quantity_per_map = q;
                                                    }
                                                    items.set(next.clone());
                                                    form_err.set(None);
                                                    try_commit.call((next, extra_c.clone()));
                                                } else {
                                                    form_err.set(Some((None, "Quantity per map must be a plain number greater than zero.".to_owned())));
                                                }
                                            }
                                        },
                                    }
                                    span { class: "text-xs text-faint", "×" }
                                    InlineDecimalInput {
                                        committed: price_str,
                                        aria_label: format!("Unit price for {}", item.name),
                                        class: "field nums h-7 w-16 px-1.5 text-right text-xs".to_owned(),
                                        on_input_clear: move |()| form_err.set(None),
                                        on_commit: {
                                            let extra_c = extra_now.clone();
                                            move |raw: String| {
                                                if let Some(p) = parse_decimal_input(&raw).ok().filter(|v| *v >= 0.0) {
                                                    let mut next = items.peek().clone();
                                                    if let Some(slot) = next.get_mut(idx) {
                                                        slot.unit_price_base = p;
                                                        slot.price_source = PriceSource::Manual;
                                                    }
                                                    items.set(next.clone());
                                                    form_err.set(None);
                                                    try_commit.call((next, extra_c.clone()));
                                                } else {
                                                    form_err.set(Some((None, "Unit price must be a plain number of 0 or greater.".to_owned())));
                                                }
                                            }
                                        },
                                    }
                                    span { class: "nums w-16 shrink-0 text-right text-xs text-muted",
                                        "{format_amount(row_cost)} {unit_lbl}"
                                    }
                                    button {
                                        r#type: "button",
                                        class: "btn-close-quiet",
                                        aria_label: "Remove {item.name}",
                                        title: "Remove",
                                        onclick: {
                                            let extra_c = extra_now.clone();
                                            move |_| {
                                                let mut next = items.peek().clone();
                                                if idx < next.len() {
                                                    next.remove(idx);
                                                    items.set(next.clone());
                                                    try_commit.call((next, extra_c.clone()));
                                                }
                                            }
                                        },
                                        Glyph { kind: GlyphKind::Close, size: 11 }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Extra flat per-map cost (Map Device craft / rolling orbs) + total readout
            div { class: "flex items-end justify-between gap-3 rounded-[5px] border border-line bg-sunken px-3 py-2",
                div { class: "w-36",
                    label { r#for: "loadout-extra-cost", class: "label-sc mb-1 block",
                        "Extra / map ({base_unit})"
                    }
                    input {
                        id: "loadout-extra-cost",
                        r#type: "text",
                        inputmode: "decimal",
                        class: if extra_cost_bad {
                            "field field-error nums h-8 w-full text-right text-xs"
                        } else {
                            "field nums h-8 w-full text-right text-xs"
                        },
                        aria_invalid: extra_cost_bad.to_string(),
                        aria_describedby: extra_cost_desc,
                        placeholder: "0",
                        value: "{extra_cost_input()}",
                        oninput: move |ev| {
                            extra_cost_input.set(ev.value());
                            form_err.set(None);
                            if let Some(cb) = &on_extra_cost_input {
                                cb.call(());
                            }
                        },
                        onchange: move |ev| {
                            let val = ev.value();
                            extra_cost_input.set(val.clone());
                            try_commit.call((items.peek().clone(), val));
                        },
                    }
                }
                div { class: "text-right",
                    span { class: "label-sc block", "Cost / map" }
                    PriceFigure {
                        value: total_per_map,
                        unit: base_unit.clone(),
                        size: FigureSize::Cell,
                    }
                }
            }
        }
    }
}

/// Docked inspector for a single [`FarmingSession`] (timers, controls, loot tally,
/// loadout editor, clipboard paste, Price Check import, and runs log).
#[component]
pub fn SessionDetailPane(
    session: FarmingSession,
    client_log_enabled: bool,
    sessions_handle: SessionsHandle,
    history: Signal<PriceHistoryStore>,
    client: Option<ApiClient>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_delete: EventHandler<u64>,
    on_close: EventHandler<()>,
) -> Element {
    let mut active_section = use_signal(|| DetailSection::Loot);
    let mut loot_limit = use_signal(|| 40usize);
    let mut runs_limit = use_signal(|| 40usize);
    let mut loot_query = use_signal(String::new);
    let mut loot_picker_active_idx = use_signal(|| 0usize);
    let mut loot_qty = use_signal(|| "1".to_owned());
    let mut manual_loot_name = use_signal(String::new);
    let mut manual_loot_qty = use_signal(|| "1".to_owned());
    let mut manual_loot_price = use_signal(String::new);
    let mut action_error = use_signal(|| Option::<(Option<&'static str>, String)>::None);
    let mut action_notice = use_signal(|| Option::<String>::None);

    // Local synchronized loadout signals so LoadoutBuilder edits commit immediately.
    let mut loadout_sig = use_signal(|| session.loadout.clone());
    let mut extra_cost_sig = use_signal(|| format_input_number(session.extra_cost_per_map_base));
    let mut synced_session_id = use_signal(|| session.id);

    if *synced_session_id.peek() != session.id {
        synced_session_id.set(session.id);
        loot_limit.set(40);
        runs_limit.set(40);
        loadout_sig.set(session.loadout.clone());
        extra_cost_sig.set(format_input_number(session.extra_cost_per_map_base));
        loot_query.set(String::new());
        action_error.set(None);
        action_notice.set(None);
    }

    let metrics = session.metrics();
    let price_index = (sessions_handle.price_index)();
    let has_price_index = price_index.is_some();
    let session_id = session.id;
    let base_unit = session.base_unit.clone();

    let div_hr_stat = match (metrics.div_per_hour, metrics.base_per_hour) {
        (Some(d), _) => format!("{} div/hr", format_signed(d)),
        (None, Some(b)) => format!("{} {base_unit}/hr", format_signed(b)),
        (None, None) => "—".to_owned(),
    };
    let net_stat = match metrics.net_profit_div {
        Some(d) => format!("{} div", format_signed(d)),
        None => format!("{} {base_unit}", format_signed(metrics.net_profit_base)),
    };
    let per_map_stat = match (metrics.profit_per_map_div, metrics.profit_per_map_base) {
        (Some(d), _) if d.abs() >= 0.1 => format!("{} div", format_signed(d)),
        (_, Some(b)) => format!("{} {base_unit}", format_signed(b)),
        _ => "—".to_owned(),
    };
    let stats = vec![
        WindowStat {
            label: "Div / hr".to_owned(),
            value: div_hr_stat,
        },
        WindowStat {
            label: "Net".to_owned(),
            value: net_stat,
        },
        WindowStat {
            label: "Per Map".to_owned(),
            value: per_map_stat,
        },
        WindowStat {
            label: "Maps".to_owned(),
            value: metrics.map_count.to_string(),
        },
    ];

    let loot_q = loot_query();
    let loot_has_query = !loot_q.trim().is_empty();
    let loot_suggestions = price_index.as_ref().map(|idx| {
        if loot_has_query {
            search_price_index_entries(idx.response(), &loot_q, PickerKind::Loot, PICKER_LIMIT)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    });
    let loot_matches: Vec<PriceIndexEntry> = loot_suggestions.unwrap_or_default();
    let loot_active_opt = if loot_matches.is_empty() {
        0
    } else {
        loot_picker_active_idx().min(loot_matches.len() - 1)
    };
    let loot_active_opt_id =
        (!loot_matches.is_empty()).then(|| format!("loot-picker-opt-{loot_active_opt}"));
    let loot_matches_for_key = loot_matches.clone();

    let cur_action_err = action_error();
    let action_err_field = cur_action_err.as_ref().and_then(|(f, _)| *f);
    let action_err_text = cur_action_err.as_ref().map(|(_, m)| m.clone());
    let loot_qty_bad = action_err_field == Some("loot-picker-qty");
    let manual_loot_name_bad = action_err_field == Some("loot-manual-name");
    let manual_loot_qty_bad = action_err_field == Some("loot-manual-qty");
    let manual_loot_price_bad = action_err_field == Some("loot-manual-price");

    let sh_pause = sessions_handle.clone();
    let sh_resume = sessions_handle.clone();
    let sh_finish = sessions_handle.clone();
    let sh_map_plus = sessions_handle.clone();
    let sh_map_minus = sessions_handle.clone();
    let sh_paste_map = sessions_handle.clone();
    let sh_paste_loot = sessions_handle.clone();
    let sh_import_session = sessions_handle.clone();
    let sh_import_starred = sessions_handle.clone();
    let sh_refresh = sessions_handle.clone();
    let sh_loadout = sessions_handle.clone();
    let sh_loot_add = sessions_handle.clone();
    let sh_manual_loot = sessions_handle.clone();
    let sh_loot_edit = sessions_handle.clone();
    let sh_loot_remove = sessions_handle.clone();

    let (status_glyph, status_label, status_cls) = match session.status {
        SessionStatus::Active => (
            GlyphKind::Clock,
            "Active",
            "border-profit-edge bg-profit/10 text-profit",
        ),
        SessionStatus::Paused => (
            GlyphKind::Lock,
            "Paused",
            "border-warn-edge bg-warn/10 text-warn",
        ),
        SessionStatus::Completed { .. } => (
            GlyphKind::Check,
            "Completed",
            "border-line-strong bg-control text-muted",
        ),
    };

    let time_split = format_time_split(
        metrics.active_map_secs,
        metrics.hideout_secs,
        session.afk_secs,
    );
    let runs_tracker = use_hook(|| Rc::new(RefCell::new(LiveEventTracker::new())));
    let run_events: Vec<(u64, u64, u8)> = session.runs.iter().map(|r| (r.id, 0, 0)).collect();
    let run_scope = format!("session-runs:{session_id}");
    let run_view_key = format!("{:?}", active_section());
    runs_tracker
        .borrow_mut()
        .apply_events(&run_scope, &run_view_key, &run_events);
    let run_rows: Vec<_> = {
        let tracker = runs_tracker.borrow();
        session
            .runs
            .iter()
            .rev()
            .map(|run| (run.clone(), tracker.class_for(&run_view_key, run.id)))
            .collect()
    };

    rsx! {
        DetailPane {
            title: session.name.clone(),
            swap_key: Some(format!("session-{session_id}")),
            phase,
            stats,
            onclose: move |()| on_close.call(()),

            div { class: "space-y-4",
                // Session lifecycle bar + live timer readout
                div { class: "space-y-2.5 rounded-[5px] border border-line bg-sunken p-3",
                    div { class: "flex flex-wrap items-center justify-between gap-2",
                        div { class: "flex items-center gap-2",
                            span { class: "inline-flex items-center gap-1 rounded-[3px] border px-2 py-0.5 text-xs font-medium {status_cls}",
                                Glyph { kind: status_glyph, size: 12 }
                                "{status_label}"
                            }
                            span { class: "text-xs text-muted", "{session.strategy_name}" }
                        }
                        span { class: "nums text-xs text-body", "{time_split}" }
                    }

                    // Lifecycle controls
                    div { class: "flex flex-wrap items-center gap-1.5",
                        if session.is_active() {
                            button {
                                r#type: "button",
                                class: "btn-steel btn-sm",
                                onclick: move |_| {
                                    sh_pause.pause_session(session_id);
                                },
                                Glyph { kind: GlyphKind::Lock, size: 12 }
                                span { "Pause" }
                            }
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                onclick: move |_| {
                                    sh_finish.complete_session(session_id);
                                },
                                Glyph { kind: GlyphKind::Check, size: 12 }
                                span { "Finish" }
                            }
                        } else if session.is_paused() {
                            button {
                                r#type: "button",
                                class: "btn-bronze btn-sm",
                                onclick: move |_| {
                                    sh_resume.resume_session(session_id);
                                },
                                Glyph { kind: GlyphKind::Clock, size: 12 }
                                span { "Resume" }
                            }
                            button {
                                r#type: "button",
                                class: "btn-steel btn-sm",
                                onclick: move |_| {
                                    sh_finish.complete_session(session_id);
                                },
                                Glyph { kind: GlyphKind::Check, size: 12 }
                                span { "Finish" }
                            }
                        } else {
                            button {
                                r#type: "button",
                                class: "btn-steel btn-sm",
                                onclick: move |_| {
                                    sh_resume.resume_session(session_id);
                                },
                                Glyph { kind: GlyphKind::Refresh, size: 12 }
                                span { "Reopen" }
                            }
                        }

                        // Manual map count adjustment + rolled map/waystone clipboard paste
                        div { class: "ml-auto flex items-center gap-1",
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm px-2",
                                disabled: session.manual_map_count == 0,
                                title: "Subtract 1 manual map",
                                onclick: move |_| {
                                    sh_map_minus.adjust_manual_maps(session_id, -1);
                                },
                                "−1"
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm px-2",
                                title: "Add 1 manual map",
                                onclick: move |_| {
                                    sh_map_plus.adjust_manual_maps(session_id, 1);
                                },
                                "+1 Map"
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                title: "Paste rolled Map, Waystone, or Tablet from Ctrl+C",
                                onclick: move |_| {
                                    match read_clipboard_text().and_then(|t| {
                                        sh_paste_map.attach_map_from_text(session_id, &t, client_log_enabled)
                                    }) {
                                        Ok(res) => {
                                            action_error.set(None);
                                            let prefix = if res.queued_for_next_map {
                                                "Queued for next map:"
                                            } else {
                                                "Logged"
                                            };
                                            action_notice.set(Some(format!(
                                                "{prefix} {} ({})",
                                                res.snapshot.name,
                                                res.snapshot.compact_summary()
                                            )));
                                        }
                                        Err(msg) => {
                                            action_notice.set(None);
                                            action_error.set(Some((None, msg.to_owned())));
                                        }
                                    }
                                },
                                Glyph { kind: GlyphKind::Paste, size: 12 }
                                span { "Map" }
                            }
                        }
                    }

                    // Compact financial breakdown row
                    div { class: "grid grid-cols-3 gap-2 border-t border-hairline-row pt-2",
                        div {
                            span { class: "label-sc block", "Invested" }
                            PriceFigure {
                                value: metrics.total_investment_base,
                                unit: base_unit.clone(),
                                size: FigureSize::Cell,
                            }
                        }
                        div {
                            span { class: "label-sc block", "Gross Loot" }
                            PriceFigure {
                                value: metrics.gross_loot_base,
                                unit: base_unit.clone(),
                                size: FigureSize::Cell,
                            }
                        }
                        div { class: "text-right",
                            span { class: "label-sc block", "ROI" }
                            if let Some(roi) = metrics.roi {
                                SignedPercent { ratio: roi, size: FigureSize::Cell }
                            } else {
                                span { class: "nums text-sm text-faint", "—" }
                            }
                        }
                    }
                }

                FieldErrorBanner { id: Some("session-detail-err".to_owned()), error: action_err_text }
                if let Some(note) = action_notice() {
                    div { class: "flex items-center justify-between gap-2 rounded-[4px] border border-profit-edge bg-profit/10 px-2.5 py-1.5 text-xs text-profit",
                        span { class: "min-w-0 truncate", title: "{note}", "{note}" }
                        button {
                            r#type: "button",
                            class: "btn-close-quiet",
                            aria_label: "Dismiss notice",
                            onclick: move |_| action_notice.set(None),
                            Glyph { kind: GlyphKind::Close, size: 11 }
                        }
                    }
                }

                // Detail pane sub-tabs: Loot | Loadout | Runs
                div { class: "flex items-center justify-between gap-2",
                    div {
                        class: "seg",
                        role: "group",
                        aria_label: "Session sections",
                        for sec in DetailSection::ALL {
                            button {
                                key: "{sec.label()}",
                                r#type: "button",
                                class: "seg-btn",
                                aria_pressed: (active_section() == sec).to_string(),
                                onclick: move |_| active_section.set(sec),
                                "{sec.label()}"
                            }
                        }
                    }
                    div { class: "flex items-center gap-1.5",
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            disabled: !has_price_index,
                            title: "Refresh live PriceIndex prices on non-manual rows",
                            onclick: move |_| {
                                let n = sh_refresh.refresh_session_live_prices(session_id);
                                if n > 0
                                    && let Some(updated) = sh_refresh
                                        .store
                                        .peek()
                                        .sessions
                                        .iter()
                                        .find(|s| s.id == session_id)
                                {
                                    loadout_sig.set(updated.loadout.clone());
                                }
                                action_error.set(None);
                                action_notice.set(Some(if n == 0 {
                                    "All live prices are already up to date.".to_owned()
                                } else {
                                    format!("Updated {n} live price{}.", if n == 1 { "" } else { "s" })
                                }));
                            },
                            Glyph { kind: GlyphKind::Refresh, size: 12 }
                            span { "Reprice" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm text-danger-text",
                            title: "Delete this session",
                            onclick: move |_| on_delete.call(session_id),
                            "Delete"
                        }
                    }
                }

                match active_section() {
                    DetailSection::Loot => rsx! {
                        div { class: "space-y-3",
                            // Zero-OAuth capture actions: Paste Ctrl+C + Import Price Check ledger
                            div { class: "flex flex-wrap items-center gap-1.5",
                                button {
                                    r#type: "button",
                                    class: "btn-bronze btn-sm",
                                    title: "Read Ctrl+C item or currency stack from clipboard and price from live index",
                                    onclick: move |_| {
                                        match read_clipboard_text().and_then(|t| sh_paste_loot.add_loot_from_text(session_id, &t)) {
                                            Ok(res) => {
                                                action_error.set(None);
                                                let qty_lbl = format_clean_amount(res.quantity);
                                                let msg = if res.priced {
                                                    format!(
                                                        "Added {qty_lbl}× {} @ {} {}",
                                                        res.name,
                                                        format_amount(res.unit_price_base),
                                                        base_unit
                                                    )
                                                } else {
                                                    format!(
                                                        "Added {qty_lbl}× {} (unpriced — enter manual price below)",
                                                        res.name
                                                    )
                                                };
                                                action_notice.set(Some(msg));
                                            }
                                            Err(msg) => {
                                                action_notice.set(None);
                                                action_error.set(Some((None, msg.to_owned())));
                                            }
                                        }
                                    },
                                    Glyph { kind: GlyphKind::Paste, size: 12 }
                                    span { "Paste Item" }
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-steel btn-sm",
                                    title: "Import items checked in Price Check since this session started",
                                    onclick: move |_| {
                                        let entries = history.peek().entries.clone();
                                        let res = sh_import_session.import_from_price_history(session_id, &entries, false);
                                        if res.skipped_cap > 0 && res.imported == 0 {
                                            action_notice.set(None);
                                            action_error.set(Some((None, "Session loot ledger is full (500 lines maximum).".to_owned())));
                                        } else {
                                            action_error.set(None);
                                            action_notice.set(Some(format_import_notice(res, false)));
                                        }
                                    },
                                    Glyph { kind: GlyphKind::PriceCheck, size: 12 }
                                    span { "Import Checked" }
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-ghost btn-sm",
                                    title: "Import starred dump-tab items from Price Check",
                                    onclick: move |_| {
                                        let entries = history.peek().entries.clone();
                                        let res = sh_import_starred.import_from_price_history(session_id, &entries, true);
                                        if res.skipped_cap > 0 && res.imported == 0 {
                                            action_notice.set(None);
                                            action_error.set(Some((None, "Session loot ledger is full (500 lines maximum).".to_owned())));
                                        } else {
                                            action_error.set(None);
                                            action_notice.set(Some(format_import_notice(res, true)));
                                        }
                                    },
                                    Glyph { kind: GlyphKind::StarFilled, size: 12 }
                                    span { "Import Starred" }
                                }
                            }

                            // Fast searchable PriceIndex loot quick-picker
                            {
                                let sh_pick_key = sh_loot_add.clone();
                                let mut pick_loot_entry = move |entry: &PriceIndexEntry, sh_pick: &SessionsHandle| {
                                    let Some(qty) = parse_decimal_input(&loot_qty.peek()).ok().filter(|v| *v > 0.0) else {
                                        action_error.set(Some((
                                            Some("loot-picker-qty"),
                                            "Loot quantity must be a plain number greater than zero.".to_owned(),
                                        )));
                                        focus_dom_field("loot-picker-qty");
                                        return;
                                    };
                                    let price = resolve_loot_unit_price(entry).unwrap_or(0.0);
                                    let thin = is_entry_thin(entry);
                                    let item = SessionLootItem {
                                        id: 0,
                                        name: entry.display_name.clone(),
                                        lookup_key: Some(entry.lookup_key.clone()),
                                        base_type: entry.base_type.clone(),
                                        variant: entry.variant.clone(),
                                        icon: entry.icon_file.clone(),
                                        quantity: qty,
                                        unit_price_base: price,
                                        price_source: PriceSource::LiveIndex,
                                        source: LootSource::Picker,
                                        thin,
                                        added_at: Utc::now().timestamp(),
                                        price_history_id: None,
                                    };
                                    match sh_pick.add_loot_item(session_id, item, true) {
                                        Ok(_) => {
                                            loot_query.set(String::new());
                                            loot_picker_active_idx.set(0);
                                            loot_qty.set("1".to_owned());
                                            action_error.set(None);
                                        }
                                        Err(msg) => action_error.set(Some((None, msg.to_owned()))),
                                    }
                                };
                                let mut add_manual_loot = move || {
                                    let name = manual_loot_name.peek().trim().to_owned();
                                    if name.is_empty() {
                                        action_error.set(Some((
                                            Some("loot-manual-name"),
                                            "Enter a drop name.".to_owned(),
                                        )));
                                        focus_dom_field("loot-manual-name");
                                        return;
                                    }
                                    let Some(qty) = parse_decimal_input(&manual_loot_qty.peek()).ok().filter(|v| *v > 0.0) else {
                                        action_error.set(Some((
                                            Some("loot-manual-qty"),
                                            "Loot quantity must be a plain number greater than zero.".to_owned(),
                                        )));
                                        focus_dom_field("loot-manual-qty");
                                        return;
                                    };
                                    let Some(price) = parse_decimal_input(&manual_loot_price.peek()).ok().filter(|v| *v >= 0.0) else {
                                        action_error.set(Some((
                                            Some("loot-manual-price"),
                                            "Loot unit price must be a plain number of 0 or greater.".to_owned(),
                                        )));
                                        focus_dom_field("loot-manual-price");
                                        return;
                                    };
                                    let item = SessionLootItem {
                                        id: 0,
                                        name,
                                        lookup_key: None,
                                        base_type: None,
                                        variant: None,
                                        icon: None,
                                        quantity: qty,
                                        unit_price_base: price,
                                        price_source: PriceSource::Manual,
                                        source: LootSource::Manual,
                                        thin: false,
                                        added_at: Utc::now().timestamp(),
                                        price_history_id: None,
                                    };
                                    match sh_manual_loot.add_loot_item(session_id, item, true) {
                                        Ok(_) => {
                                            manual_loot_name.set(String::new());
                                            manual_loot_qty.set("1".to_owned());
                                            manual_loot_price.set(String::new());
                                            action_error.set(None);
                                        }
                                        Err(msg) => {
                                            let field_id = if msg.to_ascii_lowercase().contains("name") {
                                                Some("loot-manual-name")
                                            } else {
                                                None
                                            };
                                            action_error.set(Some((field_id, msg.to_owned())));
                                            if let Some(id) = field_id {
                                                focus_dom_field(id);
                                            }
                                        }
                                    }
                                };
                                let mut add_manual_loot_qty = add_manual_loot.clone();
                                let mut add_manual_loot_price = add_manual_loot.clone();
                                let mut add_manual_loot_btn = add_manual_loot.clone();
                                rsx! {
                            div { class: "space-y-1.5",
                                div { class: "grid grid-cols-[minmax(0,1fr)_64px] items-end gap-1.5",
                                    div {
                                        label { r#for: "loot-picker-search", class: "label-sc mb-1 block",
                                            "Quick-add loot"
                                        }
                                        input {
                                            id: "loot-picker-search",
                                            r#type: "text",
                                            role: "combobox",
                                            aria_autocomplete: "list",
                                            aria_expanded: (!loot_matches.is_empty()).to_string(),
                                            aria_controls: (!loot_matches.is_empty()).then_some("loot-picker-listbox"),
                                            aria_activedescendant: loot_active_opt_id.as_deref(),
                                            class: "field w-full",
                                            placeholder: "Search Divine Orb, Scarabs, Cards, Uniques...",
                                            value: "{loot_q}",
                                            oninput: move |ev| {
                                                loot_query.set(ev.value());
                                                loot_picker_active_idx.set(0);
                                                action_error.set(None);
                                            },
                                            onkeydown: move |ev| match ev.key() {
                                                Key::ArrowDown if !loot_matches_for_key.is_empty() => {
                                                    ev.prevent_default();
                                                    let next = (*loot_picker_active_idx.peek() + 1) % loot_matches_for_key.len();
                                                    loot_picker_active_idx.set(next);
                                                }
                                                Key::ArrowUp if !loot_matches_for_key.is_empty() => {
                                                    ev.prevent_default();
                                                    let len = loot_matches_for_key.len();
                                                    let cur = (*loot_picker_active_idx.peek()).min(len - 1);
                                                    let next = if cur == 0 { len - 1 } else { cur - 1 };
                                                    loot_picker_active_idx.set(next);
                                                }
                                                Key::Enter => {
                                                    ev.prevent_default();
                                                    if !loot_matches_for_key.is_empty() {
                                                        let idx = (*loot_picker_active_idx.peek()).min(loot_matches_for_key.len() - 1);
                                                        pick_loot_entry(&loot_matches_for_key[idx], &sh_pick_key);
                                                    }
                                                }
                                                Key::Escape if !loot_query.peek().is_empty() => {
                                                    ev.prevent_default();
                                                    ev.stop_propagation();
                                                    loot_query.set(String::new());
                                                    loot_picker_active_idx.set(0);
                                                }
                                                _ => {}
                                            },
                                        }
                                    }
                                    div {
                                        label { r#for: "loot-picker-qty", class: "label-sc mb-1 block",
                                            "Qty"
                                        }
                                        input {
                                            id: "loot-picker-qty",
                                            r#type: "text",
                                            inputmode: "decimal",
                                            class: if loot_qty_bad {
                                                "field field-error nums w-full text-right"
                                            } else {
                                                "field nums w-full text-right"
                                            },
                                            aria_invalid: loot_qty_bad.to_string(),
                                            aria_describedby: loot_qty_bad.then_some("session-detail-err"),
                                            value: "{loot_qty()}",
                                            oninput: move |ev| {
                                                loot_qty.set(ev.value());
                                                action_error.set(None);
                                            },
                                        }
                                    }
                                }
                                if has_price_index && loot_has_query {
                                    if !loot_matches.is_empty() {
                                        div {
                                            id: "loot-picker-listbox",
                                            class: "max-h-48 overflow-y-auto rounded-[5px] border border-line-strong bg-overlay shadow-[var(--shadow-popover)]",
                                            role: "listbox",
                                            aria_label: "Loot item suggestions",
                                            for (opt_idx, entry) in loot_matches.iter().enumerate() {
                                                {
                                                    let price = resolve_loot_unit_price(entry).unwrap_or(0.0);
                                                    let thin = is_entry_thin(entry);
                                                    let dom_key = suggestion_dom_key(entry);
                                                    let display_lbl = entry_display_with_variant(entry);
                                                    let entry_clone = entry.clone();
                                                    let sh_pick = sh_loot_add.clone();
                                                    let unit_lbl = base_unit.clone();
                                                    let is_active = opt_idx == loot_active_opt;
                                                    rsx! {
                                                        button {
                                                            id: "loot-picker-opt-{opt_idx}",
                                                            key: "{dom_key}",
                                                            r#type: "button",
                                                            role: "option",
                                                            aria_selected: is_active.to_string(),
                                                            "data-highlighted": is_active.to_string(),
                                                            class: "router-picker-opt",
                                                            onmouseenter: move |_| loot_picker_active_idx.set(opt_idx),
                                                            onclick: move |_| pick_loot_entry(&entry_clone, &sh_pick),
                                                            div { class: "flex min-w-0 items-center gap-1.5",
                                                                ItemLabel {
                                                                    name: display_lbl,
                                                                    icon: entry.icon_file.clone(),
                                                                    client: client.clone(),
                                                                    class: "truncate text-xs text-value".to_owned(),
                                                                }
                                                                if thin {
                                                                    span {
                                                                        class: "text-warn",
                                                                        title: "Thin market (< 5 listings)",
                                                                        Glyph { kind: GlyphKind::Warn, size: 12 }
                                                                    }
                                                                }
                                                            }
                                                            span { class: "nums shrink-0 text-xs text-muted",
                                                                "{format_amount(price)} {unit_lbl}"
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        div {
                                            class: "flex items-center justify-between gap-2 rounded-[5px] border border-line bg-overlay px-2.5 py-2 text-xs text-muted",
                                            role: "status",
                                            span { "No matching items" }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| {
                                                    loot_query.set(String::new());
                                                    loot_picker_active_idx.set(0);
                                                },
                                                "Clear"
                                            }
                                        }
                                    }
                                }
                            }

                            // Manual drop row (custom rares / currency totals)
                            div { class: "grid grid-cols-[minmax(0,1fr)_54px_68px_auto] items-end gap-1.5",
                                div {
                                    label { r#for: "loot-manual-name", class: "label-sc mb-1 block", "Manual drop" }
                                    input {
                                        id: "loot-manual-name",
                                        r#type: "text",
                                        class: if manual_loot_name_bad { "field field-error w-full" } else { "field w-full" },
                                        aria_invalid: manual_loot_name_bad.to_string(),
                                        aria_describedby: manual_loot_name_bad.then_some("session-detail-err"),
                                        placeholder: "Drop or bulk pile",
                                        value: "{manual_loot_name()}",
                                        oninput: move |ev| {
                                            manual_loot_name.set(ev.value());
                                            action_error.set(None);
                                        },
                                        onkeydown: move |ev| {
                                            if ev.key() == Key::Enter {
                                                ev.prevent_default();
                                                add_manual_loot();
                                            }
                                        },
                                    }
                                }
                                div {
                                    label { r#for: "loot-manual-qty", class: "label-sc mb-1 block", "Qty" }
                                    input {
                                        id: "loot-manual-qty",
                                        r#type: "text",
                                        inputmode: "decimal",
                                        class: if manual_loot_qty_bad {
                                            "field field-error nums w-full text-right"
                                        } else {
                                            "field nums w-full text-right"
                                        },
                                        aria_invalid: manual_loot_qty_bad.to_string(),
                                        aria_describedby: manual_loot_qty_bad.then_some("session-detail-err"),
                                        value: "{manual_loot_qty()}",
                                        oninput: move |ev| {
                                            manual_loot_qty.set(ev.value());
                                            action_error.set(None);
                                        },
                                        onkeydown: move |ev| {
                                            if ev.key() == Key::Enter {
                                                ev.prevent_default();
                                                add_manual_loot_qty();
                                            }
                                        },
                                    }
                                }
                                div {
                                    label { r#for: "loot-manual-price", class: "label-sc mb-1 block", "Each ({base_unit})" }
                                    input {
                                        id: "loot-manual-price",
                                        r#type: "text",
                                        inputmode: "decimal",
                                        class: if manual_loot_price_bad {
                                            "field field-error nums w-full text-right"
                                        } else {
                                            "field nums w-full text-right"
                                        },
                                        aria_invalid: manual_loot_price_bad.to_string(),
                                        aria_describedby: manual_loot_price_bad.then_some("session-detail-err"),
                                        placeholder: "0",
                                        value: "{manual_loot_price()}",
                                        oninput: move |ev| {
                                            manual_loot_price.set(ev.value());
                                            action_error.set(None);
                                        },
                                        onkeydown: move |ev| {
                                            if ev.key() == Key::Enter {
                                                ev.prevent_default();
                                                add_manual_loot_price();
                                            }
                                        },
                                    }
                                }
                                button {
                                    r#type: "button",
                                    class: "btn-steel h-9 px-2.5 text-xs",
                                    onclick: move |_| add_manual_loot_btn(),
                                    "Add"
                                }
                            }
                                }
                            }

                            // Loot ledger rows
                            if session.loot.is_empty() {
                                div { class: "rounded-[5px] border border-line bg-sunken px-3 py-5 text-center text-xs text-faint",
                                    "No loot recorded yet"
                                }
                            } else {
                                {
                                    let total_loot = session.loot.len();
                                    let shown_loot = &session.loot[..total_loot.min(loot_limit())];
                                    let hidden_loot = total_loot.saturating_sub(shown_loot.len());
                                    rsx! {
                                        div { class: "space-y-2",
                                            div { class: "rounded-[5px] border border-line bg-sunken divide-y divide-hairline-row",
                                                for line in shown_loot {
                                        {
                                            let lid = line.id;
                                            let total_val = line.total_value_base();
                                            let qty_now = line.quantity;
                                            let price_now = line.unit_price_base;
                                            let price_source_now = line.price_source;
                                            let qty_str = format_input_number(qty_now);
                                            let price_str = format_input_number(price_now);
                                            let display_name = match line.variant.as_deref().filter(|v| !v.trim().is_empty()) {
                                                Some(v) => format!("{} ({v})", line.name),
                                                None => line.name.clone(),
                                            };
                                            let unit_lbl = base_unit.clone();
                                            let sh_e1 = sh_loot_edit.clone();
                                            let sh_e2 = sh_loot_edit.clone();
                                            let sh_rm = sh_loot_remove.clone();
                                            let src_lbl = line.source.label();
                                            rsx! {
                                                div {
                                                    key: "loot-{lid}",
                                                    class: "flex items-center gap-2 px-2.5 py-2",
                                                    div { class: "min-w-0 flex-1",
                                                        div { class: "flex items-center gap-1.5",
                                                            ItemLabel {
                                                                name: display_name,
                                                                icon: line.icon.clone(),
                                                                client: client.clone(),
                                                                class: "truncate text-xs text-value".to_owned(),
                                                            }
                                                            if line.thin {
                                                                span {
                                                                    class: "text-warn",
                                                                    title: "Thin market (< 5 listings)",
                                                                    Glyph { kind: GlyphKind::Warn, size: 12 }
                                                                }
                                                            }
                                                        }
                                                        span { class: "text-xs text-faint", "{src_lbl}" }
                                                    }
                                                    InlineDecimalInput {
                                                        committed: qty_str,
                                                        aria_label: format!("Quantity for {}", line.name),
                                                        class: "field nums h-7 w-14 px-1.5 text-right text-xs".to_owned(),
                                                        on_input_clear: move |()| action_error.set(None),
                                                        on_commit: move |raw: String| {
                                                            if let Some(q) = parse_decimal_input(&raw).ok().filter(|v| *v > 0.0) {
                                                                if let Err(msg) = sh_e1.update_loot_item(session_id, lid, q, price_now, price_source_now) {
                                                                    action_error.set(Some((None, msg.to_owned())));
                                                                } else {
                                                                    action_error.set(None);
                                                                }
                                                            } else {
                                                                action_error.set(Some((None, "Loot quantity must be a plain number greater than zero.".to_owned())));
                                                            }
                                                        },
                                                    }
                                                    span { class: "text-xs text-faint", "×" }
                                                    InlineDecimalInput {
                                                        committed: price_str,
                                                        aria_label: format!("Unit price for {}", line.name),
                                                        class: "field nums h-7 w-16 px-1.5 text-right text-xs".to_owned(),
                                                        on_input_clear: move |()| action_error.set(None),
                                                        on_commit: move |raw: String| {
                                                            if let Some(p) = parse_decimal_input(&raw).ok().filter(|v| *v >= 0.0) {
                                                                if let Err(msg) = sh_e2.update_loot_item(session_id, lid, qty_now, p, PriceSource::Manual) {
                                                                    action_error.set(Some((None, msg.to_owned())));
                                                                } else {
                                                                    action_error.set(None);
                                                                }
                                                            } else {
                                                                action_error.set(Some((None, "Loot unit price must be a plain number of 0 or greater.".to_owned())));
                                                            }
                                                        },
                                                    }
                                                    span { class: "nums w-16 shrink-0 text-right text-xs text-value",
                                                        "{format_amount(total_val)} {unit_lbl}"
                                                    }
                                                    button {
                                                        r#type: "button",
                                                        class: "btn-close-quiet",
                                                        aria_label: "Remove {line.name}",
                                                        title: "Remove",
                                                        onclick: move |_| {
                                                            sh_rm.remove_loot_item(session_id, lid);
                                                        },
                                                        Glyph { kind: GlyphKind::Close, size: 11 }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                            }
                                            if hidden_loot > 0 {
                                                div { class: "flex items-center justify-between gap-2 text-xs text-muted",
                                                    span { class: "nums",
                                                        "Showing {shown_loot.len()} of {total_loot}"
                                                    }
                                                    div { class: "flex items-center gap-1.5",
                                                        button {
                                                            r#type: "button",
                                                            class: "btn-ghost btn-sm nums",
                                                            onclick: move |_| {
                                                                let next = loot_limit.peek().saturating_add(40);
                                                                loot_limit.set(next);
                                                            },
                                                            "Show {hidden_loot.min(40)} more"
                                                        }
                                                        if hidden_loot > 40 {
                                                            button {
                                                                r#type: "button",
                                                                class: "btn-ghost btn-sm nums",
                                                                onclick: move |_| loot_limit.set(total_loot),
                                                                "Show all"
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
                    },

                    DetailSection::Loadout => rsx! {
                        LoadoutBuilder {
                            items: loadout_sig,
                            extra_cost_input: extra_cost_sig,
                            base_unit: base_unit.clone(),
                            price_index,
                            client,
                            on_commit: Some(EventHandler::new(move |(next_items, extra)| {
                                if let Err(msg) = sh_loadout.update_session_loadout(session_id, next_items, extra) {
                                    action_error.set(Some((None, msg.to_owned())));
                                } else {
                                    action_error.set(None);
                                }
                            })),
                        }
                    },

                    DetailSection::Runs => rsx! {
                        div { class: "space-y-2",
                            if let Some(queued) = &session.pending_map_snapshot {
                                div { class: "rounded-[4px] border border-buy-edge bg-sunken px-3 py-2 text-xs",
                                    div { class: "flex items-center justify-between gap-2",
                                        span { class: "font-medium text-buy", "Queued next map" }
                                        span { class: "nums text-muted", "{queued.compact_summary()}" }
                                    }
                                    span { class: "block truncate text-value", "{queued.name}" }
                                }
                            }
                            if session.manual_map_count > 0 {
                                div { class: "flex items-center justify-between rounded-[4px] border border-line bg-sunken px-3 py-1.5 text-xs text-muted",
                                    span { "Manual maps" }
                                    span { class: "nums text-value", "+{session.manual_map_count}" }
                                }
                            }
                            if session.runs.is_empty() {
                                div { class: "rounded-[5px] border border-line bg-sunken px-3 py-5 text-center text-xs text-faint",
                                    "No map runs logged yet"
                                }
                            } else {
                                {
                                    let total_runs = run_rows.len();
                                    let shown_runs = &run_rows[..total_runs.min(runs_limit())];
                                    let hidden_runs = total_runs.saturating_sub(shown_runs.len());
                                    rsx! {
                                        div { class: "space-y-2",
                                            div { class: "rounded-[5px] border border-line bg-sunken divide-y divide-hairline-row",
                                                for (run, arrive_cls) in shown_runs.iter() {
                                        div {
                                            key: "run-{run.id}",
                                            class: "space-y-1 px-3 py-2 {arrive_cls}",
                                            div { class: "flex items-center justify-between gap-2",
                                                div { class: "flex min-w-0 items-center gap-1.5",
                                                    span { class: "nums text-xs text-faint", "#{run.id}" }
                                                    span { class: "truncate text-xs font-medium text-value",
                                                        "{run.area_name}"
                                                    }
                                                    if let Some(lvl) = run.area_level {
                                                        span { class: "nums text-xs text-muted",
                                                            "Lvl {lvl}"
                                                        }
                                                    }
                                                }
                                                span { class: "nums shrink-0 text-xs text-muted",
                                                    if run.ended_at.is_none() {
                                                        "In map · {format_duration_compact(run.active_secs)}"
                                                    } else {
                                                        "{format_duration_compact(run.active_secs)}"
                                                    }
                                                }
                                            }
                                            if let Some(snap) = &run.map_snapshot {
                                                div { class: "space-y-1 pl-5",
                                                    span { class: "nums block text-xs text-buy",
                                                        "{snap.compact_summary()}"
                                                    }
                                                    for mod_line in snap.mod_lines.iter().take(4) {
                                                        span { class: "block truncate text-xs text-muted",
                                                            "{mod_line}"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                            }
                                            if hidden_runs > 0 {
                                                div { class: "flex items-center justify-between gap-2 text-xs text-muted",
                                                    span { class: "nums",
                                                        "Showing {shown_runs.len()} of {total_runs}"
                                                    }
                                                    div { class: "flex items-center gap-1.5",
                                                        button {
                                                            r#type: "button",
                                                            class: "btn-ghost btn-sm nums",
                                                            onclick: move |_| {
                                                                let next = runs_limit.peek().saturating_add(40);
                                                                runs_limit.set(next);
                                                            },
                                                            "Show {hidden_runs.min(40)} more"
                                                        }
                                                        if hidden_runs > 40 {
                                                            button {
                                                                r#type: "button",
                                                                class: "btn-ghost btn-sm nums",
                                                                onclick: move |_| runs_limit.set(total_runs),
                                                                "Show all"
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
                    },
                }
            }
        }
    }
}

fn format_import_notice(
    res: crate::sessions::PriceCheckImportOutcome,
    starred_only: bool,
) -> String {
    if res.imported > 0 {
        let mut msg = format!(
            "Imported {} {}item{}.",
            res.imported,
            if starred_only { "starred " } else { "" },
            if res.imported == 1 { "" } else { "s" }
        );
        if res.skipped_unit_mismatch > 0 {
            use std::fmt::Write as _;
            let _ = write!(
                msg,
                " Skipped {} with different currency unit.",
                res.skipped_unit_mismatch
            );
        }
        if res.skipped_cap > 0 {
            use std::fmt::Write as _;
            let _ = write!(
                msg,
                " Skipped {} after hitting the 500-line loot cap.",
                res.skipped_cap
            );
        }
        return msg;
    }
    if res.skipped_unit_mismatch > 0 {
        return format!(
            "Skipped {} item{} with a different currency unit.",
            res.skipped_unit_mismatch,
            if res.skipped_unit_mismatch == 1 {
                ""
            } else {
                "s"
            }
        );
    }
    if starred_only {
        "No new starred items to import.".to_owned()
    } else {
        "No new priced items found in Price Check since session start.".to_owned()
    }
}

/// Docked inline Start Session composer (`DetailPane`).
#[component]
pub fn StartSessionPane(
    game: Game,
    league: String,
    presets: Vec<FarmingPreset>,
    initial_preset_id: Option<u64>,
    sessions_handle: SessionsHandle,
    client: Option<ApiClient>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_started: EventHandler<u64>,
    on_close: EventHandler<()>,
) -> Element {
    let price_index = (sessions_handle.price_index)();
    let base_unit = price_index.as_ref().map_or_else(
        || match game {
            Game::Poe1 => "c".to_owned(),
            Game::Poe2 => "ex".to_owned(),
        },
        |idx| idx.response().base_unit.clone(),
    );
    let divine_rate = price_index
        .as_ref()
        .and_then(|idx| idx.response().divine_rate);

    let initial_preset = initial_preset_id
        .and_then(|pid| presets.iter().find(|p| p.id == pid))
        .or_else(|| presets.first());

    let mut synced_initial_preset = use_signal(|| initial_preset_id);
    let mut selected_preset_id = use_signal(|| initial_preset.map(|p| p.id));
    let mut name_input = use_signal(|| {
        initial_preset.map_or_else(|| "Farming Session".to_owned(), |p| p.name.clone())
    });
    let mut strategy_input =
        use_signal(|| initial_preset.map_or_else(String::new, |p| p.name.clone()));
    let mut loadout_items =
        use_signal(|| initial_preset.map_or_else(Vec::new, |p| p.loadout.clone()));
    let mut extra_cost_input = use_signal(|| {
        initial_preset.map_or_else(
            || "0".to_owned(),
            |p| format_input_number(p.extra_cost_per_map_base),
        )
    });
    let mut notes_input =
        use_signal(|| initial_preset.map_or_else(String::new, |p| p.notes.clone()));
    let mut draft_customized = use_signal(|| false);
    let mut pending_preset_id = use_signal(|| Option::<u64>::None);
    let mut form_error = use_signal(|| Option::<(Option<&'static str>, String)>::None);

    if *synced_initial_preset.peek() != initial_preset_id {
        synced_initial_preset.set(initial_preset_id);
        let picked = initial_preset_id
            .and_then(|pid| presets.iter().find(|p| p.id == pid))
            .or_else(|| presets.first());
        selected_preset_id.set(picked.map(|p| p.id));
        name_input.set(picked.map_or_else(|| "Farming Session".to_owned(), |p| p.name.clone()));
        strategy_input.set(picked.map_or_else(String::new, |p| p.name.clone()));
        loadout_items.set(picked.map_or_else(Vec::new, |p| p.loadout.clone()));
        extra_cost_input.set(picked.map_or_else(
            || "0".to_owned(),
            |p| format_input_number(p.extra_cost_per_map_base),
        ));
        notes_input.set(picked.map_or_else(String::new, |p| p.notes.clone()));
        draft_customized.set(false);
        pending_preset_id.set(None);
        form_error.set(None);
    }

    let cost_per_map: f64 = loadout_items()
        .iter()
        .map(LoadoutItem::cost_per_map_base)
        .sum::<f64>()
        + parse_non_negative_or_zero(&extra_cost_input(), "").unwrap_or(0.0);

    let stats = vec![
        WindowStat {
            label: "Cost / map".to_owned(),
            value: format!("{} {base_unit}", format_amount(cost_per_map)),
        },
        WindowStat {
            label: "Items".to_owned(),
            value: loadout_items().len().to_string(),
        },
    ];

    let presets_for_select = presets.clone();
    let presets_for_apply = presets.clone();
    let pending_preset = pending_preset_id()
        .and_then(|pid| presets.iter().find(|p| p.id == pid))
        .cloned();
    let start_err = form_error();
    let start_err_field = start_err.as_ref().and_then(|(f, _)| *f);
    let start_err_text = start_err.as_ref().map(|(_, m)| m.clone());
    let start_name_bad = start_err_field == Some("start-session-name");

    let league_for_start = league.clone();
    let base_unit_for_start = base_unit.clone();
    let mut submit_start = move || {
        let trimmed_name = name_input.peek().trim().to_owned();
        if trimmed_name.is_empty() {
            form_error.set(Some((
                Some("start-session-name"),
                "Enter a session name.".to_owned(),
            )));
            focus_dom_field("start-session-name");
            return;
        }
        let extra = match parse_non_negative_or_zero(
            &extra_cost_input.peek(),
            "Extra cost per map must be a plain number of 0 or greater.",
        ) {
            Ok(v) => v,
            Err(msg) => {
                form_error.set(Some((Some("loadout-extra-cost"), msg.to_owned())));
                focus_dom_field("loadout-extra-cost");
                return;
            }
        };
        let session = FarmingSession {
            id: 0,
            game,
            realm: Realm::Pc,
            league: league_for_start.clone(),
            name: trimmed_name,
            strategy_name: strategy_input.peek().clone(),
            preset_id: *selected_preset_id.peek(),
            base_unit: base_unit_for_start.clone(),
            divine_rate,
            loadout: loadout_items.peek().clone(),
            extra_cost_per_map_base: extra,
            started_at: Utc::now().timestamp(),
            status: SessionStatus::Active,
            active_map_secs: 0,
            hideout_secs: 0,
            afk_secs: 0,
            manual_map_count: 0,
            runs: Vec::new(),
            loot: Vec::new(),
            notes: notes_input.peek().clone(),
            next_run_id: 1,
            next_loot_id: 1,
            last_overflow_instance_id: None,
            last_overflow_instance_seed: None,
            pending_map_snapshot: None,
        };
        match sessions_handle.start_session(session) {
            Ok(id) => {
                form_error.set(None);
                on_started.call(id);
            }
            Err(msg) => {
                let field_id = if msg.to_ascii_lowercase().contains("name") {
                    Some("start-session-name")
                } else {
                    None
                };
                form_error.set(Some((field_id, msg.to_owned())));
                if let Some(id) = field_id {
                    focus_dom_field(id);
                }
            }
        }
    };

    rsx! {
        DetailPane {
            title: "Start Session".to_owned(),
            swap_key: Some("start-session".to_owned()),
            phase,
            stats,
            onclose: move |()| on_close.call(()),

            form {
                class: "space-y-4",
                novalidate: true,
                onsubmit: move |ev| {
                    ev.prevent_default();
                    submit_start();
                },
                if !presets.is_empty() {
                    div { class: "space-y-2",
                        label { r#for: "start-session-preset", class: "label-sc mb-1 block",
                            "Preset"
                        }
                        div { class: "relative",
                            select {
                                id: "start-session-preset",
                                class: "field field-select w-full",
                                value: pending_preset_id()
                                    .or(selected_preset_id())
                                    .map_or_else(|| "custom".to_owned(), |id| id.to_string()),
                                onchange: move |ev| {
                                    let raw = ev.value();
                                    if raw == "custom" {
                                        selected_preset_id.set(None);
                                        pending_preset_id.set(None);
                                    } else if let Ok(pid) = raw.parse::<u64>()
                                        && let Some(p) = presets_for_select.iter().find(|p| p.id == pid)
                                    {
                                        if *draft_customized.peek() {
                                            pending_preset_id.set(Some(pid));
                                        } else {
                                            selected_preset_id.set(Some(pid));
                                            pending_preset_id.set(None);
                                            name_input.set(p.name.clone());
                                            strategy_input.set(p.name.clone());
                                            loadout_items.set(p.loadout.clone());
                                            extra_cost_input.set(format_input_number(p.extra_cost_per_map_base));
                                            notes_input.set(p.notes.clone());
                                        }
                                    }
                                },
                                option { value: "custom", "Custom loadout" }
                                for p in &presets {
                                    option {
                                        key: "opt-{p.id}",
                                        value: "{p.id}",
                                        "{p.name} ({format_amount(p.cost_per_map_base())} {base_unit}/map)"
                                    }
                                }
                            }
                            span {
                                class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-muted",
                                "aria-hidden": "true",
                                Glyph { kind: GlyphKind::ChevronDown, size: 12 }
                            }
                        }
                        if let Some(pending) = pending_preset {
                            {
                                let pid = pending.id;
                                rsx! {
                                    div { class: "flex flex-wrap items-center justify-between gap-2 rounded-[5px] border border-warn-edge bg-warn-tint px-3 py-2 text-xs text-value",
                                        div { class: "flex items-center gap-1.5",
                                            Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0 text-warn".to_owned() }
                                            span { "Replace current edits with \"{pending.name}\"?" }
                                        }
                                        div { class: "flex items-center gap-1.5",
                                            button {
                                                r#type: "button",
                                                class: "btn-bronze btn-sm",
                                                onclick: move |_| {
                                                    if let Some(p) = presets_for_apply.iter().find(|p| p.id == pid) {
                                                        selected_preset_id.set(Some(pid));
                                                        name_input.set(p.name.clone());
                                                        strategy_input.set(p.name.clone());
                                                        loadout_items.set(p.loadout.clone());
                                                        extra_cost_input.set(format_input_number(p.extra_cost_per_map_base));
                                                        notes_input.set(p.notes.clone());
                                                        draft_customized.set(false);
                                                    }
                                                    pending_preset_id.set(None);
                                                },
                                                "Apply preset"
                                            }
                                            button {
                                                r#type: "button",
                                                class: "btn-ghost btn-sm",
                                                onclick: move |_| pending_preset_id.set(None),
                                                "Keep edits"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                div { class: "grid grid-cols-1 gap-3 sm:grid-cols-2",
                    div {
                        label { r#for: "start-session-name", class: "label-sc mb-1 block", "Session name" }
                        input {
                            id: "start-session-name",
                            r#type: "text",
                            class: if start_name_bad { "field field-error w-full" } else { "field w-full" },
                            aria_invalid: start_name_bad.to_string(),
                            aria_describedby: start_name_bad.then_some("start-session-err"),
                            value: "{name_input()}",
                            oninput: move |ev| {
                                name_input.set(ev.value());
                                draft_customized.set(true);
                                form_error.set(None);
                            },
                        }
                    }
                    div {
                        label { r#for: "start-session-strategy", class: "label-sc mb-1 block", "Strategy group" }
                        input {
                            id: "start-session-strategy",
                            r#type: "text",
                            class: "field w-full",
                            placeholder: "e.g. T16 Ambush Strongbox",
                            value: "{strategy_input()}",
                            oninput: move |ev| {
                                strategy_input.set(ev.value());
                                draft_customized.set(true);
                                form_error.set(None);
                            },
                        }
                    }
                }

                LoadoutBuilder {
                    items: loadout_items,
                    extra_cost_input,
                    base_unit: base_unit.clone(),
                    price_index,
                    client,
                    on_commit: Some(EventHandler::new(move |_| draft_customized.set(true))),
                    extra_cost_invalid: start_err_field == Some("loadout-extra-cost"),
                    extra_cost_err_id: Some("start-session-err"),
                    on_extra_cost_input: Some(EventHandler::new(move |()| {
                        draft_customized.set(true);
                        form_error.set(None);
                    })),
                }

                div {
                    label { r#for: "start-session-notes", class: "label-sc mb-1 block", "Notes" }
                    input {
                        id: "start-session-notes",
                        r#type: "text",
                        class: "field w-full",
                        placeholder: "Optional atlas / craft note",
                        value: "{notes_input()}",
                        oninput: move |ev| {
                            notes_input.set(ev.value());
                            draft_customized.set(true);
                        },
                    }
                }

                FieldErrorBanner { id: Some("start-session-err".to_owned()), error: start_err_text }

                div { class: "flex items-center justify-end gap-2 border-t border-line pt-3",
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: move |_| on_close.call(()),
                        "Cancel"
                    }
                    button {
                        r#type: "submit",
                        class: "btn-bronze btn-sm",
                        Glyph { kind: GlyphKind::Sessions, size: 12 }
                        span { "Start Session" }
                    }
                }
            }
        }
    }
}

/// Docked inline Preset creator/editor (`DetailPane`).
#[component]
pub fn PresetEditorPane(
    game: Game,
    league: String,
    editing: Option<FarmingPreset>,
    sessions_handle: SessionsHandle,
    client: Option<ApiClient>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_saved: EventHandler<()>,
    on_deleted: EventHandler<u64>,
    on_close: EventHandler<()>,
) -> Element {
    let price_index = (sessions_handle.price_index)();
    let base_unit = price_index.as_ref().map_or_else(
        || match game {
            Game::Poe1 => "c".to_owned(),
            Game::Poe2 => "ex".to_owned(),
        },
        |idx| idx.response().base_unit.clone(),
    );

    let edit_id = editing.as_ref().map(|p| p.id);
    let mut synced_key = use_signal(|| edit_id);
    let mut name_input = use_signal(|| {
        editing
            .as_ref()
            .map_or_else(String::new, |p| p.name.clone())
    });
    let mut notes_input = use_signal(|| {
        editing
            .as_ref()
            .map_or_else(String::new, |p| p.notes.clone())
    });
    let mut loadout_items = use_signal(|| {
        editing
            .as_ref()
            .map_or_else(Vec::new, |p| p.loadout.clone())
    });
    let mut extra_cost_input = use_signal(|| {
        editing.as_ref().map_or_else(
            || "0".to_owned(),
            |p| format_input_number(p.extra_cost_per_map_base),
        )
    });
    let mut form_error = use_signal(|| Option::<(Option<&'static str>, String)>::None);

    if *synced_key.peek() != edit_id {
        synced_key.set(edit_id);
        name_input.set(
            editing
                .as_ref()
                .map_or_else(String::new, |p| p.name.clone()),
        );
        notes_input.set(
            editing
                .as_ref()
                .map_or_else(String::new, |p| p.notes.clone()),
        );
        loadout_items.set(
            editing
                .as_ref()
                .map_or_else(Vec::new, |p| p.loadout.clone()),
        );
        extra_cost_input.set(editing.as_ref().map_or_else(
            || "0".to_owned(),
            |p| format_input_number(p.extra_cost_per_map_base),
        ));
        form_error.set(None);
    }

    let cost_per_map: f64 = loadout_items()
        .iter()
        .map(LoadoutItem::cost_per_map_base)
        .sum::<f64>()
        + parse_non_negative_or_zero(&extra_cost_input(), "").unwrap_or(0.0);

    let title = if edit_id.is_some() {
        "Edit Preset".to_owned()
    } else {
        "New Preset".to_owned()
    };
    let stats = vec![
        WindowStat {
            label: "Cost / map".to_owned(),
            value: format!("{} {base_unit}", format_amount(cost_per_map)),
        },
        WindowStat {
            label: "Items".to_owned(),
            value: loadout_items().len().to_string(),
        },
    ];

    let created_at = editing
        .as_ref()
        .map_or_else(|| Utc::now().timestamp(), |p| p.created_at);
    let preset_err = form_error();
    let preset_err_field = preset_err.as_ref().and_then(|(f, _)| *f);
    let preset_err_text = preset_err.as_ref().map(|(_, m)| m.clone());
    let preset_name_bad = preset_err_field == Some("preset-name-input");

    let league_for_save = league.clone();
    let mut submit_preset = move || {
        let trimmed_name = name_input.peek().trim().to_owned();
        if trimmed_name.is_empty() {
            form_error.set(Some((
                Some("preset-name-input"),
                "Enter a preset name.".to_owned(),
            )));
            focus_dom_field("preset-name-input");
            return;
        }
        let extra = match parse_non_negative_or_zero(
            &extra_cost_input.peek(),
            "Extra cost per map must be a plain number of 0 or greater.",
        ) {
            Ok(v) => v,
            Err(msg) => {
                form_error.set(Some((Some("loadout-extra-cost"), msg.to_owned())));
                focus_dom_field("loadout-extra-cost");
                return;
            }
        };
        let preset = FarmingPreset {
            id: edit_id.unwrap_or(0),
            game,
            realm: Realm::Pc,
            league: league_for_save.clone(),
            name: trimmed_name,
            notes: notes_input.peek().clone(),
            loadout: loadout_items.peek().clone(),
            extra_cost_per_map_base: extra,
            created_at,
            updated_at: Utc::now().timestamp(),
        };
        let res = if edit_id.is_some() {
            sessions_handle.update_preset(preset)
        } else {
            sessions_handle.add_preset(preset).map(|_| ())
        };
        match res {
            Ok(()) => {
                form_error.set(None);
                on_saved.call(());
            }
            Err(msg) => {
                let field_id = if msg.to_ascii_lowercase().contains("name") {
                    Some("preset-name-input")
                } else {
                    None
                };
                form_error.set(Some((field_id, msg.to_owned())));
                if let Some(id) = field_id {
                    focus_dom_field(id);
                }
            }
        }
    };

    rsx! {
        DetailPane {
            title,
            swap_key: Some(format!("preset-{}", edit_id.unwrap_or(0))),
            phase,
            stats,
            onclose: move |()| on_close.call(()),

            form {
                class: "space-y-4",
                novalidate: true,
                onsubmit: move |ev| {
                    ev.prevent_default();
                    submit_preset();
                },
                div {
                    label { r#for: "preset-name-input", class: "label-sc mb-1 block", "Preset name" }
                    input {
                        id: "preset-name-input",
                        r#type: "text",
                        class: if preset_name_bad { "field field-error w-full" } else { "field w-full" },
                        aria_invalid: preset_name_bad.to_string(),
                        aria_describedby: preset_name_bad.then_some("preset-editor-err"),
                        placeholder: if game == Game::Poe1 {
                            "e.g. T16 Strongbox Ambush"
                        } else {
                            "e.g. T15 Breach + Ritual"
                        },
                        value: "{name_input()}",
                        oninput: move |ev| {
                            name_input.set(ev.value());
                            form_error.set(None);
                        },
                    }
                }

                LoadoutBuilder {
                    items: loadout_items,
                    extra_cost_input,
                    base_unit: base_unit.clone(),
                    price_index,
                    client,
                    on_commit: None,
                    extra_cost_invalid: preset_err_field == Some("loadout-extra-cost"),
                    extra_cost_err_id: Some("preset-editor-err"),
                    on_extra_cost_input: Some(EventHandler::new(move |()| form_error.set(None))),
                }

                div {
                    label { r#for: "preset-notes-input", class: "label-sc mb-1 block", "Notes" }
                    input {
                        id: "preset-notes-input",
                        r#type: "text",
                        class: "field w-full",
                        placeholder: "Optional atlas / tablet note",
                        value: "{notes_input()}",
                        oninput: move |ev| notes_input.set(ev.value()),
                    }
                }

                FieldErrorBanner { id: Some("preset-editor-err".to_owned()), error: preset_err_text }

                div { class: "flex items-center justify-between gap-2 border-t border-line pt-3",
                    if let Some(pid) = edit_id {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm text-danger-text",
                            onclick: move |_| on_deleted.call(pid),
                            "Delete"
                        }
                    } else {
                        span {}
                    }
                    div { class: "flex items-center gap-2",
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: move |_| on_close.call(()),
                            "Cancel"
                        }
                        button {
                            r#type: "submit",
                            class: "btn-bronze btn-sm",
                            "Save Preset"
                        }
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
    fn editable_number_formatter_round_trips_through_decimal_parser_without_commas() {
        for &val in &[0.0, 0.25, 6.5, 12.345, 150.5, 1500.0, 4500.25, 125_000.0] {
            let text = format_input_number(val);
            assert!(
                !text.contains(','),
                "editable input string {text:?} must not contain thousands commas"
            );
            let parsed = parse_decimal_input(&text).expect("must parse back cleanly");
            assert!(
                (parsed - val).abs() < 1e-6,
                "expected {val}, got {parsed} from {text:?}"
            );
        }
    }
}

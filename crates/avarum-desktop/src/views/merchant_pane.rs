//! Docked `DetailPane` editors for the Merchant Tab sales ledger & stale-listing
//! repricer: `NewMerchantPane`, `MerchantDetailPane`, and `ImportHistoryPane`.

use avarum_core::flips::FlipStrategy;
use avarum_core::item_parser::ParsedItem;
use avarum_core::merchant::{
    MerchantCategory, MerchantEntry, MerchantStatus, MerchantUpdate, NewMerchantInput, RepriceCue,
    parse_trade_history_json,
};
use avarum_core::{Game, Realm};
use chrono::Utc;
use dioxus::prelude::*;

use crate::flips::FlipDraft;
use crate::format::{format_signed_percent, parse_decimal_input};
use crate::merchant::{MerchantDraft, MerchantHandle};
use crate::trade_client::TradeClient;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    DetailPane, FieldErrorBanner, FigureSize, PresencePhase, PriceFigure, SwitchToggle, WindowStat,
};
use crate::views::ledger_pane::{LogFlipAction, format_hold_duration, format_input_number};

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

/// Docked `DetailPane` for adding a new Merchant Tab listing (optionally prefilled from `Ctrl+C`).
#[component]
pub fn NewMerchantPane(
    game: Game,
    league: String,
    live_div_rate: Option<f64>,
    #[props(default = None)] initial_draft: Option<MerchantDraft>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_created: EventHandler<u64>,
    on_close: EventHandler<()>,
) -> Element {
    let merchant = use_context::<MerchantHandle>();
    let init = initial_draft.clone();
    let default_unit = "div";
    let mut item_input = use_signal(|| {
        init.as_ref()
            .map_or_else(String::new, |d| d.item_name.clone())
    });
    let mut base_type = use_signal(|| {
        init.as_ref()
            .map_or_else(String::new, |d| d.base_type.clone())
    });
    let mut category = use_signal(|| {
        init.as_ref()
            .map_or(MerchantCategory::Other, |d| d.category)
    });
    let mut craft_tag = use_signal(String::new);
    let mut qty_input = use_signal(|| {
        init.as_ref()
            .map_or_else(|| "1".to_owned(), |d| format_input_number(d.quantity))
    });
    let mut price_input = use_signal(|| {
        init.as_ref()
            .and_then(|d| d.listed_price)
            .map_or_else(String::new, format_input_number)
    });
    let mut unit = use_signal(|| {
        init.as_ref()
            .map_or_else(|| default_unit.to_owned(), |d| d.listed_unit.clone())
    });
    let mut tab_input = use_signal(String::new);
    let mut notes_input = use_signal(String::new);
    let mut snapshot = use_signal(|| init.as_ref().map(|d| d.item_snapshot.clone()));
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut last_draft = use_signal(|| initial_draft.clone());

    if *last_draft.peek() != initial_draft {
        last_draft.set(initial_draft.clone());
        item_input.set(
            initial_draft
                .as_ref()
                .map_or_else(String::new, |d| d.item_name.clone()),
        );
        base_type.set(
            initial_draft
                .as_ref()
                .map_or_else(String::new, |d| d.base_type.clone()),
        );
        category.set(
            initial_draft
                .as_ref()
                .map_or(MerchantCategory::Other, |d| d.category),
        );
        qty_input.set(
            initial_draft
                .as_ref()
                .map_or_else(|| "1".to_owned(), |d| format_input_number(d.quantity)),
        );
        price_input.set(
            initial_draft
                .as_ref()
                .and_then(|d| d.listed_price)
                .map_or_else(String::new, format_input_number),
        );
        unit.set(
            initial_draft
                .as_ref()
                .map_or_else(|| default_unit.to_owned(), |d| d.listed_unit.clone()),
        );
        craft_tag.set(String::new());
        tab_input.set(String::new());
        notes_input.set(String::new());
        snapshot.set(initial_draft.as_ref().map(|d| d.item_snapshot.clone()));
        error_msg.set(None);
    }

    let unit_choices = unit_options_for(game, &unit());

    let mut submit = {
        let mh = merchant.clone();
        let lg = league.clone();
        move || {
            let name = item_input().trim().to_owned();
            if name.is_empty() {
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
            let Some(price) = parse_decimal_input(&price_input())
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
            else {
                error_msg.set(Some("Listed price must be zero or positive.".to_owned()));
                return;
            };
            let input = NewMerchantInput {
                external_id: None,
                game,
                realm: Realm::Pc,
                league: lg.clone(),
                item_name: name,
                base_type: base_type(),
                category: category(),
                craft_tag: craft_tag(),
                quantity: qty,
                listed_price: price,
                listed_unit: unit(),
                divine_rate: live_div_rate,
                listed_at: None,
                tab_name: tab_input(),
                item_snapshot: snapshot(),
                sold: None,
                notes: notes_input(),
            };
            match mh.add_entry(input) {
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
            title: "Log Listing".to_owned(),
            swap_key: Some("new-merchant".to_owned()),
            phase,
            stats: Vec::new(),
            onclose: on_close,

            FieldErrorBanner { error: error_msg() }

            div { class: "space-y-3",
                if snapshot().is_some() {
                    div { class: "step-neutral flex items-center justify-between px-3 py-2 text-xs",
                        span { class: "label-sc", "Item Snapshot" }
                        span { class: "text-profit", "Captured (permanent)" }
                    }
                }

                div { class: "space-y-1",
                    label { r#for: "new-merch-item", class: "label-sc block", "Item" }
                    input {
                        id: "new-merch-item",
                        r#type: "text",
                        class: "field w-full",
                        placeholder: "Mageblood, Viper Fang Amethyst Ring…",
                        value: "{item_input}",
                        oninput: move |ev| item_input.set(ev.value()),
                    }
                }

                div { class: "grid grid-cols-2 gap-2.5",
                    div { class: "space-y-1",
                        label { r#for: "new-merch-cat", class: "label-sc block", "Category" }
                        select {
                            id: "new-merch-cat",
                            class: "field w-full",
                            value: "{category().as_str()}",
                            onchange: move |ev| {
                                let v = ev.value();
                                if let Some(c) = MerchantCategory::ALL.into_iter().find(|c| c.as_str() == v) {
                                    category.set(c);
                                }
                            },
                            for c in MerchantCategory::ALL {
                                option { value: "{c.as_str()}", "{c.label()}" }
                            }
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "new-merch-tag", class: "label-sc block", "Craft / Source Tag" }
                        input {
                            id: "new-merch-tag",
                            r#type: "text",
                            class: "field w-full",
                            placeholder: "Harvest, Boss, Flip…",
                            value: "{craft_tag}",
                            oninput: move |ev| craft_tag.set(ev.value()),
                        }
                    }
                }

                div { class: "grid grid-cols-3 gap-2.5",
                    div { class: "space-y-1",
                        label { r#for: "new-merch-qty", class: "label-sc block", "Qty" }
                        input {
                            id: "new-merch-qty",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            value: "{qty_input}",
                            oninput: move |ev| qty_input.set(ev.value()),
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "new-merch-price", class: "label-sc block", "Total Ask" }
                        input {
                            id: "new-merch-price",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            placeholder: "0",
                            value: "{price_input}",
                            oninput: move |ev| price_input.set(ev.value()),
                        }
                    }
                    div { class: "space-y-1",
                        label { class: "label-sc block", "Unit" }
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

                div { class: "grid grid-cols-2 gap-2.5",
                    div { class: "space-y-1",
                        label { r#for: "new-merch-tab", class: "label-sc block", "Merchant Tab" }
                        input {
                            id: "new-merch-tab",
                            r#type: "text",
                            class: "field w-full",
                            placeholder: "Sales 1",
                            value: "{tab_input}",
                            oninput: move |ev| tab_input.set(ev.value()),
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "new-merch-notes", class: "label-sc block", "Notes" }
                        input {
                            id: "new-merch-notes",
                            r#type: "text",
                            class: "field w-full",
                            placeholder: "Optional note",
                            value: "{notes_input}",
                            oninput: move |ev| notes_input.set(ev.value()),
                        }
                    }
                }

                div { class: "flex items-center gap-2 pt-1",
                    button {
                        r#type: "button",
                        class: "btn-bronze flex-1",
                        onclick: move |_| submit(),
                        Glyph { kind: GlyphKind::Check, size: 13 }
                        span { "Save Listing" }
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

/// Docked `DetailPane` for inspecting a [`MerchantEntry`], viewing its permanently preserved
/// item snapshot, repricing stale/over-floor listings, marking sold/pulled, or launching Price Check.
#[component]
pub fn MerchantDetailPane(
    entry: MerchantEntry,
    cue: RepriceCue,
    live_div_rate: Option<f64>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_recheck_item: EventHandler<ParsedItem>,
    on_removed: EventHandler<MerchantEntry>,
    on_close: EventHandler<()>,
) -> Element {
    let merchant = use_context::<MerchantHandle>();
    let entry_id = entry.id;
    let now_secs = Utc::now().timestamp();

    let mut sold_price_input = use_signal(|| format_input_number(entry.listed_price));
    let mut sold_unit_input = use_signal(|| entry.listed_unit.clone());
    let mut edit_item = use_signal(|| entry.item_name.clone());
    let mut edit_cat = use_signal(|| entry.category);
    let mut edit_tag = use_signal(|| entry.craft_tag.clone());
    let mut edit_qty = use_signal(|| format_input_number(entry.quantity));
    let mut edit_price = use_signal(|| format_input_number(entry.listed_price));
    let mut edit_unit = use_signal(|| entry.listed_unit.clone());
    let mut edit_tab = use_signal(|| entry.tab_name.clone());
    let mut edit_notes = use_signal(|| entry.notes.clone());
    let mut reset_clock = use_signal(|| true);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let mut saved_flash = use_signal(|| false);
    let mut last_id = use_signal(|| entry_id);
    let ask_sync_key = (
        entry_id,
        entry.listed_price.to_bits(),
        entry.listed_unit.clone(),
    );
    let mut last_ask_key = use_signal(|| ask_sync_key.clone());

    if *last_id.peek() != entry_id {
        last_id.set(entry_id);
        last_ask_key.set(ask_sync_key);
        sold_price_input.set(format_input_number(entry.listed_price));
        sold_unit_input.set(entry.listed_unit.clone());
        edit_item.set(entry.item_name.clone());
        edit_cat.set(entry.category);
        edit_tag.set(entry.craft_tag.clone());
        edit_qty.set(format_input_number(entry.quantity));
        edit_price.set(format_input_number(entry.listed_price));
        edit_unit.set(entry.listed_unit.clone());
        edit_tab.set(entry.tab_name.clone());
        edit_notes.set(entry.notes.clone());
        error_msg.set(None);
        saved_flash.set(false);
    } else if *last_ask_key.peek() != ask_sync_key {
        last_ask_key.set(ask_sync_key);
        sold_price_input.set(format_input_number(entry.listed_price));
        sold_unit_input.set(entry.listed_unit.clone());
    }

    let age_label = format_hold_duration(entry.age_secs(now_secs));
    let stats = vec![
        WindowStat {
            label: "Category".to_owned(),
            value: entry.category.label().to_owned(),
        },
        WindowStat {
            label: if entry.is_sold() { "TTS" } else { "Age" }.to_owned(),
            value: age_label,
        },
    ];

    let unit_choices = unit_options_for(entry.game, &entry.listed_unit);
    let dirty = edit_item().trim() != entry.item_name
        || edit_cat() != entry.category
        || edit_tag().trim() != entry.craft_tag
        || edit_qty().trim() != format_input_number(entry.quantity)
        || edit_price().trim() != format_input_number(entry.listed_price)
        || edit_unit().trim() != entry.listed_unit
        || edit_tab().trim() != entry.tab_name
        || edit_notes().trim() != entry.notes;

    let flip_draft = {
        // Active listings represent sell asks rather than acquisition cost, so seed
        // `cost_basis: 0.0` (matching `OrderSide::Sell`) and record proceeds on `Sold`.
        let (cost_basis, realized_exit, unit) = match &entry.status {
            MerchantStatus::Sold {
                sold_price,
                sold_unit,
                ..
            } => (0.0, Some(*sold_price), sold_unit.clone()),
            _ => (0.0, None, entry.listed_unit.clone()),
        };
        FlipDraft {
            strategy: FlipStrategy::Manual,
            item: entry.item_name.clone(),
            quantity: entry.quantity,
            cost_basis,
            unit,
            divine_rate: live_div_rate.or(entry.divine_rate),
            gold_spent: None,
            realized_exit,
            notes: if entry.craft_tag.is_empty() {
                "Merchant Tab".to_owned()
            } else {
                format!("Merchant Tab · {}", entry.craft_tag)
            },
        }
    };

    rsx! {
        DetailPane {
            title: entry.item_name.clone(),
            swap_key: Some(format!("merchant-{entry_id}")),
            phase,
            stats,
            onclose: on_close,

            FieldErrorBanner { error: error_msg() }

            // Hero price figure + repricing alert cues
            section { class: "space-y-3",
                div { class: "flex items-baseline justify-between gap-3 py-1",
                    match &entry.status {
                        MerchantStatus::Sold { sold_price, sold_unit, .. } => rsx! {
                            span { class: "label-sc", "Sold For" }
                            PriceFigure {
                                value: *sold_price,
                                unit: sold_unit.clone(),
                                size: FigureSize::Glance,
                            }
                        },
                        MerchantStatus::Listed => rsx! {
                            span { class: "label-sc", "Listed Ask" }
                            PriceFigure {
                                value: entry.listed_price,
                                unit: entry.listed_unit.clone(),
                                size: FigureSize::Glance,
                            }
                        },
                        MerchantStatus::Pulled { .. } => rsx! {
                            span { class: "label-sc", "Pulled Ask" }
                            PriceFigure {
                                value: entry.listed_price,
                                unit: entry.listed_unit.clone(),
                                size: FigureSize::Glance,
                            }
                        },
                    }
                }

                if cue.needs_reprice {
                    div { class: "flex flex-wrap items-center gap-2",
                        if cue.is_stale {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Clock, size: 11 }
                                "Stale listing"
                            }
                        }
                        if cue.is_above_floor {
                            span { class: "tag tag-warn",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                if let Some(drift) = cue.drift_pct {
                                    "Above floor (+{drift * 100.0:.0}%)"
                                } else {
                                    "Above floor"
                                }
                            }
                        }
                    }
                }

                if let Some(floor_div) = cue.floor_div {
                    div { class: "step-neutral flex items-center justify-between px-3 py-2 text-xs",
                        span { class: "label-sc", "Live Index Floor" }
                        div { class: "flex items-center gap-2",
                            PriceFigure { value: floor_div, unit: "div".to_owned() }
                            if let Some(drift) = cue.drift_pct {
                                span {
                                    class: if cue.is_above_floor {
                                        "nums text-xs font-medium text-warn"
                                    } else {
                                        "nums text-xs text-muted"
                                    },
                                    "{format_signed_percent(drift)}"
                                }
                            }
                        }
                    }
                }

                // Quick actions: Re-check Price (if snapshot stored) + Log to Flips
                div { class: "flex flex-wrap items-center gap-2",
                    if let Some(ref snap) = entry.item_snapshot {
                        button {
                            r#type: "button",
                            class: "btn-bronze btn-sm",
                            onclick: {
                                let item_snap = snap.clone();
                                move |_| on_recheck_item.call(item_snap.clone())
                            },
                            Glyph { kind: GlyphKind::PriceCheck, size: 13 }
                            span { "Re-check Price" }
                        }
                    }
                    LogFlipAction {
                        game: entry.game,
                        league: entry.league.clone(),
                        draft: flip_draft,
                        label: "Log to Flips".to_owned(),
                    }
                }
            }

            // Permanently preserved item snapshot mods (survives GGG 24h rolloff)
            if let Some(ref snap) = entry.item_snapshot {
                if !snap.mods.is_empty() {
                    section { class: "well p-3 space-y-1.5",
                        div { class: "flex items-center justify-between",
                            h3 { class: "label-sc", "Saved Item Mods" }
                            if let Some(ilvl) = snap.item_level {
                                span { class: "nums text-xs text-muted", "iLvl {ilvl}" }
                            }
                        }
                        ul { class: "space-y-1 text-xs text-body",
                            for (mod_idx, m) in snap.mods.iter().take(10).enumerate() {
                                li { key: "{mod_idx}", class: "truncate", title: "{m.text}", "{m.text}" }
                            }
                        }
                    }
                }
            }

            // Lifecycle actions: Mark Sold / Mark Pulled (when Listed) or Relist
            if entry.is_listed() {
                section { class: "well p-3 space-y-2.5",
                    h3 { class: "label-sc", "Record Sale" }
                    div { class: "grid grid-cols-2 gap-2",
                        div { class: "space-y-1",
                            label { r#for: "merch-sold-price", class: "label-sc block", "Sold Price" }
                            input {
                                id: "merch-sold-price",
                                r#type: "text",
                                inputmode: "decimal",
                                class: "field nums w-full",
                                value: "{sold_price_input}",
                                oninput: move |ev| sold_price_input.set(ev.value()),
                            }
                        }
                        div { class: "space-y-1",
                            label { class: "label-sc block", "Unit" }
                            div { class: "seg w-full", role: "group", aria_label: "Sale currency unit",
                                for u in unit_choices.clone() {
                                    {
                                        let active = sold_unit_input().eq_ignore_ascii_case(&u);
                                        let u_click = u.clone();
                                        rsx! {
                                            button {
                                                key: "sold-{u}",
                                                r#type: "button",
                                                class: "seg-btn flex-1",
                                                aria_pressed: active.to_string(),
                                                onclick: move |_| sold_unit_input.set(u_click.clone()),
                                                "{u}"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "flex items-center gap-2",
                        button {
                            r#type: "button",
                            class: "btn-bronze flex-1",
                            onclick: {
                                let mh = merchant.clone();
                                move |_| {
                                    let Some(price) = parse_decimal_input(&sold_price_input())
                                        .ok()
                                        .filter(|v| v.is_finite() && *v >= 0.0)
                                    else {
                                        error_msg.set(Some("Enter a valid sold price.".to_owned()));
                                        return;
                                    };
                                    match mh.mark_sold(
                                        entry_id,
                                        price,
                                        &sold_unit_input(),
                                        live_div_rate.or(entry.divine_rate),
                                    ) {
                                        Ok(()) => error_msg.set(None),
                                        Err(e) => error_msg.set(Some(e)),
                                    }
                                }
                            },
                            Glyph { kind: GlyphKind::Check, size: 13 }
                            span { "Mark Sold" }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm",
                            onclick: {
                                let mh = merchant.clone();
                                move |_| {
                                    mh.mark_pulled(entry_id);
                                }
                            },
                            "Pull"
                        }
                    }
                }
            } else {
                div { class: "flex items-center gap-2",
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        onclick: {
                            let mh = merchant.clone();
                            move |_| {
                                mh.relist_entry(entry_id);
                            }
                        },
                        "Relist"
                    }
                }
            }

            // Reprice / Edit Metadata Form
            section { class: "space-y-2.5 border-t border-line pt-3",
                h3 { class: "label-sc", "Reprice & Edit" }
                div { class: "space-y-1",
                    label { r#for: "edit-merch-item", class: "label-sc block", "Item" }
                    input {
                        id: "edit-merch-item",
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
                        label { r#for: "edit-merch-cat", class: "label-sc block", "Category" }
                        select {
                            id: "edit-merch-cat",
                            class: "field w-full",
                            value: "{edit_cat().as_str()}",
                            onchange: move |ev| {
                                let v = ev.value();
                                if let Some(c) = MerchantCategory::ALL.into_iter().find(|c| c.as_str() == v) {
                                    edit_cat.set(c);
                                    saved_flash.set(false);
                                }
                            },
                            for c in MerchantCategory::ALL {
                                option { value: "{c.as_str()}", "{c.label()}" }
                            }
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "edit-merch-tag", class: "label-sc block", "Craft Tag" }
                        input {
                            id: "edit-merch-tag",
                            r#type: "text",
                            class: "field w-full",
                            value: "{edit_tag}",
                            oninput: move |ev| {
                                edit_tag.set(ev.value());
                                saved_flash.set(false);
                            },
                        }
                    }
                }
                div { class: "grid grid-cols-3 gap-2",
                    div { class: "space-y-1",
                        label { r#for: "edit-merch-qty", class: "label-sc block", "Qty" }
                        input {
                            id: "edit-merch-qty",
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
                        label { r#for: "edit-merch-price", class: "label-sc block", "Ask" }
                        input {
                            id: "edit-merch-price",
                            r#type: "text",
                            inputmode: "decimal",
                            class: "field nums w-full",
                            value: "{edit_price}",
                            oninput: move |ev| {
                                edit_price.set(ev.value());
                                saved_flash.set(false);
                            },
                        }
                    }
                    div { class: "space-y-1",
                        label { class: "label-sc block", "Unit" }
                        div { class: "seg w-full", role: "group", aria_label: "Edit currency unit",
                            for u in unit_choices.clone() {
                                {
                                    let active = edit_unit().eq_ignore_ascii_case(&u);
                                    let u_click = u.clone();
                                    rsx! {
                                        button {
                                            key: "edit-{u}",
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
                div { class: "grid grid-cols-2 gap-2",
                    div { class: "space-y-1",
                        label { r#for: "edit-merch-tab", class: "label-sc block", "Tab" }
                        input {
                            id: "edit-merch-tab",
                            r#type: "text",
                            class: "field w-full",
                            value: "{edit_tab}",
                            oninput: move |ev| {
                                edit_tab.set(ev.value());
                                saved_flash.set(false);
                            },
                        }
                    }
                    div { class: "space-y-1",
                        label { r#for: "edit-merch-notes", class: "label-sc block", "Notes" }
                        input {
                            id: "edit-merch-notes",
                            r#type: "text",
                            class: "field w-full",
                            value: "{edit_notes}",
                            oninput: move |ev| {
                                edit_notes.set(ev.value());
                                saved_flash.set(false);
                            },
                        }
                    }
                }
                if entry.is_listed() {
                    SwitchToggle {
                        label: "Reset age clock on price change".to_owned(),
                        checked: reset_clock(),
                        onchange: move |v| reset_clock.set(v),
                    }
                }
                div { class: "flex items-center justify-between gap-2 pt-1",
                    button {
                        r#type: "button",
                        class: "btn-steel btn-sm",
                        disabled: !dirty,
                        title: (!dirty).then_some("No unsaved changes"),
                        onclick: {
                            let mh = merchant.clone();
                            move |_| {
                                let Some(qty) = parse_decimal_input(&edit_qty())
                                    .ok()
                                    .filter(|v| v.is_finite() && *v > 0.0)
                                else {
                                    error_msg.set(Some("Quantity must be greater than zero.".to_owned()));
                                    return;
                                };
                                let Some(price) = parse_decimal_input(&edit_price())
                                    .ok()
                                    .filter(|v| v.is_finite() && *v >= 0.0)
                                else {
                                    error_msg.set(Some("Listed price must be zero or positive.".to_owned()));
                                    return;
                                };
                                match mh.update_entry(
                                    entry_id,
                                    &MerchantUpdate {
                                        item_name: edit_item(),
                                        category: edit_cat(),
                                        craft_tag: edit_tag(),
                                        quantity: qty,
                                        listed_price: price,
                                        listed_unit: edit_unit(),
                                        divine_rate: entry.divine_rate.or(live_div_rate),
                                        tab_name: edit_tab(),
                                        notes: edit_notes(),
                                        reset_listed_clock: reset_clock(),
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
                            let mh = merchant.clone();
                            move |_| {
                                if let Some(removed) = mh.remove_entry(entry_id) {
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

/// Docked `DetailPane` for opt-in manual GGG Trade History sync or offline JSON receipt import.
#[component]
pub fn ImportHistoryPane(
    game: Game,
    league: String,
    live_div_rate: Option<f64>,
    trade_client: Option<TradeClient>,
    #[props(default = None)] phase: Option<PresencePhase>,
    on_close: EventHandler<()>,
) -> Element {
    let merchant = use_context::<MerchantHandle>();
    let mut json_input = use_signal(String::new);
    let mut syncing = use_signal(|| false);
    let mut status_msg = use_signal(|| Option::<String>::None);
    let mut error_msg = use_signal(|| Option::<String>::None);
    let has_session = trade_client.as_ref().is_some_and(TradeClient::has_session);
    let json_placeholder = r#"{ "result": [ ... ] }"#;

    rsx! {
        DetailPane {
            title: "Sync & Import History".to_owned(),
            swap_key: Some("import-history".to_owned()),
            phase,
            stats: Vec::new(),
            onclose: on_close,

            FieldErrorBanner { error: error_msg() }

            if let Some(msg) = status_msg() {
                div { class: "step-neutral flex items-center gap-2 px-3 py-2 text-xs text-profit",
                    Glyph { kind: GlyphKind::Check, size: 13 }
                    span { "{msg}" }
                }
            }

            // Opt-in manual-click GGG Trade History sync (zero background polling)
            section { class: "well p-3 space-y-2.5",
                div { class: "flex items-center justify-between",
                    h3 { class: "label-sc", "GGG Trade History" }
                    span { class: "text-xs text-muted",
                        if has_session { "POESESSID ready" } else { "No POESESSID" }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn-steel w-full",
                    disabled: syncing() || !has_session,
                    onclick: {
                        let tc_opt = trade_client.clone();
                        let mh = merchant.clone();
                        let lg = league.clone();
                        move |_| {
                            let Some(tc) = tc_opt.clone() else {
                                error_msg.set(Some("Trade client is unavailable.".to_owned()));
                                return;
                            };
                            syncing.set(true);
                            error_msg.set(None);
                            status_msg.set(None);
                            let mh_inner = mh.clone();
                            let lg_inner = lg.clone();
                            spawn(async move {
                                match tc.fetch_merchant_history(game, &lg_inner).await {
                                    Ok(sales) => {
                                        match mh_inner.import_sales(
                                            game,
                                            Realm::Pc,
                                            &lg_inner,
                                            &sales,
                                            live_div_rate,
                                        ) {
                                            Ok((added, dupes)) => {
                                                status_msg.set(Some(format!(
                                                    "Imported {added} sales ({dupes} duplicates skipped)."
                                                )));
                                            }
                                            Err(e) => error_msg.set(Some(e)),
                                        }
                                    }
                                    Err(err) => error_msg.set(Some(err.user_message())),
                                }
                                syncing.set(false);
                            });
                        }
                    },
                    Glyph { kind: GlyphKind::Refresh, size: 13 }
                    span {
                        if syncing() {
                            "Syncing…"
                        } else {
                            "Sync History Now"
                        }
                    }
                }
            }

            // Offline JSON receipt paste import (zero cookie required)
            section { class: "space-y-2.5 border-t border-line pt-3",
                label { r#for: "merch-import-json", class: "label-sc block", "Paste History JSON" }
                textarea {
                    id: "merch-import-json",
                    rows: "7",
                    class: "field font-mono text-xs w-full",
                    placeholder: "{json_placeholder}",
                    value: "{json_input}",
                    oninput: move |ev| json_input.set(ev.value()),
                }
                button {
                    r#type: "button",
                    class: "btn-bronze w-full",
                    onclick: {
                        let mh = merchant.clone();
                        let lg = league.clone();
                        move |_| {
                            error_msg.set(None);
                            status_msg.set(None);
                            match parse_trade_history_json(&json_input(), Utc::now().timestamp()) {
                                Ok(sales) => {
                                    match mh.import_sales(
                                        game,
                                        Realm::Pc,
                                        &lg,
                                        &sales,
                                        live_div_rate,
                                    ) {
                                        Ok((added, dupes)) => {
                                            status_msg.set(Some(format!(
                                                "Imported {added} sales ({dupes} duplicates skipped)."
                                            )));
                                            if added > 0 {
                                                json_input.set(String::new());
                                            }
                                        }
                                        Err(e) => error_msg.set(Some(e)),
                                    }
                                }
                                Err(e) => error_msg.set(Some(e)),
                            }
                        }
                    },
                    Glyph { kind: GlyphKind::Paste, size: 13 }
                    span { "Import JSON" }
                }
            }
        }
    }
}

//! Pure local PoE 1 Siveran Vorici Chromatic Orb calculator.

use avarum_core::chromatics::{
    ChromaticsError, Item as ChromaticItem, Method, MethodId, SocketChances, Want, methods,
    socket_chances, tries_to,
};
use dioxus::prelude::*;

use crate::format::{format_amount, format_int};
use crate::routes::{SavedChromaticsState, ViewMemoryHandle};
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    BoardRowAction, DEFAULT_EXIT_MS, DetailPane, SocketColor, SocketRing, Tip, WindowStat,
    handle_board_row_keydown, is_transient_int_draft, select_visible_calc_error,
    should_show_calc_error, use_deferred_validation, use_presence_value,
};

/// Parses an optional unsigned integer field (blank counts as `0`) with sentence errors.
pub fn parse_optional_u32(raw: &str, label: &str, max: u32) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let val = trimmed
        .parse::<u32>()
        .map_err(|_| format!("{label} must be a whole number."))?;
    if val > max {
        return Err(format!("{label} must be at most {max}."));
    }
    Ok(val)
}

/// Parses a required `u8` field bounded to `min..=max` with sentence-form errors.
pub fn parse_required_u8(raw: &str, label: &str, min: u8, max: u8) -> Result<u8, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} is required."));
    }
    let val = trimmed
        .parse::<u8>()
        .map_err(|_| format!("{label} must be a whole number."))?;
    if val < min || val > max {
        return Err(format!("{label} must be between {min} and {max}."));
    }
    Ok(val)
}

/// Clamps wanted `(red, green, blue)` socket counts so their sum never exceeds `sockets`.
pub const fn clamp_wanted_sockets(
    mut red: u8,
    mut green: u8,
    mut blue: u8,
    sockets: u8,
) -> (u8, u8, u8) {
    while red.saturating_add(green).saturating_add(blue) > sockets {
        if blue > 0 {
            blue -= 1;
        } else if green > 0 {
            green -= 1;
        } else {
            red = red.saturating_sub(1);
        }
    }
    (red, green, blue)
}

/// Splits stored wanted `(red, green, blue)` socket counts into the active counts
/// that fit inside `sockets` and the set-aside overflow preserved if `sockets` increases again.
pub const fn split_wanted_sockets(
    red: u8,
    green: u8,
    blue: u8,
    sockets: u8,
) -> ((u8, u8, u8), (u8, u8, u8)) {
    let (ar, ag, ab) = clamp_wanted_sockets(red, green, blue, sockets);
    (
        (ar, ag, ab),
        (
            red.saturating_sub(ar),
            green.saturating_sub(ag),
            blue.saturating_sub(ab),
        ),
    )
}

/// Commits the visible active `(red, green, blue)` counts while decrementing the
/// chosen colour by 1 (`0` = red, `1` = green, `2` = blue), preventing set-aside
/// sockets of other colours from jumping in when stepping down.
pub const fn decrement_wanted_colour(
    active_red: u8,
    active_green: u8,
    active_blue: u8,
    colour_idx: u8,
) -> (u8, u8, u8) {
    match colour_idx {
        0 => (active_red.saturating_sub(1), active_green, active_blue),
        1 => (active_red, active_green.saturating_sub(1), active_blue),
        _ => (active_red, active_green, active_blue.saturating_sub(1)),
    }
}

const fn encode_method_id(id: MethodId) -> &'static str {
    match id {
        MethodId::Chromatic => "chromatic",
        MethodId::Two => "two",
        MethodId::Three => "three",
        MethodId::Four => "four",
    }
}

fn decode_method_id(raw: &str) -> Option<MethodId> {
    match raw {
        "chromatic" => Some(MethodId::Chromatic),
        "two" => Some(MethodId::Two),
        "three" => Some(MethodId::Three),
        "four" => Some(MethodId::Four),
        _ => None,
    }
}

/// Formats a probability for chromatic methods with extra precision for tiny off-colour chances.
pub fn format_chromatic_chance(chance: f64) -> String {
    if !chance.is_finite() || chance <= 0.0 {
        return "0%".to_owned();
    }
    let pct = (chance * 100.0).clamp(0.0, 100.0);
    if pct >= 99.95 {
        "100%".to_owned()
    } else if pct >= 10.0 {
        format!("{pct:.1}%")
    } else if pct >= 0.1 {
        format!("{pct:.2}%")
    } else if pct >= 0.001 {
        format!("{pct:.4}%")
    } else {
        "<0.001%".to_owned()
    }
}

/// Formats expected tries or orb counts for chromatic outcomes.
pub fn format_chromatic_count(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    if value >= 1_000_000.0 {
        format!("{:.2}M", value / 1_000_000.0)
    } else {
        format_amount(value)
    }
}

fn chromatic_error_sentence(err: &ChromaticsError) -> String {
    match err {
        ChromaticsError::InvalidLevel(_) => "Item Level must be between 1 and 100.".to_owned(),
        ChromaticsError::InvalidSockets(_) => "Socket count must be between 1 and 6.".to_owned(),
        ChromaticsError::TooManyWanted { wanted, sockets } => {
            format!("Wanted colours ({wanted}) exceed the item's {sockets} sockets.")
        }
    }
}

/// Pure local Siveran Vorici Chromatic Orb calculator.
#[component]
pub fn ChromaticsView(close_detail_seq: u64) -> Element {
    let view_mem = use_context::<ViewMemoryHandle>();
    let saved = use_hook(|| view_mem.get_chromatics().map(std::rc::Rc::new));

    let mut str_input = use_signal(|| {
        saved
            .as_ref()
            .map_or_else(|| "0".to_owned(), |s| s.str_input.clone())
    });
    let mut dex_input = use_signal(|| {
        saved
            .as_ref()
            .map_or_else(|| "0".to_owned(), |s| s.dex_input.clone())
    });
    let mut int_input = use_signal(|| {
        saved
            .as_ref()
            .map_or_else(|| "155".to_owned(), |s| s.int_input.clone())
    });
    let mut ilvl_input = use_signal(|| {
        saved
            .as_ref()
            .map_or_else(|| "84".to_owned(), |s| s.ilvl_input.clone())
    });
    let mut qual_input = use_signal(|| {
        saved
            .as_ref()
            .map_or_else(|| "20".to_owned(), |s| s.qual_input.clone())
    });
    let mut sockets = use_signal(|| saved.as_ref().map_or(6u8, |s| s.sockets));

    let mut want_red = use_signal(|| saved.as_ref().map_or(3u8, |s| s.want_red));
    let mut want_green = use_signal(|| saved.as_ref().map_or(2u8, |s| s.want_green));
    let mut want_blue = use_signal(|| saved.as_ref().map_or(0u8, |s| s.want_blue));

    let mut selected_method = use_signal(|| {
        saved
            .as_ref()
            .and_then(|s| s.selected_method.as_deref())
            .and_then(decode_method_id)
    });
    let mut last_close = use_signal(|| close_detail_seq);
    let mut validation = use_deferred_validation();
    let mut last_valid =
        use_signal(|| Option::<(ChromaticItem, Want, SocketChances, Vec<Method>)>::None);

    let mem_save = view_mem.clone();
    use_effect(move || {
        mem_save.set_chromatics(SavedChromaticsState {
            str_input: str_input(),
            dex_input: dex_input(),
            int_input: int_input(),
            ilvl_input: ilvl_input(),
            qual_input: qual_input(),
            sockets: sockets(),
            want_red: want_red(),
            want_green: want_green(),
            want_blue: want_blue(),
            selected_method: selected_method().map(|m| encode_method_id(m).to_owned()),
        });
    });

    use_effect(use_reactive(&close_detail_seq, move |seq| {
        if *last_close.peek() != seq {
            last_close.set(seq);
            selected_method.set(None);
        }
    }));

    let str_raw = str_input();
    let dex_raw = dex_input();
    let int_raw = int_input();
    let ilvl_raw = ilvl_input();
    let qual_raw = qual_input();

    let str_res = parse_optional_u32(&str_raw, "STR", 1_000);
    let dex_res = parse_optional_u32(&dex_raw, "DEX", 1_000);
    let int_res = parse_optional_u32(&int_raw, "INT", 1_000);
    let ilvl_res = parse_required_u8(&ilvl_raw, "Item Level", 1, 100);
    let qual_res =
        parse_optional_u32(&qual_raw, "Quality", 30).map(|q| u8::try_from(q).unwrap_or(30));

    let cur_sockets = sockets();
    let ((r_cnt, g_cnt, b_cnt), (aside_r, aside_g, aside_b)) =
        split_wanted_sockets(want_red(), want_green(), want_blue(), cur_sockets);
    let wanted_sum = r_cnt.saturating_add(g_cnt).saturating_add(b_cnt);
    let aside_sum = aside_r.saturating_add(aside_g).saturating_add(aside_b);
    let any_cnt = cur_sockets.saturating_sub(wanted_sum);

    let parsed: Result<(ChromaticItem, Want, SocketChances, Vec<Method>), String> = (|| {
        let str_req = str_res.clone()?;
        let dex_req = dex_res.clone()?;
        let int_req = int_res.clone()?;
        let level = ilvl_res.clone()?;
        let quality = qual_res.clone()?;
        if wanted_sum == 0 {
            return Err("Pick at least one colour you want.".to_owned());
        }
        let item = ChromaticItem {
            str_req,
            dex_req,
            int_req,
            level,
            quality,
            sockets: cur_sockets,
        };
        let want = Want {
            red: r_cnt,
            green: g_cnt,
            blue: b_cnt,
        };
        let chances = socket_chances(item).map_err(|e| chromatic_error_sentence(&e))?;
        let list = methods(item, want).map_err(|e| chromatic_error_sentence(&e))?;
        Ok((item, want, chances, list))
    })();

    let has_any_err = parsed.is_err();
    use_effect(use_reactive(&has_any_err, move |err| {
        if !err {
            validation.clear_pending();
        }
    }));

    if let Ok(ref valid) = parsed
        && last_valid.peek().as_ref() != Some(valid)
    {
        last_valid.set(Some(valid.clone()));
    }
    let effective_results = parsed
        .as_ref()
        .ok()
        .cloned()
        .or_else(|| last_valid.peek().clone());
    let results_stale = parsed.is_err();

    let open_method = selected_method().and_then(|mid| {
        effective_results
            .as_ref()
            .and_then(|(_, _, _, list)| list.iter().find(|m| m.id == mid).cloned())
            .filter(|m| m.chance.is_some())
    });
    let present_method = use_presence_value(open_method, DEFAULT_EXIT_MS);
    let pane_cls = if present_method.is_some() {
        "board-has-pane"
    } else {
        ""
    };

    let revealed = validation.is_revealed();
    let str_err =
        should_show_calc_error(str_res.is_err(), is_transient_int_draft(&str_raw), revealed);
    let dex_err =
        should_show_calc_error(dex_res.is_err(), is_transient_int_draft(&dex_raw), revealed);
    let int_err =
        should_show_calc_error(int_res.is_err(), is_transient_int_draft(&int_raw), revealed);
    let ilvl_deferrable = is_transient_int_draft(&ilvl_raw);
    let ilvl_err = should_show_calc_error(ilvl_res.is_err(), ilvl_deferrable, revealed);
    let qual_err = should_show_calc_error(
        qual_res.is_err(),
        is_transient_int_draft(&qual_raw),
        revealed,
    );
    let visible_err = select_visible_calc_error(
        &[
            (str_res.as_ref().err().map(String::as_str), false),
            (dex_res.as_ref().err().map(String::as_str), false),
            (int_res.as_ref().err().map(String::as_str), false),
            (ilvl_res.as_ref().err().map(String::as_str), ilvl_deferrable),
            (qual_res.as_ref().err().map(String::as_str), false),
            (parsed.as_ref().err().map(String::as_str), true),
        ],
        revealed,
    )
    .map(str::to_owned);
    let results_locked = visible_err.is_some();
    let present_aside = use_presence_value(
        (aside_sum > 0).then_some((aside_r, aside_g, aside_b)),
        DEFAULT_EXIT_MS,
    );
    let present_err = use_presence_value(visible_err.clone(), DEFAULT_EXIT_MS);

    rsx! {
        div { class: "flex h-full min-h-0 flex-1 flex-col overflow-hidden min-[1120px]:flex-row {pane_cls}",
            div { class: "short-vp-scroll flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto min-[1120px]:overflow-hidden px-6 py-5 space-y-4",
                // Header
                div { class: "flex shrink-0 flex-wrap items-end justify-between gap-3",
                    h1 { class: "title-page",
                        "Chromatics"
                    }
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: move |_| {
                            validation.clear_pending();
                            str_input.set("0".to_owned());
                            dex_input.set("0".to_owned());
                            int_input.set("155".to_owned());
                            ilvl_input.set("84".to_owned());
                            qual_input.set("20".to_owned());
                            sockets.set(6);
                            want_red.set(3);
                            want_green.set(2);
                            want_blue.set(0);
                            selected_method.set(None);
                        },
                        "Reset defaults"
                    }
                }

                // Inputs plate: 5 numeric item stats + Sockets & Wanted colours
                div { class: "panel-card shrink-0 space-y-4 p-4",
                    div { class: "grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5",
                        div { class: "space-y-1",
                            label { r#for: "chr-str", class: "label-sc block", "STR" }
                            input {
                                id: "chr-str",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if str_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: str_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("chr-error") } else { None },
                                value: "{str_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    let s = parse_optional_u32(&next, "STR", 1_000);
                                    validation.note_edit(s.is_err());
                                    str_input.set(next);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "chr-dex", class: "label-sc block", "DEX" }
                            input {
                                id: "chr-dex",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if dex_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: dex_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("chr-error") } else { None },
                                value: "{dex_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    let d = parse_optional_u32(&next, "DEX", 1_000);
                                    validation.note_edit(d.is_err());
                                    dex_input.set(next);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "chr-int", class: "label-sc block", "INT" }
                            input {
                                id: "chr-int",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if int_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: int_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("chr-error") } else { None },
                                value: "{int_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    let i = parse_optional_u32(&next, "INT", 1_000);
                                    validation.note_edit(i.is_err());
                                    int_input.set(next);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "chr-ilvl", class: "label-sc block", "Item Level" }
                            input {
                                id: "chr-ilvl",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if ilvl_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: ilvl_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("chr-error") } else { None },
                                value: "{ilvl_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    validation.note_edit(
                                        parse_required_u8(&next, "Item Level", 1, 100).is_err(),
                                    );
                                    ilvl_input.set(next);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                        div { class: "space-y-1",
                            label { r#for: "chr-qual", class: "label-sc block", "Quality %" }
                            input {
                                id: "chr-qual",
                                r#type: "text",
                                inputmode: "numeric",
                                class: if qual_err { "field field-error nums w-full text-right" } else { "field nums w-full text-right" },
                                aria_invalid: qual_err.to_string(),
                                aria_describedby: if visible_err.is_some() { Some("chr-error") } else { None },
                                value: "{qual_raw}",
                                oninput: move |ev| {
                                    let next = ev.value();
                                    validation.note_edit(
                                        parse_optional_u32(&next, "Quality", 30).is_err(),
                                    );
                                    qual_input.set(next);
                                },
                                onblur: move |_| validation.reveal_now(),
                                onkeydown: move |ev| {
                                    if ev.key() == Key::Escape {
                                        ev.stop_propagation();
                                    }
                                },
                            }
                        }
                    }

                    // Sockets selector + Wanted colour steppers + live socket ring preview
                    div { class: "flex flex-wrap items-center justify-between gap-4 border-t border-line pt-3.5",
                        div { class: "flex flex-wrap items-center gap-4",
                            div { class: "flex items-center gap-2",
                                span { class: "label-sc", "Sockets" }
                                div { class: "seg", role: "group", aria_label: "Socket count",
                                    for n in 1u8..=6u8 {
                                        button {
                                            r#type: "button",
                                            class: "seg-btn min-w-7 px-2",
                                            aria_pressed: (cur_sockets == n).to_string(),
                                            onclick: move |_| {
                                                sockets.set(n);
                                            },
                                            "{n}"
                                        }
                                    }
                                }
                            }
                            div { class: "flex flex-wrap items-center gap-3",
                                span { class: "label-sc", "Wanted" }
                                ColourStepper {
                                    color: SocketColor::Red,
                                    label: "Red".to_owned(),
                                    count: r_cnt,
                                    can_inc: wanted_sum < cur_sockets,
                                    ondec: move |()| {
                                        let ((ar, ag, ab), _) = split_wanted_sockets(
                                            *want_red.peek(),
                                            *want_green.peek(),
                                            *want_blue.peek(),
                                            *sockets.peek(),
                                        );
                                        let (nr, ng, nb) = decrement_wanted_colour(ar, ag, ab, 0);
                                        validation.note_edit(nr == 0 && ng == 0 && nb == 0);
                                        want_red.set(nr);
                                        want_green.set(ng);
                                        want_blue.set(nb);
                                    },
                                    oninc: move |()| {
                                        let s = *sockets.peek();
                                        let ((ar, ag, ab), _) = split_wanted_sockets(
                                            *want_red.peek(),
                                            *want_green.peek(),
                                            *want_blue.peek(),
                                            s,
                                        );
                                        if ar.saturating_add(ag).saturating_add(ab) < s {
                                            want_red.set(ar.saturating_add(1));
                                            want_green.set(ag);
                                            want_blue.set(ab);
                                        }
                                    },
                                }
                                ColourStepper {
                                    color: SocketColor::Green,
                                    label: "Green".to_owned(),
                                    count: g_cnt,
                                    can_inc: wanted_sum < cur_sockets,
                                    ondec: move |()| {
                                        let ((ar, ag, ab), _) = split_wanted_sockets(
                                            *want_red.peek(),
                                            *want_green.peek(),
                                            *want_blue.peek(),
                                            *sockets.peek(),
                                        );
                                        let (nr, ng, nb) = decrement_wanted_colour(ar, ag, ab, 1);
                                        validation.note_edit(nr == 0 && ng == 0 && nb == 0);
                                        want_red.set(nr);
                                        want_green.set(ng);
                                        want_blue.set(nb);
                                    },
                                    oninc: move |()| {
                                        let s = *sockets.peek();
                                        let ((ar, ag, ab), _) = split_wanted_sockets(
                                            *want_red.peek(),
                                            *want_green.peek(),
                                            *want_blue.peek(),
                                            s,
                                        );
                                        if ar.saturating_add(ag).saturating_add(ab) < s {
                                            want_red.set(ar);
                                            want_green.set(ag.saturating_add(1));
                                            want_blue.set(ab);
                                        }
                                    },
                                }
                                ColourStepper {
                                    color: SocketColor::Blue,
                                    label: "Blue".to_owned(),
                                    count: b_cnt,
                                    can_inc: wanted_sum < cur_sockets,
                                    ondec: move |()| {
                                        let ((ar, ag, ab), _) = split_wanted_sockets(
                                            *want_red.peek(),
                                            *want_green.peek(),
                                            *want_blue.peek(),
                                            *sockets.peek(),
                                        );
                                        let (nr, ng, nb) = decrement_wanted_colour(ar, ag, ab, 2);
                                        validation.note_edit(nr == 0 && ng == 0 && nb == 0);
                                        want_red.set(nr);
                                        want_green.set(ng);
                                        want_blue.set(nb);
                                    },
                                    oninc: move |()| {
                                        let s = *sockets.peek();
                                        let ((ar, ag, ab), _) = split_wanted_sockets(
                                            *want_red.peek(),
                                            *want_green.peek(),
                                            *want_blue.peek(),
                                            s,
                                        );
                                        if ar.saturating_add(ag).saturating_add(ab) < s {
                                            want_red.set(ar);
                                            want_green.set(ag);
                                            want_blue.set(ab.saturating_add(1));
                                        }
                                    },
                                }
                            }
                        }

                        div {
                            class: "flex items-center gap-1.5",
                            aria_label: "Target sockets preview",
                            for i in 0..r_cnt {
                                span { key: "tgt-r-{i}", class: "inline-flex socket-fade-in",
                                    SocketRing { color: SocketColor::Red }
                                }
                            }
                            for i in 0..g_cnt {
                                span { key: "tgt-g-{i}", class: "inline-flex socket-fade-in",
                                    SocketRing { color: SocketColor::Green }
                                }
                            }
                            for i in 0..b_cnt {
                                span { key: "tgt-b-{i}", class: "inline-flex socket-fade-in",
                                    SocketRing { color: SocketColor::Blue }
                                }
                            }
                            for i in 0..any_cnt {
                                span { key: "tgt-a-{i}", class: "inline-flex socket-fade-in",
                                    SocketRing { color: SocketColor::Any }
                                }
                            }
                            if let Some(((ar, ag, ab), aside_phase)) = present_aside {
                                div {
                                    class: "socket-aside-group ml-2 flex items-center gap-1 rounded-sm border border-dashed border-line-strong bg-sunken px-1.5 py-0.5 opacity-80",
                                    "data-state": aside_phase.data_state(),
                                    aria_hidden: if aside_phase.is_exiting() { Some("true") } else { None },
                                    title: "Set aside while sockets < wanted; raising Sockets restores them (stepping − commits active counts)",
                                    aria_label: "Set aside sockets",
                                    for i in 0..ar {
                                        span { key: "aside-r-{i}", class: "inline-flex socket-fade-in",
                                            SocketRing { color: SocketColor::Red, small: true }
                                        }
                                    }
                                    for i in 0..ag {
                                        span { key: "aside-g-{i}", class: "inline-flex socket-fade-in",
                                            SocketRing { color: SocketColor::Green, small: true }
                                        }
                                    }
                                    for i in 0..ab {
                                        span { key: "aside-b-{i}", class: "inline-flex socket-fade-in",
                                            SocketRing { color: SocketColor::Blue, small: true }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Validation banner (smooth drop-fade in and collapse-fade out)
                if let Some((msg, err_phase)) = present_err {
                    div {
                        class: "banner-slot shrink-0",
                        style: "--banner-gap: 1rem;",
                        "data-state": err_phase.data_state(),
                        aria_hidden: if err_phase.is_exiting() { Some("true") } else { None },
                        div { class: "banner-slot-inner",
                            div {
                                id: "chr-error",
                                role: if err_phase.is_exiting() { None } else { Some("alert") },
                                class: "banner-reveal flex items-center gap-2 rounded-sm border border-danger-edge bg-raised px-4 py-3 text-sm text-danger-text",
                                Glyph { kind: GlyphKind::Warn, size: 15 }
                                span { "{msg}" }
                            }
                        }
                    }
                }

                if let Some((_, _, chances, list)) = &effective_results {
                    {
                        let cheapest_id = list.iter().find(|m| m.chance.is_some()).map(|m| m.id);
                        let results_cls = if results_locked {
                            "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted pointer-events-none transition-opacity duration-fast"
                        } else if results_stale {
                            "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 calc-stale-muted transition-opacity duration-fast"
                        } else {
                            "flex flex-none min-[1120px]:min-h-0 min-[1120px]:flex-1 flex-col space-y-4 transition-opacity duration-fast"
                        };
                        rsx! {
                            div {
                                class: "{results_cls}",
                                aria_busy: results_stale.to_string(),
                                aria_disabled: if results_locked { Some("true") } else { None },
                                aria_describedby: if results_locked { Some("chr-error") } else { None },
                                if results_stale {
                                    span { class: "sr-only",
                                        "Showing previous valid results while input is incomplete or invalid."
                                    }
                                }
                                // Per-socket colour chances strip
                                div { class: "flex shrink-0 flex-wrap items-center gap-x-6 gap-y-2 rounded-sm border border-line bg-raised px-4 py-2.5 text-xs",
                                span { class: "label-sc", "Per Socket" }
                                span { class: "inline-flex items-center gap-1.5 text-value",
                                    SocketRing { color: SocketColor::Red, small: true }
                                    span { class: "nums", "{format_chromatic_chance(chances.red)}" }
                                }
                                span { class: "inline-flex items-center gap-1.5 text-value",
                                    SocketRing { color: SocketColor::Green, small: true }
                                    span { class: "nums", "{format_chromatic_chance(chances.green)}" }
                                }
                                span { class: "inline-flex items-center gap-1.5 text-value",
                                    SocketRing { color: SocketColor::Blue, small: true }
                                    span { class: "nums", "{format_chromatic_chance(chances.blue)}" }
                                }
                                span { class: "inline-flex items-center gap-1.5 text-value",
                                    SocketRing { color: SocketColor::White, small: true }
                                    span { class: "nums", "{format_chromatic_chance(chances.white)}" }
                                }
                            }

                            div { class: "board-card short-vp-calc-board overflow-x-auto overflow-y-visible flex-none min-[1120px]:overflow-auto min-[1120px]:min-h-0 min-[1120px]:flex-1",
                                table { class: "board",
                                    thead {
                                        tr {
                                            th { scope: "col", "Method" }
                                            th { scope: "col", class: "board-detail", "Bench Craft" }
                                            th { scope: "col", class: "text-right", "Per Try" }
                                            th { scope: "col", class: "text-right", "Hit Chance" }
                                            th { scope: "col", class: "text-right board-detail", "Avg Tries" }
                                            th { scope: "col", class: "text-right", aria_sort: "ascending", "Avg Chromatics" }
                                            th { scope: "col", class: "text-right board-detail",
                                                Tip {
                                                    label: "90% Sure".to_owned(),
                                                    detail: "Attempts needed for at least a 90% chance to hit the target colours.".to_owned(),
                                                }
                                            }
                                        }
                                    }
                                    tbody {
                                        {
                                            let usable_indices = dense_usable_row_indices(
                                                list.iter().map(|m| m.chance.is_some()),
                                            );
                                            let usable_len =
                                                usable_indices.iter().flatten().count();
                                            rsx! {
                                                for (method, usable_idx) in list.iter().cloned().zip(usable_indices) {
                                                    {
                                                        let mid = method.id;
                                                        let usable = usable_idx.is_some();
                                                        let is_best = cheapest_id == Some(mid);
                                                        let is_selected = selected_method() == Some(mid);
                                                        let sure_90 = method
                                                            .chance
                                                            .and_then(|c| tries_to(c, 0.9))
                                                            .map(|t| format!("{} tries", format_int(t)));
                                                        let row_dom_id = usable_idx.map(|i| format!("chrom-row-{i}"));
                                                        rsx! {
                                                            tr {
                                                                id: row_dom_id,
                                                                key: "{mid:?}",
                                                                tabindex: if usable && !results_locked { Some("0") } else { None },
                                                                aria_current: (usable && is_selected).then_some("true"),
                                                                "data-lit": is_selected.to_string(),
                                                                "data-muted": (!usable).to_string(),
                                                                onclick: move |_| {
                                                                    if usable && !results_locked {
                                                                        selected_method.set(if is_selected { None } else { Some(mid) });
                                                                    }
                                                                },
                                                                onkeydown: move |ev| {
                                                                    if results_locked {
                                                                        return;
                                                                    }
                                                                    let Some(u_idx) = usable_idx else {
                                                                        return;
                                                                    };
                                                                    match handle_board_row_keydown(
                                                                        &ev,
                                                                        u_idx,
                                                                        usable_len,
                                                                        "chrom-row",
                                                                    ) {
                                                                        Some(BoardRowAction::Activate) => {
                                                                            selected_method.set(if is_selected { None } else { Some(mid) });
                                                                        }
                                                                        Some(BoardRowAction::Close) => selected_method.set(None),
                                                                        None => {}
                                                                    }
                                                                },
                                                        td {
                                                            div { class: "flex items-center gap-2",
                                                                span {
                                                                    class: if usable && is_best {
                                                                        "row-primary font-medium"
                                                                    } else if usable {
                                                                        "row-primary"
                                                                    } else {
                                                                        "text-faint"
                                                                    },
                                                                    "{method.name}"
                                                                }
                                                                if is_best {
                                                                    span { class: "tag tag-profit",
                                                                        Glyph { kind: GlyphKind::Check, size: 11 }
                                                                        "Cheapest"
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        td { class: if usable { "board-detail text-xs text-muted" } else { "board-detail text-xs text-faint" },
                                                            if let Some(bench) = &method.bench {
                                                                "{bench}"
                                                            } else {
                                                                "Orb"
                                                            }
                                                        }
                                                        td { class: if usable { "text-right nums text-body" } else { "text-right nums text-faint" }, "{method.cost} chr" }
                                                        if let (Some(chance), Some(tries), Some(avg)) = (method.chance, method.tries, method.average) {
                                                            td { class: "text-right nums text-body",
                                                                "{format_chromatic_chance(chance)}"
                                                            }
                                                            td { class: "text-right board-detail nums text-body",
                                                                "{format_chromatic_count(tries)}"
                                                            }
                                                            td { class: if is_best { "text-right nums font-medium text-value" } else { "text-right nums text-body" },
                                                                "{format_chromatic_count(avg)} chr"
                                                            }
                                                            td { class: "text-right board-detail nums text-xs text-muted",
                                                                "{sure_90.as_deref().unwrap_or(\"—\")}"
                                                            }
                                                        } else {
                                                            td { colspan: "4", class: "text-right text-xs text-faint",
                                                                if let Some(needs) = method.needs {
                                                                    "Needs {needs} sockets"
                                                                } else {
                                                                    "—"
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
                            }
                            }
                        }
                    }
                }
            }

            if let Some((method, pane_phase)) = present_method {
                {
                    let mut stats = Vec::new();
                    if let Some(bench) = &method.bench {
                        stats.push(WindowStat {
                            label: "Bench".to_owned(),
                            value: bench.clone(),
                        });
                    }
                    if let (Some(chance), Some(tries)) = (method.chance, method.tries) {
                        stats.push(WindowStat {
                            label: "Hit Chance".to_owned(),
                            value: format_chromatic_chance(chance),
                        });
                        stats.push(WindowStat {
                            label: "Avg Tries".to_owned(),
                            value: format_chromatic_count(tries),
                        });
                    }
                    rsx! {
                        DetailPane {
                            title: method.name.clone(),
                            swap_key: Some(format!("chrom-{:?}", method.id)),
                            phase: Some(pane_phase),
                            stats,
                            onclose: move |()| selected_method.set(None),
                            div {
                                class: if results_stale {
                                    "space-y-4 calc-stale-muted transition-opacity duration-fast"
                                } else {
                                    "space-y-4 transition-opacity duration-fast"
                                },
                                aria_busy: results_stale.to_string(),
                            if let Some(avg) = method.average {
                                div { class: "flex items-baseline justify-between gap-4",
                                    span { class: "label-sc", "Expected Cost" }
                                    span { class: "figure-glance text-value",
                                        "{format_chromatic_count(avg)} "
                                        span { class: "text-xs text-muted", "chr" }
                                    }
                                }
                            }
                            if let Some(chance) = method.chance {
                                div { class: "rule-taper" }
                                div { class: "space-y-2",
                                    h3 { class: "label-sc", "Confidence Ladder" }
                                    div { class: "overflow-x-auto",
                                        table { class: "board-static",
                                            thead {
                                                tr {
                                                    th { scope: "col", "Confidence" }
                                                    th { scope: "col", class: "text-right", "Tries" }
                                                    th { scope: "col", class: "text-right", "Chromatics" }
                                                }
                                            }
                                            tbody {
                                                for (label, pct) in [("50%", 0.50), ("75%", 0.75), ("90%", 0.90), ("99%", 0.99)] {
                                                    {
                                                        let n_tries = tries_to(chance, pct);
                                                        let tries_label = n_tries
                                                            .map_or_else(|| "—".to_owned(), format_int);
                                                        let orbs_label = n_tries
                                                            .map(|t| t.saturating_mul(u64::from(method.cost)))
                                                            .map_or_else(
                                                                || "—".to_owned(),
                                                                |o| format!("{} chr", format_int(o)),
                                                            );
                                                        rsx! {
                                                            tr { key: "{label}",
                                                                td { class: "nums text-value", "{label}" }
                                                                td { class: "text-right nums text-body", "{tries_label}" }
                                                                td { class: "text-right nums text-value", "{orbs_label}" }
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
                    }
                }
            }
        }
    }
}

#[component]
fn ColourStepper(
    color: SocketColor,
    label: String,
    count: u8,
    can_inc: bool,
    ondec: EventHandler<()>,
    oninc: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "flex items-center gap-1.5",
            SocketRing { color, small: true }
            div { class: "seg",
                button {
                    r#type: "button",
                    class: "seg-btn px-2",
                    disabled: count == 0,
                    aria_label: "Decrease {label}",
                    onclick: move |_| ondec.call(()),
                    "−"
                }
                span { class: "nums inline-flex min-w-7 items-center justify-center px-1.5 text-sm text-value",
                    "{count}"
                }
                button {
                    r#type: "button",
                    class: "seg-btn px-2",
                    disabled: !can_inc,
                    aria_label: "Increase {label}",
                    onclick: move |_| oninc.call(()),
                    "+"
                }
            }
        }
    }
}

fn dense_usable_row_indices(usable_flags: impl IntoIterator<Item = bool>) -> Vec<Option<usize>> {
    let mut next = 0usize;
    usable_flags
        .into_iter()
        .map(|ok| {
            if ok {
                let idx = next;
                next += 1;
                Some(idx)
            } else {
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_optional_quality_and_required_level() {
        assert_eq!(parse_optional_u32("", "STR", 1_000), Ok(0));
        assert_eq!(parse_optional_u32("", "Quality", 30), Ok(0));
        assert_eq!(parse_optional_u32("155", "STR", 1_000), Ok(155));
        assert!(parse_optional_u32("-5", "STR", 1_000).is_err());
        assert!(parse_optional_u32("31", "Quality", 30).is_err());

        assert_eq!(parse_required_u8("84", "Item Level", 1, 100), Ok(84));
        assert!(parse_required_u8("", "Item Level", 1, 100).is_err());
        assert!(parse_required_u8("0", "Item Level", 1, 100).is_err());
        assert!(parse_required_u8("101", "Item Level", 1, 100).is_err());
    }

    #[test]
    fn clamps_wanted_sockets_and_formats_chances() {
        assert_eq!(clamp_wanted_sockets(3, 2, 1, 4), (3, 1, 0));
        assert_eq!(split_wanted_sockets(3, 2, 1, 4), ((3, 1, 0), (0, 1, 1)));
        assert_eq!(split_wanted_sockets(3, 2, 1, 2), ((2, 0, 0), (1, 2, 1)));
        assert_eq!(split_wanted_sockets(3, 2, 1, 6), ((3, 2, 1), (0, 0, 0)));
        // Sequence: lower sockets (set aside), step down (commits active), raise sockets (stays clean).
        let ((ar, ag, ab), aside) = split_wanted_sockets(3, 2, 1, 4);
        assert_eq!(((ar, ag, ab), aside), ((3, 1, 0), (0, 1, 1)));
        let (nr, ng, nb) = decrement_wanted_colour(ar, ag, ab, 1);
        assert_eq!((nr, ng, nb), (3, 0, 0));
        assert_eq!(split_wanted_sockets(nr, ng, nb, 6), ((3, 0, 0), (0, 0, 0)));
        assert_eq!(decrement_wanted_colour(2, 0, 0, 0), (1, 0, 0));
        assert_eq!(decrement_wanted_colour(1, 1, 1, 2), (1, 1, 0));
        for id in [
            MethodId::Chromatic,
            MethodId::Two,
            MethodId::Three,
            MethodId::Four,
        ] {
            assert_eq!(decode_method_id(encode_method_id(id)), Some(id));
        }
        assert_eq!(decode_method_id("unknown"), None);
        assert_eq!(clamp_wanted_sockets(2, 1, 0, 6), (2, 1, 0));
        assert_eq!(format_chromatic_chance(1.0), "100%");
        assert_eq!(format_chromatic_chance(0.2673), "26.7%");
        assert_eq!(format_chromatic_chance(0.005), "0.50%");
        assert_eq!(format_chromatic_chance(0.00005), "0.0050%");
        assert_eq!(format_chromatic_chance(0.000_001), "<0.001%");
        assert_eq!(format_chromatic_count(1_500_000.0), "1.50M");
        assert_eq!(
            dense_usable_row_indices([true, false, true, false, true]),
            vec![Some(0), None, Some(1), None, Some(2)]
        );
    }
}

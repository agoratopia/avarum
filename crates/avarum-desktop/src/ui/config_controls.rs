//! Shared configuration input controls reused across Settings and Onboarding.

use std::path::PathBuf;

use dioxus::prelude::*;

use crate::config::{HudCorner, HudCustomPosition};
use crate::ui::primitives::FieldErrorBanner;
use crate::views::settings::{
    classify_recorded_hotkey, hud_corner_short_label, hud_custom_marker_style,
};

/// Decision returned by [`resolve_hotkey_blur`] when a hotkey input loses focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyBlurAction {
    /// Ignore blur because recording was exited via keyboard or draft is unchanged.
    Ignore,
    /// Cancel active chord recording on blur.
    CancelRecording,
    /// Validate and commit the edited text draft on blur.
    CommitDraft,
}

/// Resolves what [`HotkeyRecorderField`] should do on input `blur`.
#[must_use]
pub fn resolve_hotkey_blur(
    skip_blur: bool,
    recording: bool,
    draft: &str,
    saved: &str,
    has_error: bool,
) -> HotkeyBlurAction {
    if skip_blur {
        return HotkeyBlurAction::Ignore;
    }
    if recording {
        return HotkeyBlurAction::CancelRecording;
    }
    if draft != saved || has_error {
        HotkeyBlurAction::CommitDraft
    } else {
        HotkeyBlurAction::Ignore
    }
}

/// Hotkey text input with live chord recording, optional clear action, and inline error banner.
#[allow(clippy::too_many_lines)]
#[component]
pub fn HotkeyRecorderField(
    id: String,
    label: String,
    #[props(default = None)] title: Option<String>,
    value: String,
    saved_value: String,
    placeholder: String,
    #[props(default = false)] disabled: bool,
    #[props(default = false)] recording: bool,
    #[props(default = false)] any_recording: bool,
    #[props(default = false)] allow_clear: bool,
    #[props(default = None)] clear_title: Option<String>,
    #[props(default = None)] record_title: Option<String>,
    #[props(default = None)] error: Option<String>,
    on_input: EventHandler<String>,
    on_commit: EventHandler<String>,
    on_revert: EventHandler<()>,
    on_toggle_record: EventHandler<bool>,
    on_cancel_record: EventHandler<()>,
    on_record_error: EventHandler<String>,
    #[props(default = None)] on_clear: Option<EventHandler<()>>,
) -> Element {
    let mut skip_blur = use_signal(|| false);
    let mut prev_recording = use_signal(|| recording);
    if *prev_recording.peek() != recording {
        if recording {
            skip_blur.set(false);
        }
        prev_recording.set(recording);
    }
    let err_id = format!("{id}-err");
    let has_error = error.is_some();
    let input_cls = if has_error {
        "field field-error w-[136px] text-center font-mono text-sm"
    } else if recording {
        "field border-bronze-hi bg-open w-[136px] text-center font-mono text-sm"
    } else {
        "field w-[136px] text-center font-mono text-sm"
    };
    let focus_id = id.clone();
    let rec_tooltip =
        record_title.unwrap_or_else(|| "Record hotkey chord (Esc to cancel)".to_owned());
    let clr_tooltip = clear_title.unwrap_or_else(|| "Clear hotkey".to_owned());

    rsx! {
        div { class: "border-b border-hairline-row last:border-b-0",
            div { class: "settings-row border-b-0",
                label {
                    r#for: "{id}",
                    class: "font-nums text-[13px] text-value",
                    title: title.as_deref().unwrap_or(""),
                    "{label}"
                }
                div { class: "flex items-center gap-2",
                    input {
                        id: "{id}",
                        r#type: "text",
                        class: "{input_cls}",
                        disabled: disabled,
                        aria_invalid: has_error.to_string(),
                        aria_describedby: if has_error { Some(err_id.as_str()) } else { None },
                        readonly: recording,
                        placeholder: if recording { "Press chord..." } else { placeholder.as_str() },
                        value: if recording { String::new() } else { value.clone() },
                        oninput: move |ev| {
                            if !recording {
                                skip_blur.set(false);
                                on_input.call(ev.value());
                            }
                        },
                        onblur: {
                            let value = value.clone();
                            let saved_value = saved_value.clone();
                            move |_| {
                                let should_skip = *skip_blur.peek();
                                if should_skip {
                                    skip_blur.set(false);
                                }
                                match resolve_hotkey_blur(
                                    should_skip,
                                    recording,
                                    &value,
                                    &saved_value,
                                    has_error,
                                ) {
                                    HotkeyBlurAction::Ignore => {}
                                    HotkeyBlurAction::CancelRecording => {
                                        on_cancel_record.call(());
                                    }
                                    HotkeyBlurAction::CommitDraft => {
                                        on_commit.call(value.clone());
                                    }
                                }
                            }
                        },
                        onkeydown: {
                            let value = value.clone();
                            let saved_value = saved_value.clone();
                            move |ev| {
                                if !recording {
                                    if ev.key() == Key::Enter {
                                        ev.prevent_default();
                                        on_commit.call(value.clone());
                                    } else if ev.key() == Key::Escape
                                        && (value.as_str() != saved_value.as_str() || has_error)
                                    {
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        skip_blur.set(true);
                                        on_revert.call(());
                                    }
                                    return;
                                }
                                if ev.key() == Key::Tab {
                                    on_cancel_record.call(());
                                    return;
                                }
                                ev.prevent_default();
                                ev.stop_propagation();
                                if ev.key() == Key::Escape {
                                    skip_blur.set(true);
                                    on_cancel_record.call(());
                                    return;
                                }
                                match classify_recorded_hotkey(ev.modifiers(), ev.code()) {
                                    Ok(Some(chord)) => {
                                        skip_blur.set(true);
                                        on_toggle_record.call(false);
                                        on_commit.call(chord);
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        on_record_error.call(err);
                                    }
                                }
                            }
                        },
                    }
                    button {
                        r#type: "button",
                        class: if recording {
                            "btn-bronze btn-sm shrink-0"
                        } else {
                            "btn-ghost btn-sm shrink-0"
                        },
                        disabled: disabled,
                        aria_pressed: recording.to_string(),
                        title: "{rec_tooltip}",
                        onmousedown: move |ev| {
                            if any_recording || recording {
                                ev.prevent_default();
                            }
                        },
                        onclick: move |_| {
                            let next = !recording;
                            if next {
                                skip_blur.set(false);
                            }
                            on_toggle_record.call(next);
                            if next {
                                let _ = document::eval(&format!(
                                    "document.getElementById('{focus_id}')?.focus();"
                                ));
                            }
                        },
                        if recording { "Cancel" } else { "Record" }
                    }
                    if allow_clear && !recording && !value.trim().is_empty() {
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm shrink-0",
                            disabled: disabled,
                            title: "{clr_tooltip}",
                            onclick: move |_| {
                                if let Some(cb) = on_clear {
                                    cb.call(());
                                } else {
                                    on_commit.call(String::new());
                                }
                            },
                            "Clear"
                        }
                    }
                }
            }
            FieldErrorBanner {
                id: Some(err_id.clone()),
                error,
                wrapper_class: Some("px-4 pb-2.5".to_owned()),
            }
        }
    }
}

/// Interactive 3x3 screen-edge picker for the floating notification HUD.
#[component]
pub fn HudCornerPicker(
    selected: HudCorner,
    #[props(default = None)] custom_position: Option<HudCustomPosition>,
    #[props(default = false)] disabled: bool,
    on_select: EventHandler<HudCorner>,
) -> Element {
    rsx! {
        div {
            class: "hud-monitor",
            role: "group",
            aria_label: "HUD screen position",
            for (idx, slot) in HudCorner::GRID_SLOTS.into_iter().enumerate() {
                if let Some(corner) = slot {
                    button {
                        key: "{idx}",
                        r#type: "button",
                        class: "hud-slot",
                        disabled: disabled,
                        aria_pressed: (custom_position.is_none() && selected == corner).to_string(),
                        aria_label: "{corner.label()}",
                        title: "{corner.label()}",
                        onclick: move |_| on_select.call(corner),
                        "{hud_corner_short_label(corner)}"
                    }
                } else {
                    div {
                        key: "{idx}",
                        class: "hud-spacer",
                        "aria-hidden": "true",
                        "·"
                    }
                }
            }
            if let Some(ref custom) = custom_position {
                div {
                    class: "hud-custom-layer",
                    "aria-hidden": "true",
                    style: "{hud_custom_marker_style(custom)}",
                    span { class: "hud-custom-track",
                        span { class: "hud-custom-marker" }
                    }
                }
            }
        }
    }
}

/// Client log file path input row with live detection status and `Auto` reset action.
#[component]
pub fn ClientLogPathField(
    id: String,
    label: String,
    label_title: String,
    default_placeholder: String,
    not_found_title: String,
    disabled: bool,
    draft: String,
    detected_path: Option<PathBuf>,
    #[props(default = None)] watcher_error: Option<String>,
    #[props(default = None)] validation_error: Option<String>,
    #[props(default = true)] show_status: bool,
    #[props(default = "Detected".to_owned())] detected_status_label: String,
    on_input: EventHandler<String>,
    on_commit: EventHandler<()>,
    on_reset_auto: EventHandler<()>,
) -> Element {
    let placeholder = detected_path
        .as_ref()
        .map_or(default_placeholder, |p| p.display().to_string());

    rsx! {
        div { class: "space-y-1",
            div { class: "flex items-center justify-between gap-2",
                label {
                    r#for: "{id}",
                    class: "label-sc shrink-0",
                    title: "{label_title}",
                    "{label}"
                }
                if let Some(err) = validation_error {
                    span {
                        class: "min-w-0 truncate text-xs text-danger-text",
                        title: "{err}",
                        "{err}"
                    }
                } else if show_status {
                    if let Some(ref err) = watcher_error {
                        span {
                            class: "min-w-0 truncate text-xs text-danger-text",
                            title: "{err}",
                            "{err}"
                        }
                    } else if let Some(ref p) = detected_path {
                        span {
                            class: "text-xs text-profit",
                            title: "{p.display()}",
                            "{detected_status_label}"
                        }
                    } else {
                        span {
                            class: "text-xs text-muted",
                            title: "{not_found_title}",
                            "Not found"
                        }
                    }
                }
            }
            div { class: "flex items-center gap-2",
                input {
                    id: "{id}",
                    r#type: "text",
                    class: "field flex-1 font-mono text-xs",
                    disabled: disabled,
                    placeholder: "{placeholder}",
                    value: "{draft}",
                    oninput: move |ev| on_input.call(ev.value()),
                    onblur: move |_| on_commit.call(()),
                    onkeydown: move |ev| {
                        if ev.key() == Key::Enter {
                            ev.prevent_default();
                            on_commit.call(());
                        }
                    },
                }
                if !draft.trim().is_empty() {
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm shrink-0",
                        disabled: disabled,
                        onclick: move |_| on_reset_auto.call(()),
                        "Auto"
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
    fn hotkey_blur_cancels_repeatedly_and_ignores_explicit_keyboard_exit() {
        assert_eq!(
            resolve_hotkey_blur(false, true, "Ctrl+D", "Ctrl+D", false),
            HotkeyBlurAction::CancelRecording
        );
        assert_eq!(
            resolve_hotkey_blur(true, true, "Ctrl+D", "Ctrl+D", false),
            HotkeyBlurAction::Ignore
        );
        assert_eq!(
            resolve_hotkey_blur(true, false, "Ctrl+Q", "Ctrl+D", false),
            HotkeyBlurAction::Ignore
        );
    }

    #[test]
    fn hotkey_blur_commits_only_when_draft_changed_or_error_present() {
        assert_eq!(
            resolve_hotkey_blur(false, false, "Ctrl+D", "Ctrl+D", false),
            HotkeyBlurAction::Ignore
        );
        assert_eq!(
            resolve_hotkey_blur(false, false, "Ctrl+Q", "Ctrl+D", false),
            HotkeyBlurAction::CommitDraft
        );
        assert_eq!(
            resolve_hotkey_blur(false, false, "Ctrl+D", "Ctrl+D", true),
            HotkeyBlurAction::CommitDraft
        );
    }
}

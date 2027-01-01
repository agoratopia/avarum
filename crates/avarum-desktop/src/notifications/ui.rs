//! In-app notification toast stack and quiet Notification History Drawer.

use std::time::Duration;

use chrono::{DateTime, Utc};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::config::NotificationCategory;
use crate::notifications::hud::BossDropPickerSection;
use crate::notifications::{
    ActiveInAppNotification, MAX_ACTIONS_PER_NOTIFICATION, NotificationAction,
    NotificationActionStyle, NotificationBus, NotificationInteraction, NotificationRecord,
};
use crate::routes::SettingsTab;
use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, ItemArtWell, ItemIcon, PresencePhase, ViewportSignals,
    activate_modal_focus_guard, capture_focus_and_focus_container, deactivate_modal_focus_guard,
    restore_focus_slot, use_presence, use_presence_list,
};

const IN_APP_TTL_TICK_MS: u64 = 100;
const HISTORY_DRAWER_ID: &str = "notif-history-drawer";
const CLEAR_UNDO_TTL_MS: u64 = 8_000;

fn format_cleared_undo_label(count: usize) -> String {
    if count == 1 {
        "Cleared 1 notification".to_owned()
    } else {
        format!("Cleared {count} notifications")
    }
}

/// Formats a compact relative age string (`"Just now"`, `"4m ago"`, `"2h ago"`).
pub fn format_relative_age(created_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = now.signed_duration_since(created_at).num_seconds().max(0);
    if secs < 45 {
        "Just now".to_owned()
    } else if secs < 3_600 {
        format!("{}m ago", (secs / 60).max(1))
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3_600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

#[component]
fn InAppNotificationCard(
    item: ActiveInAppNotification,
    phase: PresencePhase,
    api_client: Option<ApiClient>,
    ondismiss: EventHandler<u64>,
    onaction: EventHandler<(u64, NotificationAction)>,
) -> Element {
    let id = item.id;
    let ttl = item.ttl;
    let exiting = phase.is_exiting();
    let mut hovered = use_signal(|| false);
    let mut focused = use_signal(|| false);
    let mut exiting_sig = use_signal(|| exiting);
    if *exiting_sig.peek() != exiting {
        exiting_sig.set(exiting);
    }

    use_future(move || async move {
        let Some(dur) = ttl else {
            return;
        };
        let target_ms = u64::try_from(dur.as_millis()).unwrap_or(u64::MAX);
        let mut elapsed_ms = 0u64;
        while elapsed_ms < target_ms {
            tokio::time::sleep(Duration::from_millis(IN_APP_TTL_TICK_MS)).await;
            if *exiting_sig.peek() {
                return;
            }
            if !*hovered.peek() && !*focused.peek() {
                elapsed_ms = elapsed_ms.saturating_add(IN_APP_TTL_TICK_MS);
            }
        }
        if !*exiting_sig.peek() {
            ondismiss.call(id);
        }
    });

    let req = &item.request;
    let border_cls = req.severity.border_class();
    let icon_cls = req.severity.icon_class();
    let sev_glyph = req.severity.glyph();
    let tag_label = req
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| req.category.label());
    let icon_src = match (req.icon.as_deref(), api_client.as_ref()) {
        (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
        _ => None,
    };

    let pointer_cls = if exiting {
        "pointer-events-none"
    } else {
        "pointer-events-auto"
    };

    rsx! {
        div {
            class: "notif-slot",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "notif-slot-inner",
                div { class: "pb-2",
                    article {
                        class: "notif-card toast-enter {pointer_cls} shadow-panel rounded-sm border bg-raised px-3.5 py-2.5 {border_cls}",
                        "data-severity": "{req.severity.slug()}",
                        "data-state": phase.data_state(),
                        onmouseenter: move |_| hovered.set(true),
                        onmouseleave: move |_| hovered.set(false),
                        onfocusin: move |_| focused.set(true),
                        onfocusout: move |_| focused.set(false),

                        div { class: "flex items-start gap-2.5",
                            if req.boss_picker.is_some() {
                                ItemArtWell {
                                    src: icon_src,
                                    size: 28,
                                    unique: false,
                                    lazy: false,
                                }
                            } else {
                                span {
                                    class: "mt-0.5 shrink-0 {icon_cls}",
                                    title: "{req.severity.label()}",
                                    Glyph { kind: sev_glyph, size: 15 }
                                }
                                if let Some(src) = icon_src {
                                    ItemIcon {
                                        src,
                                        size: 18,
                                        lazy: false,
                                        class: "mt-0.5 h-[18px] w-[18px]".to_owned(),
                                    }
                                }
                            }
                            div { class: "min-w-0 flex-1",
                                div { class: "flex items-baseline justify-between gap-2",
                                    span { class: "font-nums min-w-0 truncate text-[13px] font-medium leading-[18px] text-value",
                                        "{req.title}"
                                    }
                                    if let Some(ref metric) = req.metric {
                                        span { class: "nums shrink-0 text-[13px] font-medium leading-[18px] {metric.tone.text_class()}",
                                            "{metric.value}"
                                        }
                                    }
                                }
                                div { class: "mt-0.5 flex items-center justify-between gap-2",
                                    if let Some(ref summary) = req.summary {
                                        span { class: "font-nums min-w-0 truncate text-xs leading-4 text-muted",
                                            "{summary}"
                                        }
                                    } else {
                                        span { class: "flex-1" }
                                    }
                                    span { class: "font-nums shrink-0 text-[11px] font-medium uppercase tracking-[0.05em] text-faint",
                                        "{tag_label}"
                                    }
                                }
                            }
                            crate::ui::primitives::CloseButton {
                                disabled: exiting,
                                class: "-mr-1 -mt-0.5".to_owned(),
                                aria_label: "Dismiss notification".to_owned(),
                                title: Some("Dismiss".to_owned()),
                                onclick: move |_| {
                                    if !*exiting_sig.peek() {
                                        ondismiss.call(id);
                                    }
                                },
                            }
                        }

                        if let Some(ref picker_payload) = req.boss_picker {
                            {
                                let hud_picker = picker_payload.to_hud(|file| {
                                    api_client
                                        .as_ref()
                                        .filter(|_| !file.is_empty())
                                        .map(|api| api.icon_url(file))
                                });
                                rsx! {
                                    BossDropPickerSection {
                                        notification_id: id,
                                        picker: hud_picker,
                                        disabled: exiting,
                                        onaction,
                                        ondismiss,
                                    }
                                }
                            }
                        } else if !req.actions.is_empty() {
                            div { class: "mt-2 flex flex-wrap items-center gap-1.5 pl-6",
                                for action in req.actions.iter().take(MAX_ACTIONS_PER_NOTIFICATION).cloned() {
                                    {
                                        let act_clone = action.clone();
                                        let btn_cls = match action.style {
                                            NotificationActionStyle::Primary => "btn-bronze btn-sm",
                                            NotificationActionStyle::Secondary => "btn-ghost btn-sm",
                                        };
                                        rsx! {
                                            button {
                                                key: "{action.id}",
                                                r#type: "button",
                                                disabled: exiting,
                                                class: "{btn_cls}",
                                                onclick: move |_| {
                                                    if !*exiting_sig.peek() {
                                                        onaction.call((id, act_clone.clone()));
                                                    }
                                                },
                                                "{action.label}"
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

/// Floating in-app notification toast stack rendered inside the shared bottom-right
/// toast anchor whenever `avarum-desktop` is focused.
#[component]
pub fn NotificationToastStack(bus: NotificationBus) -> Element {
    let visible = use_presence_list(bus.in_app_toasts(), |item| item.id, DEFAULT_EXIT_MS);
    if visible.is_empty() {
        return rsx! {};
    }
    let api_client = bus.api_client();

    rsx! {
        div {
            class: "-mb-2 flex w-[360px] max-w-[calc(100vw-2rem)] flex-col",
            role: "status",
            aria_live: "polite",
            for entry in visible {
                InAppNotificationCard {
                    key: "{entry.id}",
                    item: entry.item,
                    phase: entry.phase,
                    api_client: api_client.clone(),
                    ondismiss: move |id| bus.dismiss(id),
                    onaction: move |(id, act)| bus.invoke_action(id, act),
                }
            }
        }
    }
}

#[component]
fn HistoryRow(
    record: NotificationRecord,
    api_client: Option<ApiClient>,
    now: DateTime<Utc>,
    exiting: bool,
    onread: EventHandler<u64>,
    onaction: EventHandler<(u64, NotificationAction)>,
) -> Element {
    let id = record.id;
    let unread = !record.read;
    let req = &record.request;
    let row_tint = if record.read { "bg-raised" } else { "bg-open" };
    let icon_cls = req.severity.icon_class();
    let sev_glyph = req.severity.glyph();
    let age = format_relative_age(record.created_at, now);
    let icon_src = match (req.icon.as_deref(), api_client.as_ref()) {
        (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
        _ => None,
    };

    rsx! {
        article {
            class: "px-4 py-3 transition-colors {row_tint}",
            div { class: "flex items-start gap-2.5",
                span {
                    class: "mt-0.5 shrink-0 {icon_cls}",
                    title: "{req.severity.label()}",
                    Glyph { kind: sev_glyph, size: 14 }
                }
                if let Some(src) = icon_src {
                    ItemIcon {
                        src,
                        size: 18,
                        lazy: true,
                        class: "mt-0.5 h-[18px] w-[18px]".to_owned(),
                    }
                }
                div { class: "min-w-0 flex-1",
                    if unread {
                        button {
                            r#type: "button",
                            disabled: exiting,
                            class: "block w-full cursor-pointer rounded-xs text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                            onclick: move |_| {
                                if !exiting {
                                    onread.call(id);
                                }
                            },
                            span { class: "sr-only", "Mark as read: " }
                            span { class: "flex items-baseline justify-between gap-2",
                                span { class: "font-nums truncate text-[13px] font-medium leading-[18px] text-value",
                                    "{req.title}"
                                }
                                if let Some(ref metric) = req.metric {
                                    span { class: "nums shrink-0 text-[13px] font-medium leading-[18px] {metric.tone.text_class()}",
                                        "{metric.value}"
                                    }
                                }
                            }
                            if let Some(ref summary) = req.summary {
                                span { class: "block font-nums mt-0.5 truncate text-xs leading-4 text-muted",
                                    "{summary}"
                                }
                            }
                        }
                    } else {
                        div { class: "flex items-baseline justify-between gap-2",
                            span { class: "font-nums truncate text-[13px] font-medium leading-[18px] text-value",
                                "{req.title}"
                            }
                            if let Some(ref metric) = req.metric {
                                span { class: "nums shrink-0 text-[13px] font-medium leading-[18px] {metric.tone.text_class()}",
                                    "{metric.value}"
                                }
                            }
                        }
                        if let Some(ref summary) = req.summary {
                            div { class: "font-nums mt-0.5 truncate text-xs leading-4 text-muted",
                                "{summary}"
                            }
                        }
                    }
                    div { class: "mt-1.5 flex items-center justify-between gap-2 text-faint",
                        div { class: "flex items-center gap-2 font-nums text-[11px] font-medium uppercase tracking-[0.05em]",
                            span { "{req.category.label()}" }
                            if let Some(tag) = req
                                .tag
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                span { "·" }
                                span { "{tag}" }
                            }
                            if unread {
                                span { "·" }
                                span { class: "text-title", "Unread" }
                            }
                            if record.effective_interaction == NotificationInteraction::ClickThrough {
                                span { "·" }
                                span { "Pass-through" }
                            }
                        }
                        div { class: "flex items-center gap-2",
                            if unread {
                                button {
                                    r#type: "button",
                                    disabled: exiting,
                                    class: "link font-nums text-xs",
                                    onclick: move |ev| {
                                        ev.stop_propagation();
                                        if !exiting {
                                            onread.call(id);
                                        }
                                    },
                                    "Mark read"
                                }
                            }
                            time { class: "nums text-xs", "{age}" }
                        }
                    }
                    if !req.actions.is_empty() {
                        div { class: "mt-2 flex flex-wrap items-center gap-1.5",
                            for action in req.actions.iter().take(MAX_ACTIONS_PER_NOTIFICATION).cloned() {
                                {
                                    let act_clone = action.clone();
                                    let btn_cls = match action.style {
                                        NotificationActionStyle::Primary => "btn-bronze btn-sm",
                                        NotificationActionStyle::Secondary => "btn-ghost btn-sm",
                                    };
                                    rsx! {
                                        button {
                                            key: "{action.id}",
                                            r#type: "button",
                                            disabled: exiting,
                                            class: "{btn_cls}",
                                            onclick: move |ev| {
                                                ev.stop_propagation();
                                                if !exiting {
                                                    onaction.call((id, act_clone.clone()));
                                                }
                                            },
                                            "{action.label}"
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

/// Semantic sub-groups for the Notification History category filter strip.
const NOTIFICATION_CATEGORY_GROUPS: &[(&str, &[NotificationCategory])] = &[
    (
        "Trading & Market",
        &[
            NotificationCategory::Watchlist,
            NotificationCategory::Orders,
            NotificationCategory::Trade,
            NotificationCategory::Market,
        ],
    ),
    (
        "Tracking & System",
        &[
            NotificationCategory::Bosses,
            NotificationCategory::Filter,
            NotificationCategory::System,
        ],
    ),
];

/// Quiet slide-over Notification History Drawer (`400px` right drawer on desktop,
/// bottom sheet on narrow `< 1120px` viewports) with category filters and DND toggle.
#[component]
pub fn NotificationHistoryDrawer(
    open: bool,
    dnd: bool,
    bus: NotificationBus,
    on_toggle_dnd: EventHandler<()>,
    on_open_settings: EventHandler<SettingsTab>,
    on_close: EventHandler<()>,
) -> Element {
    let mut filter_cat = use_signal(|| Option::<NotificationCategory>::None);
    let mut list_swap_seq = use_signal(|| 0u64);
    let mut was_open = use_signal(|| false);
    let mut undo_records = use_signal(|| Option::<Vec<NotificationRecord>>::None);
    let mut undo_seq = use_signal(|| 0u64);
    let mut undo_task = use_signal(|| Option::<Task>::None);
    let is_narrow = try_use_context::<ViewportSignals>().is_some_and(|v| (v.is_narrow_sheet)());
    let presence = use_presence(open, DEFAULT_EXIT_MS);
    let undo_msg = undo_records().map(|pending| format_cleared_undo_label(pending.len()));

    let clear_undo_banner = move || {
        let mut task_sig = undo_task;
        let mut seq_sig = undo_seq;
        let mut rec_sig = undo_records;
        if let Some(prev) = task_sig.write().take() {
            prev.cancel();
        }
        let next = seq_sig.peek().wrapping_add(1);
        seq_sig.set(next);
        rec_sig.set(None);
    };

    // Manage focus trap on reactive open/close transitions without wiping unread state on open.
    use_effect(use_reactive(&open, move |is_open| {
        let prev = *was_open.peek();
        if is_open != prev {
            was_open.set(is_open);
            if is_open {
                list_swap_seq.set(0);
                capture_focus_and_focus_container(HISTORY_DRAWER_ID, HISTORY_DRAWER_ID);
                activate_modal_focus_guard(HISTORY_DRAWER_ID);
            } else {
                clear_undo_banner();
                deactivate_modal_focus_guard(HISTORY_DRAWER_ID);
                restore_focus_slot(HISTORY_DRAWER_ID, HISTORY_DRAWER_ID);
            }
        }
    }));

    use_drop(move || {
        if let Ok(mut guard) = undo_task.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
        if *was_open.peek() {
            deactivate_modal_focus_guard(HISTORY_DRAWER_ID);
            restore_focus_slot(HISTORY_DRAWER_ID, HISTORY_DRAWER_ID);
        }
    });

    if !presence.is_mounted() {
        return rsx! {};
    }

    let exiting = presence.is_exiting();
    let state_attr = presence.data_state();
    let history = bus.history();
    let total_count = history.len();
    let active_cat = filter_cat();
    let filtered: Vec<NotificationRecord> = history
        .into_iter()
        .filter(|r| active_cat.is_none_or(|c| r.request.category == c))
        .collect();
    let api_client = bus.api_client();
    let now = Utc::now();
    let cur_swap = list_swap_seq();

    let panel_cls = if is_narrow {
        "pane-enter fixed inset-x-0 bottom-0 z-[var(--z-global-drawer)] flex max-h-[82dvh] flex-col rounded-t-[14px] border-t border-line-strong bg-raised shadow-panel focus:outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
    } else {
        "pane-enter fixed top-9 right-0 bottom-0 z-[var(--z-global-drawer)] flex w-[400px] max-w-[92vw] flex-col border-l border-line-strong bg-raised shadow-panel focus:outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus"
    };

    rsx! {
        div {
            class: "scrim-backdrop fixed inset-0 top-9 z-[var(--z-global-scrim)]",
            "data-state": "{state_attr}",
            aria_hidden: if exiting { Some("true") } else { None },
            onclick: move |_| {
                if !exiting {
                    on_close.call(());
                }
            },
        }
        aside {
            id: "{HISTORY_DRAWER_ID}",
            tabindex: "-1",
            role: if exiting { None } else { Some("dialog") },
            aria_modal: if exiting { None } else { Some("true") },
            aria_label: "Notification history",
            aria_hidden: if exiting { Some("true") } else { None },
            "data-state": "{state_attr}",
            class: "{panel_cls}",
            onkeydown: move |ev| {
                if !exiting && ev.key() == Key::Escape {
                    ev.stop_propagation();
                    on_close.call(());
                }
            },

            // Header
            div { class: "flex items-center justify-between gap-2 border-b border-line bg-elevated px-4 py-3",
                h2 { class: "title-pane",
                    "Notifications"
                }
                div { class: "flex items-center gap-1.5",
                    button {
                        r#type: "button",
                        disabled: exiting,
                        class: if dnd { "btn-bronze btn-sm" } else { "btn-ghost btn-sm" },
                        aria_pressed: dnd.to_string(),
                        title: if dnd { "Turn off Do Not Disturb" } else { "Turn on Do Not Disturb" },
                        onclick: move |_| {
                            if !exiting {
                                on_toggle_dnd.call(());
                            }
                        },
                        Glyph {
                            kind: if dnd { GlyphKind::BellOff } else { GlyphKind::Bell },
                            size: 12,
                        }
                        span { "DND" }
                    }
                    if bus.has_unread() {
                        button {
                            r#type: "button",
                            disabled: exiting,
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                if !exiting {
                                    bus.mark_all_read();
                                }
                            },
                            "Mark read"
                        }
                    }
                    if total_count > 0 {
                        button {
                            r#type: "button",
                            disabled: exiting,
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                if !exiting {
                                    let cleared = bus.clear_history();
                                    if !cleared.is_empty() {
                                        if let Some(prev) = undo_task.write().take() {
                                            prev.cancel();
                                        }
                                        let seq = undo_seq.peek().wrapping_add(1);
                                        undo_seq.set(seq);
                                        undo_records.set(Some(cleared));
                                        let task = spawn(async move {
                                            tokio::time::sleep(Duration::from_millis(CLEAR_UNDO_TTL_MS)).await;
                                            if *undo_seq.peek() == seq {
                                                undo_records.set(None);
                                            }
                                        });
                                        undo_task.set(Some(task));
                                    }
                                    let next = list_swap_seq.peek().wrapping_add(1);
                                    list_swap_seq.set(next);
                                }
                            },
                            "Clear"
                        }
                    }
                    crate::ui::primitives::CloseButton {
                        disabled: exiting,
                        aria_label: "Close notifications".to_owned(),
                        onclick: move |_| {
                            if !exiting {
                                on_close.call(());
                            }
                        },
                    }
                }
            }

            crate::ui::primitives::UndoBanner {
                message: undo_msg,
                disabled: exiting,
                flush: true,
                on_undo: move |()| {
                    if let Some(saved) = undo_records.write().take() {
                        bus.restore_history(saved);
                        let next = list_swap_seq.peek().wrapping_add(1);
                        list_swap_seq.set(next);
                    }
                    clear_undo_banner();
                },
                on_dismiss: move |()| clear_undo_banner(),
            }

            // Grouped category filter strip
            div {
                class: "space-y-2 border-b border-line bg-canvas px-4 py-2.5",
                role: "group",
                aria_label: "Filter by category",
                div { class: "flex flex-wrap items-center gap-1.5",
                    button {
                        r#type: "button",
                        disabled: exiting,
                        class: "pill-toggle",
                        aria_pressed: active_cat.is_none().to_string(),
                        onclick: move |_| {
                            if !exiting && filter_cat.peek().is_some() {
                                filter_cat.set(None);
                                let next = list_swap_seq.peek().wrapping_add(1);
                                list_swap_seq.set(next);
                            }
                        },
                        "All"
                    }
                }
                for &(heading, cats) in NOTIFICATION_CATEGORY_GROUPS {
                    div {
                        key: "{heading}",
                        class: "space-y-1",
                        span { class: "label-sc block text-faint", "{heading}" }
                        div { class: "flex flex-wrap items-center gap-1.5",
                            for &cat in cats {
                                {
                                    let pressed = active_cat == Some(cat);
                                    rsx! {
                                        button {
                                            key: "{cat.label()}",
                                            r#type: "button",
                                            disabled: exiting,
                                            class: "pill-toggle",
                                            aria_pressed: pressed.to_string(),
                                            onclick: move |_| {
                                                if !exiting && *filter_cat.peek() != Some(cat) {
                                                    filter_cat.set(Some(cat));
                                                    let next = list_swap_seq.peek().wrapping_add(1);
                                                    list_swap_seq.set(next);
                                                }
                                            },
                                            "{cat.label()}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // History list or empty state
            div { class: "min-h-0 flex-1 overflow-y-auto",
                for seq in [cur_swap] {
                    div {
                        key: "{seq}",
                        class: if seq > 0 { "notif-list-settle h-full" } else { "h-full" },
                        if filtered.is_empty() {
                            div { class: "flex h-full min-h-[220px] flex-col items-center justify-center gap-3 px-6 text-center",
                                Glyph {
                                    kind: if dnd { GlyphKind::BellOff } else { GlyphKind::Bell },
                                    size: 20,
                                    class: "text-faint".to_owned(),
                                }
                                span { class: "font-nums text-sm text-muted",
                                    if active_cat.is_some() {
                                        "No notifications in this category."
                                    } else if dnd {
                                        "Do Not Disturb active."
                                    } else {
                                        "No notifications yet."
                                    }
                                }
                                if active_cat.is_some() {
                                    button {
                                        r#type: "button",
                                        disabled: exiting,
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| {
                                            if !exiting {
                                                filter_cat.set(None);
                                                let next = list_swap_seq.peek().wrapping_add(1);
                                                list_swap_seq.set(next);
                                            }
                                        },
                                        "Show all"
                                    }
                                } else {
                                    button {
                                        r#type: "button",
                                        disabled: exiting,
                                        class: "btn-ghost btn-sm",
                                        onclick: move |_| {
                                            if !exiting {
                                                on_close.call(());
                                                on_open_settings.call(SettingsTab::Notifications);
                                            }
                                        },
                                        Glyph { kind: GlyphKind::Settings, size: 12 }
                                        span { "Notification Settings" }
                                    }
                                }
                            }
                        } else {
                            div { class: "divide-y divide-line",
                                for record in filtered.clone() {
                                    HistoryRow {
                                        key: "{record.id}",
                                        record,
                                        api_client: api_client.clone(),
                                        now,
                                        exiting,
                                        onread: move |id| {
                                            if !exiting {
                                                bus.mark_read(id);
                                            }
                                        },
                                        onaction: move |(id, act): (u64, NotificationAction)| {
                                            if exiting {
                                                return;
                                            }
                                            let closes_drawer = matches!(
                                                act.kind,
                                                crate::notifications::NotificationActionKind::Navigate(_)
                                            );
                                            bus.invoke_action(id, act);
                                            if closes_drawer {
                                                on_close.call(());
                                            }
                                        },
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
    use chrono::TimeDelta;

    use super::*;

    #[test]
    fn format_relative_age_covers_seconds_minutes_hours_days() {
        let now = Utc::now();
        assert_eq!(format_relative_age(now, now), "Just now");
        assert_eq!(
            format_relative_age(now - TimeDelta::seconds(30), now),
            "Just now"
        );
        assert_eq!(
            format_relative_age(now - TimeDelta::minutes(5), now),
            "5m ago"
        );
        assert_eq!(
            format_relative_age(now - TimeDelta::hours(3), now),
            "3h ago"
        );
        assert_eq!(format_relative_age(now - TimeDelta::days(2), now), "2d ago");
    }

    #[test]
    fn format_cleared_undo_label_handles_singular_and_plural() {
        assert_eq!(format_cleared_undo_label(1), "Cleared 1 notification");
        assert_eq!(format_cleared_undo_label(4), "Cleared 4 notifications");
    }

    #[test]
    fn notification_category_groups_cover_every_category_exactly_once() {
        let mut seen = Vec::new();
        for &(heading, cats) in NOTIFICATION_CATEGORY_GROUPS {
            assert_ne!(heading, "");
            assert_ne!(cats, []);
            for &cat in cats {
                assert!(
                    !seen.contains(&cat),
                    "duplicate notification category {cat:?} in NOTIFICATION_CATEGORY_GROUPS"
                );
                seen.push(cat);
            }
        }
        assert_eq!(seen.len(), NotificationCategory::ALL.len());
        for cat in NotificationCategory::ALL {
            assert!(
                seen.contains(&cat),
                "missing notification category {cat:?} from NOTIFICATION_CATEGORY_GROUPS"
            );
        }
    }
}

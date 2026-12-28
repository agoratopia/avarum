//! Shared WAI-ARIA keyboard tablists and grouped tab selectors.
//!
//! Provides:
//! - [`SegmentedTablist`]: horizontal `role="tablist"` / `role="tab"` control
//!   styled with `.seg` / `.seg-btn`, roving `tabindex`, and
//!   `ArrowLeft`/`ArrowRight`/`Home`/`End` keyboard navigation.
//! - [`GroupedTabSelector`]: compact categorized selector for views with more
//!   than 6 board tabs (e.g. Gems, PoE 2 Reforge) that replaces overflowing flat
//!   pill walls with semantic groups and full keyboard navigation.

use dioxus::prelude::*;

use crate::ui::glyphs::{Glyph, GlyphKind};
use crate::ui::primitives::{
    DEFAULT_EXIT_MS, activate_modal_focus_guard, capture_focus_and_focus_container,
    cleanup_fixed_popover, deactivate_modal_focus_guard, position_fixed_popover_aligned,
    restore_focus_slot, use_presence,
};

/// Directional keyboard actions supported by horizontal tablists and vertical menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabNavKey {
    /// Move to the previous item, wrapping from index `0` to `len - 1`.
    Prev,
    /// Move to the next item, wrapping from `len - 1` to `0`.
    Next,
    /// Jump to the first item (`0`).
    First,
    /// Jump to the last item (`len - 1`).
    Last,
}

/// Computes the target item index for `ArrowLeft`/`ArrowRight`/`Home`/`End`
/// (or `ArrowUp`/`ArrowDown`/`Home`/`End`) with wrap-around across `len` items.
///
/// Returns `None` only when `len == 0`. Out-of-bounds `current` values are
/// clamped to `len - 1`.
#[must_use]
pub const fn next_tablist_index(current: usize, len: usize, key: TabNavKey) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    let cur = if current > last { last } else { current };
    let target = match key {
        TabNavKey::Prev => {
            if cur == 0 {
                last
            } else {
                cur - 1
            }
        }
        TabNavKey::Next => {
            if cur == last {
                0
            } else {
                cur + 1
            }
        }
        TabNavKey::First => 0,
        TabNavKey::Last => last,
    };
    Some(target)
}

/// Maps a Dioxus [`Key`] to a horizontal [`TabNavKey`].
#[must_use]
pub fn horizontal_tab_nav_key(key: &Key) -> Option<TabNavKey> {
    match key {
        Key::ArrowLeft => Some(TabNavKey::Prev),
        Key::ArrowRight => Some(TabNavKey::Next),
        Key::Home => Some(TabNavKey::First),
        Key::End => Some(TabNavKey::Last),
        _ => None,
    }
}

/// Maps a Dioxus [`Key`] to a vertical menu [`TabNavKey`].
#[must_use]
pub fn vertical_menu_nav_key(key: &Key) -> Option<TabNavKey> {
    match key {
        Key::ArrowUp => Some(TabNavKey::Prev),
        Key::ArrowDown => Some(TabNavKey::Next),
        Key::Home => Some(TabNavKey::First),
        Key::End => Some(TabNavKey::Last),
        _ => None,
    }
}

/// Builds a deterministic DOM element ID for a tab item in a tablist.
#[must_use]
pub fn tab_dom_id(id_prefix: &str, key: &str) -> String {
    format!("{id_prefix}-tab-{key}")
}

/// Moves DOM keyboard focus to the element with `dom_id`.
pub fn focus_tab_element(dom_id: &str) {
    let id_json = serde_json::to_string(dom_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!("document.getElementById({id_json})?.focus();"));
}

/// Descriptor for one tab button in [`SegmentedTablist`] or one option in [`GroupedTabSelector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabItem {
    /// Stable ASCII identifier for this tab (used for `key`, DOM ID, and `on_select` payload).
    pub key: String,
    /// Human-readable tab label.
    pub label: String,
    /// Optional leading inline glyph rendered before `label`.
    pub icon: Option<GlyphKind>,
    /// Optional extra utility class appended to this tab button.
    pub extra_class: Option<String>,
}

impl TabItem {
    /// Creates a plain text tab descriptor.
    #[must_use]
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            icon: None,
            extra_class: None,
        }
    }

    /// Attaches a leading glyph icon to this tab descriptor.
    #[must_use]
    pub const fn with_icon(mut self, icon: GlyphKind) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Appends an extra CSS class string to this tab button.
    #[must_use]
    pub fn with_class(mut self, extra_class: impl Into<String>) -> Self {
        self.extra_class = Some(extra_class.into());
        self
    }
}

/// Horizontal WAI-ARIA segmented tablist (`role="tablist"` / `role="tab"`) with
/// roving `tabindex` and `ArrowLeft`/`ArrowRight`/`Home`/`End` keyboard navigation.
#[component]
pub fn SegmentedTablist(
    id_prefix: String,
    aria_label: String,
    tabs: Vec<TabItem>,
    active_key: String,
    #[props(default = false)] wrap: bool,
    #[props(default = String::new())] class: String,
    #[props(default = String::new())] tab_class: String,
    on_select: EventHandler<String>,
) -> Element {
    let mut track_cls = String::from("seg");
    if wrap {
        track_cls.push_str(" seg-wrap");
    }
    if !class.is_empty() {
        track_cls.push(' ');
        track_cls.push_str(&class);
    }

    let tab_keys: Vec<String> = tabs.iter().map(|t| t.key.clone()).collect();
    let has_active_match = tab_keys.iter().any(|k| k == &active_key);

    rsx! {
        div {
            class: "{track_cls}",
            role: "tablist",
            aria_label: "{aria_label}",
            aria_orientation: "horizontal",
            for (idx, item) in tabs.iter().enumerate() {
                {
                    let is_active = item.key == active_key;
                    let is_focusable = is_active || (!has_active_match && idx == 0);
                    let dom_id = tab_dom_id(&id_prefix, &item.key);
                    let mut btn_cls = String::from("seg-btn");
                    if item.icon.is_some() {
                        btn_cls.push_str(" gap-1.5");
                    }
                    if !tab_class.is_empty() {
                        btn_cls.push(' ');
                        btn_cls.push_str(&tab_class);
                    }
                    if let Some(extra) = item.extra_class.as_deref()
                        && !extra.is_empty()
                    {
                        btn_cls.push(' ');
                        btn_cls.push_str(extra);
                    }
                    let key_for_click = item.key.clone();
                    let keys_for_nav = tab_keys.clone();
                    let prefix_for_nav = id_prefix.clone();
                    let cur_active = active_key.clone();
                    rsx! {
                        button {
                            key: "{item.key}",
                            id: "{dom_id}",
                            r#type: "button",
                            role: "tab",
                            class: "{btn_cls}",
                            aria_selected: is_active.to_string(),
                            tabindex: if is_focusable { "0" } else { "-1" },
                            onclick: move |_| on_select.call(key_for_click.clone()),
                            onkeydown: move |ev| {
                                if !ev.modifiers().is_empty() {
                                    return;
                                }
                                let Some(nav) = horizontal_tab_nav_key(&ev.key()) else {
                                    return;
                                };
                                ev.prevent_default();
                                if let Some(target_idx) = next_tablist_index(idx, keys_for_nav.len(), nav)
                                    && let Some(target_key) = keys_for_nav.get(target_idx)
                                {
                                    if *target_key != cur_active {
                                        on_select.call(target_key.clone());
                                    }
                                    let target_dom_id = tab_dom_id(&prefix_for_nav, target_key);
                                    focus_tab_element(&target_dom_id);
                                }
                            },
                            if let Some(icon) = item.icon {
                                Glyph { kind: icon, size: 12 }
                                span { "{item.label}" }
                            } else {
                                "{item.label}"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One semantic section of options inside [`GroupedTabSelector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabGroup {
    /// Compact `.label-sc` section heading.
    pub heading: String,
    /// Ordered tab options belonging to this section.
    pub items: Vec<TabItem>,
}

/// Compact categorized tab selector for views with more than 6 board views.
///
/// Displays the active category and board label in a single toolbar button,
/// supports `ArrowLeft`/`ArrowRight` stepping directly from the trigger button,
/// and opens a keyboard-navigable grouped menu (`ArrowUp`/`ArrowDown`/`Home`/`End`/`Escape`)
/// when clicked or activated with `ArrowDown`.
#[component]
pub fn GroupedTabSelector(
    id_prefix: String,
    aria_label: String,
    groups: Vec<TabGroup>,
    active_key: String,
    #[props(default = "w-[264px]".to_owned())] menu_width_class: String,
    on_select: EventHandler<String>,
) -> Element {
    let mut open = use_signal(|| false);
    let mut was_open = use_signal(|| false);
    let phase = use_presence(open(), DEFAULT_EXIT_MS);

    let mut flat_keys: Vec<String> = Vec::new();
    let mut active_group_heading = String::new();
    let mut active_item_label = String::new();
    let mut active_flat_idx: usize = 0;

    for group in &groups {
        for item in &group.items {
            if item.key == active_key {
                active_flat_idx = flat_keys.len();
                active_group_heading.clone_from(&group.heading);
                active_item_label.clone_from(&item.label);
            }
            flat_keys.push(item.key.clone());
        }
    }
    if active_item_label.is_empty()
        && let Some(first_group) = groups.first()
        && let Some(first_item) = first_group.items.first()
    {
        active_group_heading.clone_from(&first_group.heading);
        active_item_label.clone_from(&first_item.label);
    }

    let preferred_opt_id = flat_keys
        .get(active_flat_idx)
        .or_else(|| flat_keys.first())
        .map(|k| tab_dom_id(&id_prefix, k));
    let mut preferred_opt_sig = use_signal(|| preferred_opt_id.clone());
    if *preferred_opt_sig.peek() != preferred_opt_id {
        preferred_opt_sig.set(preferred_opt_id);
    }

    let trigger_id = format!("{id_prefix}-trigger");
    let panel_id = format!("{id_prefix}-menu");

    let trigger_for_effect = trigger_id.clone();
    let panel_for_effect = panel_id.clone();
    use_effect(move || {
        let is_open = open();
        let prev = *was_open.peek();
        if is_open != prev {
            was_open.set(is_open);
            if is_open {
                let focus_target = preferred_opt_sig.peek().clone();
                capture_focus_and_focus_container(&panel_for_effect, &panel_for_effect);
                activate_modal_focus_guard(&panel_for_effect);
                position_fixed_popover_aligned(
                    &trigger_for_effect,
                    &panel_for_effect,
                    true,
                    focus_target.as_deref(),
                );
            } else {
                cleanup_fixed_popover(&panel_for_effect);
                deactivate_modal_focus_guard(&panel_for_effect);
                restore_focus_slot(&panel_for_effect, &panel_for_effect);
            }
        }
    });

    let panel_for_drop = panel_id.clone();
    use_drop(move || {
        if *was_open.peek() {
            cleanup_fixed_popover(&panel_for_drop);
            deactivate_modal_focus_guard(&panel_for_drop);
            restore_focus_slot(&panel_for_drop, &panel_for_drop);
        }
    });

    let flat_keys_for_trigger = flat_keys.clone();
    let active_for_trigger = active_key.clone();
    let flat_keys_for_panel = flat_keys.clone();
    let prefix_for_panel = id_prefix.clone();

    rsx! {
        div {
            class: if open() {
                "relative z-[var(--z-local-popover)] flex shrink-0 items-center"
            } else {
                "relative flex shrink-0 items-center"
            },
            "data-modal-exempt": "true",
            button {
                id: "{trigger_id}",
                r#type: "button",
                class: "btn-ghost btn-sm flex items-center gap-2",
                aria_label: "{aria_label}: {active_group_heading} / {active_item_label}",
                aria_haspopup: "dialog",
                aria_expanded: open().to_string(),
                aria_controls: "{panel_id}",
                onclick: move |_| open.toggle(),
                onkeydown: move |ev| {
                    if !ev.modifiers().is_empty() {
                        return;
                    }
                    match ev.key() {
                        Key::Escape if *open.peek() => {
                            ev.prevent_default();
                            ev.stop_propagation();
                            open.set(false);
                        }
                        Key::ArrowDown if !*open.peek() => {
                            ev.prevent_default();
                            open.set(true);
                        }
                        Key::ArrowLeft | Key::ArrowRight if !*open.peek() => {
                            if let Some(nav) = horizontal_tab_nav_key(&ev.key())
                                && let Some(next_idx) =
                                    next_tablist_index(active_flat_idx, flat_keys_for_trigger.len(), nav)
                                && let Some(next_key) = flat_keys_for_trigger.get(next_idx)
                            {
                                ev.prevent_default();
                                if *next_key != active_for_trigger {
                                    on_select.call(next_key.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                },
                span { class: "label-sc text-muted", "{active_group_heading}" }
                span { class: "text-faint", aria_hidden: "true", "/" }
                span { class: "text-value font-medium", "{active_item_label}" }
                Glyph { kind: GlyphKind::ChevronDown, size: 12, class: "text-faint".to_owned() }
            }
        }

        if open() {
            div {
                class: "fixed inset-0 z-[var(--z-local-scrim)]",
                "data-modal-scrim": "true",
                aria_hidden: "true",
                onclick: move |_| open.set(false),
            }
        }

        if phase.is_mounted() {
            {
                let mut running_idx: usize = 0;
                rsx! {
                    div {
                        id: "{panel_id}",
                        role: "dialog",
                        aria_modal: "true",
                        aria_label: "{aria_label}",
                        tabindex: "-1",
                        class: "filters-popover filters-popover-fixed {menu_width_class} overflow-y-auto p-1.5 space-y-2 focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-focus",
                        "data-state": phase.data_state(),
                        aria_hidden: if phase.is_exiting() { Some("true") } else { None },
                        "inert": phase.is_exiting().then_some(""),
                        onkeydown: move |ev| {
                            if ev.key() == Key::Escape && *open.peek() {
                                ev.prevent_default();
                                ev.stop_propagation();
                                open.set(false);
                                return;
                            }
                            if !ev.modifiers().is_empty() {
                                return;
                            }
                            if let Some(nav) = vertical_menu_nav_key(&ev.key())
                                && let Some(target_idx) =
                                    next_tablist_index(active_flat_idx, flat_keys_for_panel.len(), nav)
                                && let Some(target_key) = flat_keys_for_panel.get(target_idx)
                            {
                                ev.prevent_default();
                                focus_tab_element(&tab_dom_id(&prefix_for_panel, target_key));
                            }
                        },
                        div {
                            role: "listbox",
                            aria_label: "{aria_label}",
                            class: "space-y-2",
                            for (g_idx, group) in groups.iter().enumerate() {
                                {
                                    let heading_id = format!("{id_prefix}-group-{g_idx}");
                                    rsx! {
                                        div {
                                            key: "{group.heading}",
                                            role: "group",
                                            aria_labelledby: "{heading_id}",
                                            class: if g_idx > 0 {
                                                "space-y-0.5 border-t border-line pt-2"
                                            } else {
                                                "space-y-0.5"
                                            },
                                            div {
                                                id: "{heading_id}",
                                                class: "label-sc px-2.5 pb-0.5 text-faint",
                                                "{group.heading}"
                                            }
                                            for item in &group.items {
                                                {
                                                    let opt_idx = running_idx;
                                                    running_idx += 1;
                                                    let selected = item.key == active_key;
                                                    let opt_id = tab_dom_id(&id_prefix, &item.key);
                                                    let key_click = item.key.clone();
                                                    let keys_nav = flat_keys.clone();
                                                    let prefix_nav = id_prefix.clone();
                                                    rsx! {
                                                        button {
                                                            key: "{item.key}",
                                                            id: "{opt_id}",
                                                            r#type: "button",
                                                            role: "option",
                                                            aria_selected: selected.to_string(),
                                                            class: if selected {
                                                                "flex w-full cursor-pointer items-center justify-between gap-2 rounded-xs bg-open px-2.5 py-1.5 text-left text-xs font-medium text-value transition-colors duration-fast"
                                                            } else {
                                                                "flex w-full cursor-pointer items-center justify-between gap-2 rounded-xs px-2.5 py-1.5 text-left text-xs font-medium text-body transition-colors duration-fast hover:bg-hover"
                                                            },
                                                            onclick: move |_| {
                                                                open.set(false);
                                                                on_select.call(key_click.clone());
                                                            },
                                                            onkeydown: move |ev| {
                                                                if !ev.modifiers().is_empty() {
                                                                    return;
                                                                }
                                                                if let Some(nav) = vertical_menu_nav_key(&ev.key())
                                                                    && let Some(target_idx) =
                                                                        next_tablist_index(opt_idx, keys_nav.len(), nav)
                                                                    && let Some(target_key) = keys_nav.get(target_idx)
                                                                {
                                                                    ev.prevent_default();
                                                                    ev.stop_propagation();
                                                                    focus_tab_element(&tab_dom_id(&prefix_nav, target_key));
                                                                }
                                                            },
                                                            span { class: "truncate", "{item.label}" }
                                                            if selected {
                                                                Glyph {
                                                                    kind: GlyphKind::Check,
                                                                    size: 13,
                                                                    class: "shrink-0 text-bronze-hi".to_owned(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tablist_index_wraps_across_edges() {
        assert_eq!(next_tablist_index(0, 4, TabNavKey::Prev), Some(3));
        assert_eq!(next_tablist_index(3, 4, TabNavKey::Next), Some(0));
        assert_eq!(next_tablist_index(1, 4, TabNavKey::Prev), Some(0));
        assert_eq!(next_tablist_index(1, 4, TabNavKey::Next), Some(2));
    }

    #[test]
    fn tablist_index_home_and_end_bounds() {
        assert_eq!(next_tablist_index(2, 5, TabNavKey::First), Some(0));
        assert_eq!(next_tablist_index(0, 5, TabNavKey::First), Some(0));
        assert_eq!(next_tablist_index(0, 5, TabNavKey::Last), Some(4));
        assert_eq!(next_tablist_index(4, 5, TabNavKey::Last), Some(4));
    }

    #[test]
    fn tablist_index_handles_empty_single_and_clamped_index() {
        assert_eq!(next_tablist_index(0, 0, TabNavKey::Next), None);
        assert_eq!(next_tablist_index(0, 0, TabNavKey::Prev), None);
        assert_eq!(next_tablist_index(0, 0, TabNavKey::First), None);
        assert_eq!(next_tablist_index(0, 0, TabNavKey::Last), None);

        assert_eq!(next_tablist_index(0, 1, TabNavKey::Next), Some(0));
        assert_eq!(next_tablist_index(0, 1, TabNavKey::Prev), Some(0));

        // Out-of-bounds current index clamps cleanly to last index.
        assert_eq!(next_tablist_index(99, 3, TabNavKey::Next), Some(0));
        assert_eq!(next_tablist_index(99, 3, TabNavKey::Prev), Some(1));
    }

    #[test]
    fn tab_dom_id_formats_deterministically() {
        assert_eq!(tab_dom_id("exchange", "board"), "exchange-tab-board");
        assert_eq!(tab_dom_id("gems", "divine-font"), "gems-tab-divine-font");
    }
}

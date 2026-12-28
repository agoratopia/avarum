//! Sidebar navigation helpers, collapsed-rail category flyout state machine,
//! and floating category popover menu component.

use avarum_core::Game;
use dioxus::prelude::*;

use crate::config::AppConfig;
use crate::routes::{ToolCategory, ToolId};
use crate::ui::glyphs::{Glyph, GlyphKind, tool_glyph};

/// Grace period in milliseconds before a hover-opened category flyout closes
/// after the pointer leaves both the rail trigger and the popover menu.
pub const RAIL_MENU_HOVER_CLOSE_MS: u64 = 180;

/// Returns `true` when the left navigation rail should display expanded labels
/// and category headers (always expanded on mobile viewports and while the
/// mobile drawer is mounted, including during its slide-out exit).
#[must_use]
pub const fn sidebar_shows_expanded_nav(
    collapsed: bool,
    in_mobile: bool,
    mobile_drawer_mounted: bool,
) -> bool {
    !collapsed || in_mobile || mobile_drawer_mounted
}

/// Returns `true` when `category` should render folded in the expanded sidebar.
///
/// Pinned categories (`Play`) never fold.
#[must_use]
pub fn sidebar_group_is_folded(is_rail: bool, cfg: &AppConfig, category: ToolCategory) -> bool {
    !is_rail && cfg.is_category_collapsed(category)
}

/// Formats the concise label shown in the collapsed sidebar rail tooltip.
#[must_use]
pub fn format_rail_flyout_label(category: Option<&str>, label: &str) -> String {
    match category {
        Some(cat) if !cat.is_empty() => format!("{cat} · {label}"),
        _ => label.to_owned(),
    }
}

/// Returns the distinct icon shown on a compact category trigger in the
/// collapsed `56px` desktop rail.
#[must_use]
pub const fn category_glyph(category: ToolCategory) -> GlyphKind {
    match category {
        ToolCategory::Play => GlyphKind::Invest,
        ToolCategory::Crafting => GlyphKind::Anvil,
        ToolCategory::Market => GlyphKind::Chart,
        ToolCategory::Tools => GlyphKind::Sliders,
    }
}

/// Returns the DOM id for a collapsed-rail category flyout trigger button.
#[must_use]
pub fn rail_trigger_id(category: ToolCategory) -> String {
    format!("rail-cat-trigger-{}", category.key())
}

/// Returns the DOM id for a collapsed-rail category flyout popover menu.
#[must_use]
pub fn rail_menu_id(category: ToolCategory) -> String {
    format!("rail-cat-menu-{}", category.key())
}

/// Returns `true` when `tool` belongs to `category` and is available in `game`.
#[must_use]
pub const fn rail_category_has_active(
    category: ToolCategory,
    active_tool: ToolId,
    game: Game,
) -> bool {
    matches!(active_tool.active_flyout_category(game), Some(cat) if matches!(
        (cat, category),
        (ToolCategory::Crafting, ToolCategory::Crafting)
            | (ToolCategory::Market, ToolCategory::Market)
            | (ToolCategory::Tools, ToolCategory::Tools)
    ))
}

/// Ensures `tool`'s category is expanded in `cfg` when navigating via the
/// quick switcher in expanded sidebar mode.
///
/// Returns `true` if `cfg.collapsed_categories` was modified and should be
/// persisted. Never mutates config in collapsed rail mode or for pinned/footer
/// routes (`Play`, `Settings`).
pub fn ensure_tool_category_expanded(cfg: &mut AppConfig, tool: ToolId, is_rail: bool) -> bool {
    if is_rail {
        return false;
    }
    let Some(category) = tool.category() else {
        return false;
    };
    if !cfg.is_category_collapsed(category) {
        return false;
    }
    cfg.set_category_collapsed(category, false);
    true
}

/// Open/pinned state for the collapsed-rail category flyout popover menu.
///
/// Separating hover-opened (`pinned: false`) from click/keyboard-opened
/// (`pinned: true`) prevents hover-then-click from immediately closing the
/// menu and keeps pinned menus calm if the pointer brushes another trigger.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RailFlyoutState {
    /// No category flyout popover is open.
    #[default]
    Closed,
    /// Popover is open for `category`.
    Open {
        /// Category whose tools are displayed in the floating menu.
        category: ToolCategory,
        /// `true` when opened explicitly via click or keyboard; `false` when hover-opened.
        pinned: bool,
    },
}

impl RailFlyoutState {
    /// Returns the currently open category, if any.
    #[must_use]
    pub const fn open_category(self) -> Option<ToolCategory> {
        match self {
            Self::Closed => None,
            Self::Open { category, .. } => Some(category),
        }
    }

    /// Returns `true` when the flyout menu is currently open for `category`.
    #[must_use]
    pub fn is_open_for(self, category: ToolCategory) -> bool {
        self.open_category() == Some(category)
    }

    /// Returns `true` when a flyout menu is pinned open via click or keyboard.
    #[must_use]
    pub const fn is_pinned(self) -> bool {
        matches!(self, Self::Open { pinned: true, .. })
    }

    /// Opens or switches to `category` on pointer hover unless another menu is
    /// already pinned open.
    pub fn on_trigger_hover(&mut self, category: ToolCategory) {
        if !category.is_rail_flyout() || self.is_pinned() {
            return;
        }
        *self = Self::Open {
            category,
            pinned: false,
        };
    }

    /// Handles pointer click on `category`'s rail trigger:
    /// - `Closed` -> pins `category` open.
    /// - `Open { same, pinned: false }` -> promotes hover menu to pinned.
    /// - `Open { same, pinned: true }` -> closes menu.
    /// - `Open { other, .. }` -> switches and pins `category` open.
    pub fn on_trigger_click(&mut self, category: ToolCategory) {
        if !category.is_rail_flyout() {
            return;
        }
        match *self {
            Self::Open {
                category: cur,
                pinned: true,
            } if cur == category => {
                *self = Self::Closed;
            }
            _ => {
                *self = Self::Open {
                    category,
                    pinned: true,
                };
            }
        }
    }

    /// Opens `category` as pinned via keyboard activation (`Enter`, `Space`, or `ArrowRight`).
    pub fn on_trigger_keyboard_open(&mut self, category: ToolCategory) {
        if !category.is_rail_flyout() {
            return;
        }
        *self = Self::Open {
            category,
            pinned: true,
        };
    }

    /// Closes the menu if it was only hover-opened; pinned menus stay open.
    pub fn on_hover_leave(&mut self) {
        if matches!(*self, Self::Open { pinned: false, .. }) {
            *self = Self::Closed;
        }
    }

    /// Closes any open flyout menu regardless of pinned state.
    pub fn close(&mut self) {
        *self = Self::Closed;
    }
}

/// Restores keyboard focus to the collapsed-rail trigger for `category`.
pub fn focus_rail_trigger(category: ToolCategory) {
    let trigger_id = rail_trigger_id(category);
    let Ok(id_json) = serde_json::to_string(&trigger_id) else {
        return;
    };
    let _ = document::eval(&format!(
        r"(function(id) {{
            var el = document.getElementById(id);
            if (el && el.focus) el.focus({{ preventScroll: true }});
        }})({id_json});"
    ));
}

/// Restores keyboard focus to `category`'s rail trigger on root `Escape` only
/// when the menu was pinned open or current focus resides inside the rail menu
/// or a rail category trigger, avoiding focus theft from `#main-workspace` on
/// hover-opened menus.
pub fn focus_rail_trigger_if_pinned_or_contained(category: ToolCategory, pinned: bool) {
    if pinned {
        focus_rail_trigger(category);
        return;
    }
    let trigger_id = rail_trigger_id(category);
    let Ok(id_json) = serde_json::to_string(&trigger_id) else {
        return;
    };
    let _ = document::eval(&format!(
        r"(function(id) {{
            var active = document.activeElement;
            if (!active || !active.closest) return;
            var trig = active.closest('[data-rail-cat-trigger]');
            if (!active.closest('[data-rail-cat-menu]') && (!trig || trig.id !== id)) {{
                return;
            }}
            var el = document.getElementById(id);
            if (el && el.focus) el.focus({{ preventScroll: true }});
        }})({id_json});"
    ));
}

/// Tears down any pending positioning `requestAnimationFrame` callback and
/// `resize` / `scroll` listeners attached by [`position_rail_category_menu`].
pub fn cleanup_rail_category_menu_positioning() {
    let _ = document::eval(
        "if (window.__poeRailMenuPosCleanup) { window.__poeRailMenuPosCleanup(); delete window.__poeRailMenuPosCleanup; }",
    );
}

/// Positions the active floating category popover beside its rail trigger,
/// clamped to the viewport, retries across bounded animation frames if the
/// VDOM flush has not laid out the menu yet, keeps placement aligned on window
/// resize and sidebar scroll, and optionally focuses the active or first
/// menuitem.
pub fn position_rail_category_menu(category: ToolCategory, focus_item: bool) {
    let trigger_id = rail_trigger_id(category);
    let menu_id = rail_menu_id(category);
    let Ok(trig_json) = serde_json::to_string(&trigger_id) else {
        return;
    };
    let Ok(menu_json) = serde_json::to_string(&menu_id) else {
        return;
    };
    let focus_flag = if focus_item { "true" } else { "false" };
    let _ = document::eval(&format!(
        r"(function(trigId, menuId, shouldFocus) {{
            if (window.__poeRailMenuPosCleanup) {{
                window.__poeRailMenuPosCleanup();
                delete window.__poeRailMenuPosCleanup;
            }}
            var disposed = false;
            var rafId = 0;
            var attempts = 0;
            var maxAttempts = 12;
            var focused = false;
            var place = function() {{
                var trigger = document.getElementById(trigId);
                var menu = document.getElementById(menuId);
                if (!trigger || !menu) return false;
                var tr = trigger.getBoundingClientRect();
                var mr = menu.getBoundingClientRect();
                if (tr.width < 1 || tr.height < 1 || mr.width < 1 || mr.height < 1) return false;
                var x = Math.round(tr.right + 8);
                var minTop = 44;
                var maxTop = Math.max(minTop, Math.round(window.innerHeight - mr.height - 12));
                var y = Math.max(minTop, Math.min(maxTop, Math.round(tr.top - 4)));
                menu.style.setProperty('--rail-menu-x', x + 'px');
                menu.style.setProperty('--rail-menu-y', y + 'px');
                menu.setAttribute('data-positioned', 'true');
                if (shouldFocus && !focused) {{
                    var target = menu.querySelector('[role=menuitem][aria-current=page]')
                        || menu.querySelector('[role=menuitem]');
                    if (target && target.focus) {{
                        target.focus({{ preventScroll: true }});
                        focused = true;
                    }}
                }}
                return true;
            }};
            var step = function() {{
                rafId = 0;
                if (disposed) return;
                if (!place() && ++attempts < maxAttempts) {{
                    rafId = requestAnimationFrame(step);
                }}
            }};
            var onResize = function() {{
                if (!disposed) place();
            }};
            var onScroll = function(ev) {{
                if (disposed) return;
                var t = ev.target;
                if (t && t.closest && t.closest('[data-rail-cat-menu]')) return;
                place();
            }};
            window.addEventListener('resize', onResize, {{ passive: true }});
            document.addEventListener('scroll', onScroll, {{ capture: true, passive: true }});
            window.__poeRailMenuPosCleanup = function() {{
                disposed = true;
                if (rafId) {{
                    cancelAnimationFrame(rafId);
                    rafId = 0;
                }}
                window.removeEventListener('resize', onResize);
                document.removeEventListener('scroll', onScroll, true);
            }};
            rafId = requestAnimationFrame(step);
        }})({trig_json}, {menu_json}, {focus_flag});"
    ));
}

/// Moves keyboard focus inside an open rail category menu (`ArrowDown`,
/// `ArrowUp`, `Home`, `End`).
fn move_rail_menu_focus(category: ToolCategory, delta: i32, edge: Option<bool>) {
    let menu_id = rail_menu_id(category);
    let Ok(menu_json) = serde_json::to_string(&menu_id) else {
        return;
    };
    let edge_js = match edge {
        Some(true) => "1",
        Some(false) => "-1",
        None => "0",
    };
    let _ = document::eval(&format!(
        r"(function(menuId, delta, edge) {{
            var menu = document.getElementById(menuId);
            if (!menu) return;
            var items = Array.prototype.slice.call(menu.querySelectorAll('[role=menuitem]'));
            if (!items.length) return;
            var nextIdx = 0;
            if (edge < 0) {{
                nextIdx = 0;
            }} else if (edge > 0) {{
                nextIdx = items.length - 1;
            }} else {{
                var cur = items.indexOf(document.activeElement);
                if (cur < 0) {{
                    nextIdx = delta >= 0 ? 0 : items.length - 1;
                }} else {{
                    nextIdx = (cur + delta + items.length) % items.length;
                }}
            }}
            var target = items[nextIdx];
            if (target && target.focus) target.focus({{ preventScroll: true }});
        }})({menu_json}, {delta}, {edge_js});"
    ));
}

/// Floating popover menu displaying tools inside a collapsed-rail category.
#[component]
pub fn RailCategoryMenu(
    category: ToolCategory,
    tools: Vec<ToolId>,
    game: Game,
    active_tool: ToolId,
    on_select_tool: EventHandler<ToolId>,
    on_close: EventHandler<bool>,
    on_pointer_enter: EventHandler<()>,
    on_pointer_leave: EventHandler<()>,
) -> Element {
    let menu_id = rail_menu_id(category);
    let cat_label = category.label();
    rsx! {
        div {
            key: "{category.key()}",
            id: "{menu_id}",
            role: "menu",
            aria_label: "{cat_label} tools",
            class: "sidebar-rail-menu",
            "data-rail-cat-menu": category.key(),
            "data-positioned": "false",
            onmouseenter: move |_| on_pointer_enter.call(()),
            onmouseleave: move |_| on_pointer_leave.call(()),
            onkeydown: move |ev| match ev.key() {
                Key::Escape | Key::ArrowLeft | Key::Tab => {
                    ev.prevent_default();
                    ev.stop_propagation();
                    on_close.call(true);
                }
                Key::ArrowDown => {
                    ev.prevent_default();
                    move_rail_menu_focus(category, 1, None);
                }
                Key::ArrowUp => {
                    ev.prevent_default();
                    move_rail_menu_focus(category, -1, None);
                }
                Key::Home => {
                    ev.prevent_default();
                    move_rail_menu_focus(category, 0, Some(false));
                }
                Key::End => {
                    ev.prevent_default();
                    move_rail_menu_focus(category, 0, Some(true));
                }
                _ => {}
            },
            div { class: "sidebar-rail-menu-head",
                span { class: "label-sc text-muted select-none", "{cat_label}" }
            }
            div { class: "sidebar-rail-menu-list",
                for tool in tools {
                    {
                        let is_current = active_tool == tool;
                        let icon = tool_glyph(tool);
                        let tool_label = tool.label_for(game);
                        rsx! {
                            button {
                                r#type: "button",
                                role: "menuitem",
                                tabindex: "-1",
                                class: "sidebar-rail-menu-item",
                                aria_current: if is_current { Some("page") } else { None },
                                onclick: move |_| on_select_tool.call(tool),
                                Glyph { kind: icon, size: 15, class: "shrink-0".to_owned() }
                                span { class: "truncate", "{tool_label}" }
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
    use avarum_core::Game;

    use crate::config::AppConfig;
    use crate::routes::{ToolCategory, ToolId, sidebar_sections};
    use crate::ui::glyphs::tool_glyph;

    use super::{
        RailFlyoutState, category_glyph, ensure_tool_category_expanded, format_rail_flyout_label,
        rail_category_has_active, rail_menu_id, rail_trigger_id, sidebar_group_is_folded,
        sidebar_shows_expanded_nav,
    };

    #[test]
    fn sidebar_expanded_nav_stays_expanded_on_mobile_and_while_mobile_drawer_is_mounted() {
        // Desktop viewport: follows persisted `sidebar_collapsed` state.
        assert!(sidebar_shows_expanded_nav(false, false, false));
        assert!(!sidebar_shows_expanded_nav(true, false, false));

        // Mobile viewport: never enters desktop collapsed-rail mode even when
        // `sidebar_collapsed` is true and the slide-over drawer is closed.
        assert!(sidebar_shows_expanded_nav(true, true, false));
        assert!(sidebar_shows_expanded_nav(false, true, false));
        assert!(sidebar_shows_expanded_nav(true, true, true));
        assert!(sidebar_shows_expanded_nav(false, true, true));

        // Defensive check: mounted mobile drawer always forces expanded nav.
        assert!(sidebar_shows_expanded_nav(true, false, true));
    }

    #[test]
    fn sidebar_group_folding_defaults_crafting_and_market_folded_and_keeps_play_pinned() {
        let mut cfg = AppConfig::default();
        assert!(!sidebar_group_is_folded(false, &cfg, ToolCategory::Play));
        assert!(sidebar_group_is_folded(false, &cfg, ToolCategory::Crafting));
        assert!(sidebar_group_is_folded(false, &cfg, ToolCategory::Market));
        assert!(!sidebar_group_is_folded(false, &cfg, ToolCategory::Tools));

        cfg.set_category_collapsed(ToolCategory::Play, true);
        cfg.set_category_collapsed(ToolCategory::Crafting, false);
        cfg.set_category_collapsed(ToolCategory::Tools, true);

        assert!(!sidebar_group_is_folded(false, &cfg, ToolCategory::Play));
        assert!(!sidebar_group_is_folded(
            false,
            &cfg,
            ToolCategory::Crafting
        ));
        assert!(sidebar_group_is_folded(false, &cfg, ToolCategory::Market));
        assert!(sidebar_group_is_folded(false, &cfg, ToolCategory::Tools));

        // In collapsed rail mode, expanded accordion folding does not apply.
        assert!(!sidebar_group_is_folded(true, &cfg, ToolCategory::Market));
        assert!(!sidebar_group_is_folded(true, &cfg, ToolCategory::Tools));
    }

    #[test]
    fn format_rail_flyout_label_formats_category_and_standalone_labels() {
        assert_eq!(
            format_rail_flyout_label(Some("Market"), "Exchange"),
            "Market · Exchange"
        );
        assert_eq!(format_rail_flyout_label(None, "Settings"), "Settings");
        assert_eq!(format_rail_flyout_label(Some(""), "Settings"), "Settings");
    }

    #[test]
    fn rail_category_has_active_detects_active_flyout_group_per_game() {
        assert!(rail_category_has_active(
            ToolCategory::Crafting,
            ToolId::BestCrafts,
            Game::Poe1
        ));
        assert!(!rail_category_has_active(
            ToolCategory::Market,
            ToolId::BestCrafts,
            Game::Poe1
        ));
        assert!(rail_category_has_active(
            ToolCategory::Market,
            ToolId::Spreads,
            Game::Poe2
        ));
        assert!(rail_category_has_active(
            ToolCategory::Tools,
            ToolId::RegexBuilder,
            Game::Poe2
        ));

        // Pinned Play tools and Settings never mark a category flyout active.
        for cat in [
            ToolCategory::Crafting,
            ToolCategory::Market,
            ToolCategory::Tools,
        ] {
            assert!(!rail_category_has_active(cat, ToolId::Invest, Game::Poe1));
            assert!(!rail_category_has_active(cat, ToolId::Settings, Game::Poe2));
        }

        // Game-exclusive tools do not activate a category in the other game.
        assert!(!rail_category_has_active(
            ToolCategory::Crafting,
            ToolId::Gems,
            Game::Poe2
        ));
        assert!(!rail_category_has_active(
            ToolCategory::Crafting,
            ToolId::Reforge,
            Game::Poe1
        ));
    }

    #[test]
    fn rail_flyout_state_handles_hover_click_promotion_and_pinning() {
        let mut state = RailFlyoutState::default();
        assert_eq!(state, RailFlyoutState::Closed);
        assert_eq!(state.open_category(), None);

        // Non-flyout Play category is ignored.
        state.on_trigger_hover(ToolCategory::Play);
        state.on_trigger_click(ToolCategory::Play);
        state.on_trigger_keyboard_open(ToolCategory::Play);
        assert_eq!(state, RailFlyoutState::Closed);

        // Hover opens unpinned and switches cleanly across categories.
        state.on_trigger_hover(ToolCategory::Crafting);
        assert!(state.is_open_for(ToolCategory::Crafting));
        assert!(!state.is_pinned());

        state.on_trigger_hover(ToolCategory::Market);
        assert!(state.is_open_for(ToolCategory::Market));
        assert!(!state.is_pinned());

        // Clicking an already hover-opened category promotes it to pinned instead of closing.
        state.on_trigger_click(ToolCategory::Market);
        assert!(state.is_open_for(ToolCategory::Market));
        assert!(state.is_pinned());

        // Hovering another trigger or leaving does not disturb a pinned menu.
        state.on_trigger_hover(ToolCategory::Tools);
        assert!(state.is_open_for(ToolCategory::Market));
        state.on_hover_leave();
        assert!(state.is_open_for(ToolCategory::Market));

        // Clicking another trigger switches and stays pinned.
        state.on_trigger_click(ToolCategory::Tools);
        assert!(state.is_open_for(ToolCategory::Tools));
        assert!(state.is_pinned());

        // Clicking the same pinned trigger toggles it closed.
        state.on_trigger_click(ToolCategory::Tools);
        assert_eq!(state, RailFlyoutState::Closed);

        // Unpinned hover menu closes on hover leave.
        state.on_trigger_hover(ToolCategory::Crafting);
        state.on_hover_leave();
        assert_eq!(state, RailFlyoutState::Closed);

        // Keyboard open pins and explicit close clears it.
        state.on_trigger_keyboard_open(ToolCategory::Crafting);
        assert!(state.is_open_for(ToolCategory::Crafting));
        assert!(state.is_pinned());
        state.close();
        assert_eq!(state, RailFlyoutState::Closed);
    }

    #[test]
    fn ensure_tool_category_expanded_unfolds_collapsed_section_in_expanded_mode_only() {
        let mut cfg = AppConfig::default();
        assert!(cfg.is_category_collapsed(ToolCategory::Market));

        // In collapsed rail mode, do not mutate expanded sidebar collapse state.
        assert!(!ensure_tool_category_expanded(
            &mut cfg,
            ToolId::Exchange,
            true
        ));
        assert!(cfg.is_category_collapsed(ToolCategory::Market));

        // In expanded mode, jumping to a tool inside a collapsed section expands it.
        assert!(ensure_tool_category_expanded(
            &mut cfg,
            ToolId::Exchange,
            false
        ));
        assert!(!cfg.is_category_collapsed(ToolCategory::Market));

        // Repeating on an already-open section, Play, or Settings is a no-op.
        assert!(!ensure_tool_category_expanded(
            &mut cfg,
            ToolId::Spreads,
            false
        ));
        assert!(!ensure_tool_category_expanded(
            &mut cfg,
            ToolId::Invest,
            false
        ));
        assert!(!ensure_tool_category_expanded(
            &mut cfg,
            ToolId::Settings,
            false
        ));
    }

    #[test]
    fn collapsed_rail_visible_icons_are_all_distinct() {
        for game in Game::ALL {
            let mut seen = Vec::new();
            for (category, tools) in sidebar_sections(game) {
                if category.is_rail_flyout() {
                    let g = category_glyph(category);
                    assert!(
                        !seen.contains(&g),
                        "duplicate collapsed-rail glyph {g:?} for {category:?} in {game:?}"
                    );
                    seen.push(g);
                } else {
                    for tool in tools {
                        let g = tool_glyph(tool);
                        assert!(
                            !seen.contains(&g),
                            "duplicate collapsed-rail glyph {g:?} for {tool:?} in {game:?}"
                        );
                        seen.push(g);
                    }
                }
            }
            assert!(!seen.contains(&tool_glyph(ToolId::Settings)));
        }
        assert_eq!(
            rail_trigger_id(ToolCategory::Market),
            "rail-cat-trigger-market"
        );
        assert_eq!(rail_menu_id(ToolCategory::Market), "rail-cat-menu-market");
    }
}

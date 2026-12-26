//! Windowed virtual scrolling for fixed-height desktop `.board` tables.
//!
//! Keeps DOM and VDOM diffing O(1) (~50 mounted `<tr>` rows regardless of total
//! row count) while preserving a true full-height scrollbar, sticky `<thead>`,
//! passive scroll-position restoration, ARIA grid row indices, and full
//! keyboard navigation (`Home` / `End` / `ArrowUp` / `ArrowDown`).
//!
//! Boards at or below [`VIRTUALIZE_THRESHOLD`] rows render directly with zero
//! spacer rows and zero scroll subscriptions.

use dioxus::prelude::*;

use crate::ui::primitives::{
    BoardRowAction, DetailPaneDismissSignals, TipDismissSignals, board_row_nav_target,
    handle_board_row_keydown,
};

/// Default single-line row height in CSS pixels matching `.board tbody tr { height: 40px }`.
pub const BOARD_ROW_HEIGHT_PX: usize = 40;

/// Tall two-line row height in CSS pixels for dual-price / subtitled boards
/// (matching `[data-vboard-row-h="48"] .board tbody tr { height: 48px }`).
pub const BOARD_TALL_ROW_HEIGHT_PX: usize = 48;

/// Sticky table header height in CSS pixels matching `.board thead th { height: 34px }`.
pub const BOARD_THEAD_HEIGHT_PX: usize = 34;

/// Row count at or below which boards render all rows directly without spacer rows.
pub const VIRTUALIZE_THRESHOLD: usize = 120;

/// Extra rows mounted above and below the visible viewport to prevent blank
/// frames during wheel scrolling or fast scrollbar dragging.
pub const VIRTUAL_OVERSCAN_ROWS: usize = 15;

/// Scroll band granularity in rows used by the JS listener to coalesce scroll
/// events before messaging Rust. Strictly smaller than [`VIRTUAL_OVERSCAN_ROWS`]
/// so at least `VIRTUAL_OVERSCAN_ROWS - VIRTUAL_BAND_ROWS` rows always stay
/// pre-rendered ahead of the viewport edge.
pub const VIRTUAL_BAND_ROWS: usize = 8;

/// Conservative initial viewport height in CSS pixels used until the first DOM
/// measurement arrives from `onmounted` or resize.
pub const DEFAULT_VIEWPORT_HEIGHT_PX: usize = 1_000;

/// Pure row slice and spacer geometry for a virtualized board table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualWindow {
    /// Inclusive index of the first row to mount (`0..=total`).
    pub start: usize,
    /// Exclusive index past the last row to mount (`start..=total`).
    pub end: usize,
    /// Height in pixels of the leading spacer `<tr>` (`0` when `start == 0`).
    pub top_spacer_px: usize,
    /// Height in pixels of the trailing spacer `<tr>` (`0` when `end == total`).
    pub bottom_spacer_px: usize,
    /// `true` when windowing is active (`total > VIRTUALIZE_THRESHOLD`).
    pub virtualized: bool,
}

impl VirtualWindow {
    /// Returns an unvirtualized window covering every row `0..total`.
    pub const fn all(total: usize) -> Self {
        Self {
            start: 0,
            end: total,
            top_spacer_px: 0,
            bottom_spacer_px: 0,
            virtualized: false,
        }
    }
}

/// Computes the rendered row window and top/bottom spacer heights for a board
/// with `total` rows of `row_height_px` at `scroll_top_px` inside a
/// `viewport_height_px` scroll container (accounting for the sticky `<thead>`).
pub const fn compute_virtual_window_with_height(
    total: usize,
    scroll_top_px: usize,
    viewport_height_px: usize,
    row_height_px: usize,
) -> VirtualWindow {
    if total <= VIRTUALIZE_THRESHOLD {
        return VirtualWindow::all(total);
    }

    let row_h = if row_height_px == 0 {
        BOARD_ROW_HEIGHT_PX
    } else {
        row_height_px
    };
    let viewport_h = if viewport_height_px < row_h {
        row_h
    } else {
        viewport_height_px
    };
    let total_height = total
        .saturating_mul(row_h)
        .saturating_add(BOARD_THEAD_HEIGHT_PX);
    let max_scroll = total_height.saturating_sub(viewport_h);
    let clamped_scroll = if scroll_top_px > max_scroll {
        max_scroll
    } else {
        scroll_top_px
    };

    let row_area_h = viewport_h.saturating_sub(BOARD_THEAD_HEIGHT_PX);
    let effective_area_h = if row_area_h < row_h {
        row_h
    } else {
        row_area_h
    };
    let first_visible = clamped_scroll / row_h;
    let visible_rows = effective_area_h.div_ceil(row_h);
    let start = first_visible.saturating_sub(VIRTUAL_OVERSCAN_ROWS);
    let raw_end = first_visible
        .saturating_add(visible_rows)
        .saturating_add(VIRTUAL_OVERSCAN_ROWS);
    let end = if raw_end > total { total } else { raw_end };

    VirtualWindow {
        start,
        end,
        top_spacer_px: start.saturating_mul(row_h),
        bottom_spacer_px: total.saturating_sub(end).saturating_mul(row_h),
        virtualized: true,
    }
}

/// Computes the rendered row window using the standard [`BOARD_ROW_HEIGHT_PX`].
#[cfg(test)]
pub const fn compute_virtual_window(
    total: usize,
    scroll_top_px: usize,
    viewport_height_px: usize,
) -> VirtualWindow {
    compute_virtual_window_with_height(
        total,
        scroll_top_px,
        viewport_height_px,
        BOARD_ROW_HEIGHT_PX,
    )
}

/// Computes a clamped `scrollTop` in pixels that brings `row_idx` cleanly into
/// view below the sticky `<thead>` (pinning row `0` to the top, the last row
/// to the true bottom, and centering interior jumps).
pub const fn scroll_top_for_row_with_height(
    row_idx: usize,
    total: usize,
    viewport_height_px: usize,
    row_height_px: usize,
) -> usize {
    if total == 0 || row_idx == 0 {
        return 0;
    }
    let row_h = if row_height_px == 0 {
        BOARD_ROW_HEIGHT_PX
    } else {
        row_height_px
    };
    let viewport_h = if viewport_height_px < row_h {
        row_h
    } else {
        viewport_height_px
    };
    let total_height = total
        .saturating_mul(row_h)
        .saturating_add(BOARD_THEAD_HEIGHT_PX);
    let max_scroll = total_height.saturating_sub(viewport_h);
    if row_idx.saturating_add(1) >= total {
        return max_scroll;
    }
    let row_area_h = viewport_h.saturating_sub(BOARD_THEAD_HEIGHT_PX);
    let row_top = row_idx.saturating_mul(row_h);
    let centered = row_top.saturating_sub(row_area_h / 2);
    if centered > max_scroll {
        max_scroll
    } else {
        centered
    }
}

/// Computes a clamped `scrollTop` using the standard [`BOARD_ROW_HEIGHT_PX`].
#[cfg(test)]
pub const fn scroll_top_for_row(row_idx: usize, total: usize, viewport_height_px: usize) -> usize {
    scroll_top_for_row_with_height(row_idx, total, viewport_height_px, BOARD_ROW_HEIGHT_PX)
}

/// Reactive virtual-scroll controller for a `.board-card` table container.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VirtualBoard {
    id: &'static str,
    row_height_px: usize,
    scroll_top: Signal<usize>,
    viewport_height: Signal<usize>,
}

impl VirtualBoard {
    /// Returns the unique `data-vboard` attribute value to bind onto `.board-card`.
    pub const fn id(self) -> &'static str {
        self.id
    }

    /// Computes the active [`VirtualWindow`] for a table with `total` rows.
    ///
    /// When `total <= VIRTUALIZE_THRESHOLD`, returns the full range immediately
    /// without subscribing to scroll updates.
    pub fn window(self, total: usize) -> VirtualWindow {
        if total <= VIRTUALIZE_THRESHOLD {
            return VirtualWindow::all(total);
        }
        compute_virtual_window_with_height(
            total,
            (self.scroll_top)(),
            (self.viewport_height)(),
            self.row_height_px,
        )
    }

    /// Triggers an asynchronous DOM measurement for this board's scroll container
    /// (intended for `onmounted` on `.board-card`).
    pub fn measure(self) {
        let id_json = serde_json::to_string(self.id).unwrap_or_else(|_| "\"\"".to_owned());
        let _ = dioxus::document::eval(&format!(
            "if (window.__poeVBoardMeasure && window.__poeVBoardMeasure[{id_json}]) {{ \
               window.__poeVBoardMeasure[{id_json}](); \
             }}"
        ));
    }

    /// Resets the board's scroll position back to the top (used on search,
    /// filter, tab, sort, or scope changes).
    pub fn reset(mut self) {
        if *self.scroll_top.peek() != 0 {
            self.scroll_top.set(0);
        }
        let id_json = serde_json::to_string(self.id).unwrap_or_else(|_| "\"\"".to_owned());
        let _ = dioxus::document::eval(&format!(
            "if (window.__poeVBoardReset && window.__poeVBoardReset[{id_json}]) {{ \
               window.__poeVBoardReset[{id_json}](); \
             }}"
        ));
    }

    /// Scrolls the virtualized board to bring `row_idx` cleanly into view
    /// (for example when jumping from a detail pane to a row on another tab).
    ///
    /// Set `expect_remount` to `true` when the caller simultaneously switches a
    /// keyed `.board-card` tab so the observer waits for the new container to
    /// mount before applying `scrollTop` rather than scrolling the outgoing DOM
    /// node or letting `onmounted` overwrite `scroll_top` back to `0`.
    pub fn scroll_to_row(mut self, row_idx: usize, total: usize, expect_remount: bool) {
        let target_scroll = scroll_top_for_row_with_height(
            row_idx,
            total,
            *self.viewport_height.peek(),
            self.row_height_px,
        );
        if *self.scroll_top.peek() != target_scroll {
            self.scroll_top.set(target_scroll);
        }
        let id_json = serde_json::to_string(self.id).unwrap_or_else(|_| "\"\"".to_owned());
        let remount_js = if expect_remount { "true" } else { "false" };
        let _ = dioxus::document::eval(&format!(
            "if (window.__poeVBoardScrollTo && window.__poeVBoardScrollTo[{id_json}]) {{ \
               window.__poeVBoardScrollTo[{id_json}]({target_scroll}, {remount_js}); \
             }}"
        ));
    }

    /// Focuses `dom_id` at `target_idx` inside this virtual board, scrolling the
    /// container and retrying focus across animation frames if `target_idx` is
    /// currently outside the mounted window.
    pub fn focus_row(mut self, target_idx: usize, total: usize, dom_id: &str) {
        if total == 0 {
            return;
        }
        let clamped_idx = target_idx.min(total - 1);
        let win = compute_virtual_window_with_height(
            total,
            *self.scroll_top.peek(),
            *self.viewport_height.peek(),
            self.row_height_px,
        );
        let target_json = serde_json::to_string(dom_id).unwrap_or_else(|_| "\"\"".to_owned());
        if clamped_idx >= win.start && clamped_idx < win.end {
            let _ = dioxus::document::eval(&format!(
                "document.getElementById({target_json})?.focus();"
            ));
        } else {
            let target_scroll = scroll_top_for_row_with_height(
                clamped_idx,
                total,
                *self.viewport_height.peek(),
                self.row_height_px,
            );
            self.scroll_top.set(target_scroll);
            let id_json = serde_json::to_string(self.id).unwrap_or_else(|_| "\"\"".to_owned());
            let _ = dioxus::document::eval(&format!(
                "(function(bid, top, tid) {{\
                   var list = document.querySelectorAll('[data-vboard]');\
                   for (var i = 0; i < list.length; i++) {{\
                     if (list[i].getAttribute('data-vboard') === bid) {{\
                       list[i].scrollTop = top;\
                       break;\
                     }}\
                   }}\
                   var tries = 0;\
                   function tryFocus() {{\
                     var row = document.getElementById(tid);\
                     if (row) {{ row.focus(); return; }}\
                     if (++tries < 8) requestAnimationFrame(tryFocus);\
                   }}\
                   requestAnimationFrame(tryFocus);\
                 }})({id_json}, {target_scroll}, {target_json});"
            ));
        }
    }

    /// Handles standard board keyboard navigation (`ArrowUp`/`ArrowDown`/`Home`/`End`,
    /// `Enter`/`Space`, and `Escape`), scrolling the virtual window into place when
    /// jumping to an unmounted row (such as `Home` or `End` on a large board).
    pub fn handle_row_keydown(
        self,
        ev: &KeyboardEvent,
        idx: usize,
        total: usize,
        id_prefix: &str,
    ) -> Option<BoardRowAction> {
        let key = ev.key();
        if let Some(target_idx) = board_row_nav_target(&key, idx, total) {
            ev.prevent_default();
            if target_idx != idx {
                let target_id = format!("{id_prefix}-{target_idx}");
                self.focus_row(target_idx, total, &target_id);
            }
            return None;
        }
        handle_board_row_keydown(ev, idx, total, id_prefix)
    }

    /// Handles row-navigation keys (`ArrowUp`/`ArrowDown`/`Home`/`End`, and `Escape`)
    /// on a native `<button>` row trigger inside a virtualized board without intercepting
    /// `Enter` or `Space`, so native button activation fires `onclick` once.
    /// Returns `true` when `Escape` was pressed.
    pub fn handle_button_row_keydown(
        self,
        ev: &KeyboardEvent,
        idx: usize,
        total: usize,
        id_prefix: &str,
    ) -> bool {
        let key = ev.key();
        if let Some(target_idx) = board_row_nav_target(&key, idx, total) {
            ev.prevent_default();
            if target_idx != idx {
                let target_id = format!("{id_prefix}-{target_idx}");
                self.focus_row(target_idx, total, &target_id);
            }
            return false;
        }
        if key == Key::Escape {
            if try_use_context::<TipDismissSignals>().is_some_and(|c| *c.open_count.peek() > 0) {
                return false;
            }
            if let Some(mut detail_ctx) = try_use_context::<DetailPaneDismissSignals>()
                && *detail_ctx.open_count.peek() > 0
            {
                ev.stop_propagation();
                let next = detail_ctx.dismiss_seq.peek().wrapping_add(1);
                detail_ctx.dismiss_seq.set(next);
                return false;
            }
            ev.stop_propagation();
            return true;
        }
        false
    }
}

const VBOARD_OBSERVER_BODY: &str = r#"
window.__poeVBoardCleanup = window.__poeVBoardCleanup || {};
window.__poeVBoardMeasure = window.__poeVBoardMeasure || {};
window.__poeVBoardReset = window.__poeVBoardReset || {};
window.__poeVBoardScrollTo = window.__poeVBoardScrollTo || {};
if (window.__poeVBoardCleanup[bid]) window.__poeVBoardCleanup[bid]();

let lastEl = null;
let lastBand = -1;
let lastVisRows = -1;
let rafId = 0;
let pendingForce = false;
let pendingScroll = null;

const findEl = () => {
    const list = document.querySelectorAll("[data-vboard]");
    for (let i = 0; i < list.length; i++) {
        if (list[i].getAttribute("data-vboard") === bid) return list[i];
    }
    return null;
};

const clearSavedScroll = () => {
    if (!window.__poeScroll) return;
    const main = document.querySelector("[data-active-view]");
    const key = main && main.getAttribute("data-active-view");
    if (key) delete window.__poeScroll[key + "::" + bid];
};

const sync = (el, force) => {
    if (!el) return;
    if (pendingScroll !== null) {
        if (pendingScroll.prevEl && el === pendingScroll.prevEl) return;
        const target = pendingScroll.top;
        const maxScroll = Math.max(0, (el.scrollHeight || 0) - (el.clientHeight || 0));
        if (target === 0 || maxScroll > 0) {
            el.scrollTop = Math.min(target, maxScroll);
            pendingScroll = null;
            force = true;
        }
    }
    const top = Math.max(0, Math.round(el.scrollTop || 0));
    const vh = Math.max(ROW_H, Math.round(el.clientHeight || DEFAULT_VH));
    const band = Math.floor(top / (ROW_H * BAND_ROWS));
    const visRows = Math.ceil(vh / ROW_H);
    if (force || el !== lastEl || band !== lastBand || visRows !== lastVisRows) {
        lastEl = el;
        lastBand = band;
        lastVisRows = visRows;
        dioxus.send([top, vh]);
    }
};

const schedule = (force) => {
    if (force) pendingForce = true;
    if (rafId) return;
    rafId = requestAnimationFrame(() => {
        rafId = 0;
        const f = pendingForce;
        pendingForce = false;
        sync(findEl(), f);
    });
};

const onScroll = (ev) => {
    const t = ev.target;
    if (!t || !t.getAttribute || t.getAttribute("data-vboard") !== bid) return;
    schedule(false);
};
const onResize = () => schedule(false);

document.addEventListener("scroll", onScroll, { capture: true, passive: true });
window.addEventListener("resize", onResize, { passive: true });

window.__poeVBoardMeasure[bid] = () => schedule(false);
window.__poeVBoardScrollTo[bid] = (top, expectRemount) => {
    pendingScroll = {
        top: Math.max(0, Math.round(top || 0)),
        prevEl: expectRemount ? findEl() : null,
    };
    schedule(true);
};
window.__poeVBoardReset[bid] = () => {
    pendingScroll = null;
    lastEl = null;
    lastBand = 0;
    const el = findEl();
    if (el && el.scrollTop !== 0) el.scrollTop = 0;
    clearSavedScroll();
};
window.__poeVBoardCleanup[bid] = () => {
    if (rafId) cancelAnimationFrame(rafId);
    pendingScroll = null;
    lastEl = null;
    document.removeEventListener("scroll", onScroll, { capture: true });
    window.removeEventListener("resize", onResize);
};

schedule(true);
await new Promise(() => {});
"#;

/// Builds the WebView2 observer script for one virtual board container.
///
/// Registers per-board hooks on `window.__poeVBoard{Cleanup,Measure,Reset,ScrollTo}`,
/// listens for scroll events in document capture phase (so keyed `.board-card`
/// remounts keep working), coalesces scroll/resize measurements into a single
/// `requestAnimationFrame`, applies any pending programmatic scroll target
/// (`pendingScroll`) before reporting back, and only sends `[scrollTop, clientHeight]`
/// via `dioxus.send` when the element reference, row band, or viewport row count
/// actually changes.
fn build_observer_script(id_json: &str, row_height_px: usize) -> String {
    let row_h = row_height_px.max(1);
    let band_rows = VIRTUAL_BAND_ROWS;
    let default_vh = DEFAULT_VIEWPORT_HEIGHT_PX;
    format!(
        "const bid = {id_json};\n\
         const ROW_H = {row_h};\n\
         const BAND_ROWS = {band_rows};\n\
         const DEFAULT_VH = {default_vh};\n\
         {VBOARD_OBSERVER_BODY}"
    )
}

/// Attaches a band-coalesced passive scroll and resize observer for a virtualized
/// `.board-card` container using the standard [`BOARD_ROW_HEIGHT_PX`] (40px).
pub fn use_virtual_board(board_id: &'static str) -> VirtualBoard {
    use_virtual_board_with_row_height(board_id, BOARD_ROW_HEIGHT_PX)
}

/// Attaches a band-coalesced passive scroll and resize observer for a virtualized
/// `.board-card` container with an explicit fixed `row_height_px` (for example
/// [`BOARD_TALL_ROW_HEIGHT_PX`] on dual-price or subtitled boards).
pub fn use_virtual_board_with_row_height(
    board_id: &'static str,
    row_height_px: usize,
) -> VirtualBoard {
    let row_h = row_height_px.max(1);
    let mut scroll_top = use_signal(|| 0usize);
    let mut viewport_height = use_signal(|| DEFAULT_VIEWPORT_HEIGHT_PX);

    use_future(move || async move {
        let id_json = serde_json::to_string(board_id).unwrap_or_else(|_| "\"\"".to_owned());
        let mut eval = dioxus::document::eval(&build_observer_script(&id_json, row_h));

        while let Ok((top, vh)) = eval.recv::<(usize, usize)>().await {
            if *scroll_top.peek() != top {
                scroll_top.set(top);
            }
            let clamped_vh = vh.max(row_h);
            if *viewport_height.peek() != clamped_vh {
                viewport_height.set(clamped_vh);
            }
        }
    });

    use_drop(move || {
        let id_json = serde_json::to_string(board_id).unwrap_or_else(|_| "\"\"".to_owned());
        let _ = dioxus::document::eval(&format!(
            "if (window.__poeVBoardCleanup && window.__poeVBoardCleanup[{id_json}]) {{ \
               window.__poeVBoardCleanup[{id_json}](); \
               delete window.__poeVBoardCleanup[{id_json}]; \
             }} \
             if (window.__poeVBoardMeasure) {{ delete window.__poeVBoardMeasure[{id_json}]; }} \
             if (window.__poeVBoardReset) {{ delete window.__poeVBoardReset[{id_json}]; }} \
             if (window.__poeVBoardScrollTo) {{ delete window.__poeVBoardScrollTo[{id_json}]; }}"
        ));
    });

    VirtualBoard {
        id: board_id,
        row_height_px: row_h,
        scroll_top,
        viewport_height,
    }
}

/// Non-interactive spacer `<tr>` that reserves offscreen scroll height inside a
/// virtualized `.board` `<tbody>`.
#[component]
pub fn BoardSpacerRow(height_px: usize) -> Element {
    if height_px == 0 {
        return rsx! {};
    }
    rsx! {
        tr {
            class: "board-spacer",
            role: "presentation",
            aria_hidden: "true",
            td {
                colspan: "16",
                style: "height: {height_px}px;",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_boards_below_or_at_threshold_render_all_rows_without_spacers() {
        for total in [0, 1, 50, VIRTUALIZE_THRESHOLD] {
            let win = compute_virtual_window(total, 1_200, 800);
            assert_eq!(win, VirtualWindow::all(total));
            assert!(!win.virtualized);
            assert_eq!(win.top_spacer_px, 0);
            assert_eq!(win.bottom_spacer_px, 0);
            assert_eq!(win.end - win.start, total);
        }
    }

    #[test]
    fn threshold_plus_one_activates_virtualization_with_exact_spacers() {
        let total = VIRTUALIZE_THRESHOLD + 1;
        let win = compute_virtual_window(total, 0, 800);
        assert!(win.virtualized);
        assert_eq!(win.start, 0);
        // (800 - 34).div_ceil(40) = 20 visible + 15 overscan = 35 rows
        assert_eq!(win.end, 35);
        assert_eq!(win.top_spacer_px, 0);
        assert_eq!(win.bottom_spacer_px, (total - 35) * BOARD_ROW_HEIGHT_PX);
    }

    #[test]
    fn large_board_at_top_mounts_visible_plus_overscan_and_exact_bottom_spacer() {
        let total = 500;
        let win = compute_virtual_window(total, 0, 800);
        assert!(win.virtualized);
        assert_eq!(win.start, 0);
        assert_eq!(win.end, 35);
        assert_eq!(win.top_spacer_px, 0);
        assert_eq!(win.bottom_spacer_px, (total - 35) * BOARD_ROW_HEIGHT_PX);
        assert_eq!(
            win.top_spacer_px + (win.end - win.start) * BOARD_ROW_HEIGHT_PX + win.bottom_spacer_px,
            total * BOARD_ROW_HEIGHT_PX
        );
    }

    #[test]
    fn large_board_mid_scroll_maintains_exact_total_height_invariant() {
        let total = 1_200;
        let scroll_top = 400 * BOARD_ROW_HEIGHT_PX; // row 400 directly below sticky thead
        let win = compute_virtual_window(total, scroll_top, 820);
        assert!(win.virtualized);
        assert_eq!(win.start, 400 - VIRTUAL_OVERSCAN_ROWS);
        // (820 - 34).div_ceil(40) = 20 visible rows
        assert_eq!(win.end, 400 + 20 + VIRTUAL_OVERSCAN_ROWS);
        assert_eq!(
            win.top_spacer_px + (win.end - win.start) * BOARD_ROW_HEIGHT_PX + win.bottom_spacer_px,
            total * BOARD_ROW_HEIGHT_PX
        );
    }

    #[test]
    fn large_board_at_exact_max_scroll_includes_sticky_thead_height() {
        let total = 500;
        let viewport_h = 800;
        let max_scroll = total * BOARD_ROW_HEIGHT_PX + BOARD_THEAD_HEIGHT_PX - viewport_h;
        let win = compute_virtual_window(total, max_scroll, viewport_h);
        assert!(win.virtualized);
        assert_eq!(win.end, total);
        assert_eq!(win.bottom_spacer_px, 0);
        assert_eq!(
            win.top_spacer_px + (win.end - win.start) * BOARD_ROW_HEIGHT_PX + win.bottom_spacer_px,
            total * BOARD_ROW_HEIGHT_PX
        );
    }

    #[test]
    fn large_board_clamps_stale_scroll_when_filtered_list_shrinks() {
        let total = 150;
        let stale_scroll = 1_000 * BOARD_ROW_HEIGHT_PX;
        let win = compute_virtual_window(total, stale_scroll, 800);
        assert!(win.virtualized);
        assert_eq!(win.end, total);
        assert_eq!(win.bottom_spacer_px, 0);
        // max_scroll = 150*40 + 34 - 800 = 5234 -> first_visible = 130 -> start = 115
        assert_eq!(win.start, 130 - VIRTUAL_OVERSCAN_ROWS);
        assert_eq!(
            win.top_spacer_px + (win.end - win.start) * BOARD_ROW_HEIGHT_PX + win.bottom_spacer_px,
            total * BOARD_ROW_HEIGHT_PX
        );
    }

    #[test]
    fn handles_degenerate_viewports_tall_screens_and_usize_max_without_overflow() {
        let zero_vh = compute_virtual_window(200, 0, 0);
        assert!(zero_vh.virtualized);
        assert_eq!(zero_vh.start, 0);
        assert_eq!(zero_vh.end, 1 + VIRTUAL_OVERSCAN_ROWS);

        let tiny_vh = compute_virtual_window(200, 100, 10);
        assert!(tiny_vh.virtualized);
        assert!(tiny_vh.end > tiny_vh.start);

        // Viewport taller than the entire table clamps max_scroll to 0 and mounts all rows.
        let giant_vh = compute_virtual_window(150, 5_000, 10_000);
        assert!(giant_vh.virtualized);
        assert_eq!(giant_vh.start, 0);
        assert_eq!(giant_vh.end, 150);
        assert_eq!(giant_vh.top_spacer_px, 0);
        assert_eq!(giant_vh.bottom_spacer_px, 0);

        // Extreme values saturate cleanly instead of panicking.
        let saturated = compute_virtual_window(usize::MAX, usize::MAX, usize::MAX);
        assert!(saturated.virtualized);
        assert!(saturated.start <= saturated.end);
    }

    #[test]
    fn tall_row_height_computes_exact_spacers_and_scroll_targets() {
        let total = 300;
        let win = compute_virtual_window_with_height(
            total,
            100 * BOARD_TALL_ROW_HEIGHT_PX,
            800,
            BOARD_TALL_ROW_HEIGHT_PX,
        );
        assert!(win.virtualized);
        assert_eq!(win.start, 100 - VIRTUAL_OVERSCAN_ROWS);
        assert_eq!(
            win.top_spacer_px
                + (win.end - win.start) * BOARD_TALL_ROW_HEIGHT_PX
                + win.bottom_spacer_px,
            total * BOARD_TALL_ROW_HEIGHT_PX
        );
        assert_eq!(
            scroll_top_for_row_with_height(total - 1, total, 800, BOARD_TALL_ROW_HEIGHT_PX),
            total * BOARD_TALL_ROW_HEIGHT_PX + BOARD_THEAD_HEIGHT_PX - 800
        );
    }

    #[test]
    fn band_granularity_stays_strictly_inside_overscan_margin() {
        const { assert!(VIRTUAL_BAND_ROWS < VIRTUAL_OVERSCAN_ROWS) };
    }

    #[test]
    fn scroll_top_for_row_pins_ends_and_centers_interior_rows() {
        assert_eq!(scroll_top_for_row(0, 0, 800), 0);
        assert_eq!(scroll_top_for_row(0, 1, 800), 0);
        assert_eq!(scroll_top_for_row(0, 500, 800), 0);
        // Table shorter than viewport pins to 0 even for the last row.
        assert_eq!(scroll_top_for_row(4, 5, 800), 0);
        // Last row pins to exact max scroll including 34px sticky thead: (500 * 40 + 34) - 800 = 19_234
        assert_eq!(scroll_top_for_row(499, 500, 800), 19_234);
        // Interior row 200 -> 8000 - ((800 - 34) / 2) = 8000 - 383 = 7617
        assert_eq!(scroll_top_for_row(200, 500, 800), 7_617);
        // Out-of-bounds row clamps safely to max scroll
        assert_eq!(scroll_top_for_row(999, 500, 800), 19_234);
        assert_eq!(scroll_top_for_row(usize::MAX, 500, 800), 19_234);
    }
}

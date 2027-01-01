//! Shared UI primitives: figures, freshness, skeleton boards,
//! empty states, docked detail panes, and toasts.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use avarum_core::Game;
use avarum_core::api::LeagueInfo;
use avarum_core::quotes::{BookVelocity, MIN_HOURS};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::api::ApiClient;
use crate::format::{
    Freshness, format_amount, format_fill_time, format_signed, format_signed_percent,
    format_turnover_rate, is_unnamed_path, pick_alternate_league, short_metadata_path,
};
use crate::routes::{MarketNavTarget, ToolId};
use crate::ui::glyphs::{Glyph, GlyphKind};
pub use crate::ui::virtual_board::{
    BOARD_TALL_ROW_HEIGHT_PX, BoardSpacerRow, VirtualBoard, VirtualWindow, use_virtual_board,
    use_virtual_board_with_row_height,
};

static NEXT_TIP_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_PANE_ID: AtomicU64 = AtomicU64::new(1);

/// Returns a process-unique monotonic identifier for modal sheets and focus slots.
pub fn next_modal_uid() -> u64 {
    NEXT_PANE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Default exit animation duration (`ms`), aligned with `--dur-exit` (`140ms`) in `tokens.css`
/// plus a 10ms frame buffer so CSS finishes before DOM unmount.
pub const DEFAULT_EXIT_MS: u64 = 150;

/// Idempotent DOM observer that measures the active item inside `.seg`, `.settings-tablist`,
/// `.quick-switcher-list`, and `.sidebar-nav-list` containers and publishes `--ind-x` / `--ind-y`
/// / `--ind-w` / `--ind-h` custom properties so their CSS pseudo-element indicators glide without
/// extra VDOM nodes, initial-mount fly-in, or resize lag.
pub const SLIDING_INDICATORS_SCRIPT: &str = r#"
(function() {
  if (window.__poeSlidingIndicatorsInit) return;
  var init = function() {
    if (window.__poeSlidingIndicatorsInit || !document.body) return;
    window.__poeSlidingIndicatorsInit = true;
    var SEL = '.seg, .settings-tablist, .quick-switcher-list, .sidebar-nav-list';
    var ITEM_SEL = '.seg-btn, .settings-tab, .quick-switcher-row, .nav-item';
    var observed = new WeakSet();
    var lastGeom = new WeakMap();
    var animTimers = new WeakMap();

    var activeChild = function(c) {
      if (c.classList.contains('seg')) {
        return c.querySelector('.seg-btn[aria-pressed="true"], .seg-btn[aria-selected="true"]');
      }
      if (c.classList.contains('settings-tablist')) {
        return c.querySelector('.settings-tab[aria-selected="true"]');
      }
      if (c.classList.contains('quick-switcher-list')) {
        return c.querySelector('.quick-switcher-row[data-active="true"]');
      }
      if (c.classList.contains('sidebar-nav-list')) {
        var navActive = c.querySelector('.nav-item[aria-current="page"]');
        if (!navActive) return null;
        var body = navActive.closest ? navActive.closest('.sidebar-group-body') : null;
        if (body) {
          if (body.getAttribute('data-folded') === 'true') return null;
          var inner = body.firstElementChild;
          if (inner && inner.clientHeight < inner.scrollHeight - 1) return null;
          var br = body.getBoundingClientRect();
          var nr = navActive.getBoundingClientRect();
          if (br.height < 1 || nr.top < br.top - 1 || nr.bottom > br.bottom + 1) {
            return null;
          }
        }
        return navActive;
      }
      return null;
    };

    var untrackContainer = function(c) {
      if (!c) return;
      if (animTimers.has(c)) {
        cancelAnimationFrame(animTimers.get(c));
        animTimers.delete(c);
      }
      if (ro && observed.has(c)) {
        ro.unobserve(c);
        observed.delete(c);
      }
      lastGeom.delete(c);
    };

    var scheduleAnimEnable = function(c) {
      if (animTimers.has(c)) cancelAnimationFrame(animTimers.get(c));
      var raf1 = requestAnimationFrame(function() {
        var raf2 = requestAnimationFrame(function() {
          animTimers.delete(c);
          if (c.isConnected && c.getAttribute('data-ind-ready') === 'true') {
            c.setAttribute('data-ind-anim', 'true');
          }
        });
        animTimers.set(c, raf2);
      });
      animTimers.set(c, raf1);
    };

    var syncContainer = function(c, allowAnim) {
      if (!c || !c.isConnected) return;
      if (ro && !observed.has(c)) {
        observed.add(c);
        ro.observe(c);
      }
      var active = activeChild(c);
      if (!active) {
        lastGeom.delete(c);
        c.removeAttribute('data-ind-ready');
        c.removeAttribute('data-ind-anim');
        return;
      }
      var cr = c.getBoundingClientRect();
      var ar = active.getBoundingClientRect();
      if (cr.width < 1 || cr.height < 1 || ar.width < 1 || ar.height < 1) {
        lastGeom.delete(c);
        c.removeAttribute('data-ind-ready');
        c.removeAttribute('data-ind-anim');
        return;
      }
      var x = ar.left - cr.left - c.clientLeft + c.scrollLeft;
      var y = ar.top - cr.top - c.clientTop + c.scrollTop;
      var w = ar.width;
      var h = ar.height;
      if (c.classList.contains('settings-tablist')) {
        x += 8;
        w = Math.max(0, w - 16);
      }
      var wasReady = c.getAttribute('data-ind-ready') === 'true';
      var prev = lastGeom.get(c);
      if (
        wasReady &&
        prev &&
        Math.abs(x - prev.x) < 0.25 &&
        Math.abs(y - prev.y) < 0.25 &&
        Math.abs(w - prev.w) < 0.25 &&
        Math.abs(h - prev.h) < 0.25
      ) {
        return;
      }
      lastGeom.set(c, { x: x, y: y, w: w, h: h });

      var shouldAnim = allowAnim && wasReady;
      if (shouldAnim) {
        if (animTimers.has(c)) {
          cancelAnimationFrame(animTimers.get(c));
          animTimers.delete(c);
        }
        if (c.getAttribute('data-ind-anim') !== 'true') {
          c.setAttribute('data-ind-anim', 'true');
        }
      } else {
        c.setAttribute('data-ind-anim', 'false');
      }

      c.style.setProperty('--ind-x', x.toFixed(2) + 'px');
      c.style.setProperty('--ind-y', y.toFixed(2) + 'px');
      c.style.setProperty('--ind-w', w.toFixed(2) + 'px');
      c.style.setProperty('--ind-w-num', w.toFixed(2));
      c.style.setProperty('--ind-h', h.toFixed(2) + 'px');
      if (!wasReady) {
        c.setAttribute('data-ind-ready', 'true');
      }
      if (!shouldAnim) {
        scheduleAnimEnable(c);
      }
    };

    var ro = typeof ResizeObserver === 'function'
      ? new ResizeObserver(function(entries) {
          for (var i = 0; i < entries.length; i++) {
            syncContainer(entries[i].target, false);
          }
        })
      : null;

    var scanSubtree = function(root, allowAnim) {
      if (!root || root.nodeType !== 1) return;
      if (root.matches && root.matches(SEL)) {
        syncContainer(root, allowAnim);
      }
      if (root.querySelectorAll) {
        var list = root.querySelectorAll(SEL);
        for (var i = 0; i < list.length; i++) {
          syncContainer(list[i], allowAnim);
        }
      }
    };

    var cleanupSubtree = function(node) {
      if (!node || node.nodeType !== 1 || node.isConnected) return;
      if (node.matches && node.matches(SEL)) {
        untrackContainer(node);
      }
      if (node.querySelectorAll) {
        var list = node.querySelectorAll(SEL);
        for (var i = 0; i < list.length; i++) {
          if (!list[i].isConnected) untrackContainer(list[i]);
        }
      }
    };

    var mo = new MutationObserver(function(records) {
      var dirty = new Map();
      var mark = function(c, allowAnim) {
        if (!c) return;
        var prev = dirty.get(c);
        dirty.set(c, prev === false ? false : allowAnim);
      };
      for (var i = 0; i < records.length; i++) {
        var rec = records[i];
        if (rec.type === 'attributes') {
          var t = rec.target;
          if (t && t.nodeType === 1 && t.matches) {
            if (t.matches(ITEM_SEL)) {
              var host = t.closest ? t.closest(SEL) : null;
              if (host) mark(host, true);
            } else if (rec.attributeName === 'data-folded' && t.matches('.sidebar-group-body')) {
              var foldHost = t.closest ? t.closest('.sidebar-nav-list') : null;
              if (foldHost) mark(foldHost, false);
            }
          }
        } else if (rec.type === 'childList') {
          var parentEl = rec.target && rec.target.nodeType === 1 ? rec.target : null;
          if (parentEl && parentEl.closest) {
            var parentHost = parentEl.closest(SEL);
            if (parentHost) mark(parentHost, false);
          }
          for (var j = 0; j < rec.addedNodes.length; j++) {
            var node = rec.addedNodes[j];
            if (node && node.nodeType === 1) {
              if (node.matches && node.matches(SEL)) mark(node, false);
              if (node.querySelectorAll) {
                var found = node.querySelectorAll(SEL);
                for (var k = 0; k < found.length; k++) mark(found[k], false);
              }
            }
          }
          for (var r = 0; r < rec.removedNodes.length; r++) {
            cleanupSubtree(rec.removedNodes[r]);
          }
        }
      }
      dirty.forEach(function(allowAnim, c) {
        syncContainer(c, allowAnim);
      });
    });

    var onResize = function() {
      if (document.body) scanSubtree(document.body, false);
    };

    var onTransitionEnd = function(ev) {
      if (ev.propertyName !== 'grid-template-rows') return;
      var t = ev.target;
      if (t && t.nodeType === 1 && t.matches && t.matches('.sidebar-group-body')) {
        var host = t.closest ? t.closest('.sidebar-nav-list') : null;
        if (host) syncContainer(host, false);
      }
    };

    scanSubtree(document.body, false);
    mo.observe(document.body, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['aria-pressed', 'aria-selected', 'data-active', 'aria-current', 'data-folded']
    });
    if (document.fonts && document.fonts.ready) {
      document.fonts.ready.then(onResize);
    }
    window.addEventListener('resize', onResize, { passive: true });
    document.addEventListener('transitionend', onTransitionEnd, { passive: true });
    window.__poeSlidingIndicatorsCleanup = function() {
      mo.disconnect();
      if (ro) ro.disconnect();
      window.removeEventListener('resize', onResize);
      document.removeEventListener('transitionend', onTransitionEnd);
      window.__poeSlidingIndicatorsInit = false;
    };
  };

  if (document.body) {
    init();
  } else {
    document.addEventListener('DOMContentLoaded', init, { once: true });
  }
})();
"#;

/// Idempotent window-level capture listener wiring `Ctrl+F` / `Cmd+F` to focus
/// and select text in the active view's board search input (`[data-board-search="true"]`).
///
/// Respects Settings hotkey recording (`window.__poeHotkeyRecording`), IME
/// composition, and any blocking modal / command palette (`window.__poeModalStack`
/// or visible `[aria-modal="true"]`), and falls back harmlessly on views without
/// a search input.
pub const BOARD_SEARCH_SHORTCUT_SCRIPT: &str = r#"
(function() {
  if (window.__poeBoardSearchShortcutInit) return;
  window.__poeBoardSearchShortcutInit = true;
  var hasBlockingModal = function() {
    if (window.__poeModalStack && window.__poeModalStack.length > 0) {
      return true;
    }
    var modals = document.querySelectorAll('[aria-modal="true"]');
    for (var i = 0; i < modals.length; i++) {
      var m = modals[i];
      if (m.getAttribute('aria-hidden') === 'true' || m.hasAttribute('inert')) continue;
      if (m.offsetParent !== null || m.getClientRects().length > 0) return true;
    }
    return false;
  };
  var findActiveBoardSearch = function() {
    var root = document.getElementById('main-workspace') || document;
    var inputs = root.querySelectorAll('input[data-board-search="true"]');
    for (var i = 0; i < inputs.length; i++) {
      var el = inputs[i];
      if (el.disabled || el.hasAttribute('inert')) continue;
      if (el.closest && el.closest('[inert], [aria-hidden="true"]')) continue;
      if (el.offsetParent === null && el.getClientRects().length === 0) continue;
      if (window.getComputedStyle(el).visibility === 'hidden') continue;
      return el;
    }
    return null;
  };
  var onKeyDown = function(e) {
    if (window.__poeHotkeyRecording || e.isComposing) return;
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
    if (typeof e.key !== 'string' || e.key.toLowerCase() !== 'f') return;
    e.preventDefault();
    if (hasBlockingModal()) return;
    var input = findActiveBoardSearch();
    if (!input) return;
    e.stopPropagation();
    input.focus({ preventScroll: false });
    if (typeof input.select === 'function') {
      input.select();
    }
  };
  window.addEventListener('keydown', onKeyDown, true);
  window.__poeBoardSearchShortcutCleanup = function() {
    window.removeEventListener('keydown', onKeyDown, true);
    window.__poeBoardSearchShortcutInit = false;
  };
})();
"#;

/// Lifecycle phase for conditional UI elements that run an exit animation before unmounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresencePhase {
    /// Element is unmounted and should not be rendered.
    Unmounted,
    /// Element is mounted and visible (entering or settled).
    Entered,
    /// Element is running its exit animation prior to unmounting.
    Exiting,
}

impl PresencePhase {
    /// Returns `true` while the element should remain mounted in the DOM.
    pub const fn is_mounted(self) -> bool {
        !matches!(self, Self::Unmounted)
    }

    /// Returns `true` when the element is actively running its exit animation.
    pub const fn is_exiting(self) -> bool {
        matches!(self, Self::Exiting)
    }

    /// Stable `data-state` attribute value (`"open"` or `"closing"`) for CSS selectors.
    pub const fn data_state(self) -> &'static str {
        match self {
            Self::Exiting => "closing",
            Self::Unmounted | Self::Entered => "open",
        }
    }
}

/// Computes the render-time [`PresencePhase`] without waiting for an effect tick
/// so opening mounts immediately and closing applies `data-state="closing"` on the first frame.
pub const fn effective_presence_phase(stored: PresencePhase, open: bool) -> PresencePhase {
    if open {
        PresencePhase::Entered
    } else {
        match stored {
            PresencePhase::Unmounted => PresencePhase::Unmounted,
            PresencePhase::Entered | PresencePhase::Exiting => PresencePhase::Exiting,
        }
    }
}

/// Advances a stored [`PresencePhase`] toward `open`, returning `(next_phase, start_exit_timer)`.
pub const fn advance_presence(current: PresencePhase, open: bool) -> (PresencePhase, bool) {
    match (current, open) {
        (PresencePhase::Unmounted | PresencePhase::Exiting, true) => {
            (PresencePhase::Entered, false)
        }
        (PresencePhase::Entered, false) => (PresencePhase::Exiting, true),
        (PresencePhase::Unmounted | PresencePhase::Exiting, false)
        | (PresencePhase::Entered, true) => (current, false),
    }
}

/// Completes a scheduled exit only when the generation token still matches `current_gen`,
/// guaranteeing an interrupted close can never unmount a reopened element.
pub const fn complete_presence_exit(
    current: PresencePhase,
    target_gen: u64,
    current_gen: u64,
) -> PresencePhase {
    if target_gen == current_gen && matches!(current, PresencePhase::Exiting) {
        PresencePhase::Unmounted
    } else {
        current
    }
}

/// Keeps a conditional UI element mounted for `exit_ms` after `open` flips `false`
/// so CSS exit animations can finish cleanly before DOM unmount.
///
/// Rapid `open -> close -> reopen` interruptions cancel the pending unmount timer
/// immediately without flickering or stale unmount callbacks.
pub fn use_presence(open: bool, exit_ms: u64) -> PresencePhase {
    let mut stored = use_signal(|| {
        if open {
            PresencePhase::Entered
        } else {
            PresencePhase::Unmounted
        }
    });
    let mut gen_sig = use_signal(|| 0u64);
    let mut timer = use_signal(|| Option::<Task>::None);

    use_effect(use_reactive(&open, move |is_open| {
        let cur = *stored.peek();
        let (next, start_exit) = advance_presence(cur, is_open);
        if is_open {
            if let Some(prev) = timer.write().take() {
                prev.cancel();
            }
            if next != cur {
                let next_gen = gen_sig.peek().wrapping_add(1);
                gen_sig.set(next_gen);
                stored.set(next);
            }
        } else if start_exit {
            if let Some(prev) = timer.write().take() {
                prev.cancel();
            }
            let my_gen = gen_sig.peek().wrapping_add(1);
            gen_sig.set(my_gen);
            stored.set(next);
            let task = spawn(async move {
                tokio::time::sleep(Duration::from_millis(exit_ms)).await;
                let cur_phase = *stored.peek();
                let cur_gen = *gen_sig.peek();
                let final_phase = complete_presence_exit(cur_phase, my_gen, cur_gen);
                if final_phase != cur_phase {
                    stored.set(final_phase);
                }
                if *gen_sig.peek() == my_gen {
                    timer.set(None);
                }
            });
            timer.set(Some(task));
        }
    }));

    use_drop(move || {
        if let Ok(mut guard) = timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
    });

    effective_presence_phase(stored(), open)
}

/// Computes `(next_has_been_closed, animate_enter)` for [`use_collapsible_presence`].
///
/// Surfaces that mount already open (`open == true`) render settled without an initial
/// mount-time expand jump; once closed (or when starting closed), every subsequent open
/// animates cleanly.
pub const fn next_collapsible_enter_animated(
    has_been_closed: bool,
    open: bool,
    phase: PresencePhase,
) -> (bool, bool) {
    let next_closed = has_been_closed || !open || matches!(phase, PresencePhase::Unmounted);
    (next_closed, next_closed)
}

/// Like [`use_presence`], paired with a flag indicating whether the surface should run
/// its entrance animation (`true`) or render settled (`false`) when initially mounted open.
pub fn use_collapsible_presence(open: bool, exit_ms: u64) -> (PresencePhase, bool) {
    let phase = use_presence(open, exit_ms);
    let mut has_been_closed = use_signal(|| !open);
    let cur_closed = *has_been_closed.peek();
    let (next_closed, animate_enter) = next_collapsible_enter_animated(cur_closed, open, phase);
    if next_closed != cur_closed {
        has_been_closed.set(next_closed);
    }
    (phase, animate_enter)
}

/// Updates `retained` for [`use_presence_value`] synchronously across render transitions
/// (`Some(A) -> Some(B) -> None` keeps `B` while exiting, and `PresencePhase::Unmounted`
/// releases `retained` so payloads never leak after unmount).
pub fn resolve_presence_value_payload<T: Clone>(
    retained: &mut Option<T>,
    value: Option<T>,
    phase: PresencePhase,
) -> Option<(T, PresencePhase)> {
    if let Some(live) = value {
        *retained = Some(live.clone());
        Some((live, PresencePhase::Entered))
    } else if phase.is_mounted() {
        retained.clone().map(|prev| (prev, phase))
    } else {
        *retained = None;
        None
    }
}

/// Like [`use_presence`], but retains the last `Some(T)` payload during `PresencePhase::Exiting`
/// so transient banners, error alerts, and `DetailPane` payloads stay visible while animating
/// out, then releases the retained value on unmount.
pub fn use_presence_value<T: Clone + 'static>(
    value: Option<T>,
    exit_ms: u64,
) -> Option<(T, PresencePhase)> {
    let is_open = value.is_some();
    let phase = use_presence(is_open, exit_ms);
    let retained = use_hook(|| Rc::new(RefCell::new(Option::<T>::None)));
    let mut slot = retained.borrow_mut();
    resolve_presence_value_payload(&mut slot, value, phase)
}

/// One keyed item tracked by [`use_presence_list`] along with its current [`PresencePhase`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceListItem<T> {
    /// Stable monotonic item identifier.
    pub id: u64,
    /// Item payload (retained while `phase == PresencePhase::Exiting`).
    pub item: T,
    /// Current lifecycle phase (`Entered` or `Exiting`).
    pub phase: PresencePhase,
}

/// Reconciles `current` tracked list entries against `incoming` `(id, item)` pairs.
///
/// Items present in `incoming` stay or become `Entered` with their latest payload; items removed
/// from `incoming` remain at their visual slot in `Exiting` so stack reflow can animate cleanly.
/// Returns `(next_entries, newly_exiting_ids)`.
pub fn reconcile_presence_list<T: Clone>(
    current: &[PresenceListItem<T>],
    incoming: &[(u64, T)],
) -> (Vec<PresenceListItem<T>>, Vec<u64>) {
    let incoming_map: HashMap<u64, &T> = incoming.iter().map(|(id, item)| (*id, item)).collect();
    let mut consumed: HashSet<u64> = HashSet::with_capacity(incoming.len());
    let mut next = Vec::with_capacity(current.len().max(incoming.len()));
    let mut newly_exiting = Vec::new();

    for entry in current {
        if let Some(updated) = incoming_map.get(&entry.id) {
            consumed.insert(entry.id);
            next.push(PresenceListItem {
                id: entry.id,
                item: (*updated).clone(),
                phase: PresencePhase::Entered,
            });
        } else {
            if entry.phase != PresencePhase::Exiting {
                newly_exiting.push(entry.id);
            }
            next.push(PresenceListItem {
                id: entry.id,
                item: entry.item.clone(),
                phase: PresencePhase::Exiting,
            });
        }
    }

    for (id, item) in incoming {
        if consumed.insert(*id) {
            let latest = incoming_map.get(id).copied().unwrap_or(item);
            next.push(PresenceListItem {
                id: *id,
                item: latest.clone(),
                phase: PresencePhase::Entered,
            });
        }
    }

    (next, newly_exiting)
}

/// Removes `id` from `entries` only when it is still in `PresencePhase::Exiting`.
/// Returns `true` if an entry was removed.
pub fn complete_presence_list_exit<T>(entries: &mut Vec<PresenceListItem<T>>, id: u64) -> bool {
    let before = entries.len();
    entries.retain(|entry| !(entry.id == id && entry.phase == PresencePhase::Exiting));
    entries.len() != before
}

/// Tracks a keyed list of items (such as notification toasts or HUD cards), keeping removed items
/// mounted in `PresencePhase::Exiting` for `exit_ms` so slide-out and grid-row stack collapse
/// finish before DOM unmount.
pub fn use_presence_list<T: Clone + PartialEq + 'static>(
    items: Vec<T>,
    id_of: impl Fn(&T) -> u64,
    exit_ms: u64,
) -> Vec<PresenceListItem<T>> {
    let incoming: Vec<(u64, T)> = items.into_iter().map(|item| (id_of(&item), item)).collect();
    let mut entries = use_signal(|| {
        incoming
            .iter()
            .map(|(id, item)| PresenceListItem {
                id: *id,
                item: item.clone(),
                phase: PresencePhase::Entered,
            })
            .collect::<Vec<_>>()
    });
    let mut tasks = use_signal(HashMap::<u64, Task>::new);

    use_effect(use_reactive(&incoming, move |pairs| {
        let (next, newly_exiting) = reconcile_presence_list(&entries.peek(), &pairs);

        // Cancel any pending exit timer for items that re-entered.
        {
            let mut task_map = tasks.write();
            for (id, _) in &pairs {
                if let Some(prev) = task_map.remove(id) {
                    prev.cancel();
                }
            }
        }

        if next != *entries.peek() {
            entries.set(next);
        }

        for exit_id in newly_exiting {
            if let Some(prev) = tasks.write().remove(&exit_id) {
                prev.cancel();
            }
            let task = spawn(async move {
                tokio::time::sleep(Duration::from_millis(exit_ms)).await;
                let mut list = entries.peek().clone();
                if complete_presence_list_exit(&mut list, exit_id) {
                    entries.set(list);
                }
                tasks.write().remove(&exit_id);
            });
            tasks.write().insert(exit_id, task);
        }
    }));

    use_drop(move || {
        if let Ok(mut map) = tasks.try_write() {
            for (_, task) in map.drain() {
                task.cancel();
            }
        }
    });

    let current = entries();
    let (effective, _) = reconcile_presence_list(&current, &incoming);
    effective
}

/// Animated inline field validation error alert
/// with crisp drop-fade entrance and smooth collapse/fade exit.
#[component]
pub fn FieldErrorBanner(
    #[props(default = None)] id: Option<String>,
    error: Option<String>,
    #[props(default = None)] wrapper_class: Option<String>,
) -> Element {
    let present = use_presence_value(error, DEFAULT_EXIT_MS);
    let Some((msg, phase)) = present else {
        return rsx! {};
    };
    let exiting = phase.is_exiting();
    let has_wrapper = wrapper_class.as_deref().is_some_and(|c| !c.is_empty());
    let gap_style = if has_wrapper {
        "--banner-gap: 0px;"
    } else {
        "--banner-gap: 0.375rem;"
    };
    rsx! {
        div {
            class: "banner-slot",
            style: "{gap_style}",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "banner-slot-inner",
                div { class: wrapper_class.as_deref().unwrap_or(""),
                    div {
                        id: id.as_deref(),
                        role: if exiting { None } else { Some("alert") },
                        class: "banner-reveal flex items-center gap-1.5 pt-1 text-xs text-danger-text",
                        Glyph { kind: GlyphKind::Warn, size: 13 }
                        span { "{msg}" }
                    }
                }
            }
        }
    }
}

/// App-wide reactive viewport breakpoint flag provided once from `App` so
/// modal bottom sheets know when they overlay the viewport without attaching
/// per-mount `matchMedia` listeners.
#[derive(Clone, Copy)]
pub struct ViewportSignals {
    /// `true` below `1120px`, where detail panes render as modal bottom sheets.
    pub is_narrow_sheet: Signal<bool>,
}

/// App-wide glossary tip dismissal coordination provided once from `App` so
/// `Escape` dismisses any hover-opened or focus-opened `Tip` before closing an
/// open `DetailPane` or drawer (WCAG 1.4.13).
#[derive(Clone, Copy)]
pub struct TipDismissSignals {
    /// Number of currently open `Tip` popovers.
    pub open_count: Signal<usize>,
    /// Monotonic sequence incremented on `Escape` to close open tips.
    pub dismiss_seq: Signal<u64>,
}

/// App-wide league switching and loading state context provided from `App` so
/// empty-league states distinguish cold-boot loading, `/api/v1/leagues` errors,
/// and genuinely empty league lists, and offer one-click jumps to populated leagues.
#[derive(Clone, Copy)]
pub struct LeagueSwitchHandle {
    /// Known server leagues across both games.
    pub leagues: Signal<Vec<LeagueInfo>>,
    /// `true` while `GET /api/v1/leagues` is in flight.
    pub loading: Signal<bool>,
    /// Plain human-readable error from the most recent failed `GET /api/v1/leagues` fetch.
    pub error: Signal<Option<String>>,
    /// Handler that switches the active game (if needed) and remembered league.
    pub on_switch: EventHandler<(Game, String)>,
    /// Handler that retries loading the league list from the server.
    pub on_retry: EventHandler<()>,
}

/// Renders the appropriate board state when `league` is `None` while connected:
/// `SkeletonBoard` while `/api/v1/leagues` is still loading, `BoardErrorState`
/// when league loading failed, or a `"No active <game> league"` empty state
/// only when the server genuinely reported zero leagues for `game`.
#[component]
pub fn LeagueUnavailableState(
    game: Game,
    on_retry: EventHandler<()>,
    on_open_settings: EventHandler<()>,
    #[props(default = None)] title: Option<String>,
) -> Element {
    let ctx = try_use_context::<LeagueSwitchHandle>();
    let is_loading = ctx.is_some_and(|h| (h.loading)());
    let load_err = ctx.and_then(|h| (h.error)());

    if is_loading {
        return rsx! { SkeletonBoard {} };
    }
    if let Some(err) = load_err {
        return rsx! {
            BoardErrorState {
                title: "Could not load leagues".to_owned(),
                error: err,
                on_retry,
                on_open_settings,
            }
        };
    }

    let empty_title = title.unwrap_or_else(|| format!("No active {} league", game.label()));
    rsx! {
        EmptyState {
            title: empty_title,
            note: None,
            AlternateLeagueButton { game }
            button {
                r#type: "button",
                class: "btn-ghost",
                onclick: move |_| on_retry.call(()),
                "Retry"
            }
        }
    }
}

/// Compact dismissible inline retry banner shown above a loaded board when a
/// background SSE or manual refresh fails, keeping visible tables and open
/// detail panes intact. Retains its message through exit animation via
/// [`use_presence_value`] + `.banner-slot`.
#[component]
pub fn BoardRefreshErrorBanner(
    error: Option<String>,
    on_retry: EventHandler<()>,
    on_dismiss: EventHandler<()>,
    #[props(default = None)] on_open_settings: Option<EventHandler<()>>,
    #[props(default = "1rem".to_owned())] banner_gap: String,
) -> Element {
    let present = use_presence_value(error, DEFAULT_EXIT_MS);
    let Some((msg, phase)) = present else {
        return rsx! {};
    };
    let exiting = phase.is_exiting();
    rsx! {
        div {
            class: "banner-slot shrink-0",
            style: "--banner-gap: {banner_gap};",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "banner-slot-inner",
                div {
                    class: "banner-reveal flex flex-wrap items-center justify-between gap-2.5 rounded-sm border border-danger-edge bg-raised px-3 py-2 text-xs text-danger-text",
                    role: if exiting { None } else { Some("alert") },
                    div { class: "flex min-w-0 flex-1 items-center gap-2",
                        Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0".to_owned() }
                        span { class: "min-w-0", "{msg}" }
                    }
                    div { class: "flex shrink-0 items-center gap-1.5",
                        button {
                            r#type: "button",
                            disabled: exiting,
                            class: "btn-ghost btn-sm",
                            onclick: move |_| {
                                if !exiting {
                                    on_retry.call(());
                                }
                            },
                            "Retry"
                        }
                        if let Some(open_settings) = on_open_settings {
                            button {
                                r#type: "button",
                                disabled: exiting,
                                class: "btn-ghost btn-sm",
                                onclick: move |_| {
                                    if !exiting {
                                        open_settings.call(());
                                    }
                                },
                                "Open Settings"
                            }
                        }
                        CloseButton {
                            disabled: exiting,
                            aria_label: "Dismiss error".to_owned(),
                            title: Some("Dismiss".to_owned()),
                            onclick: move |_| {
                                if !exiting {
                                    on_dismiss.call(());
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

/// Compact dismissible inline notice banner shown when a cross-linked market is
/// no longer active on the destination board. Retains its message through exit
/// animation via [`use_presence_value`] + `.banner-slot`.
#[component]
pub fn FocusNoticeBanner(
    message: Option<String>,
    on_dismiss: EventHandler<()>,
    #[props(default = "1rem".to_owned())] banner_gap: String,
) -> Element {
    let present = use_presence_value(message, DEFAULT_EXIT_MS);
    let Some((msg, phase)) = present else {
        return rsx! {};
    };
    let exiting = phase.is_exiting();
    rsx! {
        div {
            class: "banner-slot shrink-0",
            style: "--banner-gap: {banner_gap};",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "banner-slot-inner",
                div {
                    class: "banner-reveal flex flex-wrap items-center justify-between gap-2.5 rounded-sm border border-line bg-raised px-3 py-2 text-xs text-muted",
                    role: if exiting { None } else { Some("status") },
                    div { class: "flex min-w-0 flex-1 items-center gap-2",
                        Glyph { kind: GlyphKind::Clock, size: 13, class: "shrink-0 text-faint".to_owned() }
                        span { class: "min-w-0", "{msg}" }
                    }
                    CloseButton {
                        disabled: exiting,
                        aria_label: "Dismiss notice".to_owned(),
                        title: Some("Dismiss".to_owned()),
                        onclick: move |_| {
                            if !exiting {
                                on_dismiss.call(());
                            }
                        },
                    }
                }
            }
        }
    }
}

/// Minimum delay between arming a corrupt-store reset and accepting a confirm
/// click so rapid double-clicks or double-Enter presses cannot wipe a store.
const CORRUPT_RESET_ARM_COOLDOWN: Duration = Duration::from_millis(400);

/// Pure two-step confirmation state for [`CorruptStoreBanner`], guaranteeing a
/// single click or rapid double-click can never wipe a damaged local store file
/// without an explicit second confirmation click after the arming cooldown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CorruptResetConfirm {
    /// Initial resting state showing `Retry` and the reset trigger.
    #[default]
    Idle,
    /// Armed state carrying the monotonic timestamp when arming occurred.
    Armed(Instant),
}

impl CorruptResetConfirm {
    /// Returns `true` when the destructive confirm step is visible.
    #[must_use]
    pub const fn is_armed(self) -> bool {
        matches!(self, Self::Armed(_))
    }

    /// Arms the two-step confirmation without ever resetting.
    /// Repeated calls while already armed preserve the original arm timestamp.
    #[must_use]
    pub const fn arm(self, now: Instant) -> Self {
        match self {
            Self::Idle => Self::Armed(now),
            Self::Armed(armed_at) => Self::Armed(armed_at),
        }
    }

    /// Attempts to confirm the destructive reset from the explicit confirm button.
    /// Returns `(next_state, should_reset)`, ignoring clicks inside
    /// [`CORRUPT_RESET_ARM_COOLDOWN`].
    #[must_use]
    pub fn try_confirm(self, now: Instant) -> (Self, bool) {
        match self {
            Self::Idle => (Self::Idle, false),
            Self::Armed(armed_at) => {
                if now.saturating_duration_since(armed_at) >= CORRUPT_RESET_ARM_COOLDOWN {
                    (Self::Idle, true)
                } else {
                    (Self::Armed(armed_at), false)
                }
            }
        }
    }

    /// Clears arming whenever the underlying load error disappears or changes message.
    #[must_use]
    pub fn sync_error(self, prev_error: Option<&str>, next_error: Option<&str>) -> Self {
        match next_error {
            Some(msg) if prev_error == Some(msg) => self,
            _ => Self::Idle,
        }
    }
}

/// Shared two-step recovery banner for damaged local stores (`Watchlist`,
/// `Sessions`, `Price Check`, `Ledger`, `Merchant`, `Orders`, `Positions`).
///
/// Clicking the reset button reveals `Confirm Reset` and `Cancel` (with distinct
/// keys, `Cancel` kept at the right edge where the trigger sat, and a 400ms
/// arming cooldown) so accidental double-clicks never wipe a store file.
#[component]
pub fn CorruptStoreBanner(
    error: Option<String>,
    #[props(default = "Reset File".to_owned())] reset_label: String,
    #[props(default = "Confirm Reset".to_owned())] confirm_label: String,
    on_retry: EventHandler<()>,
    on_reset: EventHandler<()>,
) -> Element {
    let mut confirm = use_signal(CorruptResetConfirm::default);
    let mut last_error = use_signal(|| error.clone());
    let cur_confirm = *confirm.peek();
    let synced = cur_confirm.sync_error(last_error.peek().as_deref(), error.as_deref());
    if synced != cur_confirm {
        confirm.set(synced);
    }
    if *last_error.peek() != error {
        last_error.set(error.clone());
    }

    let Some(msg) = error else {
        return rsx! {};
    };
    let armed = confirm().is_armed();
    let arm_key = "arm-reset";
    let cancel_key = "cancel-reset";
    let confirm_key = "confirm-reset";

    rsx! {
        div {
            class: "flex shrink-0 flex-wrap items-center justify-between gap-2.5 rounded-well border border-danger-edge bg-sunken px-3.5 py-2 text-xs text-danger-text",
            role: "alert",
            div { class: "flex min-w-0 flex-1 items-center gap-2",
                Glyph { kind: GlyphKind::Warn, size: 13, class: "shrink-0".to_owned() }
                span { class: "min-w-0", "{msg}" }
            }
            div { class: "flex shrink-0 items-center gap-1.5",
                button {
                    r#type: "button",
                    class: "btn-ghost btn-sm",
                    onclick: move |_| {
                        confirm.set(CorruptResetConfirm::Idle);
                        on_retry.call(());
                    },
                    "Retry"
                }
                if armed {
                    button {
                        key: "{confirm_key}",
                        r#type: "button",
                        class: "btn-steel btn-sm text-danger-text",
                        onclick: move |_| {
                            let (next, should_reset) =
                                (*confirm.peek()).try_confirm(Instant::now());
                            confirm.set(next);
                            if should_reset {
                                on_reset.call(());
                            }
                        },
                        "{confirm_label}"
                    }
                }
                if armed {
                    button {
                        key: "{cancel_key}",
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: move |_| confirm.set(CorruptResetConfirm::Idle),
                        "Cancel"
                    }
                }
                if !armed {
                    button {
                        key: "{arm_key}",
                        r#type: "button",
                        class: "btn-ghost btn-sm text-danger-text",
                        onclick: move |_| {
                            let next = (*confirm.peek()).arm(Instant::now());
                            confirm.set(next);
                        },
                        "{reset_label}"
                    }
                }
            }
        }
    }
}

/// Shared inline undo banner with consistent warm brass callout chrome,
/// forged-bronze primary `Undo` action, quiet `CloseButton` dismiss, and
/// smooth `.banner-slot` enter/exit motion across all desktop views.
#[component]
pub fn UndoBanner(
    message: Option<String>,
    on_undo: EventHandler<()>,
    on_dismiss: EventHandler<()>,
    #[props(default = "Undo".to_owned())] undo_label: String,
    #[props(default = false)] disabled: bool,
    #[props(default = false)] flush: bool,
    #[props(default = "1rem".to_owned())] banner_gap: String,
    #[props(default = None)] on_hover_change: Option<EventHandler<bool>>,
    #[props(default = None)] on_focus_change: Option<EventHandler<bool>>,
) -> Element {
    let present = use_presence_value(message, DEFAULT_EXIT_MS);
    let Some((msg, phase)) = present else {
        return rsx! {};
    };
    let exiting = phase.is_exiting();
    let is_disabled = disabled || exiting;
    let effective_gap = if flush { "0px" } else { banner_gap.as_str() };
    let surface_cls = if flush {
        "banner-reveal flex items-center justify-between gap-2 border-b border-bronze-edge bg-open px-4 py-2 text-xs text-value"
    } else {
        "banner-reveal flex flex-wrap items-center justify-between gap-3 rounded-well border border-bronze-edge bg-open px-3.5 py-2 text-xs text-value"
    };

    rsx! {
        div {
            class: "banner-slot shrink-0",
            style: "--banner-gap: {effective_gap};",
            "data-state": phase.data_state(),
            aria_hidden: if exiting { Some("true") } else { None },
            div { class: "banner-slot-inner",
                div {
                    class: "{surface_cls}",
                    role: if exiting { None } else { Some("status") },
                    aria_live: if exiting { None } else { Some("polite") },
                    onmouseenter: move |_| {
                        if let Some(cb) = on_hover_change {
                            cb.call(true);
                        }
                    },
                    onmouseleave: move |_| {
                        if let Some(cb) = on_hover_change {
                            cb.call(false);
                        }
                    },
                    onfocusin: move |_| {
                        if let Some(cb) = on_focus_change {
                            cb.call(true);
                        }
                    },
                    onfocusout: move |_| {
                        if let Some(cb) = on_focus_change {
                            cb.call(false);
                        }
                    },
                    span { class: "nums min-w-0 text-value", "{msg}" }
                    div { class: "flex shrink-0 items-center gap-1.5",
                        button {
                            r#type: "button",
                            disabled: is_disabled,
                            class: "btn-bronze btn-sm",
                            onclick: move |_| {
                                if !is_disabled {
                                    on_undo.call(());
                                }
                            },
                            "{undo_label}"
                        }
                        CloseButton {
                            disabled: is_disabled,
                            aria_label: "Dismiss undo banner".to_owned(),
                            title: Some("Dismiss".to_owned()),
                            onclick: move |_| {
                                if !is_disabled {
                                    on_dismiss.call(());
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

/// Renders an `"Open {league}"` action button when no active league is
/// available for `game` and a populated fallback league exists in the same or
/// other game.
#[component]
pub fn AlternateLeagueButton(game: Game) -> Element {
    let Some(handle) = try_use_context::<LeagueSwitchHandle>() else {
        return rsx! {};
    };
    let all = (handle.leagues)();
    let Some((target_game, target_name)) = pick_alternate_league(&all, game) else {
        return rsx! {};
    };
    let label = if target_game == game {
        format!("Open {target_name}")
    } else {
        format!("Open {} · {target_name}", target_game.label())
    };
    let switch_name = target_name.clone();
    rsx! {
        button {
            r#type: "button",
            class: "btn-bronze",
            onclick: move |_| handle.on_switch.call((target_game, switch_name.clone())),
            span { "{label}" }
            Glyph { kind: GlyphKind::ArrowRight, size: 12 }
        }
    }
}

/// Captures `document.activeElement` into a named focus-return slot (when not
/// already inside `container_id`) and moves focus to `#container_id`.
pub fn capture_focus_and_focus_container(slot: &str, container_id: &str) {
    let slot_json = serde_json::to_string(slot).unwrap_or_else(|_| "\"\"".to_owned());
    let id_json = serde_json::to_string(container_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(slot, id) {{
            var pane = document.getElementById(id);
            if (!pane) return;
            window.__poeFocusReturn = window.__poeFocusReturn || {{}};
            var active = document.activeElement;
            if (active && active !== document.body && !pane.contains(active)) {{
                window.__poeFocusReturn[slot] = active;
            }}
            pane.focus({{ preventScroll: true }});
        }})({slot_json}, {id_json});"
    ));
}

/// Captures `document.activeElement` into a named focus-return slot (when not
/// already inside `container_id`) and moves focus to `#target_id` (retrying on
/// animation frames while mounting and falling back to `#container_id`).
pub fn capture_focus_and_focus_target(slot: &str, container_id: &str, target_id: &str) {
    let slot_json = serde_json::to_string(slot).unwrap_or_else(|_| "\"\"".to_owned());
    let cid_json = serde_json::to_string(container_id).unwrap_or_else(|_| "\"\"".to_owned());
    let tid_json = serde_json::to_string(target_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(slot, cid, tid) {{
            var pane = document.getElementById(cid);
            window.__poeFocusReturn = window.__poeFocusReturn || {{}};
            var active = document.activeElement;
            if (active && active !== document.body && (!pane || !pane.contains(active))) {{
                window.__poeFocusReturn[slot] = active;
            }}
            function applyFocus(tries) {{
                var target = document.getElementById(tid) || document.getElementById(cid);
                if (target && typeof target.focus === 'function') {{
                    target.focus({{ preventScroll: true }});
                    if (typeof target.select === 'function') target.select();
                    return;
                }}
                if (tries > 0) requestAnimationFrame(function() {{ applyFocus(tries - 1); }});
            }}
            applyFocus(4);
        }})({slot_json}, {cid_json}, {tid_json});"
    ));
}

/// Clears a saved focus-return slot without moving focus (used when a modal
/// closes due to navigation so the caller can move focus to `#main-workspace`).
pub fn clear_focus_slot(slot: &str) {
    let slot_json = serde_json::to_string(slot).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(slot) {{
            var map = window.__poeFocusReturn;
            if (map) delete map[slot];
        }})({slot_json});"
    ));
}

/// Moves keyboard focus to the `<main id="main-workspace">` landmark after SPA
/// navigation or skip-link activation without jumping scroll position.
///
/// When `force` is `false` (automatic SPA route switches), yields if a modal is
/// active on `window.__poeModalStack` or if focus has already landed inside
/// `#main-workspace` (for example, a newly mounted `DetailPane` or autofocused
/// input).
pub fn focus_main_workspace(force: bool) {
    let force_js = if force { "true" } else { "false" };
    let _ = dioxus::document::eval(&format!(
        r"(function(force) {{
            function applyFocus(tries) {{
                var target = document.getElementById('main-workspace');
                if (target && typeof target.focus === 'function') {{
                    if (!force) {{
                        var modals = window.__poeModalStack;
                        if (modals && modals.length > 0) return;
                        var active = document.activeElement;
                        if (active && active !== target && target.contains(active)) return;
                    }}
                    target.focus({{ preventScroll: true }});
                    return;
                }}
                if (tries > 0) requestAnimationFrame(function() {{ applyFocus(tries - 1); }});
            }}
            requestAnimationFrame(function() {{ applyFocus(3); }});
        }})({force_js});"
    ));
}

/// Restores keyboard focus saved under `slot` if the element is still in the
/// document and focus is currently lost or still inside `container_id`.
pub fn restore_focus_slot(slot: &str, container_id: &str) {
    let slot_json = serde_json::to_string(slot).unwrap_or_else(|_| "\"\"".to_owned());
    let id_json = serde_json::to_string(container_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(slot, id) {{
            var map = window.__poeFocusReturn;
            if (!map || !map[slot]) return;
            var target = map[slot];
            delete map[slot];
            var pane = document.getElementById(id);
            var active = document.activeElement;
            var shouldRestore = !active || active === document.body || (pane && pane.contains(active));
            if (shouldRestore && target && target.isConnected && typeof target.focus === 'function') {{
                target.focus({{ preventScroll: true }});
            }}
        }})({slot_json}, {id_json});"
    ));
}

/// Shared JS body that marks sibling landmarks outside the topmost modal `inert`
/// and `aria-hidden="true"` (skipping scrims and `[data-modal-exempt="true"]` chrome)
/// with rAF retry if the modal element mounts on the next frame, and restores all
/// original attributes when the modal stack empties.
const MODAL_INERT_SYNC_SCRIPT: &str = r"window.__poeSyncModalInert = window.__poeSyncModalInert || function(attempt) {
    var saved = window.__poeModalInertSaved || [];
    for (var i = 0; i < saved.length; i++) {
        var rec = saved[i];
        rec[0].inert = rec[1];
        if (rec[2] === null) rec[0].removeAttribute('aria-hidden');
        else rec[0].setAttribute('aria-hidden', rec[2]);
    }
    window.__poeModalInertSaved = [];
    var st = window.__poeModalStack;
    if (!st || !st.length) return;
    var topId = st[st.length - 1];
    var topRoot = document.getElementById(topId);
    if (!topRoot) {
        var tries = attempt || 0;
        if (tries < 8) {
            requestAnimationFrame(function() {
                var curSt = window.__poeModalStack;
                if (curSt && curSt.length && curSt[curSt.length - 1] === topId) {
                    window.__poeSyncModalInert(tries + 1);
                }
            });
        }
        return;
    }
    var nextSaved = [];
    var cur = topRoot;
    while (cur && cur !== document.body && cur.parentElement) {
        var parent = cur.parentElement;
        var children = parent.children;
        for (var j = 0; j < children.length; j++) {
            var sib = children[j];
            if (sib === cur) continue;
            var tag = sib.tagName;
            if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'LINK') continue;
            if (sib.classList && sib.classList.contains('scrim-backdrop')) continue;
            if (sib.getAttribute && (sib.getAttribute('data-modal-scrim') === 'true' || sib.getAttribute('data-modal-exempt') === 'true')) continue;
            nextSaved.push([sib, !!sib.inert, sib.getAttribute('aria-hidden')]);
            sib.inert = true;
            sib.setAttribute('aria-hidden', 'true');
        }
        cur = parent;
    }
    window.__poeModalInertSaved = nextSaved;
};";

/// Pushes `#container_id` onto the document-level capture `Tab` focus-trap stack
/// so only the topmost active modal handles `Tab` / `Shift+Tab` (without skipping
/// controls or leaking focus behind scrims when focus drops to `document.body`),
/// and marks background sibling landmarks `inert` + `aria-hidden="true"` until
/// the modal stack empties.
///
/// Callers that restore focus on close MUST call `capture_focus_and_focus_*`
/// BEFORE `activate_modal_focus_guard` so `document.activeElement` is captured
/// before its ancestor becomes `inert`.
pub fn activate_modal_focus_guard(container_id: &str) {
    let id_json = serde_json::to_string(container_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r#"(function(id) {{
            window.__poeModalStack = window.__poeModalStack || [];
            var stack = window.__poeModalStack;
            var existing = stack.indexOf(id);
            if (existing !== -1) stack.splice(existing, 1);
            stack.push(id);
            {MODAL_INERT_SYNC_SCRIPT}
            window.__poeSyncModalInert(0);
            if (window.__poeModalKeyHandler) return;
            var sel = 'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
            var onKey = function(e) {{
                if (e.key !== 'Tab' || e.ctrlKey || e.altKey || e.metaKey) return;
                var st = window.__poeModalStack;
                if (!st || !st.length) return;
                var topId = st[st.length - 1];
                var root = document.getElementById(topId);
                if (!root) return;
                e.preventDefault();
                e.stopPropagation();
                var list = Array.prototype.slice.call(root.querySelectorAll(sel)).filter(function(el) {{
                    if (el.tabIndex < 0 || el.matches(':disabled')) return false;
                    if (el.offsetParent === null && el.getClientRects().length === 0) return false;
                    return window.getComputedStyle(el).visibility !== 'hidden';
                }});
                if (!list.length) {{
                    root.focus({{ preventScroll: true }});
                    return;
                }}
                var idx = list.indexOf(document.activeElement);
                var next = e.shiftKey
                    ? (idx <= 0 ? list[list.length - 1] : list[idx - 1])
                    : ((idx < 0 || idx >= list.length - 1) ? list[0] : list[idx + 1]);
                next.focus();
            }};
            document.addEventListener('keydown', onKey, true);
            window.__poeModalKeyHandler = onKey;
        }})({id_json});"#
    ));
}

/// Removes `#container_id` from the modal focus-trap stack, tears down any
/// attached fixed-popover resize listener, restores `inert` / `aria-hidden`
/// state on background landmarks, and removes the document listener once no
/// modal guards remain active.
pub fn deactivate_modal_focus_guard(container_id: &str) {
    let id_json = serde_json::to_string(container_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(id) {{
            if (window.__poePopoverResize && window.__poePopoverResize[id]) {{
                window.__poePopoverResize[id]();
                delete window.__poePopoverResize[id];
            }}
            var st = window.__poeModalStack;
            if (!st) return;
            var idx = st.indexOf(id);
            if (idx !== -1) st.splice(idx, 1);
            if (window.__poeSyncModalInert) {{
                window.__poeSyncModalInert(0);
            }}
            if (!st.length && window.__poeModalKeyHandler) {{
                document.removeEventListener('keydown', window.__poeModalKeyHandler, true);
                delete window.__poeModalKeyHandler;
            }}
        }})({id_json});"
    ));
}

/// Anchors a `position: fixed` popover `#panel_id` below `#trigger_id` (or flipped
/// above / clamped upward on short viewports so `top + maxHeight <= innerHeight - pad`
/// always holds), keeps it positioned across window resizes, and moves focus into the panel.
/// Positions a viewport-fixed popover (`panel_id`) relative to `trigger_id`,
/// keeping it inside the desktop viewport and focusing its preferred or first
/// interactive child on the next animation frame.
///
/// When `align_left` is `true`, aligns `panel_id`'s left edge to `trigger_id`'s
/// left edge (clamped to `[12px, vw - width - 12px]`); otherwise aligns right
/// edges for right-side toolbar triggers. When `initial_focus_id` is `Some`,
/// focuses that descendant element if present before falling back to the first
/// focusable child or `panel_id`.
pub fn position_fixed_popover_aligned(
    trigger_id: &str,
    panel_id: &str,
    align_left: bool,
    initial_focus_id: Option<&str>,
) {
    let trig_json = serde_json::to_string(trigger_id).unwrap_or_else(|_| "\"\"".to_owned());
    let panel_json = serde_json::to_string(panel_id).unwrap_or_else(|_| "\"\"".to_owned());
    let focus_json = initial_focus_id
        .and_then(|id| serde_json::to_string(id).ok())
        .unwrap_or_else(|| "null".to_owned());
    let align_left_js = if align_left { "true" } else { "false" };
    let _ = dioxus::document::eval(&format!(
        r#"(function(trigId, panelId, alignLeft, focusId) {{
            var place = function() {{
                var panel = document.getElementById(panelId);
                if (!panel) return;
                if (window.innerWidth < 768) {{
                    panel.style.top = '';
                    panel.style.left = '';
                    panel.style.right = '';
                    panel.style.maxHeight = '';
                    return;
                }}
                var trig = document.getElementById(trigId);
                if (!trig) return;
                var r = trig.getBoundingClientRect();
                var pad = 12;
                var vw = window.innerWidth;
                var vh = window.innerHeight;
                var below = Math.floor(vh - (r.bottom + 6) - pad);
                var above = Math.floor(r.top - 6 - pad);
                var maxH = Math.min(520, Math.max(120, vh - pad * 2));
                var top;
                if (below >= 180 || below >= above) {{
                    var desiredH = Math.min(maxH, Math.max(120, below));
                    top = Math.round(r.bottom + 6);
                    if (top + desiredH > vh - pad) {{
                        top = Math.max(pad, Math.floor(vh - pad - desiredH));
                    }}
                    maxH = Math.max(120, Math.min(maxH, Math.floor(vh - top - pad)));
                }} else {{
                    maxH = Math.max(120, Math.min(maxH, above));
                    var actualH = Math.min(maxH, panel.scrollHeight || maxH);
                    top = Math.max(pad, Math.floor(r.top - 6 - actualH));
                }}
                panel.style.top = top + 'px';
                if (alignLeft) {{
                    var maxLeft = Math.max(pad, Math.floor(vw - panel.offsetWidth - pad));
                    var left = Math.max(pad, Math.min(Math.round(r.left), maxLeft));
                    panel.style.left = left + 'px';
                    panel.style.right = 'auto';
                }} else {{
                    var right = Math.max(pad, Math.round(vw - r.right));
                    var maxRight = Math.max(pad, Math.floor(vw - panel.offsetWidth - pad));
                    if (right > maxRight) right = maxRight;
                    panel.style.left = 'auto';
                    panel.style.right = right + 'px';
                }}
                panel.style.maxHeight = maxH + 'px';
            }};
            window.__poePopoverResize = window.__poePopoverResize || {{}};
            if (window.__poePopoverResize[panelId]) window.__poePopoverResize[panelId]();
            window.addEventListener('resize', place);
            var rafId = requestAnimationFrame(function() {{
                rafId = 0;
                place();
                var panel = document.getElementById(panelId);
                if (!panel) return;
                var preferred = focusId ? document.getElementById(focusId) : null;
                if (preferred && panel.contains(preferred) && typeof preferred.focus === 'function') {{
                    preferred.focus({{ preventScroll: true }});
                    return;
                }}
                var sel = 'button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';
                var first = panel.querySelector(sel);
                if (first && typeof first.focus === 'function') {{
                    first.focus({{ preventScroll: true }});
                }} else {{
                    panel.focus({{ preventScroll: true }});
                }}
            }});
            window.__poePopoverResize[panelId] = function() {{
                if (rafId) {{
                    cancelAnimationFrame(rafId);
                    rafId = 0;
                }}
                window.removeEventListener('resize', place);
            }};
        }})({trig_json}, {panel_json}, {align_left_js}, {focus_json});"#
    ));
}

/// Detaches any active resize listener registered for `panel_id` by
/// [`position_fixed_popover_aligned`].
pub fn cleanup_fixed_popover(panel_id: &str) {
    let panel_json = serde_json::to_string(panel_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(panelId) {{
            if (window.__poePopoverResize && window.__poePopoverResize[panelId]) {{
                window.__poePopoverResize[panelId]();
                delete window.__poePopoverResize[panelId];
            }}
        }})({panel_json});"
    ));
}

pub fn position_fixed_popover(trigger_id: &str, panel_id: &str) {
    position_fixed_popover_aligned(trigger_id, panel_id, false, None);
}

/// Computes the target row index for keyboard arrow/Home/End navigation across
/// `total` visible rows, returning `None` for non-navigation keys or empty lists.
pub fn board_row_nav_target(key: &Key, idx: usize, total: usize) -> Option<usize> {
    if total == 0 {
        return None;
    }
    match key {
        Key::ArrowDown => Some((idx + 1).min(total - 1)),
        Key::ArrowUp => Some(idx.saturating_sub(1)),
        Key::Home => Some(0),
        Key::End => Some(total - 1),
        _ => None,
    }
}

/// Action returned by [`handle_board_row_keydown`] when a board row receives a
/// non-navigation activation or dismissal key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardRowAction {
    /// `Enter` or `Space` pressed on the focused row.
    Activate,
    /// `Escape` pressed on the focused row.
    Close,
}

/// Returns `true` when `key` is a standard keyboard activation key (`Enter` or `Space`).
pub fn is_activation_key(key: &Key) -> bool {
    matches!(key, Key::Enter) || matches!(key, Key::Character(s) if s == " ")
}

/// Maps a non-navigation board row key press to its [`BoardRowAction`].
pub fn board_row_key_action(key: &Key) -> Option<BoardRowAction> {
    if is_activation_key(key) {
        Some(BoardRowAction::Activate)
    } else if matches!(key, Key::Escape) {
        Some(BoardRowAction::Close)
    } else {
        None
    }
}

/// Handles standard keyboard navigation (`ArrowUp`/`ArrowDown`/`Home`/`End`,
/// `Enter`/`Space` activation, and `Escape` close) for a selectable board row,
/// focusing adjacent rows directly and returning any [`BoardRowAction`].
pub fn handle_board_row_keydown(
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
            let id_json = serde_json::to_string(&target_id).unwrap_or_else(|_| "\"\"".to_owned());
            let _ =
                dioxus::document::eval(&format!("document.getElementById({id_json})?.focus();"));
        }
        return None;
    }
    let action = board_row_key_action(&key);
    match action {
        Some(BoardRowAction::Activate) => {
            ev.prevent_default();
            Some(BoardRowAction::Activate)
        }
        Some(BoardRowAction::Close) => {
            if try_use_context::<TipDismissSignals>().is_some_and(|c| *c.open_count.peek() > 0) {
                None
            } else if let Some(mut detail_ctx) = try_use_context::<DetailPaneDismissSignals>()
                && *detail_ctx.open_count.peek() > 0
            {
                ev.stop_propagation();
                let next = detail_ctx.dismiss_seq.peek().wrapping_add(1);
                detail_ctx.dismiss_seq.set(next);
                None
            } else {
                ev.stop_propagation();
                Some(BoardRowAction::Close)
            }
        }
        None => None,
    }
}

/// Pure dirty-check helper for debounced budget and gold-budget inputs.
#[must_use]
pub fn is_budget_draft_dirty(raw: &str, last_committed: Option<&str>, has_error: bool) -> bool {
    raw != last_committed.unwrap_or("") || has_error
}

/// Display size for numeric figures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FigureSize {
    /// Board table cell (`14px` Plex Regular).
    #[default]
    Cell,
    /// Detail row figure (`15px` Plex Regular).
    Base,
    /// Glance hero answer (`28px` Plex Medium).
    Glance,
}

/// Right-aligned tabular currency figure.
#[component]
pub fn PriceFigure(
    value: f64,
    unit: String,
    #[props(default = FigureSize::Cell)] size: FigureSize,
    #[props(default = false)] changed: bool,
    #[props(default = 0)] change_gen: u64,
    #[props(default = false)] muted: bool,
    #[props(default = String::new())] class: String,
) -> Element {
    let formatted = format_amount(value);
    let size_cls = match size {
        FigureSize::Cell => "text-sm leading-5",
        FigureSize::Base => "text-[15px] leading-5",
        FigureSize::Glance => "figure-glance",
    };
    let tint_cls = crate::ui::live_diff::changed_tint_class(changed, change_gen);
    let val_cls = if muted { "text-faint" } else { "" };
    let unit_cls = if muted {
        "text-xs text-faint"
    } else {
        "text-xs text-muted"
    };

    rsx! {
        span { class: "nums inline-flex items-baseline justify-end gap-1 whitespace-nowrap {size_cls} {tint_cls} {val_cls} {class}",
            span { "{formatted}" }
            span { class: "{unit_cls}", "{unit}" }
        }
    }
}

/// Signed profit/loss figure with arrow glyph (`The Never Alone Rule`).
#[component]
pub fn SignedFigure(
    value: f64,
    unit: String,
    #[props(default = FigureSize::Cell)] size: FigureSize,
    #[props(default = false)] changed: bool,
    #[props(default = 0)] change_gen: u64,
    #[props(default = false)] muted: bool,
) -> Element {
    let formatted = format_signed(value);
    let (color_cls, arrow) = if muted {
        (
            "text-faint",
            if value > 1.0e-9 {
                Some(GlyphKind::ArrowUp)
            } else if value < -1.0e-9 {
                Some(GlyphKind::ArrowDown)
            } else {
                None
            },
        )
    } else if value > 1.0e-9 {
        ("text-profit", Some(GlyphKind::ArrowUp))
    } else if value < -1.0e-9 {
        ("text-loss", Some(GlyphKind::ArrowDown))
    } else {
        ("text-muted", None)
    };
    let (size_cls, glyph_size) = match size {
        FigureSize::Cell => ("text-sm leading-5", 12),
        FigureSize::Base => ("text-[15px] leading-5", 13),
        FigureSize::Glance => ("figure-glance", 20),
    };
    let tint_cls = crate::ui::live_diff::changed_tint_class(changed, change_gen);

    rsx! {
        span { class: "nums inline-flex items-center justify-end gap-1 whitespace-nowrap {color_cls} {size_cls} {tint_cls}",
            if let Some(kind) = arrow {
                Glyph { kind, size: glyph_size }
            }
            span { "{formatted}" }
            span { class: "text-xs text-muted", "{unit}" }
        }
    }
}

/// Signed percentage figure with up/down arrow glyph (`The Never Alone Rule`).
#[component]
pub fn SignedPercent(
    ratio: f64,
    #[props(default = FigureSize::Cell)] size: FigureSize,
    #[props(default = false)] changed: bool,
    #[props(default = 0)] change_gen: u64,
    #[props(default = false)] muted: bool,
) -> Element {
    let formatted = format_signed_percent(ratio);
    let arrow = if ratio > 5.0e-4 {
        Some(GlyphKind::ArrowUp)
    } else if ratio < -5.0e-4 {
        Some(GlyphKind::ArrowDown)
    } else {
        None
    };
    let color_cls = if muted {
        "text-faint"
    } else if ratio > 5.0e-4 {
        "text-profit"
    } else if ratio < -5.0e-4 {
        "text-loss"
    } else {
        "text-muted"
    };
    let (size_cls, glyph_size) = match size {
        FigureSize::Cell => ("text-sm leading-5", 12),
        FigureSize::Base => ("text-[15px] leading-5", 13),
        FigureSize::Glance => ("figure-glance", 20),
    };
    let tint_cls = crate::ui::live_diff::changed_tint_class(changed, change_gen);

    rsx! {
        span { class: "nums inline-flex items-center justify-end gap-1 whitespace-nowrap {color_cls} {size_cls} {tint_cls}",
            if let Some(kind) = arrow {
                Glyph { kind, size: glyph_size }
            }
            span { "{formatted}" }
        }
    }
}

/// Toolbar freshness indicator: quiet text when fresh, clock glyph + `"stale"` text when stale.
#[component]
pub fn FreshnessNote(
    freshness: Freshness,
    #[props(default = "Exchange".to_owned())] source: String,
) -> Element {
    let color_cls = if freshness.stale {
        "text-stale"
    } else {
        "text-muted"
    };

    rsx! {
        span { class: "inline-flex items-center gap-1.5 text-xs whitespace-nowrap {color_cls}",
            if freshness.stale {
                Glyph { kind: GlyphKind::Clock, size: 13 }
            }
            span {
                "{source} "
                time { "{freshness.label}" }
                if freshness.stale {
                    " · stale"
                }
            }
        }
    }
}

fn cleanup_tip_listeners(tip_id: &str) {
    let t_json = serde_json::to_string(tip_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(tid) {{
            var map = window.__poeTipCleanup;
            if (!map || !map[tid]) return;
            map[tid]();
            delete map[tid];
        }})({t_json});"
    ));
}

/// Hover-intent open delay (`ms`) for pointer hover on [`Tip`] triggers so
/// skimming across column headers does not flicker glossary popovers.
pub const TIP_HOVER_OPEN_DELAY_MS: u64 = 180;

/// Short hover-leave grace (`ms`) on [`Tip`] so moving the pointer across the
/// gap from trigger to popover keeps it open cleanly (WCAG 1.4.13).
pub const TIP_HOVER_LEAVE_GRACE_MS: u64 = 90;

/// Exit animation duration (`ms`) for [`Tip`] popovers, matching `--dur-fast`
/// (`90ms`) plus a 10ms frame buffer so fade-out finishes before DOM unmount.
pub const TIP_EXIT_MS: u64 = 100;

/// Explicit click-pin or `Escape`-dismiss override for a glossary [`Tip`] trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TipOverrideState {
    /// No explicit click pin or dismissal active.
    #[default]
    None,
    /// Trigger was explicitly clicked open.
    Pinned,
    /// Trigger was explicitly dismissed (click-to-close or local `Escape`)
    /// until focus leaves, pointer leaves, or the user interacts again.
    Dismissed,
}

/// Pointer-hover lifecycle state for a glossary [`Tip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TipHoverState {
    /// Pointer is not hovering and no hover-leave fade is in flight.
    #[default]
    Idle,
    /// Pointer hover has settled (or is held across leave grace).
    Active,
    /// Popover is fading out after hover-leave grace expiry (not explicit dismissal),
    /// so re-entering across the gap restores it without cold hover-intent delay.
    Exiting,
}

/// Pure interaction state for a glossary [`Tip`] popover, separating pointer
/// hover-intent from instant keyboard focus, click pinning, and `Escape` dismissal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TipInteractionState {
    /// Current pointer hover lifecycle state.
    pub hover: TipHoverState,
    /// Trigger currently has keyboard focus.
    pub focused: bool,
    /// Explicit click-pin or dismissal override.
    pub override_state: TipOverrideState,
    /// `true` between `mousedown` and the synthetic `focus` that precedes `click`,
    /// preventing a fast click before `TIP_HOVER_OPEN_DELAY_MS` from opening on
    /// `focus` and immediately dismissing on `click`.
    pub pointer_focus_pending: bool,
}

/// Timer side-effect requested by a [`TipInteractionState`] transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipHoverTimerAction {
    /// Leave any running hover timer untouched.
    Keep,
    /// Cancel any pending open or leave hover timer.
    Cancel,
    /// Cancel any existing timer and schedule hover-intent open after `TIP_HOVER_OPEN_DELAY_MS`.
    ScheduleOpen,
    /// Cancel any existing timer and schedule hover-leave close after `TIP_HOVER_LEAVE_GRACE_MS`.
    ScheduleLeave,
}

impl TipInteractionState {
    /// Returns `true` when the glossary tip is logically open.
    pub const fn is_open(self) -> bool {
        !matches!(self.override_state, TipOverrideState::Dismissed)
            && (matches!(self.hover, TipHoverState::Active)
                || self.focused
                || matches!(self.override_state, TipOverrideState::Pinned))
    }

    /// Handles pointer entering the trigger or popover container.
    ///
    /// Cold hovers wait for [`TIP_HOVER_OPEN_DELAY_MS`] so skimming across headers
    /// never flickers; re-entering while already hovered or during a hover-leave
    /// fade-out stays/re-opens immediately to preserve WCAG 1.4.13 hoverability.
    /// Explicit click/`Escape` dismissals stay dismissed while the exit animation
    /// finishes, and focus-only tips still require hover-intent before latching hover.
    pub const fn on_pointer_enter(&mut self, is_mounted: bool) -> TipHoverTimerAction {
        if matches!(self.override_state, TipOverrideState::Dismissed) {
            if is_mounted {
                return TipHoverTimerAction::Cancel;
            }
            self.override_state = TipOverrideState::None;
        }
        if matches!(self.hover, TipHoverState::Active)
            || (is_mounted && matches!(self.hover, TipHoverState::Exiting))
        {
            self.hover = TipHoverState::Active;
            TipHoverTimerAction::Cancel
        } else {
            TipHoverTimerAction::ScheduleOpen
        }
    }

    /// Commits a settled pointer hover when the open-intent timer fires.
    pub const fn on_hover_open_timeout(&mut self) {
        if !matches!(self.override_state, TipOverrideState::Dismissed) {
            self.hover = TipHoverState::Active;
        }
    }

    /// Handles pointer leaving the trigger/popover container.
    ///
    /// Cancels pending cold-hover timers immediately; when already hovered, schedules
    /// a brief leave grace so moving across the gap onto the popover does not close it.
    pub const fn on_pointer_leave(&mut self) -> TipHoverTimerAction {
        self.pointer_focus_pending = false;
        if matches!(self.override_state, TipOverrideState::Dismissed) {
            self.override_state = TipOverrideState::None;
            if matches!(self.hover, TipHoverState::Exiting) {
                self.hover = TipHoverState::Idle;
            }
        }
        if matches!(self.hover, TipHoverState::Active) {
            TipHoverTimerAction::ScheduleLeave
        } else {
            TipHoverTimerAction::Cancel
        }
    }

    /// Closes pointer hover once the leave-grace timer expires without re-entry.
    pub const fn on_hover_leave_timeout(&mut self) {
        if matches!(self.hover, TipHoverState::Active) {
            self.hover = TipHoverState::Idle;
            if !self.is_open() {
                self.hover = TipHoverState::Exiting;
            }
        }
    }

    /// Clears hover-exit re-entry eligibility once the popover finishes unmounting.
    pub const fn on_unmount(&mut self) {
        if matches!(self.hover, TipHoverState::Exiting) {
            self.hover = TipHoverState::Idle;
        }
    }

    /// Marks an imminent pointer-initiated `focus` event preceding `click`.
    pub const fn on_pointer_down(&mut self) {
        self.pointer_focus_pending = true;
    }

    /// Opens the tip immediately on keyboard focus (zero hover delay), skipping
    /// synthetic pointer-down focus so a fast click toggles open instead of
    /// opening on focus and immediately closing on click.
    pub const fn on_focus(&mut self) -> TipHoverTimerAction {
        if self.pointer_focus_pending {
            self.pointer_focus_pending = false;
            return TipHoverTimerAction::Keep;
        }
        if matches!(self.override_state, TipOverrideState::Dismissed) {
            self.override_state = TipOverrideState::None;
        }
        if matches!(self.hover, TipHoverState::Exiting) {
            self.hover = TipHoverState::Idle;
        }
        self.focused = true;
        TipHoverTimerAction::Cancel
    }

    /// Clears focus and click-pinning on blur while preserving active pointer hover.
    pub const fn on_blur(&mut self) -> TipHoverTimerAction {
        self.focused = false;
        self.pointer_focus_pending = false;
        self.override_state = TipOverrideState::None;
        TipHoverTimerAction::Keep
    }

    /// Toggles the tip immediately on click (zero hover delay).
    pub const fn on_click(&mut self) -> TipHoverTimerAction {
        self.pointer_focus_pending = false;
        if self.is_open() {
            self.hover = TipHoverState::Idle;
            self.focused = false;
            self.override_state = TipOverrideState::Dismissed;
        } else {
            if matches!(self.hover, TipHoverState::Exiting) {
                self.hover = TipHoverState::Idle;
            }
            self.override_state = TipOverrideState::Pinned;
        }
        TipHoverTimerAction::Cancel
    }

    /// Handles local `Escape` on the trigger button.
    ///
    /// Returns `(consumed, timer_action)` where `consumed` is `true` iff the tip was
    /// open and should stop propagation so parent panes remain open.
    pub const fn on_local_escape(&mut self) -> (bool, TipHoverTimerAction) {
        self.pointer_focus_pending = false;
        if self.is_open() {
            self.hover = TipHoverState::Idle;
            self.focused = false;
            self.override_state = TipOverrideState::Dismissed;
            (true, TipHoverTimerAction::Cancel)
        } else {
            if matches!(self.hover, TipHoverState::Exiting) {
                self.hover = TipHoverState::Idle;
            }
            (false, TipHoverTimerAction::Cancel)
        }
    }

    /// Immediately dismisses the tip on global `Escape` (`TipDismissSignals`).
    pub const fn on_global_dismiss(&mut self) -> TipHoverTimerAction {
        self.hover = TipHoverState::Idle;
        self.focused = false;
        self.pointer_focus_pending = false;
        self.override_state = TipOverrideState::Dismissed;
        TipHoverTimerAction::Cancel
    }
}

/// Accessible domain glossary tip: focusable
/// dotted-underline button that opens a top-layer viewport-clamped popover on
/// hover, focus, or click and dismisses cleanly on `Escape` without closing panes.
///
/// Set `focusable: false` on repeated table rows after the first matching row
/// so Tab order does not add hundreds of redundant glossary stops.
/// Shared `Copy` hook handle driving WCAG 1.4.13 hover-intent, focus/blur, global Escape,
/// and presence phase for both [`Tip`] and [`SortableColHead`].
#[derive(Clone, Copy)]
struct TipPopoverController {
    interaction: Signal<TipInteractionState>,
    hover_timer: Signal<Option<Task>>,
    hover_timer_gen: Signal<u64>,
    mounted_sig: Signal<bool>,
    is_open: bool,
    phase: PresencePhase,
    mounted: bool,
    exiting: bool,
}

impl TipPopoverController {
    fn apply_hover_timer(&mut self, action: TipHoverTimerAction) {
        let mut hover_timer = self.hover_timer;
        let mut hover_timer_gen = self.hover_timer_gen;
        let mut interaction = self.interaction;
        match action {
            TipHoverTimerAction::Keep => {}
            TipHoverTimerAction::Cancel => {
                if let Some(prev) = hover_timer.write().take() {
                    prev.cancel();
                }
                let next_gen = hover_timer_gen.peek().wrapping_add(1);
                hover_timer_gen.set(next_gen);
            }
            TipHoverTimerAction::ScheduleOpen => {
                if let Some(prev) = hover_timer.write().take() {
                    prev.cancel();
                }
                let my_gen = hover_timer_gen.peek().wrapping_add(1);
                hover_timer_gen.set(my_gen);
                let task = spawn(async move {
                    tokio::time::sleep(Duration::from_millis(TIP_HOVER_OPEN_DELAY_MS)).await;
                    if *hover_timer_gen.peek() == my_gen {
                        let mut next = *interaction.peek();
                        next.on_hover_open_timeout();
                        if next != *interaction.peek() {
                            interaction.set(next);
                        }
                        hover_timer.set(None);
                    }
                });
                hover_timer.set(Some(task));
            }
            TipHoverTimerAction::ScheduleLeave => {
                if let Some(prev) = hover_timer.write().take() {
                    prev.cancel();
                }
                let my_gen = hover_timer_gen.peek().wrapping_add(1);
                hover_timer_gen.set(my_gen);
                let task = spawn(async move {
                    tokio::time::sleep(Duration::from_millis(TIP_HOVER_LEAVE_GRACE_MS)).await;
                    if *hover_timer_gen.peek() == my_gen {
                        let mut next = *interaction.peek();
                        next.on_hover_leave_timeout();
                        if next != *interaction.peek() {
                            interaction.set(next);
                        }
                        hover_timer.set(None);
                    }
                });
                hover_timer.set(Some(task));
            }
        }
    }

    fn on_pointer_enter(&mut self) {
        let mut next = *self.interaction.peek();
        let action = next.on_pointer_enter(*self.mounted_sig.peek());
        if next != *self.interaction.peek() {
            self.interaction.set(next);
        }
        self.apply_hover_timer(action);
    }

    fn on_pointer_leave(&mut self) {
        let mut next = *self.interaction.peek();
        let action = next.on_pointer_leave();
        if next != *self.interaction.peek() {
            self.interaction.set(next);
        }
        self.apply_hover_timer(action);
    }

    fn on_pointer_down(&mut self) {
        let mut next = *self.interaction.peek();
        next.on_pointer_down();
        if next != *self.interaction.peek() {
            self.interaction.set(next);
        }
    }

    fn on_focus(&mut self) {
        let mut next = *self.interaction.peek();
        let action = next.on_focus();
        if next != *self.interaction.peek() {
            self.interaction.set(next);
        }
        self.apply_hover_timer(action);
    }

    fn on_blur(&mut self) {
        let mut next = *self.interaction.peek();
        let action = next.on_blur();
        if next != *self.interaction.peek() {
            self.interaction.set(next);
        }
        self.apply_hover_timer(action);
    }

    fn on_click(&mut self) {
        let mut next = *self.interaction.peek();
        let action = next.on_click();
        if next != *self.interaction.peek() {
            self.interaction.set(next);
        }
        self.apply_hover_timer(action);
    }

    fn on_local_escape(&mut self) -> bool {
        let mut next = *self.interaction.peek();
        let (consumed, action) = next.on_local_escape();
        if next != *self.interaction.peek() {
            self.interaction.set(next);
        }
        self.apply_hover_timer(action);
        consumed
    }
}

/// Initializes a shared WCAG 1.4.13 tip popover lifecycle for `Tip` and `SortableColHead`,
/// returning `(controller, btn_id, tip_id)`.
fn use_tip_popover(
    id_prefix: &'static str,
    enabled: bool,
) -> (TipPopoverController, String, String) {
    let uid = use_hook(|| NEXT_TIP_ID.fetch_add(1, Ordering::Relaxed));
    let btn_id = format!("{id_prefix}-btn-{uid}");
    let tip_id = format!("{id_prefix}-tip-{uid}");
    let mut interaction = use_signal(TipInteractionState::default);
    let mut hover_timer = use_signal(|| Option::<Task>::None);
    let hover_timer_gen = use_signal(|| 0u64);
    let mut counted_open = use_signal(|| false);
    let tip_ctx = try_use_context::<TipDismissSignals>();
    let mut last_dismiss_seq = use_signal(move || tip_ctx.map_or(0, |c| *c.dismiss_seq.peek()));

    let mut ctrl = TipPopoverController {
        interaction,
        hover_timer,
        hover_timer_gen,
        mounted_sig: use_signal(|| false),
        is_open: false,
        phase: PresencePhase::Unmounted,
        mounted: false,
        exiting: false,
    };

    if enabled && let Some(ctx) = tip_ctx {
        let cur_seq = (ctx.dismiss_seq)();
        if cur_seq != *last_dismiss_seq.peek() {
            last_dismiss_seq.set(cur_seq);
            let mut next = *interaction.peek();
            let action = next.on_global_dismiss();
            interaction.set(next);
            ctrl.apply_hover_timer(action);
        }
    }

    let is_open = enabled && interaction().is_open();
    let phase = use_presence(is_open, TIP_EXIT_MS);
    let mounted = enabled && phase.is_mounted();
    let exiting = phase.is_exiting();
    if *ctrl.mounted_sig.peek() != mounted {
        ctrl.mounted_sig.set(mounted);
    }
    ctrl.is_open = is_open;
    ctrl.phase = phase;
    ctrl.mounted = mounted;
    ctrl.exiting = exiting;

    use_effect(move || {
        let now_open = enabled && interaction().is_open();
        let was_open = *counted_open.peek();
        if now_open != was_open {
            counted_open.set(now_open);
            if let Some(mut ctx) = tip_ctx {
                let cur = *ctx.open_count.peek();
                if now_open {
                    ctx.open_count.set(cur.saturating_add(1));
                } else {
                    ctx.open_count.set(cur.saturating_sub(1));
                }
            }
        }
    });

    let tip_id_cleanup = tip_id.clone();
    use_effect(use_reactive(&mounted, move |is_mounted| {
        if !is_mounted {
            cleanup_tip_listeners(&tip_id_cleanup);
            let mut next = *interaction.peek();
            next.on_unmount();
            if next != *interaction.peek() {
                interaction.set(next);
            }
        }
    }));

    let tip_id_drop = tip_id.clone();
    use_drop(move || {
        if let Ok(mut guard) = hover_timer.try_write()
            && let Some(prev) = guard.take()
        {
            prev.cancel();
        }
        cleanup_tip_listeners(&tip_id_drop);
        if *counted_open.peek()
            && let Some(mut ctx) = tip_ctx
        {
            let cur = *ctx.open_count.peek();
            ctx.open_count.set(cur.saturating_sub(1));
        }
    });

    (ctrl, btn_id, tip_id)
}

/// Promotes `#tip_id` into the top-layer popover and anchors it cleanly to `#btn_id`.
fn mount_tip_popover(btn_id: &str, tip_id: &str) {
    let b_json = serde_json::to_string(btn_id).unwrap_or_else(|_| "\"\"".to_owned());
    let t_json = serde_json::to_string(tip_id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        r"(function(bid, tid) {{
            var tip = document.getElementById(tid);
            if (!tip) return;
            try {{ if (typeof tip.showPopover === 'function' && !tip.matches(':popover-open')) tip.showPopover(); }} catch (_) {{}}
            var place = function() {{
                var btn = document.getElementById(bid);
                var el = document.getElementById(tid);
                if (!btn || !el) return;
                var br = btn.getBoundingClientRect();
                if (br.bottom < 0 || br.top > window.innerHeight || br.right < 0 || br.left > window.innerWidth) {{
                    el.style.visibility = 'hidden';
                    delete el.dataset.placed;
                    return;
                }}
                var tr = el.getBoundingClientRect();
                var pad = 8;
                var left = br.left + (br.width - tr.width) / 2;
                left = Math.max(pad, Math.min(left, window.innerWidth - tr.width - pad));
                var top = br.bottom + 6;
                if (top + tr.height + pad > window.innerHeight) {{
                    top = Math.max(pad, br.top - tr.height - 6);
                }}
                el.style.left = Math.round(left) + 'px';
                el.style.top = Math.round(top) + 'px';
                el.style.visibility = 'visible';
                el.dataset.placed = 'true';
            }};
            place();
            window.__poeTipCleanup = window.__poeTipCleanup || {{}};
            if (window.__poeTipCleanup[tid]) window.__poeTipCleanup[tid]();
            window.addEventListener('scroll', place, true);
            window.addEventListener('resize', place);
            window.__poeTipCleanup[tid] = function() {{
                window.removeEventListener('scroll', place, true);
                window.removeEventListener('resize', place);
                delete window.__poeTipCleanup[tid];
            }};
        }})({b_json}, {t_json});"
    ));
}

/// Returns a terse, plain-spoken tooltip definition for high-density market
/// and filter jargon column headers and stat labels.
#[must_use]
pub fn market_jargon_tip(label: &str) -> Option<&'static str> {
    match label.trim() {
        "Pay %" | "Pay Chance" => {
            Some("Share of roll outcomes that individually beat total craft cost.")
        }
        "Pass Profit" | "Pass" => {
            Some("Total profit from one full pass up to your budget and market liquidity cap.")
        }
        "Profit / 10k Gold" | "Min / 10k g" => {
            Some("Expected profit earned per 10,000 gold spent on Currency Exchange fees.")
        }
        "Est. Profit / hr" | "Est. / hr" => {
            Some("Estimated profit per hour based on recent Currency Exchange fill velocity.")
        }
        "Median TTS" => Some("Median Time-to-Sell from listing creation to recorded sale."),
        "FX Lag" | "FxLag" => {
            Some("Item priced in chaos or exalts lagging behind a sharp Divine rate move.")
        }
        "S · Tink" | "S / Tink" => {
            Some("Top drop tier for Divine-scale drops with the highest alert sound and beam.")
        }
        "Memory Strands" => {
            Some("Minimum Memory Strands on dropped PoE 1 items required to highlight them.")
        }
        _ => None,
    }
}

#[component]
pub fn Tip(
    label: String,
    detail: String,
    #[props(default = true)] focusable: bool,
    #[props(default = None)] icon: Option<GlyphKind>,
) -> Element {
    let (mut ctrl, btn_id, tip_id) = use_tip_popover("poe-tip", true);
    let btn_id_mount = btn_id.clone();
    let tip_id_mount = tip_id.clone();
    let is_open = ctrl.is_open;
    let phase = ctrl.phase;
    let mounted = ctrl.mounted;
    let exiting = ctrl.exiting;

    rsx! {
        span {
            class: "relative inline-flex items-center",
            onmouseenter: move |_| ctrl.on_pointer_enter(),
            onmouseleave: move |_| ctrl.on_pointer_leave(),
            button {
                id: "{btn_id}",
                r#type: "button",
                class: if icon.is_some() { "tip-trigger-icon" } else { "tip-trigger" },
                tabindex: if focusable { None } else { Some("-1") },
                "data-open": is_open.to_string(),
                aria_label: if icon.is_some() { Some(label.as_str()) } else { None },
                aria_describedby: if is_open { Some(tip_id.as_str()) } else { None },
                onmousedown: move |_| ctrl.on_pointer_down(),
                onfocus: move |_| ctrl.on_focus(),
                onblur: move |_| ctrl.on_blur(),
                onclick: move |ev| {
                    ev.stop_propagation();
                    ctrl.on_click();
                },
                onkeydown: move |ev| match ev.key() {
                    Key::Escape => {
                        if ctrl.on_local_escape() {
                            ev.prevent_default();
                            ev.stop_propagation();
                        }
                    }
                    Key::Enter => ev.stop_propagation(),
                    Key::Character(ref s) if s == " " => ev.stop_propagation(),
                    _ => {}
                },
                if let Some(kind) = icon {
                    Glyph { kind, size: 11 }
                } else {
                    "{label}"
                }
            }
            if mounted {
                span {
                    id: "{tip_id}",
                    role: if exiting { None } else { Some("tooltip") },
                    popover: "manual",
                    class: "tip-popover",
                    "data-state": phase.data_state(),
                    aria_hidden: if exiting { Some("true") } else { None },
                    style: "visibility: hidden; top: 0; left: 0;",
                    onmounted: move |_| mount_tip_popover(&btn_id_mount, &tip_id_mount),
                    "{detail}"
                }
            }
        }
    }
}

/// Debounce delay in milliseconds before applying and persisting typed budget edits.
pub const BUDGET_DEBOUNCE_MS: u64 = 250;

/// Parses an optional positive budget string from a toolbar well.
///
/// Accepts period decimals (`1.5`), unambiguous comma decimals (`1,5`, `0,125`, `,5`),
/// and standard thousands-grouped numbers (`1,250.5`, `1,000,000`). Rejects ambiguous
/// single `,ddd` groups like `1,000` so users never get a silent 1,000x mismatch.
///
/// # Errors
/// Returns a user-facing validation sentence if `raw` is non-empty and not a
/// finite positive number.
pub fn parse_budget_input(raw: &str) -> Result<Option<f64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val = crate::format::parse_decimal_input(trimmed).map_err(|err| match err {
        crate::format::DecimalParseError::AmbiguousComma => {
            "Remove commas for thousands, or use a dot for decimals.".to_owned()
        }
        crate::format::DecimalParseError::Empty | crate::format::DecimalParseError::Invalid => {
            "Budget must be a positive number.".to_owned()
        }
    })?;
    if !val.is_finite() || val <= 0.0 {
        return Err("Budget must be a positive number.".to_owned());
    }
    Ok(Some(val))
}

/// Delay in milliseconds before surfacing deferred empty/partial/cross-field
/// validation errors in offline calculators while the user is actively typing.
pub const CALC_VALIDATION_DELAY_MS: u64 = 350;

/// Returns `true` when a decimal calculator input draft is an incomplete
/// mid-edit prefix (`""`, `"."`, `","`) whose validation error should defer
/// until blur or a brief typing pause.
pub fn is_transient_decimal_draft(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty() || matches!(trimmed, "." | ",")
}

/// Returns `true` when an integer calculator input draft is empty mid-edit.
pub fn is_transient_int_draft(raw: &str) -> bool {
    raw.trim().is_empty()
}

/// Computes whether an offline calculator validation error should be visible
/// right now: hard syntax/range errors appear immediately, while deferrable
/// empty/partial/cross-field errors wait until blur or the idle pause.
pub const fn should_show_calc_error(has_error: bool, is_deferrable: bool, revealed: bool) -> bool {
    has_error && (!is_deferrable || revealed)
}

/// Picks the active calculator banner error from `(error, is_deferrable)` entries:
/// non-deferrable hard errors surface immediately and take priority over deferred
/// empty/partial/cross-field errors, which appear once `revealed` is `true`.
pub fn select_visible_calc_error<'a>(
    fields: &[(Option<&'a str>, bool)],
    revealed: bool,
) -> Option<&'a str> {
    fields
        .iter()
        .find_map(|&(err, is_deferrable)| (!is_deferrable).then_some(err).flatten())
        .or_else(|| {
            revealed
                .then(|| fields.iter().find_map(|&(err, _)| err))
                .flatten()
        })
}

/// Coordinates synchronous valid recalculation with 350ms-paused and
/// blur-triggered error revelation for offline calculators.
#[derive(Clone, Copy, PartialEq)]
pub struct DeferredValidation {
    revealed: Signal<bool>,
    timer: Signal<Option<Task>>,
    seq: Signal<u64>,
}

impl DeferredValidation {
    /// Returns `true` once the idle delay or blur has unlocked deferred errors.
    pub fn is_revealed(&self) -> bool {
        (self.revealed)()
    }

    /// Records an active edit. When `has_error` is `false` (the edit parsed cleanly),
    /// cancels any pending timer and restores `revealed` without spawning a task;
    /// when `has_error` is `true`, suppresses deferrable errors and schedules
    /// revelation after [`CALC_VALIDATION_DELAY_MS`].
    pub fn note_edit(&mut self, has_error: bool) {
        if !has_error {
            self.clear_pending();
            return;
        }
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        if *self.revealed.peek() {
            self.revealed.set(false);
        }
        let next_seq = self.seq.peek().wrapping_add(1);
        self.seq.set(next_seq);
        let mut revealed = self.revealed;
        let mut timer = self.timer;
        let seq = self.seq;
        let task = spawn(async move {
            tokio::time::sleep(Duration::from_millis(CALC_VALIDATION_DELAY_MS)).await;
            if *seq.peek() == next_seq {
                timer.set(None);
                revealed.set(true);
            }
        });
        self.timer.set(Some(task));
    }

    /// Immediately reveals any active deferred error (typically called from `onblur`
    /// or when switching calculator tabs).
    pub fn reveal_now(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        let next_seq = self.seq.peek().wrapping_add(1);
        self.seq.set(next_seq);
        if !*self.revealed.peek() {
            self.revealed.set(true);
        }
    }

    /// Cancels any pending reveal timer and restores `revealed = true` so subsequent
    /// tab switches or saved invalid states can never remain permanently hidden.
    pub fn clear_pending(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        let next_seq = self.seq.peek().wrapping_add(1);
        self.seq.set(next_seq);
        if !*self.revealed.peek() {
            self.revealed.set(true);
        }
    }
}

/// Creates a [`DeferredValidation`] controller that cleans up its pending timer on drop.
pub fn use_deferred_validation() -> DeferredValidation {
    let revealed = use_signal(|| true);
    let mut timer = use_signal(|| Option::<Task>::None);
    let seq = use_signal(|| 0u64);
    use_drop(move || {
        if let Some(prev) = timer.try_write().ok().and_then(|mut g| g.take()) {
            prev.cancel();
        }
    });
    DeferredValidation {
        revealed,
        timer,
        seq,
    }
}

/// Reactive state handle for a debounced, persisted toolbar [`BudgetWell`].
#[derive(Clone, Copy, PartialEq)]
pub struct BudgetState {
    game: Game,
    raw_input: Signal<String>,
    error: Signal<Option<String>>,
    validation: DeferredValidation,
    applied: Signal<Option<f64>>,
    timer: Signal<Option<Task>>,
    last_committed: Signal<Option<String>>,
    on_change: EventHandler<(Game, Option<String>)>,
}

impl BudgetState {
    /// Returns the raw text currently shown in the input field.
    pub fn raw(&self) -> String {
        (self.raw_input)()
    }

    /// Returns the active validation error sentence once deferred validation
    /// has revealed it (after pause or blur), avoiding mid-keystroke flashing.
    pub fn error(&self) -> Option<String> {
        self.validation
            .is_revealed()
            .then(|| (self.error)())
            .flatten()
    }

    /// Returns the last valid applied budget amount, if any.
    pub fn applied(&self) -> Option<f64> {
        (self.applied)()
    }

    /// Processes a keystroke update, debouncing valid non-empty budgets and
    /// deferring validation errors on intermediate drafts until pause or blur.
    pub fn handle_input(&mut self, raw: &str) {
        self.raw_input.set(raw.to_owned());
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        match parse_budget_input(raw) {
            Ok(parsed) => {
                self.error.set(None);
                self.validation.clear_pending();
                let trimmed = raw.trim().to_owned();
                if parsed.is_none() {
                    if self.applied.peek().is_some() {
                        self.applied.set(None);
                    }
                    if self.last_committed.peek().is_some() {
                        self.last_committed.set(None);
                        self.on_change.call((self.game, None));
                    }
                } else {
                    let game = self.game;
                    let mut applied = self.applied;
                    let mut timer = self.timer;
                    let mut last_committed = self.last_committed;
                    let on_change = self.on_change;
                    let task = spawn(async move {
                        tokio::time::sleep(Duration::from_millis(BUDGET_DEBOUNCE_MS)).await;
                        timer.set(None);
                        if *applied.peek() != parsed {
                            applied.set(parsed);
                        }
                        let next_str = Some(trimmed);
                        if *last_committed.peek() != next_str {
                            last_committed.set(next_str.clone());
                            on_change.call((game, next_str));
                        }
                    });
                    self.timer.set(Some(task));
                }
            }
            Err(msg) => {
                self.error.set(Some(msg));
                self.validation.note_edit(true);
            }
        }
    }

    /// Flushes any pending debounced budget edit immediately (for example on blur
    /// before navigating to another board) and reveals any invalid-draft error.
    pub fn flush(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
            let raw = self.raw_input.peek().clone();
            if let Ok(parsed) = parse_budget_input(&raw) {
                self.error.set(None);
                self.validation.clear_pending();
                if *self.applied.peek() != parsed {
                    self.applied.set(parsed);
                }
                let trimmed = raw.trim().to_owned();
                let next_str = (!trimmed.is_empty()).then_some(trimmed);
                if *self.last_committed.peek() != next_str {
                    self.last_committed.set(next_str.clone());
                    self.on_change.call((self.game, next_str));
                }
            }
        }
        if self.error.peek().is_some() {
            self.validation.reveal_now();
        }
    }

    /// Returns `true` when the draft differs from the last committed value or has a validation error.
    pub fn is_dirty(&self) -> bool {
        is_budget_draft_dirty(
            self.raw_input.peek().as_str(),
            self.last_committed.peek().as_deref(),
            self.error.peek().is_some(),
        )
    }

    /// Reverts any uncommitted or invalid edit back to the last committed value.
    pub fn revert(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        self.validation.clear_pending();
        let committed = self.last_committed.peek().clone().unwrap_or_default();
        self.raw_input.set(committed.clone());
        match parse_budget_input(&committed) {
            Ok(parsed) => {
                self.error.set(None);
                if *self.applied.peek() != parsed {
                    self.applied.set(parsed);
                }
            }
            Err(msg) => {
                self.error.set(Some(msg));
            }
        }
    }

    /// Clears the budget input, cancels any pending timer, and persists `None`.
    pub fn clear(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        self.validation.clear_pending();
        self.raw_input.set(String::new());
        self.error.set(None);
        if self.applied.peek().is_some() {
            self.applied.set(None);
        }
        if self.last_committed.peek().is_some() {
            self.last_committed.set(None);
            self.on_change.call((self.game, None));
        }
    }
}

/// Initializes a debounced [`BudgetState`] seeded from `initial` and persisted via `on_change`.
///
/// Any pending debounced edit is flushed automatically on unmount so keyboard navigation
/// (`Alt+Left`/`Alt+Right`) or game switches never drop a typed budget.
pub fn use_budget_state(
    game: Game,
    initial: Option<&str>,
    on_change: EventHandler<(Game, Option<String>)>,
) -> BudgetState {
    let initial_owned = initial.map(str::to_owned);
    let init_text = initial.unwrap_or_default().to_owned();
    let trimmed_init = init_text.trim();
    let init_committed = (!trimmed_init.is_empty()).then(|| trimmed_init.to_owned());
    let (init_applied, init_error) = match parse_budget_input(&init_text) {
        Ok(val) => (val, None),
        Err(msg) => (None, Some(msg)),
    };
    let mut raw_input = use_signal(|| init_text);
    let mut error = use_signal(|| init_error);
    let validation = use_deferred_validation();
    let mut applied = use_signal(move || init_applied);
    let mut timer = use_signal(|| Option::<Task>::None);
    let mut last_committed = use_signal(|| init_committed);
    let mut last_initial = use_signal(|| initial_owned.clone());

    use_effect(use_reactive(&initial_owned, move |next_init| {
        if *last_initial.peek() == next_init {
            return;
        }
        last_initial.set(next_init.clone());
        let is_clean = timer.peek().is_none()
            && raw_input.peek().trim() == last_committed.peek().as_deref().unwrap_or("");
        if !is_clean {
            return;
        }
        let text = next_init.unwrap_or_default();
        let trimmed = text.trim();
        let committed = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        let (next_applied, next_error) = match parse_budget_input(&text) {
            Ok(val) => (val, None),
            Err(msg) => (None, Some(msg)),
        };
        raw_input.set(text);
        error.set(next_error);
        if *applied.peek() != next_applied {
            applied.set(next_applied);
        }
        last_committed.set(committed);
    }));

    use_drop(move || {
        let pending = timer.try_write().ok().and_then(|mut guard| guard.take());
        if let Some(prev) = pending {
            prev.cancel();
            if let Ok(raw_guard) = raw_input.try_read()
                && parse_budget_input(&raw_guard).is_ok()
            {
                let trimmed = raw_guard.trim().to_owned();
                let next_str = (!trimmed.is_empty()).then_some(trimmed);
                let prev_committed = last_committed.try_read().ok().and_then(|g| g.clone());
                if prev_committed != next_str {
                    on_change.call((game, next_str));
                }
            }
        }
    });

    BudgetState {
        game,
        raw_input,
        error,
        validation,
        applied,
        timer,
        last_committed,
        on_change,
    }
}

/// Shared capital budget input well with unit cue, `Escape` revert/isolation, and blur flush.
/// Pair with [`BudgetErrorStrip`] below the toolbar
/// row so validation alerts never overlap sticky board headers.
#[component]
pub fn BudgetWell(
    id: String,
    #[props(default = "Budget".to_owned())] label: String,
    #[props(default = "div".to_owned())] unit: String,
    #[props(default = "Capital budget in Divine Orbs".to_owned())] title: String,
    mut state: BudgetState,
) -> Element {
    let err = state.error();
    let err_id = format!("{id}-err");
    rsx! {
        div { class: "relative flex items-center gap-2",
            label { r#for: "{id}", class: "label-sc", title: "{title}", "{label}" }
            div { class: "relative w-28",
                input {
                    id: "{id}",
                    r#type: "text",
                    inputmode: "decimal",
                    class: if err.is_some() {
                        "field field-error nums w-full pr-9 text-right"
                    } else {
                        "field nums w-full pr-9 text-right"
                    },
                    aria_label: "{title}",
                    aria_invalid: err.is_some().to_string(),
                    aria_describedby: if err.is_some() { Some(err_id) } else { None },
                    placeholder: "Any",
                    value: "{state.raw()}",
                    oninput: move |ev| state.handle_input(&ev.value()),
                    onblur: move |_| state.flush(),
                    onkeydown: move |ev| {
                        if ev.key() == Key::Escape && state.is_dirty() {
                            ev.prevent_default();
                            ev.stop_propagation();
                            state.revert();
                        }
                    },
                }
                span {
                    class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-xs text-muted",
                    aria_hidden: "true",
                    "{unit}"
                }
            }
        }
    }
}

/// Inline validation strip paired with [`BudgetWell`] below the toolbar row so alerts
/// expand cleanly in-flow without overlapping sticky table headers.
#[component]
pub fn BudgetErrorStrip(id: String, state: BudgetState) -> Element {
    rsx! {
        FieldErrorBanner {
            id: Some(format!("{id}-err")),
            error: state.error(),
        }
    }
}

fn is_gold_thousands_grouped(s: &str) -> bool {
    let mut parts = s.split(',');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty()
        || first.len() > 3
        || first.starts_with('0')
        || !first.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let mut groups = 0usize;
    for part in parts {
        if part.len() != 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        groups += 1;
    }
    groups >= 1
}

/// Parses an optional Gold budget input supporting thousands-grouped whole numbers
/// (`150,000`, `150_000`, `25000g`) and exact `k`/`m` decimal shorthand (`150k`, `1.15k`, `1.5m`).
///
/// # Errors
/// Returns a plain-sentence validation error if the text is non-empty and not a positive whole
/// number within `1..=1_000_000_000_000`.
pub fn parse_gold_input(raw: &str) -> Result<Option<u64>, String> {
    const ERR: &str = "Gold budget must be a positive whole number.";
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let compact = trimmed.to_ascii_lowercase().replace(['_', ' '], "");
    if compact.contains('e') {
        return Err(ERR.to_owned());
    }
    let (num_raw, mult_digits): (&str, usize) = if let Some(s) = compact.strip_suffix('k') {
        (s, 3)
    } else if let Some(s) = compact.strip_suffix('m') {
        (s, 6)
    } else if let Some(s) = compact.strip_suffix('g') {
        (s, 0)
    } else {
        (compact.as_str(), 0)
    };
    if num_raw.is_empty() {
        return Err(ERR.to_owned());
    }

    let (int_str, frac_str) = if let Some((i, f)) = num_raw.split_once('.') {
        if mult_digits == 0 || i.contains(',') || f.contains(',') || f.contains('.') {
            return Err(ERR.to_owned());
        }
        (i, f)
    } else if num_raw.contains(',') {
        if !is_gold_thousands_grouped(num_raw) {
            return Err(ERR.to_owned());
        }
        (num_raw, "")
    } else {
        (num_raw, "")
    };

    let int_digits = int_str.replace(',', "");
    if (int_digits.is_empty() && frac_str.is_empty())
        || !int_digits.bytes().all(|b| b.is_ascii_digit())
        || !frac_str.bytes().all(|b| b.is_ascii_digit())
        || frac_str.len() > mult_digits
    {
        return Err(ERR.to_owned());
    }

    let mult = 10u128.pow(u32::try_from(mult_digits).unwrap_or(0));
    let int_val: u128 = if int_digits.is_empty() {
        0
    } else {
        int_digits.parse().map_err(|_| ERR.to_owned())?
    };
    let frac_val: u128 = if frac_str.is_empty() {
        0
    } else {
        let raw_frac: u128 = frac_str.parse().map_err(|_| ERR.to_owned())?;
        let pad = 10u128.pow(u32::try_from(mult_digits - frac_str.len()).unwrap_or(0));
        raw_frac.checked_mul(pad).ok_or_else(|| ERR.to_owned())?
    };
    let total = int_val
        .checked_mul(mult)
        .and_then(|v| v.checked_add(frac_val))
        .ok_or_else(|| ERR.to_owned())?;
    if total == 0 || total > 1_000_000_000_000 {
        return Err(ERR.to_owned());
    }
    u64::try_from(total).map(Some).map_err(|_| ERR.to_owned())
}

/// Reactive state handle for a debounced, persisted toolbar [`GoldBudgetWell`].
#[derive(Clone, Copy, PartialEq)]
pub struct GoldBudgetState {
    game: Game,
    raw_input: Signal<String>,
    error: Signal<Option<String>>,
    validation: DeferredValidation,
    applied: Signal<Option<u64>>,
    timer: Signal<Option<Task>>,
    last_committed: Signal<Option<String>>,
    on_change: EventHandler<(Game, Option<String>)>,
}

impl GoldBudgetState {
    /// Returns the raw text currently shown in the input field.
    pub fn raw(&self) -> String {
        (self.raw_input)()
    }

    /// Returns the active validation error sentence once deferred validation
    /// has revealed it (after pause or blur), avoiding mid-keystroke flashing.
    pub fn error(&self) -> Option<String> {
        self.validation
            .is_revealed()
            .then(|| (self.error)())
            .flatten()
    }

    /// Returns the last valid applied gold budget, if any.
    pub fn applied(&self) -> Option<u64> {
        (self.applied)()
    }

    /// Processes a keystroke update, debouncing valid non-empty inputs and
    /// deferring validation errors on partial shorthand drafts until pause or blur.
    pub fn handle_input(&mut self, raw: &str) {
        self.raw_input.set(raw.to_owned());
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        match parse_gold_input(raw) {
            Ok(parsed) => {
                self.error.set(None);
                self.validation.clear_pending();
                let trimmed = raw.trim().to_owned();
                if parsed.is_none() {
                    if self.applied.peek().is_some() {
                        self.applied.set(None);
                    }
                    if self.last_committed.peek().is_some() {
                        self.last_committed.set(None);
                        self.on_change.call((self.game, None));
                    }
                } else {
                    let game = self.game;
                    let mut applied = self.applied;
                    let mut timer = self.timer;
                    let mut last_committed = self.last_committed;
                    let on_change = self.on_change;
                    let task = spawn(async move {
                        tokio::time::sleep(Duration::from_millis(BUDGET_DEBOUNCE_MS)).await;
                        timer.set(None);
                        if *applied.peek() != parsed {
                            applied.set(parsed);
                        }
                        let next_str = Some(trimmed);
                        if *last_committed.peek() != next_str {
                            last_committed.set(next_str.clone());
                            on_change.call((game, next_str));
                        }
                    });
                    self.timer.set(Some(task));
                }
            }
            Err(msg) => {
                self.error.set(Some(msg));
                self.validation.note_edit(true);
            }
        }
    }

    /// Flushes any pending debounced gold budget edit immediately (for example on blur)
    /// and reveals any pending invalid-draft error.
    pub fn flush(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
            let raw = self.raw_input.peek().clone();
            if let Ok(parsed) = parse_gold_input(&raw) {
                self.error.set(None);
                self.validation.clear_pending();
                if *self.applied.peek() != parsed {
                    self.applied.set(parsed);
                }
                let trimmed = raw.trim().to_owned();
                let next_str = (!trimmed.is_empty()).then_some(trimmed);
                if *self.last_committed.peek() != next_str {
                    self.last_committed.set(next_str.clone());
                    self.on_change.call((self.game, next_str));
                }
            }
        }
        if self.error.peek().is_some() {
            self.validation.reveal_now();
        }
    }

    /// Returns `true` when the draft differs from the last committed value or has a validation error.
    pub fn is_dirty(&self) -> bool {
        is_budget_draft_dirty(
            self.raw_input.peek().as_str(),
            self.last_committed.peek().as_deref(),
            self.error.peek().is_some(),
        )
    }

    /// Reverts any uncommitted or invalid edit back to the last committed value.
    pub fn revert(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        self.validation.clear_pending();
        let committed = self.last_committed.peek().clone().unwrap_or_default();
        self.raw_input.set(committed.clone());
        match parse_gold_input(&committed) {
            Ok(parsed) => {
                self.error.set(None);
                if *self.applied.peek() != parsed {
                    self.applied.set(parsed);
                }
            }
            Err(msg) => {
                self.error.set(Some(msg));
            }
        }
    }

    /// Clears the gold budget input, cancels any pending timer, and persists `None`.
    pub fn clear(&mut self) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        self.validation.clear_pending();
        self.raw_input.set(String::new());
        self.error.set(None);
        if self.applied.peek().is_some() {
            self.applied.set(None);
        }
        if self.last_committed.peek().is_some() {
            self.last_committed.set(None);
            self.on_change.call((self.game, None));
        }
    }
}

/// Initializes a debounced [`GoldBudgetState`] seeded from `initial` and persisted via `on_change`.
///
/// Any pending debounced edit is flushed automatically on game switch or unmount.
pub fn use_gold_budget_state(
    game: Game,
    initial: Option<&str>,
    on_change: EventHandler<(Game, Option<String>)>,
) -> GoldBudgetState {
    let initial_owned = initial.map(str::to_owned);
    let init_text = initial.unwrap_or_default().to_owned();
    let trimmed_init = init_text.trim();
    let init_committed = (!trimmed_init.is_empty()).then(|| trimmed_init.to_owned());
    let (init_applied, init_error) = match parse_gold_input(&init_text) {
        Ok(val) => (val, None),
        Err(msg) => (None, Some(msg)),
    };
    let mut raw_input = use_signal(|| init_text);
    let mut error = use_signal(|| init_error);
    let validation = use_deferred_validation();
    let mut applied = use_signal(move || init_applied);
    let mut timer = use_signal(|| Option::<Task>::None);
    let mut last_committed = use_signal(|| init_committed);
    let mut last_initial = use_signal(|| (game, initial_owned.clone()));

    use_effect(use_reactive(
        &(game, initial_owned),
        move |(next_game, next_init)| {
            let (prev_game, prev_init) = last_initial.peek().clone();
            if prev_game == next_game && prev_init == next_init {
                return;
            }
            last_initial.set((next_game, next_init.clone()));
            let game_changed = prev_game != next_game;
            if game_changed {
                if let Some(prev) = timer.write().take() {
                    prev.cancel();
                    let raw_prev = raw_input.peek().clone();
                    if parse_gold_input(&raw_prev).is_ok() {
                        let trimmed_prev = raw_prev.trim().to_owned();
                        let next_str = (!trimmed_prev.is_empty()).then_some(trimmed_prev);
                        if *last_committed.peek() != next_str {
                            on_change.call((prev_game, next_str));
                        }
                    }
                }
            } else {
                let is_clean = timer.peek().is_none()
                    && raw_input.peek().trim() == last_committed.peek().as_deref().unwrap_or("");
                if !is_clean {
                    return;
                }
            }
            let text = next_init.unwrap_or_default();
            let trimmed = text.trim();
            let committed = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            let (next_applied, next_error) = match parse_gold_input(&text) {
                Ok(val) => (val, None),
                Err(msg) => (None, Some(msg)),
            };
            raw_input.set(text);
            error.set(next_error);
            if *applied.peek() != next_applied {
                applied.set(next_applied);
            }
            last_committed.set(committed);
        },
    ));

    use_drop(move || {
        let pending = timer.try_write().ok().and_then(|mut guard| guard.take());
        if let Some(prev) = pending {
            prev.cancel();
            if let Ok(raw_guard) = raw_input.try_read()
                && parse_gold_input(&raw_guard).is_ok()
            {
                let trimmed = raw_guard.trim().to_owned();
                let next_str = (!trimmed.is_empty()).then_some(trimmed);
                let prev_committed = last_committed.try_read().ok().and_then(|g| g.clone());
                if prev_committed != next_str {
                    let target_game = last_initial.try_read().map_or(game, |g| g.0);
                    on_change.call((target_game, next_str));
                }
            }
        }
    });

    GoldBudgetState {
        game,
        raw_input,
        error,
        validation,
        applied,
        timer,
        last_committed,
        on_change,
    }
}

/// Shared Currency Exchange gold budget input well with `g` unit cue, `150k`/`1.5m` shorthand,
/// `Escape` revert/isolation, and blur flush. Pair with [`GoldBudgetErrorStrip`] below the toolbar.
#[component]
pub fn GoldBudgetWell(
    id: String,
    #[props(default = "Gold".to_owned())] label: String,
    #[props(default = "Currency Exchange gold budget (supports 150k shorthand)".to_owned())]
    title: String,
    mut state: GoldBudgetState,
) -> Element {
    let err = state.error();
    let err_id = format!("{id}-err");
    rsx! {
        div { class: "relative flex items-center gap-2",
            label { r#for: "{id}", class: "label-sc", title: "{title}", "{label}" }
            div { class: "relative w-28",
                input {
                    id: "{id}",
                    r#type: "text",
                    inputmode: "text",
                    class: if err.is_some() {
                        "field field-error nums w-full pr-7 text-right"
                    } else {
                        "field nums w-full pr-7 text-right"
                    },
                    aria_label: "{title}",
                    aria_invalid: err.is_some().to_string(),
                    aria_describedby: if err.is_some() { Some(err_id) } else { None },
                    placeholder: "Any",
                    value: "{state.raw()}",
                    oninput: move |ev| state.handle_input(&ev.value()),
                    onblur: move |_| state.flush(),
                    onkeydown: move |ev| {
                        if ev.key() == Key::Escape && state.is_dirty() {
                            ev.prevent_default();
                            ev.stop_propagation();
                            state.revert();
                        }
                    },
                }
                span {
                    class: "pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-xs text-muted",
                    aria_hidden: "true",
                    "g"
                }
            }
        }
    }
}

/// Inline validation strip paired with [`GoldBudgetWell`] below the toolbar row.
#[component]
pub fn GoldBudgetErrorStrip(id: String, state: GoldBudgetState) -> Element {
    rsx! {
        FieldErrorBanner {
            id: Some(format!("{id}-err")),
            error: state.error(),
        }
    }
}

/// Default debounce delay (`ms`) for board search inputs and regex thresholds.
pub const SEARCH_DEBOUNCE_MS: u64 = 135;

/// Immediate draft + debounced committed query state for board toolbars and filters.
///
/// Bind [`Self::draft`] to `<input value>` so typing stays instantaneous while
/// memoized filtering/sorting subscribes to [`Self::committed`]. Clearing or
/// deleting to empty commits immediately with zero lag.
#[derive(Clone, Copy, PartialEq)]
pub struct DebouncedQuery {
    /// Immediate keystroke value bound to `<input>`.
    pub draft: Signal<String>,
    /// Debounced committed query read by memoized filter/sort/regex pipelines.
    pub committed: Signal<String>,
    timer: Signal<Option<Task>>,
    delay_ms: u64,
}

impl DebouncedQuery {
    /// Current immediate input value (subscribes caller to `draft`).
    pub fn draft_value(&self) -> String {
        (self.draft)()
    }

    /// Current committed value (subscribes caller to `committed`).
    pub fn committed_value(&self) -> String {
        (self.committed)()
    }

    /// Updates `draft` immediately and schedules `committed` after `delay_ms`
    /// (committing immediately when `value` is empty).
    pub fn set(&mut self, value: String) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        self.draft.set(value.clone());
        if value.is_empty() {
            if !self.committed.peek().is_empty() {
                self.committed.set(String::new());
            }
            return;
        }
        let delay = self.delay_ms;
        let mut committed = self.committed;
        let mut timer = self.timer;
        let task = spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            timer.set(None);
            if *committed.peek() != value {
                committed.set(value);
            }
        });
        self.timer.set(Some(task));
    }

    /// Updates both `draft` and `committed` immediately (used for programmatic
    /// presets, Clear buttons, and restored view state).
    pub fn set_immediate(&mut self, value: String) {
        if let Some(prev) = self.timer.write().take() {
            prev.cancel();
        }
        if *self.draft.peek() != value {
            self.draft.set(value.clone());
        }
        if *self.committed.peek() != value {
            self.committed.set(value);
        }
    }

    /// Clears both `draft` and `committed` immediately.
    pub fn clear(&mut self) {
        self.set_immediate(String::new());
    }
}

/// Initializes a [`DebouncedQuery`] with an initial value and debounce delay.
pub fn use_debounced_query(initial: impl FnOnce() -> String, delay_ms: u64) -> DebouncedQuery {
    let draft = use_signal(initial);
    let committed = use_signal(|| draft.peek().clone());
    let mut timer = use_signal(|| Option::<Task>::None);
    use_drop(move || {
        if let Ok(mut guard) = timer.try_write()
            && let Some(task) = guard.take()
        {
            task.cancel();
        }
    });
    DebouncedQuery {
        draft,
        committed,
        timer,
        delay_ms,
    }
}

/// Quiet matte 26x26 close button with a uniform `12px` close glyph.
#[component]
pub fn CloseButton(
    #[props(default = "Close".to_owned())] aria_label: String,
    #[props(default = Some("Close (Esc)".to_owned()))] title: Option<String>,
    #[props(default = false)] disabled: bool,
    #[props(default = String::new())] class: String,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    let btn_cls = if class.is_empty() {
        "btn-close-quiet".to_owned()
    } else {
        format!("btn-close-quiet {class}")
    };
    rsx! {
        button {
            r#type: "button",
            disabled,
            class: "{btn_cls}",
            aria_label: "{aria_label}",
            title: title.as_deref(),
            onclick: move |ev| onclick.call(ev),
            Glyph { kind: GlyphKind::Close, size: 12 }
        }
    }
}

/// Shared board search input with `Escape` isolation (clears non-empty query
/// while preserving focus, and bubbles cleanly when empty) plus focus restoration on Clear.
#[component]
pub fn BoardSearchInput(
    id: String,
    value: String,
    placeholder: String,
    aria_label: String,
    #[props(default = false)] compact: bool,
    #[props(default = true)] board_search: bool,
    #[props(default = String::new())] container_class: String,
    oninput: EventHandler<String>,
    onclear: EventHandler<()>,
) -> Element {
    let val_for_key = value.clone();
    let id_for_clear = id.clone();
    let wrap_cls = if container_class.is_empty() {
        "relative min-w-52 flex-1 max-w-sm".to_owned()
    } else {
        format!("relative {container_class}")
    };
    let input_cls = if compact {
        "field field-sm w-full pl-8 pr-7"
    } else {
        "field w-full pl-9 pr-8"
    };
    let icon_left_cls = if compact {
        "pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-faint"
    } else {
        "pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-faint"
    };
    let icon_size = if compact { 12 } else { 14 };
    rsx! {
        div { class: "{wrap_cls}",
            span { class: "{icon_left_cls}",
                Glyph { kind: GlyphKind::Search, size: icon_size }
            }
            input {
                id: "{id}",
                r#type: "search",
                "data-board-search": board_search.then_some("true"),
                class: "{input_cls}",
                placeholder: "{placeholder}",
                aria_label: "{aria_label}",
                value: "{value}",
                oninput: move |ev| oninput.call(ev.value()),
                onkeydown: move |ev| {
                    if ev.key() == Key::Escape && !val_for_key.is_empty() {
                        ev.prevent_default();
                        ev.stop_propagation();
                        onclear.call(());
                    }
                },
            }
            if !value.is_empty() {
                CloseButton {
                    aria_label: "Clear search".to_owned(),
                    title: Some("Clear search".to_owned()),
                    class: if compact {
                        "absolute top-1/2 right-1 h-6 w-6 -translate-y-1/2".to_owned()
                    } else {
                        "absolute top-1/2 right-1 -translate-y-1/2".to_owned()
                    },
                    onclick: move |_| {
                        onclear.call(());
                        let id_json = serde_json::to_string(&id_for_clear)
                            .unwrap_or_else(|_| "\"\"".to_owned());
                        let _ = dioxus::document::eval(&format!(
                            "document.getElementById({id_json})?.focus();"
                        ));
                    },
                }
            }
        }
    }
}

/// Shared board error empty state with `"Retry"` and `"Settings"` recovery buttons.
#[component]
pub fn BoardErrorState(
    title: String,
    error: String,
    on_retry: EventHandler<()>,
    on_open_settings: EventHandler<()>,
) -> Element {
    rsx! {
        EmptyState {
            title,
            note: Some(error),
            button {
                r#type: "button",
                class: "btn-bronze",
                onclick: move |_| on_retry.call(()),
                "Retry"
            }
            button {
                r#type: "button",
                class: "btn-ghost",
                onclick: move |_| on_open_settings.call(()),
                "Open Settings"
            }
        }
    }
}

/// Sort direction for bidirectional interactive table column headers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortDir {
    /// Highest values first (default for numeric profit/volume columns).
    #[default]
    Desc,
    /// Lowest values first (default for alphabetical text columns).
    Asc,
}

impl SortDir {
    /// Toggles between descending and ascending sort directions.
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Desc => Self::Asc,
            Self::Asc => Self::Desc,
        }
    }

    /// WAI-ARIA `aria-sort` attribute value for the active column header.
    #[must_use]
    pub const fn aria_sort(self) -> &'static str {
        match self {
            Self::Desc => "descending",
            Self::Asc => "ascending",
        }
    }

    /// Applies this sort direction to an ascending [`std::cmp::Ordering`].
    #[must_use]
    pub const fn apply(self, asc_ord: std::cmp::Ordering) -> std::cmp::Ordering {
        match self {
            Self::Asc => asc_ord,
            Self::Desc => asc_ord.reverse(),
        }
    }
}

/// Computes the next `(column, direction)` state when a user clicks a sortable header.
///
/// Clicking the active column flips its direction; clicking an inactive column switches
/// to that column with its `default_dir`.
#[must_use]
pub fn next_sort_state<T: Copy + PartialEq>(
    current_col: T,
    current_dir: SortDir,
    clicked: T,
    default_dir: SortDir,
) -> (T, SortDir) {
    if current_col == clicked {
        (clicked, current_dir.toggle())
    } else {
        (clicked, default_dir)
    }
}

/// Compares two `f64` values according to `dir`, always keeping `NaN` last
/// regardless of sort direction and treating `-0.0` equal to `+0.0`.
#[must_use]
pub fn cmp_f64(a: f64, b: f64, dir: SortDir) -> std::cmp::Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => {
            let lhs = if a == 0.0 { 0.0 } else { a };
            let rhs = if b == 0.0 { 0.0 } else { b };
            dir.apply(lhs.total_cmp(&rhs))
        }
    }
}

/// Compares two optional `f64` values according to `dir`, always keeping `None`
/// and `Some(NaN)` last.
#[must_use]
pub fn cmp_opt_f64(a: Option<f64>, b: Option<f64>, dir: SortDir) -> std::cmp::Ordering {
    let norm = |v: Option<f64>| v.filter(|x| !x.is_nan());
    match (norm(a), norm(b)) {
        (Some(x), Some(y)) => cmp_f64(x, y, dir),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// Compares two `u64` values according to `dir`.
#[must_use]
pub fn cmp_u64(a: u64, b: u64, dir: SortDir) -> std::cmp::Ordering {
    dir.apply(a.cmp(&b))
}

/// Compares two optional `u64` values according to `dir`, always keeping `None` last.
#[must_use]
pub fn cmp_opt_u64(a: Option<u64>, b: Option<u64>, dir: SortDir) -> std::cmp::Ordering {
    match (a, b) {
        (Some(x), Some(y)) => cmp_u64(x, y, dir),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// Compares two strings case-insensitively according to `dir` (ASCII-folded with exact tie-break).
#[must_use]
pub fn cmp_str_ci(a: &str, b: &str, dir: SortDir) -> std::cmp::Ordering {
    let ord = a
        .to_ascii_lowercase()
        .cmp(&b.to_ascii_lowercase())
        .then_with(|| a.cmp(b));
    dir.apply(ord)
}

/// Keyboard-reachable bidirectional sortable table column header wrapping its label
/// in a single full-height `<button class="sort-head">` with an idle dual-arrow
/// affordance when inactive and an integrated hover/focus WCAG 1.4.13 popover when tipped.
#[component]
pub fn SortableColHead(
    label: String,
    active: bool,
    #[props(default = SortDir::Desc)] sort_dir: SortDir,
    #[props(default = true)] align_right: bool,
    #[props(default = false)] detail_col: bool,
    #[props(default = None)] tip: Option<String>,
    onclick: EventHandler<()>,
) -> Element {
    let has_tip = tip.is_some();
    let (mut ctrl, btn_id, tip_id) = use_tip_popover("poe-sort", has_tip);
    let btn_id_mount = btn_id.clone();
    let tip_id_mount = tip_id.clone();
    let is_open = ctrl.is_open;
    let phase = ctrl.phase;
    let mounted = ctrl.mounted;
    let exiting = ctrl.exiting;

    let th_cls = match (detail_col, align_right) {
        (true, true) => "board-detail text-right",
        (true, false) => "board-detail",
        (false, true) => "text-right",
        (false, false) => "",
    };
    let btn_cls = if align_right {
        "sort-head justify-end"
    } else {
        "sort-head justify-start"
    };

    rsx! {
        th {
            scope: "col",
            class: "{th_cls}",
            aria_sort: if active { Some(sort_dir.aria_sort()) } else { None },
            onmouseenter: move |_| {
                if has_tip {
                    ctrl.on_pointer_enter();
                }
            },
            onmouseleave: move |_| {
                if has_tip {
                    ctrl.on_pointer_leave();
                }
            },
            button {
                id: "{btn_id}",
                r#type: "button",
                class: "{btn_cls}",
                aria_pressed: active.to_string(),
                aria_describedby: if is_open { Some(tip_id.as_str()) } else { None },
                onmousedown: move |_| {
                    if has_tip {
                        ctrl.on_pointer_down();
                    }
                },
                onfocus: move |_| {
                    if has_tip {
                        ctrl.on_focus();
                    }
                },
                onblur: move |_| {
                    if has_tip {
                        ctrl.on_blur();
                    }
                },
                onkeydown: move |ev| {
                    if has_tip && ev.key() == Key::Escape && ctrl.on_local_escape() {
                        ev.prevent_default();
                        ev.stop_propagation();
                    }
                },
                onclick: move |_| onclick.call(()),
                span { "{label}" }
                if has_tip {
                    Glyph {
                        kind: GlyphKind::Info,
                        size: 11,
                        class: "text-faint opacity-75".to_owned(),
                    }
                }
                if active {
                    Glyph {
                        kind: GlyphKind::SortDown,
                        size: 12,
                        class: "sort-caret".to_owned(),
                    }
                } else {
                    Glyph {
                        kind: GlyphKind::SortIdle,
                        size: 12,
                        class: "sort-idle".to_owned(),
                    }
                }
            }
            if mounted && let Some(ref detail) = tip {
                span {
                    id: "{tip_id}",
                    role: if exiting { None } else { Some("tooltip") },
                    popover: "manual",
                    class: "tip-popover",
                    "data-state": phase.data_state(),
                    aria_hidden: if exiting { Some("true") } else { None },
                    style: "visibility: hidden; top: 0; left: 0;",
                    onmounted: move |_| mount_tip_popover(&btn_id_mount, &tip_id_mount),
                    "{detail}"
                }
            }
        }
    }
}

/// Stacked `Copy` -> stroke-drawn `Check` confirmation glyph kept mounted in a
/// single grid cell so copying triggers a crisp SVG checkmark draw with zero layout shift.
#[component]
pub fn CopyStateGlyph(
    copied: bool,
    #[props(default = 12)] size: u32,
    #[props(default = String::new())] copy_class: String,
    #[props(default = String::new())] check_class: String,
) -> Element {
    let idle_cls = if copy_class.is_empty() {
        "copy-glyph-idle".to_owned()
    } else {
        format!("copy-glyph-idle {copy_class}")
    };
    let done_cls = if check_class.is_empty() {
        "copy-glyph-check".to_owned()
    } else {
        format!("copy-glyph-check {check_class}")
    };
    rsx! {
        span {
            class: "copy-glyph-stack",
            "data-copied": copied.to_string(),
            "aria-hidden": "true",
            Glyph { kind: GlyphKind::Copy, size, class: idle_cls }
            Glyph { kind: GlyphKind::Check, size, class: done_cls }
        }
    }
}

/// Recessed knob switch.
#[component]
pub fn SwitchToggle(
    label: String,
    checked: bool,
    #[props(default = false)] disabled: bool,
    #[props(default = None)] id: Option<String>,
    #[props(default = None)] title: Option<String>,
    #[props(default = None)] aria_label: Option<String>,
    #[props(default = None)] aria_controls: Option<String>,
    onchange: EventHandler<bool>,
) -> Element {
    rsx! {
        button {
            id: id.as_deref(),
            r#type: "button",
            role: "switch",
            disabled,
            aria_checked: checked.to_string(),
            aria_disabled: disabled.then_some("true"),
            aria_label: aria_label.as_deref(),
            aria_controls: aria_controls.as_deref(),
            title: title.as_deref(),
            class: "switch-track",
            onclick: move |_| {
                if !disabled {
                    onchange.call(!checked);
                }
            },
            span {
                class: "switch-knob",
                "data-checked": checked.to_string(),
                Glyph {
                    kind: GlyphKind::Check,
                    size: 12,
                    class: "check-glyph".to_owned(),
                }
            }
            if !label.is_empty() {
                span { class: "label-sc text-body", "{label}" }
            }
        }
    }
}

/// Moves keyboard focus to the DOM element with `id` and scrolls it into view if needed.
pub fn focus_dom_field(id: &str) {
    let id_json = serde_json::to_string(id).unwrap_or_else(|_| "\"\"".to_owned());
    let _ = dioxus::document::eval(&format!(
        "var el = document.getElementById({id_json}); if (el) {{ el.focus(); el.scrollIntoView({{ block: 'nearest' }}); }}"
    ));
}

/// Shared checkbox primitive (`role="checkbox"`, 24x24px fine / 44x44px coarse target).
#[component]
pub fn Checkbox(
    #[props(default = String::new())] label: String,
    checked: bool,
    #[props(default = false)] disabled: bool,
    #[props(default = None)] id: Option<String>,
    #[props(default = None)] aria_label: Option<String>,
    #[props(default = None)] title: Option<String>,
    onchange: EventHandler<bool>,
) -> Element {
    let box_btn = rsx! {
        button {
            id: id.as_deref(),
            r#type: "button",
            role: "checkbox",
            disabled,
            aria_checked: checked.to_string(),
            aria_label: aria_label.as_deref().or_else(|| (!label.is_empty()).then_some(label.as_str())),
            title: title.as_deref(),
            class: "notif-check",
            onclick: move |_| {
                if !disabled {
                    onchange.call(!checked);
                }
            },
            Glyph {
                kind: GlyphKind::Check,
                size: 11,
                class: "check-glyph".to_owned(),
            }
        }
    };

    if label.is_empty() {
        box_btn
    } else {
        let label_cls = if disabled {
            "inline-flex cursor-not-allowed items-center gap-2 text-xs text-muted select-none"
        } else {
            "inline-flex cursor-pointer items-center gap-2 text-xs text-body select-none"
        };
        rsx! {
            label { class: "{label_cls}",
                {box_btn}
                span { "{label}" }
            }
        }
    }
}

/// Seven-row bare skeleton table shown while a board loads.
#[component]
pub fn SkeletonBoard() -> Element {
    let name_widths = ["w-48", "w-64", "w-40", "w-56", "w-44", "w-60", "w-52"];

    rsx! {
        div { class: "board-card min-h-0 flex-1", aria_busy: "true", aria_label: "Loading board",
            table { class: "board-static",
                thead {
                    tr {
                        th { div { class: "skeleton-bar w-20" } }
                        th { div { class: "skeleton-bar ml-auto w-12" } }
                        th { div { class: "skeleton-bar ml-auto w-12" } }
                        th { class: "board-detail", div { class: "skeleton-bar ml-auto w-14" } }
                        th { div { class: "skeleton-bar ml-auto w-14" } }
                    }
                }
                tbody {
                    for width in name_widths {
                        tr {
                            td { div { class: "skeleton-bar {width}" } }
                            td { div { class: "skeleton-bar ml-auto w-14" } }
                            td { div { class: "skeleton-bar ml-auto w-14" } }
                            td { class: "board-detail", div { class: "skeleton-bar ml-auto w-12" } }
                            td { div { class: "skeleton-bar ml-auto w-16" } }
                        }
                    }
                }
            }
        }
    }
}

/// Centered empty state with subtle quatrefoil emboss and actionable recovery buttons.
#[component]
pub fn EmptyState(
    title: String,
    #[props(default = None)] note: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        div { class: "board-card board-enter relative flex min-h-0 flex-1 flex-col items-center justify-center gap-3 px-6 py-12 text-center",
            svg {
                width: "96",
                height: "96",
                view_box: "0 0 96 96",
                fill: "none",
                class: "pointer-events-none absolute opacity-[0.04] text-bronze",
                "aria-hidden": "true",
                path {
                    d: "M48 6 C58 26 70 38 90 48 C70 58 58 70 48 90 C38 70 26 58 6 48 C26 38 38 26 48 6 Z",
                    stroke: "currentColor",
                    stroke_width: "2",
                }
                circle { cx: "48", cy: "48", r: "14", stroke: "currentColor", stroke_width: "2" }
            }
            h2 { class: "relative title-pane", "{title}" }
            if let Some(detail) = note {
                p { class: "font-body relative max-w-md text-sm text-muted", "{detail}" }
            }
            div { class: "relative mt-2 flex flex-wrap items-center justify-center gap-2",
                {children}
            }
        }
    }
}

/// One top-level stat pair shown in a detail window's elevated header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowStat {
    /// Operational uppercase label in warm neutral stone.
    pub label: String,
    /// Concise value text.
    pub value: String,
}

fn is_numeric_stat(value: &str) -> bool {
    value
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || matches!(c, '+' | '−' | '-' | '<' | '~'))
}

/// App-wide docked [`DetailPane`] dismissal coordination provided once from `App`
/// so global `Escape` and history back-steps run the pane's exit animation before
/// the hosting view clears its selection.
#[derive(Clone, Copy)]
pub struct DetailPaneDismissSignals {
    /// Number of currently active (non-exiting) self-closing [`DetailPane`] instances.
    pub open_count: Signal<usize>,
    /// Monotonic sequence incremented to request an animated exit on open [`DetailPane`]s.
    pub dismiss_seq: Signal<u64>,
}

/// Focus and modal-guard synchronization action computed for [`DetailPaneShell`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailPaneFocusAction {
    /// No focus or modal-guard mutation required.
    None,
    /// Release the modal focus guard and restore previously saved focus immediately on exit.
    ReleaseAndRestore,
    /// Focus the pane (on rapid close-then-reopen or row swap) and synchronize modal guard.
    FocusAndSyncGuard {
        /// Whether the narrow-viewport modal `Tab` guard should be active.
        modal_guard: bool,
    },
    /// Synchronize the narrow-viewport modal `Tab` guard when crossing the breakpoint while open.
    SyncGuardOnly {
        /// Whether the narrow-viewport modal `Tab` guard should be active.
        modal_guard: bool,
        /// Also move focus into the pane when transitioning from docked pane to modal sheet.
        capture_focus: bool,
    },
}

/// Presentation mode of [`DetailPaneShell`] across the `1120px` responsive breakpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailPaneLayout {
    /// Docked side pane (`>= 1120px`, no modal `Tab` trap).
    Docked,
    /// Modal bottom sheet (`< 1120px`, requires document-level `Tab` trap).
    ModalSheet,
}

impl DetailPaneLayout {
    /// Maps the reactive narrow-sheet flag into a typed [`DetailPaneLayout`].
    pub const fn from_narrow_sheet(is_narrow_sheet: bool) -> Self {
        if is_narrow_sheet {
            Self::ModalSheet
        } else {
            Self::Docked
        }
    }

    /// Returns `true` when rendered as a modal bottom sheet.
    pub const fn is_modal(self) -> bool {
        matches!(self, Self::ModalSheet)
    }
}

/// Snapshot of previous and current [`DetailPaneShell`] lifecycle state used by
/// [`resolve_detail_pane_focus_action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailPaneFocusTransition {
    /// Previous presence phase.
    pub prev_phase: PresencePhase,
    /// Current presence phase.
    pub cur_phase: PresencePhase,
    /// Previous layout mode across the `1120px` breakpoint.
    pub prev_layout: DetailPaneLayout,
    /// Current layout mode across the `1120px` breakpoint.
    pub cur_layout: DetailPaneLayout,
    /// Whether `swap_seq` advanced on this update.
    pub swap_changed: bool,
    /// Whether the modal `Tab` guard is currently registered.
    pub guard_active: bool,
}

/// Pure transition resolver for [`DetailPaneShell`] focus restoration, modal guard
/// activation/deactivation, row swaps, and interrupted close-then-reopen cycles.
pub const fn resolve_detail_pane_focus_action(
    state: DetailPaneFocusTransition,
) -> DetailPaneFocusAction {
    let was_exiting = state.prev_phase.is_exiting();
    let exiting_now = state.cur_phase.is_exiting();
    let was_modal = state.prev_layout.is_modal();
    let modal_now = state.cur_layout.is_modal();
    if exiting_now {
        if !was_exiting || state.guard_active {
            DetailPaneFocusAction::ReleaseAndRestore
        } else {
            DetailPaneFocusAction::None
        }
    } else if was_exiting || state.swap_changed {
        DetailPaneFocusAction::FocusAndSyncGuard {
            modal_guard: modal_now,
        }
    } else if modal_now != was_modal || (modal_now && !state.guard_active) {
        DetailPaneFocusAction::SyncGuardOnly {
            modal_guard: modal_now,
            capture_focus: modal_now && !was_modal,
        }
    } else {
        DetailPaneFocusAction::None
    }
}

fn is_structural_stat_label(label: &str) -> bool {
    let lower = label.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "venue"
            | "kind"
            | "family"
            | "method"
            | "pool"
            | "base"
            | "edition"
            | "category"
            | "area level"
            | "slots"
            | "legs"
            | "from"
            | "to"
            | "steps"
            | "stack"
            | "level"
            | "quality"
            | "sockets"
            | "links"
            | "depth"
            | "tier"
            | "ilvl"
    )
}

/// Returns `true` when `stat` represents stable row identity metadata (such as
/// `Venue`, `Kind`, `Steps`, `Family`, or `Base`) rather than a volatile
/// SSE-refreshed or recomputed metric (such as `Updated`, `24h Vol`, `Optimal`,
/// or `Best Route`).
pub fn is_structural_window_stat(stat: &WindowStat) -> bool {
    let val = stat.value.trim();
    if val.is_empty() || val == "—" {
        return false;
    }
    is_structural_stat_label(&stat.label)
}

/// Computes a stable row-swap identity key for [`DetailPane`] so switching
/// between two distinct rows that share a title still triggers a keyed swap
/// transition, while volatile SSE stat updates on the same row do not.
pub fn detail_pane_swap_identity(
    swap_key: Option<&str>,
    title: &str,
    stats: &[WindowStat],
) -> String {
    if let Some(explicit) = swap_key.map(str::trim).filter(|k| !k.is_empty()) {
        return format!("k:{explicit}");
    }
    let mut identity = format!("t:{title}");
    for stat in stats {
        if is_structural_window_stat(stat) {
            identity.push('\x1f');
            identity.push_str(stat.label.trim());
            identity.push('=');
            identity.push_str(stat.value.trim());
        }
    }
    identity
}

/// Shared docked-pane (`>= 1120px`) / modal bottom-sheet (`< 1120px`) shell
/// used by both [`DetailPane`] and `WorkbenchInspector` so geometry, scrims,
/// exit animations, modal focus traps, and focus restoration stay unified.
#[component]
pub fn DetailPaneShell(
    aria_label: String,
    #[props(default = String::new())] shell_key: String,
    #[props(default = 0)] swap_seq: u64,
    #[props(default = PresencePhase::Entered)] phase: PresencePhase,
    onclose: EventHandler<()>,
    children: Element,
) -> Element {
    let uid = use_hook(next_modal_uid);
    let pane_id = format!("poe-detail-pane-{uid}");
    let focus_slot = format!("detail-pane-{uid}");
    let viewport = try_use_context::<ViewportSignals>();
    let is_modal = viewport.is_some_and(|v| (v.is_narrow_sheet)());
    let cur_layout = DetailPaneLayout::from_narrow_sheet(is_modal);
    let exiting = phase.is_exiting();
    let state_attr = phase.data_state();
    let mut prev_layout = use_signal(|| cur_layout);
    let mut prev_phase = use_signal(|| phase);
    let mut guard_active = use_signal(|| false);
    let mut focus_captured = use_signal(|| false);
    let mut last_swap = use_signal(|| swap_seq);
    let mut exiting_sig = use_signal(|| exiting);
    if *exiting_sig.peek() != exiting {
        exiting_sig.set(exiting);
    }

    let effect_id = pane_id.clone();
    let effect_slot = focus_slot.clone();
    use_effect(use_reactive(
        &(phase, cur_layout, swap_seq),
        move |(cur_phase, layout_now, cur_swap)| {
            let old_phase = *prev_phase.peek();
            let old_layout = *prev_layout.peek();
            let swap_changed = cur_swap != *last_swap.peek();
            let cur_guard = *guard_active.peek();

            prev_phase.set(cur_phase);
            prev_layout.set(layout_now);
            if swap_changed {
                last_swap.set(cur_swap);
            }

            match resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: old_phase,
                cur_phase,
                prev_layout: old_layout,
                cur_layout: layout_now,
                swap_changed,
                guard_active: cur_guard,
            }) {
                DetailPaneFocusAction::None => {}
                DetailPaneFocusAction::ReleaseAndRestore => {
                    deactivate_modal_focus_guard(&effect_id);
                    guard_active.set(false);
                    if *focus_captured.peek() {
                        focus_captured.set(false);
                        restore_focus_slot(&effect_slot, &effect_id);
                    }
                }
                DetailPaneFocusAction::FocusAndSyncGuard { modal_guard } => {
                    capture_focus_and_focus_container(&effect_slot, &effect_id);
                    focus_captured.set(true);
                    if modal_guard {
                        activate_modal_focus_guard(&effect_id);
                        guard_active.set(true);
                    } else if cur_guard {
                        deactivate_modal_focus_guard(&effect_id);
                        guard_active.set(false);
                    }
                }
                DetailPaneFocusAction::SyncGuardOnly {
                    modal_guard,
                    capture_focus,
                } => {
                    if modal_guard {
                        if capture_focus {
                            capture_focus_and_focus_container(&effect_slot, &effect_id);
                            focus_captured.set(true);
                        }
                        activate_modal_focus_guard(&effect_id);
                        guard_active.set(true);
                    } else {
                        deactivate_modal_focus_guard(&effect_id);
                        guard_active.set(false);
                    }
                }
            }
        },
    ));

    let drop_slot = focus_slot.clone();
    let drop_id = pane_id.clone();
    use_drop(move || {
        deactivate_modal_focus_guard(&drop_id);
        if *focus_captured.peek() {
            restore_focus_slot(&drop_slot, &drop_id);
        }
    });

    let mount_slot = focus_slot;
    let mount_id = pane_id.clone();
    rsx! {
        div { key: "{shell_key}", class: "contents",
            div {
                class: "scrim-backdrop fixed inset-0 z-[var(--z-scrim)] min-[1120px]:hidden",
                "data-state": "{state_attr}",
                aria_hidden: if exiting { Some("true") } else { None },
                onclick: move |_| {
                    if !*exiting_sig.peek() {
                        onclose.call(());
                    }
                },
            }
            aside {
                id: "{pane_id}",
                "data-state": "{state_attr}",
                class: "pane-enter detail-pane-docked fixed inset-x-0 bottom-0 z-[var(--z-drawer)] flex max-h-[85dvh] w-full shrink-0 flex-col overflow-hidden rounded-t-[14px] focus:outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus min-[1120px]:static min-[1120px]:z-auto min-[1120px]:h-full min-[1120px]:max-h-none min-[1120px]:w-[390px] min-[1120px]:rounded-none xl:w-[480px]",
                role: if exiting { None } else if is_modal { Some("dialog") } else { Some("region") },
                aria_modal: if !exiting && is_modal { Some("true") } else { None },
                aria_hidden: if exiting { Some("true") } else { None },
                "inert": exiting.then_some(""),
                aria_label: "{aria_label}",
                tabindex: if exiting { None } else { Some("-1") },
                onmounted: move |_| {
                    if !*exiting_sig.peek() {
                        capture_focus_and_focus_container(&mount_slot, &mount_id);
                        focus_captured.set(true);
                    }
                },
                {children}
            }
        }
    }
}

/// Docked detail pane (`>= 1120px`) / modal bottom sheet (`< 1120px`) for an open row.
///
/// When `phase` is provided (from a parent [`use_presence_value`] call), parent-initiated
/// closures animate cleanly over [`DEFAULT_EXIT_MS`] and close controls delegate immediately
/// to `onclose` instead of running a second internal exit timer.
#[component]
pub fn DetailPane(
    title: String,
    #[props(default = None)] swap_key: Option<String>,
    #[props(default = None)] phase: Option<PresencePhase>,
    stats: Vec<WindowStat>,
    onclose: EventHandler<()>,
    children: Element,
) -> Element {
    let external_phase = phase;
    let shell_uid = use_hook(next_modal_uid);
    let swap_id = detail_pane_swap_identity(swap_key.as_deref(), &title, &stats);
    let mut prev_swap_id = use_signal(|| swap_id.clone());
    let mut swap_seq = use_signal(|| 0u64);
    let mut local_closing = use_signal(|| false);
    let mut close_dispatched = use_signal(|| false);
    let mut external_dismiss_pending = use_signal(|| false);
    let mut counted_open = use_signal(|| false);
    let dismiss_ctx = try_use_context::<DetailPaneDismissSignals>();
    let mut last_dismiss_seq = use_signal(move || dismiss_ctx.map_or(0, |c| *c.dismiss_seq.peek()));

    let internal_phase = use_presence(!local_closing(), DEFAULT_EXIT_MS);
    let phase = external_phase.unwrap_or(internal_phase);

    // Respond to app-wide animated Escape / history dismiss requests.
    if let Some(ctx) = dismiss_ctx {
        let cur_seq = (ctx.dismiss_seq)();
        if cur_seq != *last_dismiss_seq.peek() {
            last_dismiss_seq.set(cur_seq);
            if external_phase.is_some() {
                if !phase.is_exiting() {
                    external_dismiss_pending.set(true);
                }
            } else if !*local_closing.peek() {
                local_closing.set(true);
            }
        }
    }

    use_effect(use_reactive(&external_dismiss_pending(), move |pending| {
        if pending {
            external_dismiss_pending.set(false);
            onclose.call(());
        }
    }));

    // Swapping to a distinct row (including two rows sharing a title) interrupts any
    // in-flight close animation and runs a crisp inner crossfade.
    if *prev_swap_id.peek() != swap_id {
        prev_swap_id.set(swap_id);
        if external_phase.is_none() && *local_closing.peek() {
            local_closing.set(false);
            close_dispatched.set(false);
        }
        if !phase.is_exiting() {
            let next = swap_seq.peek().wrapping_add(1);
            swap_seq.set(next);
        }
    }

    // Keep global open_count incremented until unmount so a second Escape or
    // history dismiss during the exit animation hits the idempotent branch
    // instead of cutting off the close transition via close_detail_seq.
    use_effect(use_reactive(&phase, move |cur_phase| {
        let now_open = cur_phase.is_mounted();
        let was_open = *counted_open.peek();
        if now_open != was_open {
            counted_open.set(now_open);
            if let Some(mut ctx) = dismiss_ctx {
                let cur = *ctx.open_count.peek();
                if now_open {
                    ctx.open_count.set(cur.saturating_add(1));
                } else {
                    ctx.open_count.set(cur.saturating_sub(1));
                }
            }
        }
    }));

    use_drop(move || {
        if *counted_open.peek()
            && let Some(mut ctx) = dismiss_ctx
        {
            let cur = *ctx.open_count.peek();
            ctx.open_count.set(cur.saturating_sub(1));
        }
    });

    // Notify parent view to clear selection once the internal exit animation finishes
    // (unmanaged legacy callers without external `phase`).
    let is_external = external_phase.is_some();
    use_effect(use_reactive(
        &(phase, local_closing(), is_external),
        move |(cur_phase, is_closing, ext)| {
            if !ext
                && cur_phase == PresencePhase::Unmounted
                && is_closing
                && !*close_dispatched.peek()
            {
                close_dispatched.set(true);
                onclose.call(());
            } else if !is_closing && *close_dispatched.peek() {
                close_dispatched.set(false);
            }
        },
    ));

    if !phase.is_mounted() {
        return rsx! {};
    }

    let exiting = phase.is_exiting();
    let cur_swap = *swap_seq.peek();

    rsx! {
        DetailPaneShell {
            aria_label: title.clone(),
            shell_key: format!("detail-pane-{shell_uid}"),
            swap_seq: cur_swap,
            phase,
            onclose: move |()| {
                if is_external {
                    if !exiting {
                        onclose.call(());
                    }
                } else if !*local_closing.peek() {
                    local_closing.set(true);
                }
            },
            for seq in [cur_swap] {
                div {
                    key: "{seq}",
                    class: if seq > 0 {
                        "comp-swap-fade flex min-h-0 flex-1 flex-col overflow-hidden"
                    } else {
                        "flex min-h-0 flex-1 flex-col overflow-hidden"
                    },
                    div { class: "window-head shrink-0 rounded-t-[14px] px-5 py-4 min-[1120px]:rounded-none",
                        div { class: "flex items-start justify-between gap-3",
                            h2 { class: "min-w-0 flex-1 title-detail break-words",
                                "{title}"
                            }
                            CloseButton {
                                disabled: exiting,
                                aria_label: "Close detail panel".to_owned(),
                                onclick: move |_| {
                                    if is_external {
                                        if !exiting {
                                            onclose.call(());
                                        }
                                    } else if !*local_closing.peek() {
                                        local_closing.set(true);
                                    }
                                },
                            }
                        }
                        if !stats.is_empty() {
                            div { class: "mt-3 flex flex-wrap gap-x-5 gap-y-2 border-t border-line pt-3",
                                for stat in stats.clone() {
                                    div { class: "flex flex-col",
                                        span { class: "label-sc",
                                            if let Some(tip) = market_jargon_tip(&stat.label) {
                                                Tip {
                                                    label: stat.label.clone(),
                                                    detail: tip.to_owned(),
                                                }
                                            } else {
                                                "{stat.label}"
                                            }
                                        }
                                        span {
                                            class: if is_numeric_stat(&stat.value) {
                                                "nums text-sm text-value"
                                            } else {
                                                "text-sm text-value"
                                            },
                                            "{stat.value}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "flex-1 overflow-y-auto px-5 py-4 space-y-5",
                        {children.clone()}
                    }
                }
            }
        }
    }
}

/// Subtle geometric diamond-relic fallback mark rendered when item artwork is
/// absent or fails to load, preserving slot alignment without broken-image icons.
fn item_art_fallback_svg(unique: bool) -> Element {
    let outer_stroke = if unique {
        "var(--trim-bronze)"
    } else {
        "var(--wf-stone)"
    };
    let dot_fill = if unique {
        "var(--rarity-unique)"
    } else {
        "var(--wf-stone-muted)"
    };
    rsx! {
        svg {
            view_box: "0 0 48 48",
            class: "h-full w-full",
            fill: "none",
            "aria-hidden": "true",
            polygon {
                points: "24,9 37,24 24,39 11,24",
                stroke: "{outer_stroke}",
                stroke_width: "1.6",
                stroke_dasharray: "3 2.5",
                fill: if unique { "var(--art-well-fallback-unique-fill)" } else { "none" },
            }
            polygon {
                points: "24,16 30,24 24,32 18,24",
                stroke: "var(--wf-stone)",
                stroke_width: "1.4",
                fill: "none",
            }
            circle {
                cx: "24",
                cy: "24",
                r: "2",
                fill: "{dot_fill}",
            }
        }
    }
}

/// Shared resilient item icon `<img>` primitive with intrinsic dimensions,
/// `decoding="async"`, configurable `loading="lazy"`, decorative `alt=""`,
/// and a visible geometric fallback when loading fails or `fallback_glyph` is set.
#[component]
pub fn ItemIcon(
    src: String,
    size: u32,
    #[props(default = true)] lazy: bool,
    #[props(default = false)] keep_space: bool,
    #[props(default = false)] fallback_glyph: bool,
    #[props(default = String::new())] class: String,
) -> Element {
    let mut failed_src = use_signal(|| Option::<String>::None);
    let load_failed = !src.is_empty() && failed_src().as_deref() == Some(src.as_str());
    if src.is_empty() || load_failed {
        if load_failed || fallback_glyph {
            return rsx! {
                span {
                    class: "inline-flex shrink-0 items-center justify-center rounded-xs border border-dashed border-line-strong bg-sunken p-0.5 {class}",
                    style: "width:{size}px;height:{size}px;",
                    aria_hidden: "true",
                    {item_art_fallback_svg(false)}
                }
            };
        }
        return if keep_space {
            rsx! {
                span {
                    class: "inline-block shrink-0 {class}",
                    style: "width:{size}px;height:{size}px;",
                    aria_hidden: "true",
                }
            }
        } else {
            rsx! {}
        };
    }

    let src_for_err = src.clone();
    let loading_attr = if lazy { "lazy" } else { "eager" };
    rsx! {
        img {
            src: "{src}",
            alt: "",
            width: "{size}",
            height: "{size}",
            decoding: "async",
            loading: "{loading_attr}",
            class: "shrink-0 object-contain {class}",
            onerror: move |_| failed_src.set(Some(src_for_err.clone())),
        }
    }
}

/// Framed sunken well displaying 2D item artwork at visual-recognition scale
/// (`26px` to `44px`) with a visible fallback wireframe when `src` is missing
/// or fails to load, plus an optional corner badge (such as `?` or `x2`).
#[component]
pub fn ItemArtWell(
    src: Option<String>,
    size: u32,
    #[props(default = true)] unique: bool,
    #[props(default = false)] lazy: bool,
    #[props(default = false)] stale: bool,
    #[props(default = None)] badge: Option<String>,
    #[props(default = String::new())] class: String,
) -> Element {
    let mut failed_src = use_signal(|| Option::<String>::None);
    let active_src = src.as_deref().filter(|s| !s.is_empty());
    let show_fallback =
        active_src.is_none() || (active_src.is_some() && failed_src().as_deref() == active_src);
    let pad_px = if size >= 36 { 3 } else { 2 };
    let well_cls = if show_fallback {
        format!("art-well art-well-fallback {class}")
    } else if unique {
        format!("art-well art-well-unique {class}")
    } else {
        format!("art-well {class}")
    };
    let style_attr = if stale {
        format!("width:{size}px;height:{size}px;padding:{pad_px}px;opacity:var(--stale-opacity);")
    } else {
        format!("width:{size}px;height:{size}px;padding:{pad_px}px;")
    };
    let loading_attr = if lazy { "lazy" } else { "eager" };

    rsx! {
        span {
            class: "{well_cls}",
            style: "{style_attr}",
            "data-art-fallback": show_fallback.to_string(),
            aria_hidden: "true",
            if let Some(url) = active_src.filter(|_| !show_fallback) {
                {
                    let err_url = url.to_owned();
                    let img_px = size.saturating_sub(pad_px * 2).max(12);
                    rsx! {
                        img {
                            src: "{url}",
                            alt: "",
                            width: "{img_px}",
                            height: "{img_px}",
                            decoding: "async",
                            loading: "{loading_attr}",
                            class: "h-full w-full object-contain",
                            onerror: move |_| failed_src.set(Some(err_url.clone())),
                        }
                    }
                }
            } else {
                {item_art_fallback_svg(unique)}
            }
            if let Some(tag) = badge.as_deref().filter(|s| !s.is_empty()) {
                span { class: "art-well-badge nums", "{tag}" }
            }
        }
    }
}

/// Shared interactive unique-item artwork tile used across the unidentified
/// unique candidate picker, Boss Tracker HUD / pending prompt, and Encounters
/// Log Run panel. Keeps the framed [`ItemArtWell`] unobstructed when selected.
#[component]
pub fn ItemArtTile(
    name: String,
    #[props(default = None)] price_label: Option<String>,
    #[props(default = false)] empty_price_dash: bool,
    #[props(default = None)] icon_src: Option<String>,
    #[props(default = 40)] art_size: u32,
    #[props(default = false)] selected: bool,
    #[props(default = false)] multi_select: bool,
    #[props(default = false)] toggleable: bool,
    #[props(default = false)] disabled: bool,
    #[props(default = false)] semibold_title: bool,
    #[props(default = None)] title: Option<String>,
    onclick: EventHandler<()>,
) -> Element {
    let tooltip = title.unwrap_or_else(|| name.clone());
    let title_weight = if semibold_title {
        "font-semibold"
    } else {
        "font-medium"
    };
    let title_cls = if selected {
        format!("font-nums truncate text-xs {title_weight} leading-tight text-chip-active-text")
    } else {
        format!("font-nums truncate text-xs {title_weight} leading-tight text-value")
    };
    let price_cls = if selected {
        "nums truncate text-xs leading-tight text-chip-active-text/80"
    } else {
        "nums truncate text-xs leading-tight text-muted"
    };
    let show_check_slot = multi_select || selected;
    let check_cls = if selected && !multi_select {
        "art-check art-check-selected"
    } else {
        "art-check"
    };

    rsx! {
        button {
            r#type: "button",
            disabled,
            class: "art-tile",
            aria_pressed: if toggleable || multi_select {
                Some(selected.to_string())
            } else {
                None
            },
            title: "{tooltip}",
            onclick: move |_| {
                if !disabled {
                    onclick.call(());
                }
            },
            ItemArtWell {
                src: icon_src,
                size: art_size,
                unique: true,
                lazy: false,
            }
            div { class: "min-w-0 flex-1",
                div { class: "{title_cls}", "{name}" }
                div { class: "mt-0.5 flex items-center justify-between gap-1",
                    if let Some(ref price) = price_label {
                        span { class: "{price_cls}", "{price}" }
                    } else if empty_price_dash {
                        span { class: "nums text-xs leading-tight text-faint", "—" }
                    } else {
                        span { class: "flex-1" }
                    }
                    if show_check_slot {
                        span { class: "{check_cls}", aria_hidden: "true",
                            if selected {
                                Glyph { kind: GlyphKind::Check, size: 10 }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Item name paired with an optional cached icon from the Avarum API server, falling back
/// to a dashed mono `.raw-chip` for unresolved `Metadata/...` paths.
#[component]
pub fn ItemLabel(
    name: String,
    #[props(default = None)] icon: Option<String>,
    #[props(default = None)] client: Option<ApiClient>,
    #[props(default = String::new())] class: String,
) -> Element {
    let icon_src = match (icon.as_deref(), client.as_ref()) {
        (Some(file), Some(api)) if !file.is_empty() => Some(api.icon_url(file)),
        _ => None,
    };

    rsx! {
        span { class: "inline-flex items-center gap-2 min-w-0 {class}",
            if let Some(src) = icon_src {
                ItemIcon {
                    src,
                    size: 20,
                    lazy: true,
                    class: "h-5 w-5".to_owned(),
                }
            }
            if is_unnamed_path(&name) {
                span { class: "raw-chip truncate", title: "{name}",
                    "{short_metadata_path(&name)}"
                }
            } else {
                span { class: "row-primary truncate", title: "{name}", "{name}" }
            }
        }
    }
}

/// Quiet 1-click button rendered inside board detail panes that opens `Watchlist`
/// with a pre-filled alert draft for the inspected market or craft.
#[component]
pub fn WatchActionButton(draft: crate::watchlist::WatchlistDraft) -> Element {
    let Some(watchlist) = try_use_context::<crate::watchlist::WatchlistHandle>() else {
        return rsx! {};
    };
    let already_watched = match &draft.condition {
        avarum_core::watchlist::WatchCondition::BestCraft { craft_id, .. } => {
            watchlist.has_craft_rule(draft.game, &draft.league, craft_id)
        }
        other => other.market_id().is_some_and(|mid| {
            watchlist.has_market_rule(draft.game, &draft.league, mid, Some(other.kind()))
        }),
    };
    let cls = if already_watched {
        "btn-bronze btn-sm"
    } else {
        "btn-ghost btn-sm"
    };
    let label = if already_watched { "Watching" } else { "Watch" };

    rsx! {
        button {
            r#type: "button",
            class: "{cls}",
            title: "Create a live Watchlist alert",
            onclick: move |_| watchlist.open_draft(draft.clone()),
            Glyph { kind: GlyphKind::Bell, size: 12 }
            span { "{label}" }
        }
    }
}

/// Onward bronze buttons linking a market row to related Market tools while
/// preserving its `market_id`.
#[component]
pub fn MarketCrossLinks(
    market_id: i64,
    game: Game,
    current_tool: ToolId,
    on_navigate: EventHandler<MarketNavTarget>,
    #[props(default = None)] watch_draft: Option<crate::watchlist::WatchlistDraft>,
) -> Element {
    let targets: Vec<(ToolId, &str)> = [
        (ToolId::Exchange, "Market chart"),
        (ToolId::Spreads, "Spreads"),
        (ToolId::Swings, "Swings"),
        (ToolId::Shocks, "Shocks"),
    ]
    .into_iter()
    .filter(|(t, _)| *t != current_tool && t.available_for(game))
    .collect();

    rsx! {
        div { class: "flex flex-wrap gap-2 pt-1",
            if let Some(draft) = watch_draft {
                WatchActionButton { draft }
            }
            for (tool, label) in targets {
                button {
                    r#type: "button",
                    class: if tool == ToolId::Exchange { "btn-bronze btn-sm" } else { "btn-ghost btn-sm" },
                    onclick: move |_| on_navigate.call(MarketNavTarget {
                        tool,
                        market_id: Some(market_id),
                    }),
                    span { "{label}" }
                    Glyph { kind: GlyphKind::ArrowRight, size: 12 }
                }
            }
        }
    }
}

/// Game socket colour variant for [`SocketRing`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketColor {
    /// Strength red (`R`).
    Red,
    /// Dexterity green (`G`).
    Green,
    /// Intelligence blue (`B`).
    Blue,
    /// White (`W`).
    White,
    /// Any / wild socket (dashed empty ring).
    Any,
}

/// Renders a socket ring carrying its colour letter (`R`, `G`, `B`, `W`, or empty).
#[component]
pub fn SocketRing(color: SocketColor, #[props(default = false)] small: bool) -> Element {
    let (cls, letter, label) = match color {
        SocketColor::Red => ("socket-red", "R", "Red socket"),
        SocketColor::Green => ("socket-green", "G", "Green socket"),
        SocketColor::Blue => ("socket-blue", "B", "Blue socket"),
        SocketColor::White => ("socket-white", "W", "White socket"),
        SocketColor::Any => ("socket-any", "", "Any socket"),
    };
    let size_cls = if small { "socket-sm" } else { "" };

    rsx! {
        span {
            class: "socket-ring {size_cls} {cls}",
            aria_label: "{label}",
            "{letter}"
        }
    }
}

/// Terse tooltip describing a one-sided maker sell trap (`buy` vs `sell` queue fill times).
pub fn sell_trap_tooltip(velocity: Option<BookVelocity>) -> String {
    if let Some(vel) = velocity
        && vel.is_sell_trap()
        && let Some(ratio) = vel.fill_skew_ratio()
    {
        format!(
            "Sell queue clears {ratio:.1}× slower than buy queue ({} buy vs {} sell).",
            format_fill_time(vel.buy_fill_hours),
            format_fill_time(vel.sell_fill_hours),
        )
    } else {
        "Sell queue clears at least 3× slower than buy queue.".to_owned()
    }
}

/// Compact tabular order-book velocity, queue fill-time, and estimated profit/hr
/// section for `Spreads` and `Best Crafts` detail panes.
#[component]
pub fn VelocityDetailSection(
    velocity: BookVelocity,
    est_profit_per_hour: Option<f64>,
    unit: String,
    #[props(default = false)] muted: bool,
    #[props(default = None)] bid_ask_wall_ratio: Option<f64>,
) -> Element {
    let thin_samples = velocity.sample_hours < MIN_HOURS;
    let warn_label = if thin_samples {
        "Thin sample"
    } else {
        "Volatile"
    };
    let warn_detail = if thin_samples {
        "Fewer than 6 usable hours in the last 24h; fill time is approximate."
    } else {
        "Wide hourly turnover swings over the last 24h; fill time may vary."
    };
    let is_sell_trap = velocity.is_sell_trap();
    let is_buy_slow = velocity.is_buy_slow();
    let skew_detail = if is_sell_trap {
        Some(sell_trap_tooltip(Some(velocity)))
    } else if is_buy_slow {
        velocity.fill_skew_ratio().map(|r| {
            format!(
                "Buy queue clears {r:.1}× slower than sell queue ({} buy vs {} sell).",
                format_fill_time(velocity.buy_fill_hours),
                format_fill_time(velocity.sell_fill_hours),
            )
        })
    } else {
        None
    };
    let per_hour_unit = format!("{unit}/h");

    rsx! {
        section { class: "space-y-3",
            div { class: "space-y-1",
                div { class: "flex items-center justify-between gap-2",
                    h3 { class: "label-sc", "Velocity" }
                    div { class: "flex items-center gap-2",
                        if is_sell_trap
                            && let Some(detail) = skew_detail.clone()
                        {
                            span { class: "tag tag-warn shrink-0",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                Tip {
                                    label: "Sell trap".to_owned(),
                                    detail,
                                }
                            }
                        } else if is_buy_slow
                            && let Some(detail) = skew_detail.clone()
                        {
                            span { class: "tag shrink-0",
                                Tip {
                                    label: "Buy slow".to_owned(),
                                    detail,
                                }
                            }
                        }
                        if velocity.volatile {
                            span { class: "tag tag-warn shrink-0",
                                Glyph { kind: GlyphKind::Warn, size: 11 }
                                Tip {
                                    label: warn_label.to_owned(),
                                    detail: warn_detail.to_owned(),
                                }
                            }
                        }
                        span { class: "nums text-xs text-muted", "{velocity.sample_hours}h" }
                    }
                }
                div { class: "rule-taper" }
            }
            dl { class: "grid grid-cols-2 gap-x-4 gap-y-3",
                div {
                    dt { class: "label-sc",
                        Tip {
                            label: "Est. Profit / hr".to_owned(),
                            detail: market_jargon_tip("Est. Profit / hr")
                                .unwrap_or_default()
                                .to_owned(),
                        }
                    }
                    dd {
                        if let Some(pph) = est_profit_per_hour {
                            SignedFigure {
                                value: pph,
                                unit: per_hour_unit,
                                size: FigureSize::Base,
                                muted: muted || velocity.volatile,
                            }
                        } else {
                            span { class: "nums text-sm text-faint", "—" }
                        }
                    }
                }
                div {
                    dt { class: "label-sc", "Est. Fill Time" }
                    dd { class: "nums text-sm text-value",
                        "{format_fill_time(velocity.round_trip_hours)}"
                    }
                }
                div {
                    dt { class: "label-sc", "Buy Queue" }
                    dd { class: "nums text-sm text-value",
                        if velocity.buy_fill_hours > 0.0 {
                            span { "{format_fill_time(velocity.buy_fill_hours)}" }
                            span { class: "ml-1.5 text-xs text-muted",
                                "{format_turnover_rate(velocity.buy_turnover)}"
                            }
                        } else {
                            span { class: "text-muted", "Instant" }
                        }
                    }
                }
                div {
                    dt { class: "label-sc", "Sell Queue" }
                    dd { class: "nums text-sm text-value",
                        if velocity.sell_fill_hours > 0.0 {
                            span { "{format_fill_time(velocity.sell_fill_hours)}" }
                            span { class: "ml-1.5 text-xs text-muted",
                                "{format_turnover_rate(velocity.sell_turnover)}"
                            }
                        } else {
                            span { class: "text-muted", "Instant" }
                        }
                    }
                }
                if let Some(wall) = bid_ask_wall_ratio.filter(|v| v.is_finite() && *v > 0.0) {
                    div {
                        dt { class: "label-sc", "Bid / Ask Wall" }
                        dd { class: "nums text-sm text-value",
                            if wall < 0.01 {
                                "<0.01×"
                            } else {
                                "{wall:.2}×"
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
    fn board_row_nav_target_clamps_arrows_and_home_end() {
        assert_eq!(board_row_nav_target(&Key::ArrowDown, 0, 0), None);
        assert_eq!(board_row_nav_target(&Key::ArrowDown, 0, 5), Some(1));
        assert_eq!(board_row_nav_target(&Key::ArrowDown, 4, 5), Some(4));
        assert_eq!(board_row_nav_target(&Key::ArrowUp, 0, 5), Some(0));
        assert_eq!(board_row_nav_target(&Key::ArrowUp, 3, 5), Some(2));
        assert_eq!(board_row_nav_target(&Key::Home, 3, 5), Some(0));
        assert_eq!(board_row_nav_target(&Key::End, 1, 5), Some(4));
        assert_eq!(board_row_nav_target(&Key::Enter, 1, 5), None);
    }

    #[test]
    fn board_row_key_action_maps_enter_space_and_escape() {
        assert_eq!(
            board_row_key_action(&Key::Enter),
            Some(BoardRowAction::Activate)
        );
        assert_eq!(
            board_row_key_action(&Key::Character(" ".to_owned())),
            Some(BoardRowAction::Activate)
        );
        assert_eq!(
            board_row_key_action(&Key::Escape),
            Some(BoardRowAction::Close)
        );
        assert_eq!(board_row_key_action(&Key::Character("a".to_owned())), None);
        assert_eq!(board_row_key_action(&Key::Tab), None);
    }

    #[test]
    fn parse_budget_input_accepts_dot_and_comma_decimals_and_rejects_invalid() {
        assert_eq!(parse_budget_input("").unwrap(), None);
        assert_eq!(parse_budget_input("   ").unwrap(), None);
        assert_eq!(parse_budget_input("  250.5 ").unwrap(), Some(250.5));
        assert_eq!(parse_budget_input("1,5").unwrap(), Some(1.5));
        assert_eq!(parse_budget_input("  0,25  ").unwrap(), Some(0.25));
        assert_eq!(parse_budget_input("0,125").unwrap(), Some(0.125));
        assert_eq!(parse_budget_input(",5").unwrap(), Some(0.5));
        assert_eq!(parse_budget_input("1,").unwrap(), Some(1.0));
        assert_eq!(parse_budget_input("10").unwrap(), Some(10.0));
        assert_eq!(parse_budget_input("1000,50").unwrap(), Some(1000.5));
        assert_eq!(parse_budget_input("1,250.5").unwrap(), Some(1250.5));
        assert_eq!(parse_budget_input("1,000,000").unwrap(), Some(1_000_000.0));
        assert!(parse_budget_input("1,000").is_err());
        assert!(parse_budget_input("1,250").is_err());
        assert!(parse_budget_input("+1,000").is_err());
        assert!(parse_budget_input("01,000").is_err());
        assert!(parse_budget_input("1,000e2").is_err());
        assert!(parse_budget_input("1,000e0").is_err());
        assert!(parse_budget_input("0").is_err());
        assert!(parse_budget_input("0,0").is_err());
        assert!(parse_budget_input("-10").is_err());
        assert!(parse_budget_input("-1,5").is_err());
        assert!(parse_budget_input("1,2,3").is_err());
        assert!(parse_budget_input("1.2,3").is_err());
        assert!(parse_budget_input("NaN").is_err());
        assert!(parse_budget_input("inf").is_err());
        assert_eq!(
            parse_budget_input("1,250.abc"),
            Err("Budget must be a positive number.".to_owned())
        );
        assert_eq!(
            parse_budget_input("1,250.1.2"),
            Err("Budget must be a positive number.".to_owned())
        );
        assert!(parse_budget_input("abc").is_err());
    }

    #[test]
    fn deferred_calc_validation_gates_transient_and_hard_errors() {
        assert!(is_transient_decimal_draft(""));
        assert!(is_transient_decimal_draft("   "));
        assert!(is_transient_decimal_draft("."));
        assert!(is_transient_decimal_draft(","));
        assert!(!is_transient_decimal_draft("0.5"));
        assert!(!is_transient_decimal_draft("-1"));
        assert!(!is_transient_decimal_draft("abc"));
        assert!(!is_transient_decimal_draft("1,000"));

        assert!(is_transient_int_draft(""));
        assert!(is_transient_int_draft(" "));
        assert!(!is_transient_int_draft("0"));
        assert!(!is_transient_int_draft("abc"));

        // Valid inputs never show errors.
        assert!(!should_show_calc_error(false, true, true));
        assert!(!should_show_calc_error(false, false, true));
        // Deferrable errors stay hidden mid-edit until blur/delay reveals them.
        assert!(!should_show_calc_error(true, true, false));
        assert!(should_show_calc_error(true, true, true));
        // Hard syntax/range errors surface immediately even before blur/delay.
        assert!(should_show_calc_error(true, false, false));
        assert!(should_show_calc_error(true, false, true));

        // Banner selection prioritizes hard errors over deferred errors, even when listed later.
        let mixed = [(Some("Empty"), true), (Some("Must be a number"), false)];
        assert_eq!(
            select_visible_calc_error(&mixed, false),
            Some("Must be a number")
        );
        assert_eq!(
            select_visible_calc_error(&mixed, true),
            Some("Must be a number")
        );

        let deferred_only = [(None, false), (Some("Empty"), true)];
        assert_eq!(select_visible_calc_error(&deferred_only, false), None);
        assert_eq!(
            select_visible_calc_error(&deferred_only, true),
            Some("Empty")
        );
    }

    #[test]
    fn presence_state_machine_handles_open_close_and_interrupted_reopen() {
        assert_eq!(
            effective_presence_phase(PresencePhase::Unmounted, false),
            PresencePhase::Unmounted
        );
        assert_eq!(
            effective_presence_phase(PresencePhase::Unmounted, true),
            PresencePhase::Entered
        );
        assert_eq!(
            effective_presence_phase(PresencePhase::Entered, false),
            PresencePhase::Exiting
        );
        assert_eq!(
            effective_presence_phase(PresencePhase::Exiting, true),
            PresencePhase::Entered
        );

        assert_eq!(
            advance_presence(PresencePhase::Unmounted, true),
            (PresencePhase::Entered, false)
        );
        assert_eq!(
            advance_presence(PresencePhase::Entered, false),
            (PresencePhase::Exiting, true)
        );
        assert_eq!(
            advance_presence(PresencePhase::Exiting, false),
            (PresencePhase::Exiting, false)
        );
        // Interrupted close re-enters immediately without starting a timer.
        assert_eq!(
            advance_presence(PresencePhase::Exiting, true),
            (PresencePhase::Entered, false)
        );

        // Stale exit timer from an earlier generation cannot unmount a reopened surface.
        assert_eq!(
            complete_presence_exit(PresencePhase::Exiting, 1, 2),
            PresencePhase::Exiting
        );
        assert_eq!(
            complete_presence_exit(PresencePhase::Entered, 2, 2),
            PresencePhase::Entered
        );
        assert_eq!(
            complete_presence_exit(PresencePhase::Exiting, 2, 2),
            PresencePhase::Unmounted
        );

        assert!(!PresencePhase::Unmounted.is_mounted());
        assert!(PresencePhase::Entered.is_mounted());
        assert!(PresencePhase::Exiting.is_mounted());
        assert!(!PresencePhase::Entered.is_exiting());
        assert!(PresencePhase::Exiting.is_exiting());
        assert_eq!(PresencePhase::Entered.data_state(), "open");
        assert_eq!(PresencePhase::Exiting.data_state(), "closing");
    }

    #[test]
    fn presence_list_preserves_exiting_slots_handles_revival_and_completes_exit() {
        let (initial, exiting) = reconcile_presence_list(&[], &[(1, "A"), (2, "B"), (3, "C")]);
        assert_eq!(exiting, Vec::<u64>::new());
        assert_eq!(initial.len(), 3);
        assert!(initial.iter().all(|e| e.phase == PresencePhase::Entered));

        // Middle item dismissed -> stays at index 1 in Exiting while A and C stay Entered.
        let (mid_exit, newly_exiting) = reconcile_presence_list(&initial, &[(1, "A"), (3, "C")]);
        assert_eq!(newly_exiting, vec![2]);
        assert_eq!(mid_exit.len(), 3);
        assert_eq!(mid_exit[0].id, 1);
        assert_eq!(mid_exit[0].phase, PresencePhase::Entered);
        assert_eq!(mid_exit[1].id, 2);
        assert_eq!(mid_exit[1].phase, PresencePhase::Exiting);
        assert_eq!(mid_exit[2].id, 3);
        assert_eq!(mid_exit[2].phase, PresencePhase::Entered);

        // Reconciling again while B is still exiting does not re-emit B as newly_exiting.
        let (still_exiting, again) =
            reconcile_presence_list(&mid_exit, &[(1, "A"), (3, "C"), (4, "D")]);
        assert_eq!(again, Vec::<u64>::new());
        assert_eq!(still_exiting.len(), 4);
        assert_eq!(still_exiting[1].phase, PresencePhase::Exiting);
        assert_eq!(still_exiting[3].id, 4);
        assert_eq!(still_exiting[3].phase, PresencePhase::Entered);

        // Reviving B transitions it back to Entered and blocks stale exit completion.
        let (mut revived, rev_exiting) =
            reconcile_presence_list(&still_exiting, &[(1, "A"), (2, "B2"), (3, "C"), (4, "D")]);
        assert_eq!(rev_exiting, Vec::<u64>::new());
        assert_eq!(revived[1].item, "B2");
        assert_eq!(revived[1].phase, PresencePhase::Entered);
        assert!(!complete_presence_list_exit(&mut revived, 2));
        assert_eq!(revived.len(), 4);

        // Completing an actual exit removes only the exiting entry.
        let mut closing = mid_exit;
        assert!(complete_presence_list_exit(&mut closing, 2));
        assert_eq!(closing.iter().map(|e| e.id).collect::<Vec<_>>(), vec![1, 3]);

        // Duplicate incoming IDs collapse to a single entry using the latest payload.
        let (deduped, dup_exit) =
            reconcile_presence_list(&[], &[(10, "old"), (10, "new"), (11, "x")]);
        assert_eq!(dup_exit, Vec::<u64>::new());
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].item, "new");
        assert_eq!(deduped[1].id, 11);
    }

    #[test]
    fn presence_value_payload_tracks_rapid_replacement_and_releases_on_unmount() {
        let mut retained = None;
        assert_eq!(
            resolve_presence_value_payload(&mut retained, None, PresencePhase::Unmounted),
            None
        );
        assert_eq!(retained, None);

        // Some(A) -> Some(B) -> None must exit with B, never stale A.
        assert_eq!(
            resolve_presence_value_payload(&mut retained, Some("A"), PresencePhase::Entered),
            Some(("A", PresencePhase::Entered))
        );
        assert_eq!(
            resolve_presence_value_payload(&mut retained, Some("B"), PresencePhase::Entered),
            Some(("B", PresencePhase::Entered))
        );
        assert_eq!(
            resolve_presence_value_payload(&mut retained, None, PresencePhase::Exiting),
            Some(("B", PresencePhase::Exiting))
        );
        assert_eq!(retained, Some("B"));

        // Completing unmount clears retained payload so memory is released.
        assert_eq!(
            resolve_presence_value_payload(&mut retained, None, PresencePhase::Unmounted),
            None
        );
        assert_eq!(retained, None);
    }

    #[test]
    fn detail_pane_swap_identity_distinguishes_same_title_rows_and_ignores_volatile_stats() {
        let craft_a = vec![
            WindowStat {
                label: "Venue".to_owned(),
                value: "Exchange".to_owned(),
            },
            WindowStat {
                label: "Steps".to_owned(),
                value: "1".to_owned(),
            },
            WindowStat {
                label: "Kind".to_owned(),
                value: "Deterministic".to_owned(),
            },
            WindowStat {
                label: "Floor – Max".to_owned(),
                value: "10 c – 15 c".to_owned(),
            },
        ];
        let craft_b = vec![
            WindowStat {
                label: "Venue".to_owned(),
                value: "Trade".to_owned(),
            },
            WindowStat {
                label: "Steps".to_owned(),
                value: "2".to_owned(),
            },
            WindowStat {
                label: "Kind".to_owned(),
                value: "Stochastic EV".to_owned(),
            },
            WindowStat {
                label: "Floor – Max".to_owned(),
                value: "10 c – 15 c".to_owned(),
            },
        ];
        let craft_a_sse_refreshed = vec![
            WindowStat {
                label: "Venue".to_owned(),
                value: "Exchange".to_owned(),
            },
            WindowStat {
                label: "Steps".to_owned(),
                value: "1".to_owned(),
            },
            WindowStat {
                label: "Kind".to_owned(),
                value: "Deterministic".to_owned(),
            },
            WindowStat {
                label: "Floor – Max".to_owned(),
                value: "12 c – 18 c".to_owned(),
            },
        ];

        // Two distinct rows sharing a title produce distinct swap identities.
        assert_ne!(
            detail_pane_swap_identity(None, "Divine Orb", &craft_a),
            detail_pane_swap_identity(None, "Divine Orb", &craft_b)
        );
        // Volatile SSE updates on the same row preserve swap identity.
        assert_eq!(
            detail_pane_swap_identity(None, "Divine Orb", &craft_a),
            detail_pane_swap_identity(None, "Divine Orb", &craft_a_sse_refreshed)
        );

        // Explicit swap_key overrides title/stat fallback for identical-looking rows.
        assert_ne!(
            detail_pane_swap_identity(Some("row-1"), "Divine Orb", &craft_a),
            detail_pane_swap_identity(Some("row-2"), "Divine Orb", &craft_a)
        );
        // Volatile Exchange stats (24h Vol, Updated) never cause false swaps.
        let ex_1 = vec![
            WindowStat {
                label: "24h Vol".to_owned(),
                value: "1,200 c".to_owned(),
            },
            WindowStat {
                label: "Updated".to_owned(),
                value: "2m ago".to_owned(),
            },
        ];
        let ex_2 = vec![
            WindowStat {
                label: "24h Vol".to_owned(),
                value: "1,350 c".to_owned(),
            },
            WindowStat {
                label: "Updated".to_owned(),
                value: "Just now".to_owned(),
            },
        ];
        assert_eq!(
            detail_pane_swap_identity(None, "Divine Orb in Chaos", &ex_1),
            detail_pane_swap_identity(None, "Divine Orb in Chaos", &ex_2)
        );
    }

    #[test]
    fn collapsible_presence_skips_initial_open_mount_animation_until_closed() {
        // Starts open (e.g. configured Settings card): settled on mount.
        assert_eq!(
            next_collapsible_enter_animated(false, true, PresencePhase::Entered),
            (false, false)
        );
        // Closing flips has_been_closed so subsequent reopens animate.
        assert_eq!(
            next_collapsible_enter_animated(false, false, PresencePhase::Exiting),
            (true, true)
        );
        assert_eq!(
            next_collapsible_enter_animated(true, true, PresencePhase::Entered),
            (true, true)
        );
        // Starts closed: animates from first open onward.
        assert_eq!(
            next_collapsible_enter_animated(true, false, PresencePhase::Unmounted),
            (true, true)
        );
    }

    #[test]
    fn detail_pane_swap_identity_ignores_recomputed_non_numeric_stats() {
        let corrupted_1 = vec![WindowStat {
            label: "Optimal".to_owned(),
            value: "Tainted Fusing".to_owned(),
        }];
        let corrupted_2 = vec![WindowStat {
            label: "Optimal".to_owned(),
            value: "Bench 6L".to_owned(),
        }];
        assert_eq!(
            detail_pane_swap_identity(None, "6-link from 4L", &corrupted_1),
            detail_pane_swap_identity(None, "6-link from 4L", &corrupted_2)
        );
        let gem_1 = vec![
            WindowStat {
                label: "Best Way".to_owned(),
                value: "Vaal Orb".to_owned(),
            },
            WindowStat {
                label: "Best Target".to_owned(),
                value: "Arc of Surging".to_owned(),
            },
        ];
        let gem_2 = vec![
            WindowStat {
                label: "Best Way".to_owned(),
                value: "Double Corrupt".to_owned(),
            },
            WindowStat {
                label: "Best Target".to_owned(),
                value: "Arc of Oscillating".to_owned(),
            },
        ];
        assert_eq!(
            detail_pane_swap_identity(None, "Arc", &gem_1),
            detail_pane_swap_identity(None, "Arc", &gem_2)
        );
        let link_1 = vec![
            WindowStat {
                label: "Base".to_owned(),
                value: "Vaal Regalia".to_owned(),
            },
            WindowStat {
                label: "Best Route".to_owned(),
                value: "Fusings".to_owned(),
            },
        ];
        let link_2 = vec![
            WindowStat {
                label: "Base".to_owned(),
                value: "Vaal Regalia".to_owned(),
            },
            WindowStat {
                label: "Best Route".to_owned(),
                value: "Black Morrigan".to_owned(),
            },
        ];
        assert_eq!(
            detail_pane_swap_identity(None, "Shavronne's Wrappings", &link_1),
            detail_pane_swap_identity(None, "Shavronne's Wrappings", &link_2)
        );
    }

    #[test]
    fn detail_pane_focus_action_handles_exit_reopen_swap_and_modal_transitions() {
        // Initial desktop render: no-op (onmounted focuses pane).
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Entered,
                cur_phase: PresencePhase::Entered,
                prev_layout: DetailPaneLayout::Docked,
                cur_layout: DetailPaneLayout::Docked,
                swap_changed: false,
                guard_active: false,
            }),
            DetailPaneFocusAction::None
        );
        // Initial narrow modal render activates modal guard immediately.
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Entered,
                cur_phase: PresencePhase::Entered,
                prev_layout: DetailPaneLayout::ModalSheet,
                cur_layout: DetailPaneLayout::ModalSheet,
                swap_changed: false,
                guard_active: false,
            }),
            DetailPaneFocusAction::SyncGuardOnly {
                modal_guard: true,
                capture_focus: false,
            }
        );
        // Entering exit phase releases modal guard and restores focus immediately.
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Entered,
                cur_phase: PresencePhase::Exiting,
                prev_layout: DetailPaneLayout::ModalSheet,
                cur_layout: DetailPaneLayout::ModalSheet,
                swap_changed: false,
                guard_active: true,
            }),
            DetailPaneFocusAction::ReleaseAndRestore
        );
        // Staying in exit phase after release does not double-restore.
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Exiting,
                cur_phase: PresencePhase::Exiting,
                prev_layout: DetailPaneLayout::ModalSheet,
                cur_layout: DetailPaneLayout::ModalSheet,
                swap_changed: false,
                guard_active: false,
            }),
            DetailPaneFocusAction::None
        );
        // Rapid reopen while closing re-focuses pane and re-activates modal guard on narrow viewports.
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Exiting,
                cur_phase: PresencePhase::Entered,
                prev_layout: DetailPaneLayout::ModalSheet,
                cur_layout: DetailPaneLayout::ModalSheet,
                swap_changed: false,
                guard_active: false,
            }),
            DetailPaneFocusAction::FocusAndSyncGuard { modal_guard: true }
        );
        // Row swap while open re-focuses pane and preserves desktop/modal guard state.
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Entered,
                cur_phase: PresencePhase::Entered,
                prev_layout: DetailPaneLayout::Docked,
                cur_layout: DetailPaneLayout::Docked,
                swap_changed: true,
                guard_active: false,
            }),
            DetailPaneFocusAction::FocusAndSyncGuard { modal_guard: false }
        );
        // Crossing from desktop to narrow modal activates guard and captures focus.
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Entered,
                cur_phase: PresencePhase::Entered,
                prev_layout: DetailPaneLayout::Docked,
                cur_layout: DetailPaneLayout::ModalSheet,
                swap_changed: false,
                guard_active: false,
            }),
            DetailPaneFocusAction::SyncGuardOnly {
                modal_guard: true,
                capture_focus: true,
            }
        );
        // Crossing from narrow modal to desktop releases modal guard without stealing focus.
        assert_eq!(
            resolve_detail_pane_focus_action(DetailPaneFocusTransition {
                prev_phase: PresencePhase::Entered,
                cur_phase: PresencePhase::Entered,
                prev_layout: DetailPaneLayout::ModalSheet,
                cur_layout: DetailPaneLayout::Docked,
                swap_changed: false,
                guard_active: true,
            }),
            DetailPaneFocusAction::SyncGuardOnly {
                modal_guard: false,
                capture_focus: false,
            }
        );
    }

    #[test]
    fn tip_interaction_hover_intent_and_wcag_leave_grace_behave_cleanly() {
        let mut st = TipInteractionState::default();
        assert!(!st.is_open());

        // Cold pointer enter schedules hover-intent open without opening immediately.
        assert_eq!(
            st.on_pointer_enter(false),
            TipHoverTimerAction::ScheduleOpen
        );
        assert!(!st.is_open());

        // Skimming off before delay expires cancels the timer; tip never opens.
        assert_eq!(st.on_pointer_leave(), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());

        // Settled hover opens after delay.
        assert_eq!(
            st.on_pointer_enter(false),
            TipHoverTimerAction::ScheduleOpen
        );
        st.on_hover_open_timeout();
        assert!(st.is_open());

        // Leaving while hovered starts leave grace; re-entering across the popover gap keeps it open.
        assert_eq!(st.on_pointer_leave(), TipHoverTimerAction::ScheduleLeave);
        assert!(st.is_open());
        assert_eq!(st.on_pointer_enter(true), TipHoverTimerAction::Cancel);
        assert!(st.is_open());

        // Leaving completely closes once leave grace expires.
        assert_eq!(st.on_pointer_leave(), TipHoverTimerAction::ScheduleLeave);
        st.on_hover_leave_timeout();
        assert!(!st.is_open());

        // Re-entering while still mounted during hover-leave fade re-opens without cold delay.
        assert_eq!(st.on_pointer_enter(true), TipHoverTimerAction::Cancel);
        assert!(st.is_open());

        // After unmount, hover_exiting clears and cold hover waits for delay again.
        assert_eq!(st.on_pointer_leave(), TipHoverTimerAction::ScheduleLeave);
        st.on_hover_leave_timeout();
        st.on_unmount();
        assert_eq!(
            st.on_pointer_enter(false),
            TipHoverTimerAction::ScheduleOpen
        );
        assert!(!st.is_open());

        // Focus-only mounted tip still requires hover-intent before latching hover.
        assert_eq!(st.on_focus(), TipHoverTimerAction::Cancel);
        assert!(st.is_open());
        assert_eq!(st.hover, TipHoverState::Idle);
        assert_eq!(st.on_pointer_enter(true), TipHoverTimerAction::ScheduleOpen);
        assert_eq!(st.hover, TipHoverState::Idle);
        st.on_hover_open_timeout();
        assert_eq!(st.hover, TipHoverState::Active);
        // Blur preserves active pointer hover.
        assert_eq!(st.on_blur(), TipHoverTimerAction::Keep);
        assert!(st.is_open());
        assert_eq!(st.hover, TipHoverState::Active);
    }

    #[test]
    fn tip_interaction_keyboard_focus_click_and_escape_are_instant() {
        let mut st = TipInteractionState::default();

        // Fast pointer click before hover-intent delay elapses: mousedown -> focus -> click opens.
        assert_eq!(
            st.on_pointer_enter(false),
            TipHoverTimerAction::ScheduleOpen
        );
        st.on_pointer_down();
        assert_eq!(st.on_focus(), TipHoverTimerAction::Keep);
        assert!(!st.is_open());
        assert_eq!(st.on_click(), TipHoverTimerAction::Cancel);
        assert!(st.is_open());

        // Clicking again dismisses, and moving the pointer off does not re-open it.
        st.on_pointer_down();
        assert_eq!(st.on_focus(), TipHoverTimerAction::Keep);
        assert_eq!(st.on_click(), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());
        assert_eq!(st.on_pointer_enter(true), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());
        assert_eq!(st.on_pointer_leave(), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());

        // Keyboard focus opens immediately and cancels any pending hover timer.
        assert_eq!(st.on_focus(), TipHoverTimerAction::Cancel);
        assert!(st.is_open());

        // Click-dismissing a keyboard-focused tip clears focus so pointer leave won't reopen it.
        st.on_pointer_down();
        assert_eq!(st.on_click(), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());
        assert_eq!(st.on_pointer_leave(), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());

        // Local Escape closes immediately, blocks mid-exit pointer re-entry, and consumes once.
        assert_eq!(st.on_focus(), TipHoverTimerAction::Cancel);
        assert_eq!(st.on_local_escape(), (true, TipHoverTimerAction::Cancel));
        assert!(!st.is_open());
        assert_eq!(st.on_pointer_enter(true), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());
        assert_eq!(st.on_local_escape(), (false, TipHoverTimerAction::Cancel));

        // Local Escape also cancels a pending cold hover timer when closed.
        st.on_unmount();
        assert_eq!(st.on_blur(), TipHoverTimerAction::Keep);
        assert_eq!(
            st.on_pointer_enter(false),
            TipHoverTimerAction::ScheduleOpen
        );
        assert_eq!(st.on_local_escape(), (false, TipHoverTimerAction::Cancel));

        // Global Escape dismissal clears hover/focus/pinned and prevents mid-exit hover reopen.
        assert_eq!(
            st.on_pointer_enter(false),
            TipHoverTimerAction::ScheduleOpen
        );
        st.on_hover_open_timeout();
        assert!(st.is_open());
        assert_eq!(st.on_global_dismiss(), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());
        assert_eq!(st.on_pointer_enter(true), TipHoverTimerAction::Cancel);
        assert!(!st.is_open());
    }

    #[test]
    fn sort_dir_toggle_and_next_sort_state() {
        assert_eq!(SortDir::Desc.toggle(), SortDir::Asc);
        assert_eq!(SortDir::Asc.toggle(), SortDir::Desc);
        assert_eq!(SortDir::Desc.aria_sort(), "descending");
        assert_eq!(SortDir::Asc.aria_sort(), "ascending");

        assert_eq!(
            next_sort_state("profit", SortDir::Desc, "profit", SortDir::Desc),
            ("profit", SortDir::Asc)
        );
        assert_eq!(
            next_sort_state("profit", SortDir::Asc, "profit", SortDir::Desc),
            ("profit", SortDir::Desc)
        );
        assert_eq!(
            next_sort_state("profit", SortDir::Asc, "name", SortDir::Asc),
            ("name", SortDir::Asc)
        );
    }

    #[test]
    fn cmp_opt_f64_and_str_ci_keep_none_and_nan_last_in_both_directions() {
        let mut vals = [None, Some(f64::NAN), Some(10.0), Some(2.0), None, Some(5.0)];
        vals.sort_by(|a, b| cmp_opt_f64(*a, *b, SortDir::Desc));
        assert_eq!(vals[0], Some(10.0));
        assert_eq!(vals[1], Some(5.0));
        assert_eq!(vals[2], Some(2.0));
        assert!(vals[3..].iter().all(|v| v.is_none_or(f64::is_nan)));

        vals.sort_by(|a, b| cmp_opt_f64(*a, *b, SortDir::Asc));
        assert_eq!(vals[0], Some(2.0));
        assert_eq!(vals[1], Some(5.0));
        assert_eq!(vals[2], Some(10.0));
        assert!(vals[3..].iter().all(|v| v.is_none_or(f64::is_nan)));

        // Direct cmp_f64 keeps +NaN/-NaN last in both directions and treats -0.0 == 0.0.
        assert_eq!(
            cmp_f64(f64::NAN, f64::INFINITY, SortDir::Desc),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            cmp_f64(-f64::NAN, f64::NEG_INFINITY, SortDir::Asc),
            std::cmp::Ordering::Greater
        );
        assert_eq!(cmp_f64(-0.0, 0.0, SortDir::Asc), std::cmp::Ordering::Equal);
        assert_eq!(cmp_f64(-0.0, 0.0, SortDir::Desc), std::cmp::Ordering::Equal);

        // cmp_opt_u64 keeps None last in both directions.
        let mut counts = [None, Some(3), Some(1), Some(9)];
        counts.sort_by(|a, b| cmp_opt_u64(*a, *b, SortDir::Desc));
        assert_eq!(counts, [Some(9), Some(3), Some(1), None]);
        counts.sort_by(|a, b| cmp_opt_u64(*a, *b, SortDir::Asc));
        assert_eq!(counts, [Some(1), Some(3), Some(9), None]);

        let mut names = ["zeta", "Alpha", "alpha", "beta"];
        names.sort_by(|a, b| cmp_str_ci(a, b, SortDir::Asc));
        assert_eq!(names, ["Alpha", "alpha", "beta", "zeta"]);
        names.sort_by(|a, b| cmp_str_ci(a, b, SortDir::Desc));
        assert_eq!(names, ["zeta", "beta", "alpha", "Alpha"]);
    }

    #[test]
    fn sliding_indicators_script_covers_all_tracked_containers_and_guards() {
        assert!(SLIDING_INDICATORS_SCRIPT.contains("__poeSlidingIndicatorsInit"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("__poeSlidingIndicatorsCleanup"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("DOMContentLoaded"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains(".seg"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains(".settings-tablist"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains(".quick-switcher-list"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains(".sidebar-nav-list"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains(".nav-item"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("--ind-x"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("--ind-y"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("--ind-w"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("--ind-w-num"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("--ind-h"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("data-ind-ready"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("data-ind-anim"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("ResizeObserver"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("MutationObserver"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("ro.unobserve"));
        assert!(SLIDING_INDICATORS_SCRIPT.contains("transitionend"));
        // Descendant class mutations (e.g. QuickSwitcher row text color swaps) must not
        // be in attributeFilter or they would suppress the sliding transition.
        assert!(SLIDING_INDICATORS_SCRIPT.contains(
            "attributeFilter: ['aria-pressed', 'aria-selected', 'data-active', 'aria-current', 'data-folded']"
        ));
    }

    #[test]
    fn is_budget_draft_dirty_tracks_uncommitted_edits_and_errors() {
        assert!(!is_budget_draft_dirty("", None, false));
        assert!(!is_budget_draft_dirty("10", Some("10"), false));
        assert!(is_budget_draft_dirty("10.5", Some("10"), false));
        assert!(is_budget_draft_dirty("abc", Some("10"), true));
        assert!(is_budget_draft_dirty("10", Some("10"), true));
        assert!(is_budget_draft_dirty("", Some("10"), false));
    }

    #[test]
    fn modal_inert_sync_script_exempts_scrims_chrome_and_retries_late_mounts() {
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("__poeSyncModalInert"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("__poeModalInertSaved"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("requestAnimationFrame"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("scrim-backdrop"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("data-modal-scrim"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("data-modal-exempt"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("sib.inert = true"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("setAttribute('aria-hidden', 'true')"));
        assert!(MODAL_INERT_SYNC_SCRIPT.contains("removeAttribute('aria-hidden')"));
    }

    #[test]
    fn corrupt_reset_confirm_enforces_cooldown_and_clears_on_error_change() {
        let t0 = Instant::now();
        let state = CorruptResetConfirm::default();
        assert!(!state.is_armed());
        assert_eq!(state.try_confirm(t0), (CorruptResetConfirm::Idle, false));

        // Arming transitions to Armed and repeated arming preserves the original timestamp.
        let armed = state.arm(t0);
        assert!(armed.is_armed());
        assert_eq!(armed.arm(t0 + Duration::from_millis(100)), armed);

        // Error-change syncing preserves identical errors and disarms on change or clear.
        assert!(armed.sync_error(Some("err-a"), Some("err-a")).is_armed());
        assert!(!armed.sync_error(Some("err-a"), Some("err-b")).is_armed());
        assert!(!armed.sync_error(Some("err-a"), None).is_armed());

        // Confirm clicks inside the 400ms cooldown are ignored while keeping Armed state.
        let (still_armed, too_fast) = armed.try_confirm(t0 + Duration::from_millis(399));
        assert_eq!(still_armed, armed);
        assert!(!too_fast);

        // Confirm click once cooldown elapses resets and disarms.
        let (disarmed, confirmed) = armed.try_confirm(t0 + Duration::from_millis(400));
        assert!(!disarmed.is_armed());
        assert!(confirmed);
    }

    #[test]
    fn is_activation_key_matches_enter_and_space_only() {
        assert!(is_activation_key(&Key::Enter));
        assert!(is_activation_key(&Key::Character(" ".to_owned())));
        assert!(!is_activation_key(&Key::Escape));
        assert!(!is_activation_key(&Key::ArrowDown));
        assert!(!is_activation_key(&Key::Character("a".to_owned())));
    }

    #[test]
    fn market_jargon_tip_covers_all_required_terms() {
        for term in [
            "Pay %",
            "Pay Chance",
            "Pass Profit",
            "Pass",
            "Profit / 10k Gold",
            "Min / 10k g",
            "Est. Profit / hr",
            "Est. / hr",
            "Median TTS",
            "FX Lag",
            "FxLag",
            "S · Tink",
            "S / Tink",
            "Memory Strands",
        ] {
            let tip =
                market_jargon_tip(term).unwrap_or_else(|| panic!("missing jargon tip for {term}"));
            assert!(!tip.is_empty(), "empty jargon tip for {term}");
        }
        assert_eq!(market_jargon_tip("Item"), None);
    }

    #[test]
    fn sliding_indicators_script_tracks_seg_tablist_selection() {
        assert!(
            SLIDING_INDICATORS_SCRIPT
                .contains(".seg-btn[aria-pressed=\"true\"], .seg-btn[aria-selected=\"true\"]")
        );
    }

    #[test]
    fn board_search_shortcut_script_focuses_active_board_search_and_respects_modals() {
        assert!(BOARD_SEARCH_SHORTCUT_SCRIPT.contains("__poeBoardSearchShortcutInit"));
        assert!(BOARD_SEARCH_SHORTCUT_SCRIPT.contains("__poeHotkeyRecording"));
        assert!(BOARD_SEARCH_SHORTCUT_SCRIPT.contains("__poeModalStack"));
        assert!(BOARD_SEARCH_SHORTCUT_SCRIPT.contains("aria-modal=\"true\""));
        assert!(BOARD_SEARCH_SHORTCUT_SCRIPT.contains("input[data-board-search=\"true\"]"));
        assert!(BOARD_SEARCH_SHORTCUT_SCRIPT.contains("input.select()"));
    }
}

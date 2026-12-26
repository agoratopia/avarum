//! Reusable pure live-refresh figure diff tracker and CSS tint generation helper.
//!
//! Ensures `.changed-tint` runs ONLY on numeric figures that actually changed during
//! a live refresh (SSE tick, manual board refresh, live floor quote arrival, or
//! `Reload prices`) - never on initial mount, scope/league switch, search/filter
//! change, pagination, sort, or row open - and cleanly re-triggers the 1.5s fade on
//! consecutive updates to the same figure by alternating `changed-tint-a` /
//! `changed-tint-b`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Expiry window for live-event arrival classes, aligned with `--dur-tint` (`1.5s`)
/// plus a 100ms margin so stale rows never replay arrival fades on later remounts.
pub const LIVE_ARRIVE_TTL: Duration = Duration::from_millis(1_600);

/// Maps `(legacy_changed_bool, change_generation)` into the CSS tint classes.
///
/// - `generation == 0` and `!changed`: `""` (no tint).
/// - `generation == 0` and `changed`: `"changed-tint"` (legacy callers).
/// - odd `generation`: `"changed-tint changed-tint-a"`.
/// - even `generation > 0`: `"changed-tint changed-tint-b"`.
///
/// Alternating between two identical `@keyframes` (`changed-fade-a` and
/// `changed-fade-b`) restarts the 1.5s fade on consecutive updates to the same
/// DOM node without remounting or forcing a JS reflow.
pub const fn changed_tint_class(changed: bool, generation: u64) -> &'static str {
    if generation > 0 {
        if generation % 2 == 1 {
            "changed-tint changed-tint-a"
        } else {
            "changed-tint changed-tint-b"
        }
    } else if changed {
        "changed-tint"
    } else {
        ""
    }
}

/// Maps a live-event arrival generation (`0` = idle, odd = `-a`, even = `-b`)
/// into the alternating CSS classes for a `160ms` arrival settle paired with a
/// `1.5s` `--changed-tint` bronze fade.
pub const fn row_live_arrive_class(generation: u64) -> &'static str {
    if generation == 0 {
        ""
    } else if generation % 2 == 1 {
        "row-live-arrive-a"
    } else {
        "row-live-arrive-b"
    }
}

/// Pure rising-edge arrival & trigger tracker for live event rows (`Sessions` map runs,
/// `Watchlist` alerts, and `Held Positions` exit signals).
///
/// Unlike [`LiveDiffTracker`], an empty initial snapshot still establishes the scope
/// baseline so the very first live event arriving on an initially empty list animates cleanly.
/// Suppresses flashes on initial mount, scope switches, cooldowns (`1 -> 0`), and
/// client-side view/filter switches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveEventTracker {
    scope: Option<String>,
    view_key: Option<String>,
    active_view_key: Option<String>,
    baseline: HashMap<u64, (u64, u8)>,
    key_gens: HashMap<u64, u64>,
    active: HashMap<u64, (u64, Instant)>,
}

impl LiveEventTracker {
    /// Creates an empty tracker with no scope baseline and no active arrivals.
    pub fn new() -> Self {
        Self::default()
    }

    /// Synchronizes client-side view/filter state, clearing active arrival classes
    /// whenever the view changes so filtered-in rows never replay stale arrivals.
    pub fn sync_view(&mut self, view_key: &str) {
        match self.view_key.as_deref() {
            Some(prev) if prev == view_key => {}
            Some(_) => {
                self.view_key = Some(view_key.to_owned());
                self.active.clear();
                self.active_view_key = None;
            }
            None => {
                self.view_key = Some(view_key.to_owned());
            }
        }
    }

    /// Applies the current snapshot of `(row_id, monotonic_timestamp, rising_edge_flags)`
    /// for `scope` under `view_key` at the current wall instant.
    pub fn apply_events(
        &mut self,
        scope: &str,
        view_key: &str,
        entries: &[(u64, u64, u8)],
    ) -> usize {
        self.apply_events_at(scope, view_key, entries, Instant::now())
    }

    /// Deterministic clock-injected variant of [`Self::apply_events`] that also prunes
    /// active arrivals older than [`LIVE_ARRIVE_TTL`].
    pub fn apply_events_at(
        &mut self,
        scope: &str,
        view_key: &str,
        entries: &[(u64, u64, u8)],
        now: Instant,
    ) -> usize {
        self.sync_view(view_key);

        if self.scope.as_deref() != Some(scope) {
            self.scope = Some(scope.to_owned());
            self.baseline = entries.iter().map(|&(id, ts, fl)| (id, (ts, fl))).collect();
            self.key_gens.clear();
            self.active.clear();
            self.active_view_key = None;
            return 0;
        }

        self.active.retain(|_, &mut (_, flagged_at)| {
            now.saturating_duration_since(flagged_at) < LIVE_ARRIVE_TTL
        });
        if self.active.is_empty() {
            self.active_view_key = None;
        }

        let mut newly_flagged = 0usize;
        for &(id, ts, flags) in entries {
            let triggered = match self.baseline.get(&id).copied() {
                None => true,
                Some((prev_ts, prev_flags)) => ts > prev_ts || (flags & !prev_flags) != 0,
            };
            if triggered {
                let next_gen = self
                    .key_gens
                    .entry(id)
                    .and_modify(|g| {
                        *g = g.wrapping_add(1);
                        if *g == 0 {
                            *g = 1;
                        }
                    })
                    .or_insert(1);
                self.active.insert(id, (*next_gen, now));
                newly_flagged += 1;
            }
        }

        self.baseline = entries.iter().map(|&(id, ts, fl)| (id, (ts, fl))).collect();
        if newly_flagged > 0 {
            self.active_view_key = Some(view_key.to_owned());
        }
        newly_flagged
    }

    /// Returns the arrival generation for `id` under `view_key` at `now` (`0` when idle,
    /// expired past [`LIVE_ARRIVE_TTL`], or suppressed).
    pub fn gen_for_at(&self, view_key: &str, id: u64, now: Instant) -> u64 {
        if self.active_view_key.as_deref() != Some(view_key) {
            return 0;
        }
        self.active
            .get(&id)
            .copied()
            .filter(|&(_, flagged_at)| now.saturating_duration_since(flagged_at) < LIVE_ARRIVE_TTL)
            .map_or(0, |(g, _)| g)
    }

    /// Returns the arrival generation for `id` under `view_key` (`0` when idle or expired).
    pub fn gen_for(&self, view_key: &str, id: u64) -> u64 {
        self.gen_for_at(view_key, id, Instant::now())
    }

    /// Returns the arrival CSS class for `id` under `view_key` (`""` when idle or expired).
    pub fn class_for(&self, view_key: &str, id: u64) -> &'static str {
        row_live_arrive_class(self.gen_for(view_key, id))
    }

    /// Clock-injected variant of [`Self::class_for`] for deterministic tests.
    #[cfg(test)]
    pub fn class_for_at(&self, view_key: &str, id: u64, now: Instant) -> &'static str {
        row_live_arrive_class(self.gen_for_at(view_key, id, now))
    }
}

/// Pure diff tracker for live-refresh numeric figures on one board or panel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveDiffTracker {
    /// Fetch scope key (`game:league:...` including server-side filters/budget/sort).
    /// Any change here resets the baseline and produces zero tints.
    scope: Option<String>,
    /// Client-side view key (tab, mode, search, local filter, local sort, pagination).
    /// Any change here suppresses active tints immediately without dropping the baseline.
    view_key: Option<String>,
    /// View key that was active when `active` was last populated.
    active_view_key: Option<String>,
    /// Formatted figure values from the last completed snapshot for `scope`.
    baseline: HashMap<String, String>,
    /// Monotonic per-figure generation counter (`1, 2, 3, ...`) for parity alternation.
    key_gens: HashMap<String, u64>,
    /// Figures that changed on the most recent live refresh, mapped to their generation.
    active: HashMap<String, u64>,
}

impl LiveDiffTracker {
    /// Creates an empty tracker with no baseline and no active tints.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears scope, baseline, and active tints (used on disconnect, game/league switch,
    /// or server-side filter/sort/budget refetch start).
    pub fn reset(&mut self) {
        self.scope = None;
        self.active_view_key = None;
        self.baseline.clear();
        self.key_gens.clear();
        self.active.clear();
    }

    /// Clears active tints while keeping `scope`, `baseline`, and `key_gens` intact.
    pub fn clear_active(&mut self) {
        self.active.clear();
        self.active_view_key = None;
    }

    /// Returns `true` when active tints exist and `view_key` differs from the last
    /// synced view state (skipping signal writes on client-side interactions when no
    /// tints are active).
    pub fn needs_view_sync(&self, view_key: &str) -> bool {
        !self.active.is_empty() && self.view_key.as_deref() != Some(view_key)
    }

    /// Synchronizes client-side view state (tab, search, filter, local sort, pagination).
    ///
    /// When the view changes, any active tints are cleared permanently so newly mounted
    /// or re-filtered rows never flash - even if the user later navigates back to the
    /// previous view - while the figure baseline stays intact for the next live refresh.
    pub fn sync_view(&mut self, view_key: &str) {
        match self.view_key.as_deref() {
            Some(prev) if prev == view_key => {}
            Some(_) => {
                self.view_key = Some(view_key.to_owned());
                self.active.clear();
                self.active_view_key = None;
            }
            None => {
                self.view_key = Some(view_key.to_owned());
            }
        }
    }

    /// Seeds `scope` and `baseline` directly without activating any tints.
    ///
    /// Useful for calculators (such as `CorruptedLinksView`) where user edits should not
    /// tint, and only an explicit live reload should diff against the pre-reload display.
    pub fn seed_baseline(&mut self, scope: &str, entries: HashMap<String, String>) {
        self.scope = Some(scope.to_owned());
        self.baseline = entries;
        self.active.clear();
        self.active_view_key = None;
    }

    /// Applies a newly fetched snapshot for `scope` under the current `view_key`.
    ///
    /// Returns the number of figures flagged as changed:
    /// - `0` on initial mount or whenever `scope` changed (league/game/server-filter/sort).
    /// - `0` when the previous baseline for `scope` was empty (initial population of an
    ///   empty board).
    /// - Otherwise, diffs every key present in both `baseline` and `entries`, bumping
    ///   each changed key's monotonic generation so consecutive refreshes alternate CSS
    ///   keyframe names cleanly.
    pub fn apply_snapshot(
        &mut self,
        scope: &str,
        view_key: &str,
        entries: HashMap<String, String>,
    ) -> usize {
        self.view_key = Some(view_key.to_owned());

        if self.scope.as_deref() != Some(scope) {
            self.scope = Some(scope.to_owned());
            self.baseline = entries;
            self.active.clear();
            self.active_view_key = None;
            return 0;
        }

        if self.baseline.is_empty() {
            self.baseline = entries;
            self.active.clear();
            self.active_view_key = None;
            return 0;
        }

        self.active.clear();
        for (key, next_val) in &entries {
            let changed = self
                .baseline
                .get(key)
                .map_or(!next_val.is_empty(), |old| old != next_val);
            if changed {
                let next_gen = self
                    .key_gens
                    .entry(key.clone())
                    .and_modify(|g| {
                        *g = g.wrapping_add(1);
                        if *g == 0 {
                            *g = 1;
                        }
                    })
                    .or_insert(1);
                self.active.insert(key.clone(), *next_gen);
            }
        }
        self.baseline = entries;
        self.active_view_key = if self.active.is_empty() {
            None
        } else {
            Some(view_key.to_owned())
        };
        self.active.len()
    }

    /// Returns the active change generation (`0` if unchanged or suppressed by a view change)
    /// for `figure_key` under the currently rendered `current_view_key`.
    ///
    /// Comparing `current_view_key` synchronously during render guarantees zero 1-frame
    /// flash when search, filters, tabs, local sort, or pagination change before effects run.
    pub fn gen_for(&self, current_view_key: &str, figure_key: &str) -> u64 {
        if self.active_view_key.as_deref() != Some(current_view_key) {
            return 0;
        }
        self.active.get(figure_key).copied().unwrap_or(0)
    }

    /// Convenience wrapper returning the CSS tint class (`""`, `"changed-tint changed-tint-a"`,
    /// or `"changed-tint changed-tint-b"`) for `figure_key` under `current_view_key`.
    pub fn tint_class(&self, current_view_key: &str, figure_key: &str) -> &'static str {
        changed_tint_class(false, self.gen_for(current_view_key, figure_key))
    }
}

/// Builds a compact composite key `"<row_id>:<column>"` for per-figure diff tracking.
pub fn figure_key(row_id: &str, col: &str) -> String {
    let mut out = String::with_capacity(row_id.len() + 1 + col.len());
    out.push_str(row_id);
    out.push(':');
    out.push_str(col);
    out
}

/// Extracts the `"<game>:<league>"` prefix from a compound board scope key so
/// server-side sort/budget refetches stay within the same league while league
/// or game changes reset cleanly to `SkeletonBoard`.
pub fn league_scope_prefix(scope: &str) -> String {
    let mut parts = scope.splitn(3, ':');
    match (parts.next(), parts.next()) {
        (Some(g), Some(l)) if !g.is_empty() => format!("{g}:{l}"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn initial_mount_never_tints_figures() {
        let mut tracker = LiveDiffTracker::new();
        let count = tracker.apply_snapshot(
            "poe1:Mirage",
            "tab0||50",
            snap(&[("r1:cost", "10 c"), ("r1:profit", "+5 c")]),
        );
        assert_eq!(count, 0);
        assert_eq!(tracker.gen_for("tab0||50", "r1:cost"), 0);
        assert_eq!(tracker.gen_for("tab0||50", "r1:profit"), 0);
        assert_eq!(tracker.tint_class("tab0||50", "r1:profit"), "");
    }

    #[test]
    fn empty_initial_snapshot_to_first_data_suppresses_tints() {
        let mut tracker = LiveDiffTracker::new();
        assert_eq!(
            tracker.apply_snapshot("poe1:Mirage", "v0", HashMap::new()),
            0
        );
        assert_eq!(
            tracker.apply_snapshot("poe1:Mirage", "v0", snap(&[("r1:profit", "+5 c")])),
            0
        );
        assert_eq!(tracker.gen_for("v0", "r1:profit"), 0);
    }

    #[test]
    fn live_refresh_tints_only_changed_figures_and_alternates_generations() {
        let mut tracker = LiveDiffTracker::new();
        let scope = "poe1:Mirage";
        let view = "InstantCx|PassProfit||50";

        // Initial load
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[
                    ("r1:cost", "10 c"),
                    ("r1:profit", "+5 c"),
                    ("r1:margin", "+50%"),
                    ("r2:profit", "+20 c"),
                ]),
            ),
            0
        );

        // Live refresh #1: only r1:profit and r1:margin change
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[
                    ("r1:cost", "10 c"),
                    ("r1:profit", "+7 c"),
                    ("r1:margin", "+70%"),
                    ("r2:profit", "+20 c"),
                ]),
            ),
            2
        );
        assert_eq!(tracker.gen_for(view, "r1:cost"), 0);
        assert_eq!(tracker.gen_for(view, "r2:profit"), 0);
        assert_eq!(tracker.gen_for(view, "r1:profit"), 1);
        assert_eq!(tracker.gen_for(view, "r1:margin"), 1);
        assert_eq!(
            tracker.tint_class(view, "r1:profit"),
            "changed-tint changed-tint-a"
        );

        // Live refresh #2 (consecutive update to r1:profit): generation bumps to 2 (-b)
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[
                    ("r1:cost", "10 c"),
                    ("r1:profit", "+9 c"),
                    ("r1:margin", "+70%"),
                    ("r2:profit", "+20 c"),
                ]),
            ),
            1
        );
        assert_eq!(tracker.gen_for(view, "r1:profit"), 2);
        assert_eq!(
            tracker.tint_class(view, "r1:profit"),
            "changed-tint changed-tint-b"
        );
        // Unchanged on refresh #2 clears cleanly
        assert_eq!(tracker.gen_for(view, "r1:margin"), 0);

        // Live refresh #3: r1:profit unchanged -> clears; then #4 changes again -> gen 3 (-a)
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[
                    ("r1:cost", "10 c"),
                    ("r1:profit", "+9 c"),
                    ("r1:margin", "+70%"),
                    ("r2:profit", "+20 c"),
                ]),
            ),
            0
        );
        assert_eq!(tracker.gen_for(view, "r1:profit"), 0);

        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[
                    ("r1:cost", "10 c"),
                    ("r1:profit", "+11 c"),
                    ("r1:margin", "+70%"),
                    ("r2:profit", "+20 c"),
                ]),
            ),
            1
        );
        assert_eq!(tracker.gen_for(view, "r1:profit"), 3);
        assert_eq!(
            tracker.tint_class(view, "r1:profit"),
            "changed-tint changed-tint-a"
        );
    }

    #[test]
    fn scope_and_league_switch_suppress_tints_and_rebaseline() {
        let mut tracker = LiveDiffTracker::new();
        let view = "default";

        tracker.apply_snapshot("poe1:Mirage", view, snap(&[("r1:profit", "+5 c")]));
        assert_eq!(
            tracker.apply_snapshot("poe1:Mirage", view, snap(&[("r1:profit", "+8 c")])),
            1
        );
        assert_eq!(tracker.gen_for(view, "r1:profit"), 1);

        // Switching league / budget / server sort changes scope -> zero tints
        assert_eq!(
            tracker.apply_snapshot("poe1:Settlers", view, snap(&[("r1:profit", "+99 c")])),
            0
        );
        assert_eq!(tracker.gen_for(view, "r1:profit"), 0);

        // Subsequent live refresh on the new league diffs against the new baseline
        assert_eq!(
            tracker.apply_snapshot("poe1:Settlers", view, snap(&[("r1:profit", "+101 c")])),
            1
        );
        assert_eq!(tracker.gen_for(view, "r1:profit"), 2);
    }

    #[test]
    fn pagination_search_filter_sort_and_tab_changes_suppress_tints_without_resurrection() {
        let mut tracker = LiveDiffTracker::new();
        let scope = "poe1:Mirage";
        let v_page1 = "Direct|search=|limit=50";
        let v_page2 = "Direct|search=|limit=100";
        let v_search = "Direct|search=div|limit=50";

        tracker.apply_snapshot(
            scope,
            v_page1,
            snap(&[("r1:profit", "+5 c"), ("r75:profit", "+10 c")]),
        );
        // Live refresh changes both visible r1 and off-page r75
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                v_page1,
                snap(&[("r1:profit", "+6 c"), ("r75:profit", "+12 c")]),
            ),
            2
        );
        assert_eq!(tracker.gen_for(v_page1, "r1:profit"), 1);

        // Synchronous render after clicking "Show more" (pagination): zero flash for r75!
        assert_eq!(tracker.gen_for(v_page2, "r75:profit"), 0);
        assert_eq!(tracker.gen_for(v_page2, "r1:profit"), 0);

        // Effect syncs view -> permanently clears active tints
        assert!(tracker.needs_view_sync(v_page2));
        tracker.sync_view(v_page2);
        assert!(!tracker.needs_view_sync(v_page2));

        // Returning to page 1 ("Fewer") must NOT resurrect old tints
        assert_eq!(tracker.gen_for(v_page1, "r1:profit"), 0);
        tracker.sync_view(v_page1);
        assert_eq!(tracker.gen_for(v_page1, "r1:profit"), 0);

        // Searching also suppresses tints while preserving baseline for the next SSE refresh
        tracker.sync_view(v_search);
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                v_search,
                snap(&[("r1:profit", "+6 c"), ("r75:profit", "+15 c")]),
            ),
            1
        );
        assert_eq!(tracker.gen_for(v_search, "r1:profit"), 0);
        assert_eq!(tracker.gen_for(v_search, "r75:profit"), 2);
    }

    #[test]
    fn seed_baseline_and_clear_active_support_explicit_reload_diffing() {
        let mut tracker = LiveDiffTracker::new();
        let scope = "corrupted:Mirage";
        let view = "corrupted";

        // Seed pre-reload display without tinting
        tracker.seed_baseline(scope, snap(&[("4:cost", "100 c"), ("4:save", "+20 c")]));
        assert_eq!(tracker.gen_for(view, "4:cost"), 0);

        // Explicit Reload prices arrives with updated figures
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[("4:cost", "95 c"), ("4:save", "+25 c")])
            ),
            2
        );
        assert_eq!(tracker.gen_for(view, "4:cost"), 1);
        assert_eq!(tracker.gen_for(view, "4:save"), 1);

        // User edits input manually -> clear_active suppresses reload tints
        tracker.clear_active();
        assert_eq!(tracker.gen_for(view, "4:cost"), 0);
        assert_eq!(tracker.gen_for(view, "4:save"), 0);
    }

    #[test]
    fn changed_tint_class_preserves_legacy_bool_and_alternates_parity() {
        assert_eq!(changed_tint_class(false, 0), "");
        assert_eq!(changed_tint_class(true, 0), "changed-tint");
        assert_eq!(changed_tint_class(false, 1), "changed-tint changed-tint-a");
        assert_eq!(changed_tint_class(false, 2), "changed-tint changed-tint-b");
        assert_eq!(changed_tint_class(true, 3), "changed-tint changed-tint-a");
    }

    #[test]
    fn none_to_some_arrival_using_sentinel_empty_string_tints_once() {
        let mut tracker = LiveDiffTracker::new();
        let scope = "floor:poe1:Mirage:row-1";
        let view = "floor";

        // Mount: leg-1 already cached at 50 c, leg-2 unverified (""), headline empty
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[("leg-1", "50 c"), ("leg-2", ""), ("headline", "")]),
            ),
            0
        );

        // Live quote arrives for leg-2 and populates headline
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[("leg-1", "50 c"), ("leg-2", "30 c"), ("headline", "+20 c")]),
            ),
            2
        );
        assert_eq!(tracker.gen_for(view, "leg-1"), 0);
        assert_eq!(tracker.gen_for(view, "leg-2"), 1);
        assert_eq!(tracker.gen_for(view, "headline"), 1);
    }

    #[test]
    fn newly_added_rows_and_optional_figures_tint_on_live_refresh_and_empty_active_skips_view_sync()
    {
        let mut tracker = LiveDiffTracker::new();
        let scope = "poe1:Mirage";
        let view = "default";

        // Initial mount never tints and needs_view_sync stays false with no active tints.
        assert_eq!(
            tracker.apply_snapshot(scope, view, snap(&[("r1:profit", "+5 c")])),
            0
        );
        assert!(!tracker.needs_view_sync("search=foo"));

        // Live refresh adds a brand-new row r2 and an absent optional figure, plus an empty sentinel.
        assert_eq!(
            tracker.apply_snapshot(
                scope,
                view,
                snap(&[
                    ("r1:profit", "+5 c"),
                    ("r2:profit", "+18 c"),
                    ("mat:bench6l", "1500 c"),
                    ("opt:empty", ""),
                ]),
            ),
            2
        );
        assert_eq!(tracker.gen_for(view, "r1:profit"), 0);
        assert_eq!(tracker.gen_for(view, "r2:profit"), 1);
        assert_eq!(tracker.gen_for(view, "mat:bench6l"), 1);
        assert_eq!(tracker.gen_for(view, "opt:empty"), 0);
        assert!(tracker.needs_view_sync("search=foo"));
        tracker.sync_view("search=foo");
        assert!(!tracker.needs_view_sync("search=bar"));
    }

    #[test]
    fn live_event_tracker_handles_empty_mount_rising_edges_cooldowns_ttl_and_view_resets() {
        let mut tracker = LiveEventTracker::new();
        let t0 = Instant::now();
        assert_eq!(row_live_arrive_class(0), "");
        assert_eq!(row_live_arrive_class(1), "row-live-arrive-a");
        assert_eq!(row_live_arrive_class(2), "row-live-arrive-b");

        // Initial empty mount establishes scope baseline with zero flashes.
        assert_eq!(tracker.apply_events_at("sess:1", "runs", &[], t0), 0);

        // Very first live map run arriving on an empty session flags generation 1.
        assert_eq!(
            tracker.apply_events_at("sess:1", "runs", &[(10, 0, 0)], t0),
            1
        );
        assert_eq!(tracker.class_for_at("runs", 10, t0), "row-live-arrive-a");
        // Expires cleanly after LIVE_ARRIVE_TTL so later remounts do not replay.
        assert_eq!(tracker.class_for_at("runs", 10, t0 + LIVE_ARRIVE_TTL), "");

        // Scope switch clears active entries and resets key_gens.
        assert_eq!(
            tracker.apply_events_at("wl:poe1:Mirage", "all", &[(1, 100, 0b01), (2, 0, 0)], t0),
            0
        );
        assert_eq!(tracker.class_for_at("all", 1, t0), "");

        // Cooldown on row 1 (`0b01 -> 0b00`) does not fire; bit-1 rising edge (`0 -> 0b10`) on row 2 fires.
        assert_eq!(
            tracker.apply_events_at("wl:poe1:Mirage", "all", &[(1, 100, 0), (2, 0, 0b10)], t0),
            1
        );
        assert_eq!(tracker.class_for_at("all", 1, t0), "");
        assert_eq!(tracker.class_for_at("all", 2, t0), "row-live-arrive-a");

        // Second trigger (timestamp advance) on row 2 alternates to `-b`.
        assert_eq!(
            tracker.apply_events_at(
                "wl:poe1:Mirage",
                "all",
                &[(1, 100, 0), (2, 200, 0b10)],
                t0 + Duration::from_millis(200),
            ),
            1
        );
        assert_eq!(
            tracker.class_for_at("all", 2, t0 + Duration::from_millis(200)),
            "row-live-arrive-b"
        );

        // Switching view clears active permanently so returning to "all" does not resurrect it.
        tracker.sync_view("filtered");
        assert_eq!(
            tracker.class_for_at("filtered", 2, t0 + Duration::from_millis(200)),
            ""
        );
        tracker.sync_view("all");
        assert_eq!(
            tracker.class_for_at("all", 2, t0 + Duration::from_millis(200)),
            ""
        );

        // Switching back to a fresh scope resets key_gens so the next event starts at `-a` again.
        assert_eq!(
            tracker.apply_events_at("wl:poe2:Dawn", "all", &[(2, 0, 0)], t0),
            0
        );
        assert_eq!(
            tracker.apply_events_at("wl:poe2:Dawn", "all", &[(2, 0, 0b01)], t0),
            1
        );
        assert_eq!(tracker.class_for_at("all", 2, t0), "row-live-arrive-a");
    }
}
